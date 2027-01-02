// The 0.6 service ports (thread at its own address, threads, commands,
// backends, catalog) over FakeGateway and a scripted Transport, and the log
// decoders that turn thread.* entries into the TUI's v8 events.

import { afterEach, describe, expect, test } from "bun:test"

import { create, type DescMessage, fromBinary, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import { H7Client, H7Error, newSeed, signerFromSeed } from "@h7/client"
import { Codes, type Transport } from "@h7/client/gen"
import * as ac from "@h7/client/pb/h7/svc/accounts_pb"
import * as bk from "@h7/client/pb/h7/svc/backends_pb"
import * as cat from "@h7/client/pb/h7/svc/catalog_pb"
import * as cmd from "@h7/client/pb/h7/svc/commands_pb"
import * as intents from "@h7/client/pb/h7/svc/intents_pb"
import * as sec from "@h7/client/pb/h7/svc/secrets_pb"
import * as th from "@h7/client/pb/h7/svc/thread_pb"
import * as ths from "@h7/client/pb/h7/svc/threads_pb"
import * as us from "@h7/client/pb/h7/svc/usage_pb"
import { FakeGateway } from "@h7/client/testing"

import { ServerError } from "../src/connection/port"
import { logDecoders, messageToModel } from "../src/connection/sdk/decode"
import { connectSdk } from "../src/connection/sdk/identity"
import { isTopThread, LIST_MAX, LIST_PARALLEL, portsOver, sameFolder, servicePorts, tuiAddressOf, UNBOUND } from "../src/connection/sdk/ports"
import type { LogRecord, Ports } from "../src/connection/sdk/types"
import { NODE, T1 } from "./sdk_fakes"

const bin = <D extends DescMessage>(schema: D, init: MessageInitShape<D>) => toBinary(schema, create(schema, init))

const closers: (() => void)[] = []
afterEach(() => {
  for (const c of closers.splice(0)) c()
})

async function world() {
  const gw = await FakeGateway.create(NODE)
  const client = await H7Client.connect({
    endpoint: "mem:",
    client: NODE.child("client", "tui-1"),
    signer: await signerFromSeed(newSeed()),
    dial: gw.dial,
    addressOf: tuiAddressOf(NODE),
    wire: { redialInitialMs: 5, redialMaxMs: 20 },
  })
  closers.push(() => client.close())
  return { gw, client, ports: servicePorts(client) }
}

const CLAUDE = { id: "claude", name: "Claude", kind: "cli" }

test("accounts: listed as the server has them, checked for one backend, and read again when they change", async () => {
  const { gw, ports } = await world()
  const work = { id: "claude.k7fm2q9x", backend: "claude", name: "Work", state: "login_saved", billing: "plan", isDefault: true, removed: false }
  const checked: (string | undefined)[] = []
  gw.handle("accounts", "list", () => bin(ac.ListReplySchema, { accounts: [work] }))
  gw.handle("accounts", "check", (req) => {
    checked.push(fromBinary(ac.CheckRequestSchema, req).backend)
    return bin(ac.CheckReplySchema, {})
  })
  // Without the backends' names the ids do.
  expect(await ports.accounts()).toEqual([work])
  gw.handle("backends", "list", () => bin(bk.ListReplySchema, { backends: [CLAUDE] }))
  expect(await ports.accounts()).toEqual([{ ...work, provider: "Claude" }])
  await ports.checkAccounts("claude")
  expect(checked).toEqual(["claude"])
})

test("use account: a window without the right hears who can give it, not of a grant", async () => {
  const t = {
    call: async () => {
      throw new H7Error("h7/tool_not_granted", 'tool "accounts:use" is not in the grant', { next: "ask for a grant that lists this tool" })
    },
  } as unknown as Transport
  const e = await portsOver(t)
    .useAccount({ thread: T1, account: "claude.k7fm2q9x", accepted: [] })
    .catch((e) => e)
  expect([e.code, e.message, e.next]).toEqual(["h7/tool_not_granted", "This device may not change accounts.", "the owner can pair it again with --tools '*,accounts:use'"])
})

test("use account: the thread is asked at its own address, with what the user agreed to and nothing else", async () => {
  const asked: { service: string; method: string; req: Uint8Array }[] = []
  const t = {
    call: async (service: string, method: string, req: Uint8Array) => {
      asked.push({ service, method, req })
      return bin(th.UseAccountReplySchema, { moved: false, needsOk: ["claude"] })
    },
    stream: async function* () {},
    subscribe: () => () => {},
    fire: () => {},
    invoke: async () => new Uint8Array(),
    listen: () => () => {},
  } as unknown as Transport
  expect(await portsOver(t).useAccount({ thread: T1, account: "claude.k7fm2q9x", accepted: ["claude"] })).toEqual({ moved: false, needsOk: ["claude"] })
  expect(asked.map((a) => [a.service, a.method])).toEqual([[T1, "use_account"]])
  const req = fromBinary(th.UseAccountRequestSchema, asked[0]!.req)
  expect([req.account, req.accepted, req.fresh, req.model]).toEqual(["claude.k7fm2q9x", ["claude"], false, undefined])
})

test("plan limits: one login's, as the server last heard them", async () => {
  const { gw, ports } = await world()
  gw.handle("usage", "limits", () =>
    bin(us.LimitsReplySchema, {
      limits: [
        { backend: "claude", session: 1, resetsAtMs: 1_800_000n, limited: true, atMs: 5n },
        { backend: "claude.k7fm2q9x", weekly: 0.2, limited: false, paidExtra: true, atMs: 6n },
      ],
    }),
  )
  expect(await ports.planLimits("claude")).toEqual({ kind: "limits", session: 1, resets_at_ms: 1_800_000, limited: true })
  expect(await ports.planLimits("claude.k7fm2q9x")).toEqual({ kind: "limits", weekly: 0.2, limited: false, paid_extra: true })
  expect(await ports.planLimits("codex")).toBeUndefined()
})

describe("thread calls go to the thread's own address", () => {
  test("open, send, steer, approve, answer and the thread controls", async () => {
    const { gw, ports } = await world()
    const seen: string[] = []
    gw.handle("threads", "get", (a) => {
      const r = fromBinary(ths.GetRequestSchema, a)
      seen.push(`get ${r.thread}`)
      return bin(ths.GetReplySchema, { info: { address: r.thread, headSeq: 3n, updatedMs: 5n } })
    })
    gw.handle("backends", "list", () => {
      seen.push("backends")
      return bin(bk.ListReplySchema, { backends: [CLAUDE, { id: "codex", name: "Codex" }] })
    })
    gw.handle("threads", "create", (a) => {
      const r = fromBinary(ths.CreateRequestSchema, a)
      seen.push(`create ${r.cwd} ${r.backend}`)
      return bin(ths.CreateReplySchema, { thread: "h7://you/laptop/thread/2" })
    })
    // The thread at h7://you/laptop/thread/1: FakeGateway keys it by its last segment.
    gw.handle("1", "send", (a) => {
      const r = fromBinary(th.SendRequestSchema, a)
      seen.push(`send ${r.text} ${r.images.map((i) => [...i].join(",")).join("|")}`)
      return bin(th.SendReplySchema, r.text === "later" ? { seq: 5n, queued: "q7" } : { seq: 4n })
    })
    gw.handle("1", "steer", (a) => {
      seen.push(`steer ${fromBinary(th.SteerRequestSchema, a).text}`)
      return bin(th.SteerReplySchema, {})
    })
    gw.handle("1", "approve", (a) => {
      const r = fromBinary(th.ApproveRequestSchema, a)
      seen.push(`approve ${r.requestId} ${r.decision} ${r.editedJson} ${r.reason} ${r.mode}`)
      return bin(th.ApproveReplySchema, {})
    })
    gw.handle("1", "answer_question", (a) => {
      const r = fromBinary(th.AnswerQuestionRequestSchema, a)
      seen.push(`answer ${r.requestId} ${JSON.stringify(r.answers)}`)
      return bin(th.AnswerQuestionReplySchema, {})
    })
    gw.handle("1", "interrupt", () => (seen.push("interrupt"), bin(th.InterruptReplySchema, {})))
    gw.handle("1", "close", () => (seen.push("close"), bin(th.CloseReplySchema, {})))
    gw.handle("1", "remove_context", (a) => (seen.push(`chip ${fromBinary(th.RemoveContextRequestSchema, a).id}`), bin(th.RemoveContextReplySchema, { removed: true })))
    gw.handle("catalog", "select", (a) => {
      const r = fromBinary(cat.SelectRequestSchema, a)
      seen.push(`select ${r.thread === T1 ? "t1" : r.thread} ${r.provider ?? "-"} ${r.model ?? "-"} ${JSON.stringify(r.options)}`)
      return bin(cat.SelectReplySchema, {})
    })
    gw.handle("catalog", "set", (a) => {
      const r = fromBinary(cat.SetRequestSchema, a)
      seen.push(`set ${r.id} ${r.value}`)
      return bin(cat.SetReplySchema, {})
    })

    expect(await ports.open({ thread: T1, cwd: "/work" })).toEqual({ thread: T1 })
    expect(await ports.open({ chatId: T1, cwd: "/work" })).toEqual({ thread: T1 })
    expect(await ports.open({ cwd: "/work" })).toEqual({ thread: "h7://you/laptop/thread/2" })
    // The server's answer passes through: the entry, and the queue item when it waits.
    expect(await ports.send({ thread: T1, text: "hi", attachments: [{ kind: "image", media_type: "image/png", data: "AQID" }], sendId: "s1" })).toEqual({ seq: 4n })
    expect(await ports.send({ thread: T1, text: "later", attachments: [] })).toEqual({ seq: 5n, queued: "q7" })
    expect(await ports.send({ thread: T1, text: "more", attachments: [], steer: true })).toEqual({})
    // thread.steer has no images: a steer with images goes as a normal send, images kept.
    await ports.send({ thread: T1, text: "look", attachments: [{ kind: "image", media_type: "image/png", data: "AQID" }], steer: true })
    // always keeps its scope: the prompt's always:<scope> choice.
    await ports.approve({ thread: T1, requestId: "r1", decision: "always", input: { path: "/a" }, reason: "ok", scope: "folder" })
    // No scope is the session: the App leaves it out.
    await ports.approve({ thread: T1, requestId: "r3", decision: "always" })
    await ports.approve({ thread: T1, requestId: "r2", decision: "deny" })
    await ports.answer(T1, "q1", { "Which?": "A" })
    await ports.interrupt(T1)
    await ports.chipRemove(T1, 7)
    // The model and mode are picks from the catalog: catalog.select.
    await ports.select({ thread: T1, provider: "claude", model: "opus", options: {} })
    await ports.select({ thread: T1, options: { mode: "plan" } })
    await ports.set("theme", "light")
    await ports.close(T1)

    expect(seen).toEqual([
      `get ${T1}`,
      `get ${T1}`,
      "backends",
      "create /work claude",
      "send hi 1,2,3",
      "send later ",
      "steer more",
      "send look 1,2,3",
      `approve r1 always:folder {"path":"/a"} ok undefined`,
      "approve r3 always:session undefined undefined undefined",
      "approve r2 deny undefined undefined undefined",
      `answer q1 {"Which?":"A"}`,
      "interrupt",
      "chip 7",
      "select t1 claude opus {}",
      `select t1 - - {"mode":"plan"}`,
      "set theme light",
      "close",
    ])
  })

  test("the backend list is read once per ports object", async () => {
    const { gw, ports } = await world()
    let lists = 0
    gw.handle("backends", "list", () => (lists++, bin(bk.ListReplySchema, { backends: [CLAUDE] })))
    gw.handle("threads", "create", () => bin(ths.CreateReplySchema, { thread: T1 }))
    await ports.open({ cwd: "/a" })
    await ports.open({ cwd: "/b" })
    expect(lists).toBe(1)
  })

  test("a new thread opens with the window's variables: the 0.6 thread runs with the server's", async () => {
    const { gw, ports } = await world()
    let made: { cwd: string; backend: string } | undefined
    gw.handle("backends", "list", () => bin(bk.ListReplySchema, { backends: [CLAUDE] }))
    gw.handle("threads", "create", (a) => {
      const r = fromBinary(ths.CreateRequestSchema, a)
      made = { cwd: r.cwd, backend: r.backend }
      return bin(ths.CreateReplySchema, { thread: T1 })
    })
    expect(await ports.open({ cwd: "/w", env: { PATH: "/usr/bin", AWS_PROFILE: "dev" } })).toEqual({ thread: T1 })
    expect(made).toEqual({ cwd: "/w", backend: "claude" })
  })

  test("the backends say which are on, and a new thread starts on the first that is", async () => {
    const { gw, ports } = await world()
    const off = { id: "codex", name: "Codex", enabled: false, experimental: true, why: "experimental: set enabled = true under [backends.codex] in config.toml" }
    let created = ""
    gw.handle("backends", "list", () => bin(bk.ListReplySchema, { backends: [off, { id: "claude", name: "Claude Code", enabled: true, experimental: false }, { id: "old", name: "Old" }] }))
    gw.handle("threads", "create", (a) => ((created = fromBinary(ths.CreateRequestSchema, a).backend), bin(ths.CreateReplySchema, { thread: T1 })))
    expect(await ports.backends()).toEqual([off, { id: "claude", name: "Claude Code", enabled: true, experimental: false }, { id: "old", name: "Old" }])
    await ports.open({ cwd: "/a" })
    expect(created).toBe("claude")
  })

  test("with every backend off, a new thread is refused", async () => {
    const { gw, ports } = await world()
    gw.handle("backends", "list", () => bin(bk.ListReplySchema, { backends: [{ id: "codex", name: "Codex", enabled: false }] }))
    const e = await ports.open({ cwd: "/a" }).catch((x: ServerError) => x)
    expect((e as ServerError).code).toBe("unavailable")
  })

  test("a client built without tuiAddressOf fails at construction, not on the first thread call", async () => {
    const gw = await FakeGateway.create(NODE)
    const client = await H7Client.connect({ endpoint: "mem:", client: NODE.child("client", "tui-1"), signer: await signerFromSeed(newSeed()), dial: gw.dial })
    closers.push(() => client.close())
    expect(() => servicePorts(client)).toThrow(/addressOf/)
  })
})

describe("connectSdk", () => {
  const identity = async (gw: FakeGateway) => ({
    home: "",
    node: NODE,
    client: NODE.child("client", "tui-1"),
    name: "tui-1",
    endpoint: "mem:",
    signer: await signerFromSeed(newSeed()),
    server: { node: NODE, key: gw.peer.publicKey },
  })

  test("connects with tuiAddressOf, so the real ports can be built", async () => {
    const gw = await FakeGateway.create(NODE)
    const server = await connectSdk(await identity(gw), { dial: gw.dial })
    closers.push(() => server.close())
  })

  test("closes the client when the ports cannot be built", async () => {
    const gw = await FakeGateway.create(NODE)
    let closed = 0
    const e = await connectSdk(await identity(gw), {
      dial: gw.dial,
      ports: (c) => {
        const close = c.close.bind(c)
        c.close = () => (closed++, close())
        throw new Error("no ports")
      },
    }).catch((x: unknown) => x)
    expect((e as Error).message).toBe("no ports")
    expect(closed).toBe(1)
  })
})

describe("open refusals", () => {
  test("an unknown thread, a 0.5 chat id and no backend", async () => {
    const { gw, ports } = await world()
    let calls = 0
    gw.handle("threads", "get", () => (calls++, bin(ths.GetReplySchema, {})))
    gw.handle("backends", "list", () => bin(bk.ListReplySchema, { backends: [] }))
    const code = (p: Promise<unknown>) => p.then(() => "ok", (e: ServerError) => e.code)
    expect(await code(ports.open({ thread: T1, cwd: "/w" }))).toBe("not_found")
    expect(calls).toBe(1)
    expect(await code(ports.open({ chatId: "abc-claude-id", cwd: "/w" }))).toBe("not_found")
    expect(calls).toBe(1)
    expect(await code(ports.open({ cwd: "/w" }))).toBe("unavailable")
  })

  test("a service error comes through with its H7 code", async () => {
    const { gw, ports } = await world()
    gw.handle("1", "send", () => {
      throw Object.assign(new Error("closed"), { code: "h7/thread_closed" })
    })
    const e = await ports.send({ thread: T1, text: "x", attachments: [] }).catch((x) => x)
    expect((e as { code: string }).code).toBe("h7/thread_closed")
  })
})

describe("commands", () => {
  test("run, an unknown command and a usage error", async () => {
    const { gw, ports } = await world()
    const runs: cmd.RunRequest[] = []
    gw.handle("commands", "run", (a) => {
      const r = fromBinary(cmd.RunRequestSchema, a)
      runs.push(r)
      if (r.line.startsWith("/nope")) throw Object.assign(new Error("no such command"), { code: "h7/command_unknown" })
      if (r.line.startsWith("/bad")) throw Object.assign(new Error("usage"), { code: "h7/command_usage" })
      if (r.line === "/quit") return bin(cmd.RunReplySchema, { action: cmd.Action.QUIT })
      if (r.line.startsWith("/review")) {
        return bin(cmd.RunReplySchema, { action: cmd.Action.SHOW, reply: { outcome: intents.Outcome.SEND_TO_AGENT, request: "r1", message: r.line } })
      }
      return bin(cmd.RunReplySchema, { text: "0.6.0", action: cmd.Action.SHOW })
    })

    // A pass-through: the SDK's CommandRouter reads the reply and the errors.
    const version = await ports.runCommand({ line: "/version" })
    expect([version.text, version.action]).toEqual(["0.6.0", cmd.Action.SHOW])
    expect((await ports.runCommand({ line: "/log tail 5", thread: T1 })).text).toBe("0.6.0")
    expect((await ports.runCommand({ line: "/quit" })).action).toBe(cmd.Action.QUIT)
    expect((await ports.runCommand({ line: "/review x", thread: T1 })).reply?.outcome).toBe(intents.Outcome.SEND_TO_AGENT)
    for (const line of ["/nope", "/bad"]) {
      const e = await ports.runCommand({ line }).catch((x) => x)
      expect((e as { code: string }).code).toBe(line === "/nope" ? "h7/command_unknown" : "h7/command_usage")
    }
    expect(runs.map((r) => [r.line, r.thread ?? null])).toEqual([
      ["/version", null],
      ["/log tail 5", T1],
      ["/quit", null],
      ["/review x", T1],
      ["/nope", null],
      ["/bad", null],
    ])
  })
})

describe("stop", () => {
  test("stop is commands.stop, with if_idle only when asked", async () => {
    const { gw, ports } = await world()
    const asked: boolean[] = []
    gw.handle("commands", "stop", (a) => {
      asked.push(fromBinary(cmd.StopRequestSchema, a).ifIdle)
      return bin(cmd.StopReplySchema, {})
    })
    await ports.stop()
    await ports.stop(true)
    expect(asked).toEqual([false, true])
  })
})

describe("the send queue", () => {
  test("each change is its thread.queue_* call at the rev the window saw", async () => {
    const seen: string[] = []
    const ports = portsOver(
      scripted({
        "thread:queue_edit": (a) => {
          const r = fromBinary(th.QueueEditRequestSchema, a)
          seen.push(`edit ${r.id}@${r.rev} ${r.text}`)
          return bin(th.QueueEditReplySchema, { rev: r.rev + 1n })
        },
        "thread:queue_withdraw": (a) => {
          const r = fromBinary(th.QueueWithdrawRequestSchema, a)
          seen.push(`withdraw ${r.id}@${r.rev}`)
          return bin(th.QueueWithdrawReplySchema, {})
        },
        "thread:queue_move": (a) => {
          const r = fromBinary(th.QueueMoveRequestSchema, a)
          seen.push(`move ${r.id}@${r.rev} to ${r.to}`)
          return bin(th.QueueMoveReplySchema, {})
        },
        "thread:queue_send_now": (a) => {
          const r = fromBinary(th.QueueSendNowRequestSchema, a)
          seen.push(`send_now ${r.id}@${r.rev}`)
          return bin(th.QueueSendNowReplySchema, {})
        },
      }),
    )
    const ops = [{ kind: "edit", text: "new" }, { kind: "withdraw" }, { kind: "move", to: 0 }, { kind: "send_now" }] as const
    for (const op of ops) expect(await ports.queue(T1, "q2", 3, op)).toEqual({})
    expect(seen).toEqual(["edit q2@3 new", "withdraw q2@3", "move q2@3 to 0", "send_now q2@3"])
    // A whole message is on the Thread node: no call reads one.
    const e = await ports.queue(T1, "q2", 3, { kind: "get" }).catch((x) => x)
    expect((e as ServerError).code).toBe("bad_request")
  })
})

describe("ports with no 0.6 service", () => {
  test("viewEvent says unbound; seen and detach fail unsupported, calling nothing", async () => {
    const calls: string[] = []
    const ports = portsOver(recording(calls))
    for (const p of [ports.viewEvent({ view: "v", node: [], event: "activate", rev: 1 })]) {
      const e = await p.then(
        () => undefined,
        (x) => x,
      )
      expect(e).toBeInstanceOf(ServerError)
      expect((e as ServerError).code).toBe("unavailable")
      expect((e as ServerError).details).toEqual({ code: UNBOUND })
    }
    for (const p of [ports.seen(T1, "r1"), ports.detach(T1)]) {
      const e = await p.then(
        () => undefined,
        (x) => x,
      )
      expect(e).toBeInstanceOf(ServerError)
      expect((e as ServerError).details).toEqual({ code: Codes.UNSUPPORTED })
    }
    expect(calls).toEqual([])
  })

  test("what a 0.6 call cannot carry fails unsupported before it is sent", async () => {
    const calls: string[] = []
    const ports = portsOver(recording(calls))
    const code = (p: Promise<unknown>) =>
      p.then(
        () => "ok",
        (e: ServerError) => (e.details as { code: string }).code,
      )
    // thread.send reads the type from the bytes: one it does not read is not sent as another.
    expect(await code(ports.send({ thread: T1, text: "x", attachments: [{ kind: "image", media_type: "image/heic", data: "AQID" }] }))).toBe(Codes.UNSUPPORTED)
    expect(calls).toEqual([])
  })
})

/** A Transport that records every call and answers none. */
function recording(calls: string[]): Transport {
  return scripted({}, calls)
}

type Script = Record<string, (req: Uint8Array, service: string) => Uint8Array | Uint8Array[]>

function scripted(script: Script, calls: string[] = []): Transport {
  const pick = (service: string, method: string) => {
    calls.push(`${service}.${method}`)
    const key = service.startsWith("h7://") ? `thread:${method}` : `${service}.${method}`
    const fn = script[key]
    if (!fn) throw Object.assign(new Error(`no ${key}`), { code: "h7/gateway_no_handler" })
    return fn
  }
  return {
    call: async (service, method, req) => {
      const r = pick(service, method)(req, service)
      if (Array.isArray(r)) throw new Error("a call answers one reply")
      return r
    },
    stream: (service, method, req) =>
      (async function* () {
        const r = pick(service, method)(req, service)
        for (const item of Array.isArray(r) ? r : [r]) yield item
      })(),
    subscribe: () => () => {},
    fire: () => {},
    invoke: async () => new Uint8Array(),
    listen: () => () => {},
  }
}

describe("listChats", () => {
  const A = "h7://you/laptop/thread/a"
  const B = "h7://you/laptop/thread/b"
  const C = "h7://you/laptop/thread/c"
  const created = (cwd: string, title?: string) =>
    bin(ths.TranscriptReplySchema, {
      entry: { seq: 1n, kind: "thread.created", payload: bin(th.CreatedEventSchema, { cwd, backend: "claude", ...(title ? { title } : {}) }) },
    })
  const script: Script = {
    "threads.list": () =>
      bin(ths.ListReplySchema, {
        threads: [
          { address: A, headSeq: 9n, updatedMs: 2000n },
          { address: B, headSeq: 2n, updatedMs: 1000n },
          { address: C, headSeq: 1n, updatedMs: 500n },
        ],
      }),
    "threads.transcript": (req) => {
      const r = fromBinary(ths.TranscriptRequestSchema, req)
      if (r.thread === A) return [created("/a", "Fix the build")]
      if (r.thread === B) return [created("/b")]
      throw Object.assign(new Error("gone"), { code: "h7/threads_not_found" })
    },
  }

  test("all threads, with title, folder and time; an unreadable one is skipped", async () => {
    const ports: Ports = portsOver(scripted(script))
    expect(await ports.listChats("/a", "all")).toEqual([
      { id: A, title: "Fix the build", cwd: "/a", updated_at: 2000, pinned: false },
      { id: B, title: "", cwd: "/b", updated_at: 1000, pinned: false },
    ])
  })

  test("threads 1.2 says the title, folder and pin in the list: no log is read", async () => {
    const calls: string[] = []
    const ports = portsOver(
      scripted(
        {
          "threads.list": () =>
            bin(ths.ListReplySchema, {
              threads: [
                { address: A, headSeq: 9n, updatedMs: 2000n, title: "Fix the build", cwd: "/a", pinned: true },
                { address: B, headSeq: 2n, updatedMs: 1000n, cwd: "/b" },
              ],
            }),
        },
        calls,
      ),
    )
    expect(await ports.listChats("/a", "all")).toEqual([
      { id: A, title: "Fix the build", cwd: "/a", updated_at: 2000, pinned: true },
      { id: B, title: "", cwd: "/b", updated_at: 1000, pinned: false },
    ])
    expect(calls).toEqual(["threads.list"])
  })

  test("here keeps the threads of this folder", async () => {
    const ports = portsOver(scripted(script))
    expect((await ports.listChats("/b", "here")).map((c) => c.id)).toEqual([B])
    // The same folder with a trailing separator.
    expect((await ports.listChats("/b/", "here")).map((c) => c.id)).toEqual([B])
  })

  test("subagent threads are not chats", async () => {
    const SUB = `${A}/agent/1`
    const FLAT = "h7://you/laptop/thread/f"
    const calls: string[] = []
    const read: string[] = []
    const ports = portsOver(
      scripted(
        {
          "threads.list": () =>
            bin(ths.ListReplySchema, {
              threads: [
                { address: SUB, headSeq: 1n, updatedMs: 3000n },
                { address: FLAT, headSeq: 1n, updatedMs: 2500n },
                { address: A, headSeq: 9n, updatedMs: 2000n },
              ],
            }),
          "threads.transcript": (req) => {
            const r = fromBinary(ths.TranscriptRequestSchema, req)
            read.push(r.thread)
            const payload = r.thread === A ? bin(th.CreatedEventSchema, { cwd: "/a", backend: "claude" }) : bin(th.CreatedEventSchema, { cwd: "/a", backend: "claude", parent: A })
            return [bin(ths.TranscriptReplySchema, { entry: { seq: 1n, kind: "thread.created", payload } })]
          },
        },
        calls,
      ),
    )
    expect((await ports.listChats("/a", "all")).map((c) => c.id)).toEqual([A])
    // A thread below another is dropped by its address, before its log is read.
    expect(read).toEqual([FLAT, A])
  })

  test("at most LIST_MAX chats, subagents not counted, LIST_PARALLEL logs read at once", async () => {
    const subs = Array.from({ length: LIST_MAX }, (_, i) => ({ address: `${A}/agent/${i}`, headSeq: 1n, updatedMs: 9000n }))
    const tops = Array.from({ length: LIST_MAX + 5 }, (_, i) => ({ address: `h7://you/laptop/thread/t${i}`, headSeq: 1n, updatedMs: BigInt(i) }))
    let open = 0
    let most = 0
    const t: Transport = {
      ...recording([]),
      call: async (service, method) => {
        expect(`${service}.${method}`).toBe("threads.list")
        return bin(ths.ListReplySchema, { threads: [...subs, ...tops] })
      },
      stream: () =>
        (async function* () {
          open++
          most = Math.max(most, open)
          await new Promise((r) => setTimeout(r, 1))
          open--
          yield bin(ths.TranscriptReplySchema, { entry: { seq: 1n, kind: "thread.created", payload: bin(th.CreatedEventSchema, { cwd: "/w", backend: "claude" }) } })
        })(),
    }
    const chats = await portsOver(t).listChats("/w", "all")
    expect(chats.length).toBe(LIST_MAX)
    expect(chats.map((c) => c.id)).toEqual(tops.slice(0, LIST_MAX).map((x) => x.address))
    expect(most).toBe(LIST_PARALLEL)
  })
})

describe("listChats helpers", () => {
  test("isTopThread", () => {
    expect(isTopThread("h7://you/laptop/thread/1")).toBe(true)
    expect(isTopThread("h7://you/laptop/thread/1/agent/7")).toBe(false)
    expect(isTopThread("h7://you/laptop")).toBe(false)
    expect(isTopThread("h7://you/laptop/svc/threads")).toBe(false)
    expect(isTopThread("not an address")).toBe(false)
  })

  test("sameFolder: case and trailing separators on Windows, exact case elsewhere", () => {
    expect(sameFolder("C:\\Work\\App", "c:\\work\\app\\", "win32")).toBe(true)
    expect(sameFolder("C:\\work\\app", "C:\\work\\other", "win32")).toBe(false)
    expect(sameFolder("/work/app/", "/work/app", "linux")).toBe(true)
    expect(sameFolder("/work/App", "/work/app", "linux")).toBe(false)
  })
})

describe("log decoders", () => {
  const real = logDecoders()
  // The decoded events carry 0.6 fields the v8 Event type does not name; compare them as plain data.
  const decoders = { decode: (e: LogRecord): unknown[] => real.decode(e) }
  let seq = 0n
  const entry = (kind: string, payload: Uint8Array): LogRecord => ({ thread: T1, seq: ++seq, kind, actor: `${T1}/agent/main`, timeMs: 0n, payload })
  const ev = <D extends DescMessage>(kind: string, schema: D, init: MessageInitShape<D>) => decoders.decode(entry(`thread.${kind}`, bin(schema, init)))

  test("text, tool calls, results and the user's message", () => {
    expect(ev("text", th.TextEventSchema, { text: "hello" })).toEqual([{ kind: "text", text: "hello" }])
    expect(ev("tool_call", th.ToolCallEventSchema, { id: "t1", name: "Read", inputJson: '{"path":"/a"}' })).toEqual([
      { kind: "tool_call", id: "t1", name: "Read", input: { path: "/a" } },
    ])
    expect(ev("tool_result", th.ToolResultEventSchema, { id: "t1", output: "ok", isError: false })).toEqual([{ kind: "tool_result", id: "t1", output: "ok", is_error: false }])
    expect(ev("user_message", th.UserMessageEventSchema, { text: "hi" })).toEqual([{ kind: "user", text: "hi", images: 0 }])
  })

  test("a turn's end as v8 turn_ended", () => {
    const out = ev("turn_ended", th.TurnEndedEventSchema, {
      status: th.TurnStatus.COMPLETED,
      usage: { inputTokens: 3n, rawJson: '{"input_tokens":3}' },
      contextTokens: 10n,
      contextWindow: 100n,
      costUsd: 0.5,
      durationMs: 1200n,
    })
    expect(out).toEqual([{ kind: "turn_ended", usage: { input_tokens: 3 }, cost_usd: 0.5, duration_ms: 1200, context_used: 10, context_window: 100, is_error: false }])
    const failed = ev("turn_ended", th.TurnEndedEventSchema, { status: th.TurnStatus.FAILED, usage: { outputTokens: 2n } })
    expect(failed).toEqual([
      {
        kind: "turn_ended",
        usage: { input_tokens: 0, output_tokens: 2, cache_read_tokens: 0, cache_write_tokens: 0 },
        cost_usd: 0,
        duration_ms: 0,
        context_used: 0,
        context_window: 0,
        is_error: true,
      },
    ])
  })

  test("enums by name, nested messages, renamed kinds and thinking ids", () => {
    // A notice with a code is drawn through present() (problem.test.ts).
    expect(ev("notice", th.NoticeEventSchema, { level: th.Level.WARN, text: "careful" })).toEqual([{ kind: "notice", level: "warn", text: "careful" }])
    // v8 notice.level is required: an unset level is info.
    expect(ev("notice", th.NoticeEventSchema, { text: "plain" })).toEqual([{ kind: "notice", level: "info", text: "plain" }])
    const q = ev("question", th.QuestionEventSchema, {
      requestId: "q1",
      questions: [{ question: "Which?", header: "Pick", multiSelect: true, options: [{ label: "A", description: "first" }] }],
      inputJson: "",
    })
    expect(q).toEqual([
      { kind: "question", request_id: "q1", questions: [{ question: "Which?", header: "Pick", multi_select: true, options: [{ label: "A", description: "first" }] }] },
    ])
    expect(ev("approval", th.ApprovalEventSchema, { requestId: "r1", decision: "allow" })).toEqual([{ kind: "approval_resolved", request_id: "r1", decision: "allow" }])
    expect(ev("answer", th.AnswerEventSchema, { requestId: "q1", answers: { Which: "A" } })).toEqual([{ kind: "approval_resolved", request_id: "q1", answers: { Which: "A" } }])
    expect(ev("closed", th.ClosedEventSchema, { reason: "done" })).toEqual([{ kind: "ended", reason: "done" }])
    expect(ev("session_started", th.SessionStartedEventSchema, { sessionId: "s", model: "m", cwd: "/w", mode: "default", tools: ["Read"] })).toEqual([
      { kind: "started", session_id: "s", model: "m", cwd: "/w", mode: "default", tools: ["Read"], mcp_servers: [], slash_commands: [] },
    ])
    const thinking = decoders.decode({ ...entry("thread.thinking", bin(th.ThinkingEventSchema, { text: "hmm" })), seq: 41n })
    expect(thinking).toEqual([{ kind: "thinking", id: "th-41", text: "hmm" }])
  })

  test("usage, goal and the approval kinds", () => {
    expect(ev("usage", th.UsageEventSchema, { outputTokens: 12n })).toEqual([{ kind: "usage", output_tokens: 12 }])
    expect(ev("goal", th.GoalEventSchema, { condition: "tests pass", state: "met", reason: "green" })).toEqual([{ kind: "goal", condition: "tests pass", state: "met", reason: "green" }])
    expect(ev("approval_needed", th.ApprovalNeededEventSchema, { requestId: "r1", tool: "Bash", inputJson: '{"command":"ls"}', toolUseId: "tu1" })).toEqual([
      { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "ls" }, tool_use_id: "tu1" },
    ])
    expect(ev("approval_cancelled", th.ApprovalCancelledEventSchema, { requestId: "r1" })).toEqual([{ kind: "approval_cancelled", request_id: "r1" }])
  })

  test("a tool call and an approval carry the server's view of the tool, its kind by name", () => {
    const view = (kind: th.ToolKind, verb: string, target: string) => ({ kind, verb, target, summary: `${verb} ${target}` })
    expect(ev("tool_call", th.ToolCallEventSchema, { id: "t1", name: "Grep", inputJson: '{"pattern":"x"}', view: view(th.ToolKind.LOOK, "Search", "'x' in src") })).toEqual([
      { kind: "tool_call", id: "t1", name: "Grep", input: { pattern: "x" }, view: { kind: "look", verb: "Search", target: "'x' in src", summary: "Search 'x' in src", paths: [] } },
    ])
    expect(ev("approval_needed", th.ApprovalNeededEventSchema, { requestId: "r1", tool: "Edit", inputJson: "{}", view: view(th.ToolKind.EDIT, "Edit", "foo.rs") })).toEqual([
      { kind: "approval_needed", request_id: "r1", tool: "Edit", input: {}, view: { kind: "edit", verb: "Edit", target: "foo.rs", summary: "Edit foo.rs", paths: [] } },
    ])
  })

  test("the account's usage limits: the windows reported, and the reset while limited", () => {
    expect(ev("limits", th.LimitsEventSchema, { session: 0.42, weekly: 0.18, limited: false })).toEqual([{ kind: "limits", session: 0.42, weekly: 0.18, limited: false }])
    expect(ev("limits", th.LimitsEventSchema, { limited: false, paidExtra: true })).toEqual([{ kind: "limits", limited: false, paid_extra: true }])
    expect(ev("backend_swapped", th.BackendSwappedEventSchema, { from: "claude", backend: "codex" })).toEqual([{ kind: "swapped", from: "claude", backend: "codex" }])
    expect(ev("limits", th.LimitsEventSchema, { session: 1, resetsAtMs: 1_800_000n, limited: true })).toEqual([{ kind: "limits", session: 1, resets_at_ms: 1_800_000, limited: true }])
  })

  test("kinds the TUI does not show, other services and bad bytes give nothing", () => {
    expect(ev("task_ended", th.TaskEndedEventSchema, { taskId: "x", status: "done", summary: "s" })).toEqual([])
    expect(ev("created", th.CreatedEventSchema, { cwd: "/w", backend: "claude" })).toEqual([])
    expect(decoders.decode(entry("thread.nothing_like_this", new Uint8Array()))).toEqual([])
    expect(decoders.decode(entry("tree.notice", bin(th.NoticeEventSchema, { text: "x" })))).toEqual([])
    expect(decoders.decode(entry("thread.text", Uint8Array.of(0xff, 0xff)))).toEqual([])
  })

  test("messageToModel: bad *_json stays a string, empty *_json and unset fields are left out", () => {
    const m = create(th.ApprovalNeededEventSchema, { requestId: "r", tool: "Bash", inputJson: "{not json" })
    expect(messageToModel(m, th.ApprovalNeededEventSchema)).toEqual({ request_id: "r", tool: "Bash", input: "{not json" })
    const e = create(th.ApprovalNeededEventSchema, { requestId: "r", tool: "Bash", inputJson: "" })
    expect(messageToModel(e, th.ApprovalNeededEventSchema)).toEqual({ request_id: "r", tool: "Bash" })
  })
})

test("a plugin's secret goes to secrets.set_plugin", async () => {
  const seen: string[] = []
  const ports = portsOver(
    scripted({
      "secrets.set_plugin": (req) => {
        const r = fromBinary(sec.SetPluginRequestSchema, req)
        seen.push(`${r.plugin} ${r.key} ${r.value}`)
        return toBinary(sec.SetPluginReplySchema, create(sec.SetPluginReplySchema, {}))
      },
    }),
  )
  await ports.setSecret("weather", "api_key", "k-123")
  expect(seen).toEqual(["weather api_key k-123"])
})
