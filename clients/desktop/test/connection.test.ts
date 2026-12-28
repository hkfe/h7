import { afterEach, beforeEach, describe, expect, test } from "bun:test"
import { createServer } from "node:net"

import { Client, type EventMessage, IN_FLIGHT, MAX_REFUSALS, OpenError, ServerError } from "../src/connection/client"
import { CAPS, declared, VIEW } from "../src/connection/declare"
import { encode } from "../src/connection/lines"
import { tauriTransport } from "../src/connection/tauri"
import type { TransportHandlers } from "../src/connection/transport"
import { type Event, MIN_PROTOCOL, PROTOCOL, type ServerMessage } from "../src/protocol"
import { freshHome, type Hello, sessionInfo, TestServer, textOf, waitFor, world } from "./helpers"
import { serverAddress, serverProof, socketTransport } from "./socket"

const user = (text: string): Event => ({ kind: "user", text })
const session = sessionInfo("s1")
const live = (seq: number, text: string): ServerMessage => ({ type: "event", session_id: "s1", seq, event: user(text) })

/** Connects to a server that answers hello with `hello`; why it did not open. */
async function refused(hello: (hello: Hello) => Record<string, unknown>): Promise<OpenError> {
  const server = await new TestServer(freshHome(), { hello }).listen()
  try {
    const error = await Client.connect(socketTransport(server.home)).catch((e) => e)
    expect(error).toBeInstanceOf(OpenError)
    return error as OpenError
  } finally {
    await server.close()
  }
}

test("the transport's hello, then requests answered by id from 2 on", async () => {
  // The second request finishes first.
  const w = await world({
    answer: (message, reply) => {
      if (message.type === "session.open") setTimeout(() => reply({ type: "ok", result: { session, transcript: [] } }), 50)
      else reply({ type: "ok", result: { chats: [] } })
    },
  })
  try {
    expect(w.client.serverVersion).toBe("0.1.0-test")
    expect(w.client.protocol).toBe(PROTOCOL)
    expect(w.client.conn).toBe(1)
    expect(w.client.serverEpoch).toBeGreaterThan(0)
    expect(w.client.caps).toEqual(CAPS)
    const [opened, chats] = await Promise.all([
      w.client.request({ type: "session.open", cwd: "/w" }),
      w.client.request({ type: "chats.list", cwd: "/w", scope: "all" }),
    ])
    expect(opened.session.session_id).toBe("s1")
    expect(chats.chats).toEqual([])
    expect(w.server.hellos.map((m) => m.id)).toEqual([1])
    expect(w.server.received.map((m) => [m.type, m.id])).toEqual([
      ["session.open", 2],
      ["chats.list", 3],
    ])
  } finally {
    await w.close()
  }
})

test("error replies reject with their code", async () => {
  const w = await world({ answer: (_, reply) => reply({ type: "error", code: "not_found", message: "no session nope" }) })
  try {
    const error = await w.client.request({ type: "session.send", session_id: "nope", text: "x" }).catch((e) => e)
    expect(error).toBeInstanceOf(ServerError)
    expect((error as ServerError).code).toBe("not_found")
  } finally {
    await w.close()
  }
})

test("events come in the order the server sent them", async () => {
  const w = await world()
  const events: EventMessage[] = []
  w.client.onEvent((m) => events.push(m))
  try {
    w.server.say(live(1, "a"), live(2, "b"), live(3, "c"))
    await waitFor(() => events.length === 3, "the events")
    expect(events.map((e) => [e.seq, textOf(e.event)])).toEqual([[1, "a"], [2, "b"], [3, "c"]])
  } finally {
    await w.close()
  }
})

test("a long transcript comes in parts and is put together before the reply resolves", async () => {
  const w = await world({
    answer: (_, reply) => {
      // The latest events in the reply, then the earlier ones, oldest first, then a live event.
      reply({ type: "ok", result: { session, transcript: [user("e")], more: true } })
      reply({ type: "transcript", session_id: "s1", events: [user("a"), user("b")], last: false })
      reply({ type: "transcript", session_id: "s1", events: [user("c"), user("d")], last: true })
      reply({ ...live(6, "f"), id: undefined })
    },
  })
  const seen: string[] = []
  w.client.onEvent((m) => seen.push(textOf(m.event)))
  try {
    const opened = await w.client.request({ type: "session.open", session_id: "s1", cwd: "/w" }, (reply) => seen.push(`attached ${reply.transcript.length}`))
    expect(opened.transcript.map(textOf)).toEqual(["a", "b", "c", "d", "e"])
    expect(opened.more).toBe(false)
    await waitFor(() => seen.length === 2, "the live event")
    // The reply is taken in before the event that follows it on the wire.
    expect(seen).toEqual(["attached 5", "f"])
  } finally {
    await w.close()
  }
})

test("a long agent comes in parts and is put together before the reply resolves", async () => {
  const text = (text: string) => ({ kind: "text", text })
  const agent = { id: "toolu_a", n: 1, name: "refactor", kind: "", state: "running", started_at: 0, tools: 0, tokens: 0, todos: [] }
  const w = await world({
    answer: (_, reply) => {
      reply({ type: "ok", result: { agent, events: [text("c")], more: true } })
      reply({ type: "transcript", session_id: "s1", events: [text("a")], last: false })
      reply({ type: "transcript", session_id: "s1", events: [text("b")], last: true })
    },
  })
  try {
    const result = await w.client.request({ type: "session.agent", session_id: "s1", agent_id: "toolu_a" })
    expect(result.events.map(textOf)).toEqual(["a", "b", "c"])
    expect(result.agent.id).toBe("toolu_a")
    expect(result.more).toBe(false)
    expect("transcript" in result).toBe(false)
  } finally {
    await w.close()
  }
})

test("what comes with hello waits for the first who listens", async () => {
  const mount: ServerMessage = { type: "view.mount", view: "p/a#w1", window: 1, surface: { kind: "segment", bar: "bottom", order: 0 }, rev: 1, tree: { t: "Text", p: {} } }
  const w = await world({ greeting: [{ type: "sessions_changed", sessions: [session], full: true }, mount] })
  try {
    // A reply comes after the greeting on the wire.
    await w.client.request({ type: "sessions.list" })
    const seen: unknown[] = []
    w.client.onSessions((m) => seen.push(m.sessions[0]!.session_id))
    w.client.onView((m) => seen.push(m.view))
    expect(seen).toEqual(["s1", "p/a#w1"])
    // Handed on once: a second listener hears only what comes next.
    w.client.onSessions(() => seen.push("again"))
    expect(seen).toHaveLength(2)
  } finally {
    await w.close()
  }
})

test("a closed connection rejects what is pending and says so", async () => {
  const w = await world({ answer: () => {} })
  let closed = 0
  w.client.onClose(() => closed++)
  const pending = w.client.request({ type: "sessions.list" }).catch((e) => e)
  await waitFor(() => w.server.received.length === 1, "the request")
  await w.server.close()
  expect(String(await pending)).toContain("closed")
  expect(closed).toBe(1)
  expect(w.client.isClosed).toBe(true)
  expect(String(await w.client.request({ type: "sessions.list" }).catch((e) => e))).toContain("closed")
})

test("an error with no id ends the one request waiting", async () => {
  const w = await world({ answer: (_, reply) => reply({ type: "error", id: undefined, code: "bad_request", message: "not JSON: lone surrogate" }) })
  try {
    const error = await w.client.request({ type: "chats.list", cwd: "/work", scope: "all" }).catch((e) => e)
    expect(error).toBeInstanceOf(ServerError)
    expect(String(error.message)).toContain("not JSON")
  } finally {
    await w.close()
  }
})

test("an unknown error code is internal, and errors.v2 hints are kept", () => {
  expect(new ServerError("a_code_from_later", "x").code).toBe("internal")
  expect(new ServerError("too_large", "x").code).toBe("too_large")
  const hinted = new ServerError("overloaded", "x", true, 250, { limit: 4 })
  expect([hinted.retry, hinted.afterMs, hinted.details]).toEqual([true, 250, { limit: 4 }])
  expect(CAPS).toContain("errors.v2")
})

test("half a surrogate pair goes as U+FFFD, so the server can read the line", () => {
  const line = encode({ type: "session.send", id: 1, text: "a\uD83D b \uDE00 c 😀" })
  expect(JSON.parse(line).text).toBe("a\uFFFD b \uFFFD c 😀")
  expect(line).not.toContain("\\ud")
})

test("a stale view.event's reply says so", async () => {
  const w = await world({ answer: (m, reply) => reply({ type: "ok", result: m.type === "view.event" && m.rev === 1 ? { stale: true } : {} }) })
  try {
    const stale = await w.client.request({ type: "view.event", view: "v", node: [0], event: "change", value: "ab", rev: 1 })
    expect(stale.stale).toBe(true)
    const fresh = await w.client.request({ type: "view.event", view: "v", node: [0], event: "change", value: "abc", rev: 2 })
    expect(fresh.stale).toBeUndefined()
  } finally {
    await w.close()
  }
})

describe("saying hello", () => {
  test("the page says what it understands and the views it draws", async () => {
    const w = await world()
    try {
      const hello = w.server.hellos[0]!
      expect(hello.protocol).toBe(PROTOCOL)
      expect(hello.min_protocol).toBe(MIN_PROTOCOL)
      expect(hello.declaration).toMatchObject({ kind: "desktop", caps: CAPS, view: VIEW })
      expect(CAPS).toEqual(["images", "errors.v2", "output.delta", "commands.claude", "view", "approvals.seen", "window.state"])
      expect(VIEW.surfaces).toEqual(["segment", "float", "screen", "decoration"])
      expect(VIEW.anim).toBe(true)
      expect(VIEW.components).toContain("Text")
      expect(declared()).toEqual({ caps: CAPS, view: VIEW })
    } finally {
      await w.close()
    }
  })

  test("a server of another version says how to go on", async () => {
    const error = await refused(() => ({ type: "error", code: "protocol_mismatch", message: "need protocol 2" }))
    expect(error.kind).toBe("protocol_mismatch")
    expect(error.message).toContain("h7 stop")
    expect(error.message).toContain("need protocol 2")
  })

  // The pipe's name can be guessed, and on Windows another user can create
  // it before our server does: a window must not send them its prompts.
  test("a server that cannot prove it knows the home's key is refused", async () => {
    expect((await refused(() => ({ proof: "0".repeat(64) }))).kind).toBe("not_ours")
    expect((await refused(() => ({ proof: undefined }))).kind).toBe("not_ours")
    // As h7-protocol's transport::proof computes it.
    expect(serverProof("k", "n")).toBe("eeb742228baf2de9ddb5f27076ff202201ac1deb482573362256b0fd7bba1ed3")
  })

  test("each connection proves it afresh", async () => {
    const w = await world()
    try {
      const again = await Client.connect(socketTransport(w.server.home))
      again.close()
      expect(w.server.hellos).toHaveLength(2)
      expect(w.server.hellos[0]!.nonce).not.toBe(w.server.hellos[1]!.nonce)
    } finally {
      await w.close()
    }
  })

  test("a hello_ok outside the protocols asked for is refused", async () => {
    for (const protocol of [4, 9]) expect((await refused(() => ({ protocol }))).message).toContain(`protocol ${protocol}, outside`)
  })

  test("nothing listening says so", async () => {
    const error = await Client.connect(socketTransport(freshHome())).catch((e) => e)
    expect((error as OpenError).kind).toBe("nothing_listens")
  })

  test("a server that accepts but never answers hello is given up on", async () => {
    const server = await new TestServer(freshHome(), { hello: () => ({ type: "none" }) }).listen()
    // Another reply than hello_ok fails at once; no reply at all, after the deadline.
    const odd = await Client.connect(socketTransport(server.home)).catch((e) => e)
    expect((odd as OpenError).message).toContain("answered hello with none")
    await server.close()
    const home = freshHome()
    const mute = createServer((socket) => void socket.on("error", () => {}).resume())
    await new Promise<void>((r) => mute.listen(serverAddress(home), () => r()))
    try {
      const error = await Client.connect(socketTransport(home, 100)).catch((e) => e)
      expect((error as OpenError).message).toContain("did not answer hello")
    } finally {
      mute.close()
    }
  })
})

describe("a full server queue", () => {
  test("an overloaded request goes again after after_ms, and later ones wait behind it", async () => {
    const seen: string[] = []
    const ran: string[] = []
    let refusals = 0
    const w = await world({
      answer: (message, reply) => {
        const text = "text" in message ? message.text! : ""
        seen.push(text)
        // The first two lines find the queue full.
        if (refusals < 2) {
          refusals++
          return reply({ type: "error", code: "overloaded", message: "too many requests in flight", retry: true, after_ms: 20 })
        }
        ran.push(text)
        reply({ type: "ok", result: {} })
      },
    })
    try {
      const send = (text: string) => w.client.request({ type: "session.send", session_id: "s", text })
      const first = [send("a"), send("b")]
      await waitFor(() => refusals === 2, "both to be refused")
      const third = send("c")
      await Promise.all([...first, third])
      expect(ran).toEqual(["a", "b", "c"])
      // "c" was held until "a" and "b" had their replies.
      expect(seen).toEqual(["a", "b", "a", "b", "c"])
    } finally {
      await w.close()
    }
  })

  test("a request refused too often fails with overloaded", async () => {
    const w = await world({ answer: (_, reply) => reply({ type: "error", code: "overloaded", message: "full", retry: true, after_ms: 1 }) })
    try {
      const error = await w.client.request({ type: "session.interrupt", session_id: "s" }).catch((e) => e)
      expect(error).toBeInstanceOf(ServerError)
      expect((error as ServerError).code).toBe("overloaded")
      expect(w.server.received).toHaveLength(MAX_REFUSALS + 1)
    } finally {
      await w.close()
    }
  })

  test("no more than the queue holds is written ahead of the replies", async () => {
    const waiting: (() => void)[] = []
    const seen: string[] = []
    let open = false
    const w = await world({
      answer: (message, reply) => {
        seen.push("text" in message ? message.text! : "")
        const answer = () => reply({ type: "ok", result: {} })
        if (open) answer()
        else waiting.push(answer)
      },
    })
    try {
      const texts = Array.from({ length: IN_FLIGHT + 6 }, (_, i) => String(i))
      const replies = texts.map((text) => w.client.request({ type: "session.send", session_id: "s", text }))
      await waitFor(() => seen.length === IN_FLIGHT, "the queue to fill")
      await Bun.sleep(50)
      expect(seen.length).toBe(IN_FLIGHT)
      open = true
      waiting.splice(0).forEach((answer) => answer())
      await Promise.all(replies)
      expect(seen).toEqual(texts)
    } finally {
      await w.close()
    }
  })
})

/** Tauri's side of the page, faked below `invoke` and `Channel`, which are the real ones. */
describe("the app's transport", () => {
  const hello = { protocol: 8, server_version: "x", epoch: 1, conn: 3, caps: ["view"] }
  type Call = { command: string; args: Record<string, unknown> }
  let calls: Call[] = []
  let answers: Record<string, (args: Record<string, unknown>) => unknown> = {}
  let say: (piece: unknown) => void = () => {}
  let before: PropertyDescriptor | undefined

  beforeEach(() => {
    calls = []
    answers = { link_open: () => ({ link: 7, hello }) }
    const callbacks = new Map<number, (raw: unknown) => void>()
    const internals = {
      transformCallback: (callback: (raw: unknown) => void) => {
        callbacks.set(callbacks.size + 1, callback)
        return callbacks.size
      },
      unregisterCallback: (id: number) => void callbacks.delete(id),
      invoke: async (command: string, args: Record<string, unknown>) => {
        calls.push({ command, args })
        if (command === "link_open") {
          let index = 0
          const { id } = args.onMessage as { id: number }
          say = (message) => callbacks.get(id)!({ index: index++, message })
        }
        return answers[command]?.(args)
      },
    }
    before = Object.getOwnPropertyDescriptor(globalThis, "window")
    Object.defineProperty(globalThis, "window", { value: { __TAURI_INTERNALS__: internals }, configurable: true, writable: true })
  })

  afterEach(() => {
    if (before) Object.defineProperty(globalThis, "window", before)
    else delete (globalThis as { window?: unknown }).window
  })

  const message = (n: number) => ({ type: "message", message: live(n, String(n)) })
  const called = (command: string) => calls.filter((c) => c.command === command).map((c) => c.args)

  /** An open transport and what its handlers heard. */
  async function open() {
    const heard: unknown[] = []
    const handlers: TransportHandlers = {
      message: (m) => heard.push(m.type === "event" ? m.seq : m.type),
      closed: (error) => heard.push(error ? `closed: ${error.message}` : "closed"),
    }
    return { heard, transport: await tauriTransport(true)(declared(), handlers) }
  }

  test("opens with what the page declares, and starts a server only when told to", async () => {
    const { transport } = await open()
    expect(transport.hello).toEqual(hello)
    await tauriTransport(false)(declared(), { message: () => {}, closed: () => {} })
    expect(called("link_open").map((a) => [a.start, a.declared])).toEqual([[true, declared()], [false, declared()]])
  })

  test("messages that come early are held until the caller has gone on, then all come in order", async () => {
    answers.link_open = () => {
      say(message(1))
      say(message(2))
      return { link: 7, hello }
    }
    const { heard } = await open()
    say(message(3))
    expect(heard).toEqual([])
    await waitFor(() => heard.length === 3, "the messages")
    say(message(4))
    expect(heard).toEqual([1, 2, 3, 4])
  })

  test("the core is told the page caught up only after the messages before that", async () => {
    let heard: unknown[] = []
    const heardWhenTold: number[] = []
    answers.link_caught_up = () => void heardWhenTold.push(heard.length)
    answers.link_open = () => {
      say(message(1))
      say({ type: "caught_up" })
      return { link: 7, hello }
    }
    const opened = await open()
    heard = opened.heard
    expect(called("link_caught_up")).toEqual([])
    await waitFor(() => heardWhenTold.length === 1, "the answer")
    say(message(2))
    say({ type: "caught_up" })
    expect(called("link_caught_up")).toEqual([{ link: 7 }, { link: 7 }])
    expect(heardWhenTold).toEqual([1, 2])
    opened.transport.close()
    say({ type: "caught_up" })
    expect(called("link_caught_up")).toHaveLength(2)
  })

  test("a page that cannot say it caught up closes the link, which would stay silent", async () => {
    answers.link_caught_up = () => Promise.reject("not allowed")
    const { heard } = await open()
    say({ type: "caught_up" })
    await waitFor(() => heard.length > 0, "the close")
    expect(heard).toEqual(["closed: not allowed"])
    expect(called("link_close")).toEqual([{ link: 7 }])
  })

  test("a client over it hears what came with hello", async () => {
    answers.link_open = () => {
      say({ type: "message", message: { type: "sessions_changed", sessions: [session], full: true } })
      return { link: 7, hello }
    }
    const client = await Client.connect(tauriTransport(true))
    const seen: string[] = []
    client.onSessions((m) => seen.push(m.sessions[0]!.session_id))
    await waitFor(() => seen.length === 1, "the list")
    const reply = client.request({ type: "sessions.list" })
    expect(JSON.parse(called("link_send")[0]!.line as string)).toEqual({ type: "sessions.list", id: 2 })
    say({ type: "message", message: { type: "error", id: 2, code: "forbidden", message: "not allowed" } })
    expect(((await reply.catch((e) => e)) as ServerError).code).toBe("forbidden")
    client.close()
    expect(called("link_close")).toEqual([{ link: 7 }])
  })

  test("lines go out in the order of the calls, to its link, each once the one before has arrived", async () => {
    let arrived = () => {}
    answers.link_send = () => new Promise<void>((resolve) => (arrived = resolve))
    const { transport } = await open()
    const lines = ["a\n", "b\n", "c\n"]
    for (const line of lines) transport.send(line)
    for (const n of [1, 2, 3]) {
      await Bun.sleep(1)
      expect(called("link_send")).toEqual(lines.slice(0, n).map((line) => ({ link: 7, line })))
      arrived()
    }
    await Bun.sleep(1)
    // Nothing is left waiting: the next goes at once. What waits when the link closes does not go.
    transport.send("d\n")
    transport.send("e\n")
    expect(called("link_send")).toHaveLength(4)
    transport.close()
    arrived()
    await Bun.sleep(1)
    expect(called("link_send")).toHaveLength(4)
  })

  test("closed comes once, last, with its error if it failed", async () => {
    const { heard, transport } = await open()
    say(message(1))
    say({ type: "closed", error: "broken pipe" })
    say(message(2))
    say({ type: "closed" })
    await waitFor(() => heard.length > 0, "the messages")
    expect(heard).toEqual([1, "closed: broken pipe"])
    // Nothing goes to a link that has ended.
    transport.send("a\n")
    transport.close()
    expect(calls.map((c) => c.command)).toEqual(["link_open"])
    for (const end of [{ type: "closed" }, { type: "closed", error: null }]) {
      const other = await open()
      say(end)
      await waitFor(() => other.heard.length > 0, "the end")
      expect(other.heard).toEqual(["closed"])
    }
  })

  test("close stops the handlers, those of held messages too", async () => {
    const { heard, transport } = await open()
    say(message(1))
    transport.close()
    transport.close()
    say(message(2))
    say({ type: "closed" })
    await Bun.sleep(20)
    expect(heard).toEqual([])
    expect(called("link_close")).toEqual([{ link: 7 }])
  })

  test("a line that cannot be sent closes the link with that error", async () => {
    answers.link_send = () => Promise.reject({ kind: "failed", message: "no link 7" })
    const { heard, transport } = await open()
    transport.send("a\n")
    transport.send("b\n")
    await waitFor(() => heard.length > 0, "the close")
    await Bun.sleep(10)
    expect(heard).toEqual(["closed: no link 7"])
    expect(called("link_close")[0]).toEqual({ link: 7 })
  })

  test("a link that does not open keeps its kind; anything else is failed", async () => {
    for (const kind of ["nothing_listens", "protocol_mismatch", "not_ours", "denied", "failed"]) {
      answers.link_open = () => Promise.reject({ kind, message: `it is ${kind}` })
      const error = await open().catch((e) => e)
      expect(error).toBeInstanceOf(OpenError)
      expect([error.kind, error.message]).toEqual([kind, `it is ${kind}`])
    }
    answers.link_open = () => Promise.reject("command link_open not allowed")
    const error = await open().catch((e) => e)
    expect([error.kind, error.message]).toEqual(["failed", "command link_open not allowed"])
  })
})
