import { afterEach, expect, it } from "vitest"

import { TOO_BIG } from "../../src/core/client"
import { Connection, describe } from "../../src/core/connection"
import { createCore } from "../../src/core/store"
import { FALLBACK } from "../../src/core/theme"
import type { ClientMessage, Event } from "../../src/protocol"
import { type Mock, type MockOptions, startMock } from "../../mock/gateway"
import { socketsFor, until } from "../helpers"

let mock: Mock | undefined
let connection: Connection | undefined
let other: Mock | undefined
afterEach(async () => {
  connection?.close()
  await mock?.close()
  await other?.close()
  mock = connection = other = undefined
})

const thread = {
  session: { session_id: "s1", chat_id: "c1", rev: 1, title: "One", pinned: false, cwd: "/p", mode: "default", busy: false, waiting: false, attached_clients: 0 },
  transcript: [{ kind: "user" as const, text: "hi" }],
}

function connect(m: Mock, token = m.token) {
  connection = new Connection({ origin: `http://127.0.0.1:${m.port}`, token, socket: socketsFor(m.port), retryMs: [20] })
  return connection
}

it("comes back after a drop and reopens the thread", async () => {
  mock = await startMock({ script: { cwd: "/p", threads: [thread], ui: [{ kind: "theme", name: "night", colors: { accent: "#00ff00" } }] } })
  const set = new Map<string, string>()
  const core = createCore(connect(mock), { root: { style: { setProperty: (k, v) => void set.set(k, v) } } })
  const opens: boolean[] = []
  core.connection.onOpen((_c, first) => opens.push(first))
  await core.start()
  await until(() => core.status() === "open")
  expect(core.info()?.cwd).toBe("/p")
  await until(() => core.themeName() === "night")
  expect(set.get("--h7-accent")).toBe("#00ff00")
  expect(core.palette().bg).toBe(FALLBACK.bg)
  await until(() => core.sessions().length === 1)
  await core.open({ session_id: "s1" })
  expect(core.thread()?.events).toEqual([{ kind: "user", text: "hi" }])

  mock.drop(4000)
  await until(() => opens.length === 2)
  expect(opens).toEqual([true, false])
  await until(() => core.status() === "open")
  // The reopen is a second session.open for s1.
  await until(() => mock!.received.filter((m) => m.type === "session.open").length === 2)
  expect(core.thread()?.session.session_id).toBe("s1")
})

it("says plainly when the gateway refused a message as too large (1009)", async () => {
  expect(describe({ code: 1009, reason: "Max payload size exceeded" })).toBe(TOO_BIG)
  mock = await startMock({ script: { cwd: "/p", threads: [structuredClone(thread)] } })
  const core = createCore(connect(mock), { root: { style: { setProperty: () => undefined } } })
  await core.start()
  await until(() => core.status() === "open")
  const failed = await core.request({ type: "session.send", session_id: "s1", text: "x".repeat(17 * 1024 * 1024) }).catch((e: Error) => e)
  expect((failed as Error).message).toBe(TOO_BIG)
  await until(() => core.detail() === TOO_BIG || core.status() === "open")
})

it("adds live events to the open thread", async () => {
  mock = await startMock({ script: { cwd: "/p", threads: [structuredClone(thread)] } })
  const core = createCore(connect(mock), { root: { style: { setProperty: () => undefined } } })
  await core.start()
  await until(() => core.status() === "open")
  await core.open({ session_id: "s1" })
  await core.request({ type: "session.send", session_id: "s1", text: "go" })
  await until(() => core.thread()!.events.some((e) => e.kind === "approval_needed"))
  const approval = core.thread()!.events.find((e) => e.kind === "approval_needed")!
  if (approval.kind !== "approval_needed") throw new Error()
  expect(approval.input).toEqual({ command: "ls -la" })
  await core.request({ type: "session.approve", session_id: "s1", request_id: approval.request_id, decision: "allow" })
  await until(() => core.thread()!.events.some((e) => e.kind === "turn_ended"))
})

it("says denied for a token the gateway refuses, and stops trying", async () => {
  mock = await startMock()
  const core = createCore(connect(mock, "stale"), { root: { style: { setProperty: () => undefined } } })
  await core.start()
  expect(core.status()).toBe("denied")
  expect(mock.received).toEqual([])
})

it("says denied only for a 401; a 403 (the Origin check) is retried, not a dead link", async () => {
  const answer = (status: number) => {
    const seen: number[] = []
    const fetch = (async () => {
      seen.push(status)
      return new Response("no", { status })
    }) as unknown as typeof globalThis.fetch
    return { fetch, seen }
  }
  const refused = answer(401)
  connection = new Connection({ origin: "http://127.0.0.1:1", token: "t", fetch: refused.fetch, retryMs: [10_000] })
  await connection.begin()
  expect(connection.status).toBe("denied")
  connection.close()

  const wrongOrigin = answer(403)
  connection = new Connection({ origin: "http://127.0.0.1:1", token: "t", fetch: wrongOrigin.fetch, retryMs: [10_000] })
  await connection.begin()
  expect(connection.status).toBe("connecting")
  expect(connection.detail).toContain("origin (403)")
})

const quiet = { root: { style: { setProperty: () => undefined } } }

/** A gate: `hold` for the mock, opened by `release`. */
function gate(match: (m: ClientMessage) => boolean) {
  let release!: () => void
  const opened = new Promise<void>((r) => (release = r))
  let seen = false
  const hold: MockOptions["hold"] = (m) => {
    if (!match(m)) return
    seen = true
    return opened
  }
  return { hold, release, seen: () => seen }
}

it("keeps a busy thread's live events while the old thread is detached", async () => {
  const busy = { session: { ...thread.session, session_id: "s2", chat_id: "c2", title: "Two", busy: true }, transcript: [{ kind: "user" as const, text: "work" }] }
  // The detach of the old thread is answered only once the new one has streamed on.
  const held = gate((m) => m.type === "session.detach")
  mock = await startMock({ script: { cwd: "/p", threads: [structuredClone(thread), busy] }, hold: held.hold })
  const core = createCore(connect(mock), quiet)
  await core.start()
  await until(() => core.status() === "open")
  await core.open({ session_id: "s1" })
  const opened = core.open({ session_id: "s2" })
  await until(held.seen)
  // The answer to session.open said seq 0: these are the events after it.
  const live: Event[] = [
    { kind: "text_delta", text: "one " },
    { kind: "text_delta", text: "two" },
  ]
  live.forEach((event, i) => mock!.push({ type: "event", session_id: "s2", seq: i + 1, event }))
  await until(() => core.thread()?.events.length === 3)
  held.release()
  await opened
  expect(core.thread()?.session.session_id).toBe("s2")
  expect(core.thread()?.events).toEqual([{ kind: "user", text: "work" }, ...live])
  expect(core.thread()?.seq).toBe(2)
  await until(() => mock!.received.some((m) => m.type === "session.detach" && m.session_id === "s1"))
})

it("makes the latest open() the open thread when two are in flight", async () => {
  const two = { session: { ...thread.session, session_id: "s2", chat_id: "c2", title: "Two" }, transcript: [] }
  // The first session.open (s1) is answered after the second (s2).
  const held = gate((m) => m.type === "session.open" && m.session_id === "s1")
  mock = await startMock({ script: { cwd: "/p", threads: [structuredClone(thread), two] }, hold: held.hold })
  const core = createCore(connect(mock), quiet)
  await core.start()
  await until(() => core.status() === "open")
  const first = core.open({ session_id: "s1" })
  await until(held.seen)
  await core.open({ session_id: "s2" })
  expect(core.thread()?.session.session_id).toBe("s2")
  held.release()
  await first
  expect(core.thread()?.session.session_id).toBe("s2")
  // What the superseded open attached is let go; the open thread is not.
  await until(() => mock!.received.some((m) => m.type === "session.detach" && m.session_id === "s1"))
  expect(mock.received.some((m) => m.type === "session.detach" && m.session_id === "s2")).toBe(false)
})

it("says denied once `h7 web` is started again with a new token", async () => {
  mock = await startMock()
  const port = mock.port
  const core = createCore(connect(mock), quiet)
  await core.start()
  await until(() => core.status() === "open")
  await mock.close()
  mock = undefined
  // The same port, a new run's token: the old page's WebSocket upgrade gets 401.
  other = await startMock({ port })
  await until(() => core.status() === "denied")
  expect(other.received).toEqual([])
})

it("stays lost and keeps trying while /api/info answers but the upgrade keeps closing with 4500", async () => {
  mock = await startMock({ closeWith: 4500 })
  const core = createCore(connect(mock), quiet)
  const seen: string[] = []
  core.connection.onStatus((s) => seen.push(s))
  await core.start()
  // The page reads /api/info again (200) before each new attempt.
  let infos = 0
  core.connection.onInfo(() => infos++)
  await until(() => infos >= 3)
  expect(core.status()).toBe("lost")
  expect(seen).toContain("lost")
  expect(seen).not.toContain("denied")
  expect(seen).not.toContain("open")
  expect(mock.received).toEqual([])
})

it("keeps asking for /api/info while the gateway is down, then connects", async () => {
  const probe = await startMock()
  const port = probe.port
  const token = probe.token
  await probe.close()
  const core = createCore(connect({ ...probe, port }, token), quiet)
  await core.start()
  expect(["connecting", "lost"]).toContain(core.status())
  mock = await startMock({ port, token, script: { cwd: "/later" } })
  await until(() => core.status() === "open")
  expect(core.info()?.cwd).toBe("/later")
})
