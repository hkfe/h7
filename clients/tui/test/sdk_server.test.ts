import { afterEach, expect, test } from "bun:test"
import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import { H7Error } from "@h7/client"
import { ArgKind, CommandSchema } from "@h7/client/pb/h7/svc/catalog_pb"
import { RunReplySchema } from "@h7/client/pb/h7/svc/commands_pb"
import { CompleteReplySchema, CompleteRequestSchema } from "@h7/client/pb/h7/svc/plugin_pb"
import { IntentKind, IntentSchema, Outcome, Tone, ViewKind, ViewSchema } from "@h7/client/pb/h7/svc/intents_pb"
import { type ErrorClass, ProblemSchema } from "@h7/client/pb/h7/svc/problems_pb"
import { QueuedMessageSchema } from "@h7/client/pb/h7/svc/tree_pb"
import { FakeGateway } from "@h7/client/testing"

import type { ChipsMessage, EventMessage, SessionsChangedMessage, UiMessage } from "../src/connection/port"
import { ServerError } from "../src/connection/port"
import { KIND_OF_CLASS, toServerError } from "../src/connection/sdk/errors"
import { threadOf } from "../src/connection/sdk/server"
import type { SdkServerOptions } from "../src/connection/sdk/server"
import { SdkServer, TREE_PATTERNS } from "../src/connection/sdk/server"
import type { Ports } from "../src/connection/sdk/types"
import { waitFor } from "./helpers"
import { decoders, fakeClient, fakePorts, handled, NODE, T1 } from "./sdk_fakes"

const closers: (() => Promise<void> | void)[] = []
afterEach(async () => {
  for (const c of closers.splice(0)) await c()
})

async function setup(opts: { gateway?: (gw: FakeGateway) => void; ports?: (p: Ports) => void; options?: SdkServerOptions } = {}) {
  const gw = await FakeGateway.create(NODE)
  opts.gateway?.(gw)
  const client = await fakeClient(gw)
  const calls: string[] = []
  const ports = fakePorts(calls)
  opts.ports?.(ports)
  const server = new SdkServer(client, ports, decoders, opts.options)
  closers.push(() => server.close())
  const events: EventMessage[] = []
  const ui: UiMessage[] = []
  const sessions: SessionsChangedMessage[] = []
  server.onEvent((m) => events.push(m))
  server.onUi((m) => ui.push(m))
  server.onSessions?.((m) => sessions.push(m))
  return { gw, client, server, ports, calls, events, ui, sessions }
}

test("the window subscribes where its nodes live", () => {
  expect([...TREE_PATTERNS]).toEqual(["thread/**", "client/**", "plugin/**", "notice/**", "limits/**", "svc/*/prompt/*", "server/**", "svc/notices/**"])
})

test("threadOf finds the thread an address is under", () => {
  expect(threadOf(`${T1}/agent/7/agent/3`)).toBe(T1)
  expect(threadOf(T1)).toBe(T1)
  expect(threadOf("h7://you/laptop/client/tui-1")).toBeUndefined()
})

test("session.open answers the session and the transcript so far; later entries are events", async () => {
  const { gw, server, events, calls } = await setup()
  gw.set(T1, "Thread", "title", "hello", T1)
  gw.set(T1, "Thread", "status", "running", T1)
  // Busy is the server's (Thread.busy), not read from the status.
  gw.set(T1, "Thread", "busy", true, T1)
  gw.append(T1, "thread.text", new TextEncoder().encode("first"))
  let early: string | undefined
  const opened = await server.request({ type: "session.open", cwd: "/work" }, (r) => (early = r.session.session_id))
  expect(calls).toEqual(["open /work"])
  expect(early).toBe(T1)
  expect(opened.session.title).toBe("hello")
  expect(opened.session.busy).toBe(true)
  expect(opened.transcript).toEqual([{ kind: "text", text: "first" }])
  expect(opened.seq).toBe(1)
  gw.append(T1, "thread.text", new TextEncoder().encode("second"))
  await waitFor(() => events.length === 1, "the live event")
  expect(events[0]).toEqual({ type: "event", session_id: T1, seq: 2, event: { kind: "text", text: "second" } })
  expect(await server.request({ type: "session.send", session_id: T1, text: "hi" })).toEqual({})
  expect(calls).toContain("send hi")
})

test("session.send says what the server said: queued behind a turn, or gone at once", async () => {
  const { server } = await setup({
    ports: (p) => {
      p.send = async (req) => (req.text === "later" ? { seq: 5n, queued: "q1" } : { seq: 4n })
    },
  })
  expect(await server.request({ type: "session.send", session_id: T1, text: "now", send_id: "s1" })).toEqual({ send_id: "s1", state: "accepted" })
  expect(await server.request({ type: "session.send", session_id: T1, text: "later", send_id: "s2" })).toEqual({ send_id: "s2", state: "queued" })
  // No send_id: nothing to say it by.
  expect(await server.request({ type: "session.send", session_id: T1, text: "now" })).toEqual({})
})

test("session.detach drops the thread here and calls nothing; approvals.seen is not claimed", async () => {
  const { server, ports, calls } = await setup()
  ports.detach = async () => {
    throw new Error("detach called")
  }
  expect(server.caps).not.toContain("approvals.seen")
  await server.request({ type: "session.open", cwd: "/work" })
  expect(await server.request({ type: "session.detach", session_id: T1 })).toEqual({})
  expect(calls).toEqual(["open /work"])
})

test("sessions come from Thread nodes, with a rev per change", async () => {
  const { gw, server, sessions } = await setup()
  gw.set(T1, "Thread", "title", "one", T1)
  await waitFor(() => sessions.some((m) => m.sessions.some((x) => x.title === "one")), "a sessions message")
  const { sessions: all } = await server.request({ type: "sessions.list" })
  expect(all.map((s) => [s.session_id, s.title])).toEqual([[T1, "one"]])
  gw.set(T1, "Thread", "title", "two", T1)
  await waitFor(() => sessions.at(-1)?.sessions[0]?.title === "two", "the rename")
  expect(sessions.at(-1)!.sessions[0]!.rev).toBeGreaterThan(all[0]!.rev)
  gw.remove(T1, "Thread")
  await waitFor(() => (sessions.at(-1)?.removed ?? []).includes(T1), "the removal")
})

test("a parked thread, or an old server's dormant one, is dormant: it waits for nobody", async () => {
  const { gw, server, sessions } = await setup()
  gw.set(T1, "Thread", "needs_you", true, T1)
  gw.set(T1, "Thread", "heat", 3, T1)
  await waitFor(() => sessions.some((m) => m.sessions.some((x) => x.dormant === true)), "the parked thread")
  gw.set(T1, "Thread", "heat", 1, T1)
  await waitFor(() => sessions.at(-1)?.sessions[0]?.dormant === undefined, "the hot thread")
  gw.set(T1, "Thread", "status", "dormant", T1)
  await waitFor(() => sessions.at(-1)?.sessions[0]?.dormant === true, "the old dormant status")
  const { sessions: all } = await server.request({ type: "sessions.list" })
  expect(all[0]).toMatchObject({ waiting: true, dormant: true })
})

test("a prompt is a pick; ui.reply answers it with the chosen choice; then it is answered", async () => {
  const { gw, server, ui, sessions } = await setup()
  // Live first, so each property below comes in its own batch.
  gw.set(T1, "Thread", "title", "one", T1)
  await waitFor(() => sessions.length > 0, "the thread")
  const p = `${T1}/prompt/1`
  gw.set(p, "Prompt", "question", "Deploy?", T1)
  gw.set(p, "Prompt", "choices", ["yes", "no"], T1)
  gw.set(p, "Prompt", "status", "open", T1)
  await waitFor(() => ui.some((m) => m.piece.kind === "pick" && m.piece.options.length === 2), "the pick")
  // One pick, sent once it has its choices (the App takes a second as a replay).
  const picks = ui.filter((m) => m.piece.kind === "pick")
  expect(picks.length).toBe(1)
  const pick = picks[0]!
  expect(pick.ui_id).toBe(p)
  expect(pick.session_id).toBe(T1)
  await server.request({ type: "ui.reply", ui_id: p, value: 1 })
  expect(gw.answers).toEqual([{ prompt: p, answer: "no", from: "h7://you/laptop/client/tui-1" }])
  gw.set(p, "Prompt", "status", "answered", T1)
  await waitFor(() => ui.some((m) => m.piece.kind === "answered"), "the answered piece")
})

test("notices", async () => {
  const { gw, ui } = await setup()
  gw.set(`${T1}/notice/n1`, "Notice", "level", "warn", T1)
  gw.set(`${T1}/notice/n1`, "Notice", "message", "disk almost full", T1)
  await waitFor(() => ui.some((m) => m.piece.kind === "notice"), "the notice")
  const notice = ui.find((m) => m.piece.kind === "notice")!.piece
  expect(notice).toMatchObject({ kind: "notice", level: "warn" })
})

test("nodes outside thread/** reach the window: other clients and node notices", async () => {
  const { gw, server, ui, sessions } = await setup()
  gw.set(T1, "Thread", "title", "one", T1)
  await waitFor(() => sessions.some((m) => m.sessions.some((x) => x.title === "one")), "the thread")
  gw.set("h7://you/laptop/client/desk-2", "Presence", "focus", T1)
  gw.set("h7://you/laptop/notice/n9", "Notice", "code", "h7/plugin_error")
  gw.set("h7://you/laptop/notice/n9", "Notice", "message", "manager stopped")
  await waitFor(() => ui.some((m) => m.piece.kind === "notice" && m.ui_id === "h7://you/laptop/notice/n9"), "the node notice")
  const notice = ui.find((m) => m.ui_id === "h7://you/laptop/notice/n9")!
  expect(notice.session_id).toBeUndefined()
  // desk-2's Presence (client/desk-2) counts; this window has not opened T1.
  const all = await server.request({ type: "sessions.list" })
  expect(all.sessions[0]!.attached_clients).toBe(1)
})

test("a limits keeper's notice reaches the window in the server's words, with no thread", async () => {
  const { gw, ui } = await setup()
  const at = "h7://you/laptop/limits/main/notice/r1"
  gw.set(at, "Notice", "code", "h7/rule_invalid")
  gw.set(at, "Notice", "message", "an approval rule does not parse")
  await waitFor(() => ui.some((m) => m.ui_id === at), "the limits notice")
  const told = ui.find((m) => m.ui_id === at)!
  expect(told.session_id).toBeUndefined()
  // Drawn through present(): the server's words and code, then the code's next step.
  expect(told.piece).toMatchObject({ kind: "notice", level: "error" })
  expect((told.piece as { text: string }).text).toStartWith("an approval rule does not parse [h7/rule_invalid]\n")
})

test("a Notice node the server removes is answered, under its thread", async () => {
  const { gw, ui } = await setup()
  const at = `${T1}/notice/n1`
  gw.set(at, "Notice", "message", "disk almost full", T1)
  await waitFor(() => ui.some((m) => m.ui_id === at), "the notice")
  gw.remove(at, "Notice", T1)
  await waitFor(() => ui.some((m) => m.ui_id === at && m.piece.kind === "answered"), "the notice resolved")
  expect(ui.filter((m) => m.ui_id === at).map((m) => [m.piece.kind, m.session_id])).toEqual([
    ["notice", T1],
    ["answered", T1],
  ])
})

test("a problem's action opens its view through the window's IntentSurface", async () => {
  const { server, ui } = await setup()
  await server.request({ type: "intent.open", view: create(ViewSchema, { kind: ViewKind.SETTINGS }) })
  expect(ui.map((m) => m.piece)).toContainEqual({ kind: "view", op: "open", key: "settings", view: { kind: "settings" } })
})

test("a coded Notice node is drawn through present(): its class from the code gives its key hint", async () => {
  const { gw, ui } = await setup()
  const at = "h7://you/laptop/limits/main/notice/r2"
  gw.set(at, "Notice", "code", "h7/config_invalid")
  gw.set(at, "Notice", "message", "config.toml does not parse")
  await waitFor(() => ui.some((m) => m.ui_id === at), "the notice")
  const piece = ui.find((m) => m.ui_id === at)!.piece as Extract<UiMessage["piece"], { kind: "notice" }>
  expect(piece.problem?.hints.map((h) => [h.key, h.label])).toEqual([["s", "settings"]])
})

test("rate-limited calls count in the status line's N waiting (spec 10.1), never as a line in the chat", async () => {
  const { client, server, ui } = await setup()
  const sent: number[] = []
  server.onLimits((n) => sent.push(n))
  client.transport.waiting.fire(3)
  await waitFor(() => sent.at(-1) === 3, "3 waiting")
  client.transport.waiting.fire(2)
  client.transport.waiting.fire(0)
  await waitFor(() => sent.at(-1) === 0, "none waiting")
  expect(sent).toEqual([3, 2, 0])
  expect(ui.some((m) => m.piece.kind === "notice" && m.piece.text.includes("waiting"))).toBe(false)
})

test("what waits on the server's limits is the sum over its Limits nodes, sent when it changes", async () => {
  const { gw, server } = await setup()
  const sent: number[] = []
  server.onLimits((n) => sent.push(n))
  const waits = () => sent
  const main = "h7://you/laptop/limits/main"
  gw.set(main, "Limits", "rate_waiting", 2n)
  gw.set(main, "Limits", "spawns_waiting", 1n)
  gw.set(main, "Limits", "helpers_waiting", 1n)
  await waitFor(() => waits().at(-1) === 4, "4 waiting")
  // A count that stays the same sends nothing.
  gw.set(main, "Limits", "hot", 3n)
  gw.set(main, "Limits", "rate_waiting", 0n)
  gw.set(main, "Limits", "spawns_waiting", 0n)
  gw.set(main, "Limits", "helpers_waiting", 0n)
  await waitFor(() => waits().at(-1) === 0, "none waiting")
  expect(waits().filter((n, i, all) => i > 0 && n === all[i - 1])).toEqual([])
})

test("window.state is presence: the focused window's thread, typing, and the last known focus", async () => {
  const { gw, server } = await setup()
  expect(server.caps).toContain("window.state")
  expect(server.conn).toBe(0)
  await server.request({ type: "session.open", cwd: "/work" })
  await server.request({ type: "window.state", window: 0, focused: true, idle_ms: 100 })
  await waitFor(() => gw.presences.length === 1, "the presence")
  expect(gw.presences[0]).toMatchObject({ focus: T1, typing: true })
  // A report with only idle_ms keeps the focus it knew.
  await server.request({ type: "window.state", window: 0, idle_ms: 5000 })
  await waitFor(() => gw.presences.length === 2, "the idle presence")
  expect(gw.presences[1]).toMatchObject({ focus: T1, typing: false })
  await server.request({ type: "window.state", window: 0, focused: false })
  await waitFor(() => gw.presences.length === 3, "the unfocused presence")
  expect(gw.presences[2]!.focus).toBeUndefined()
  expect(gw.presences[2]!.typing).toBe(false)
})

test("requests with no 0.6.0 server side are unavailable; informing ones resolve", async () => {
  const { server } = await setup()
  const e = await server.request({ type: "ui.load", cwd: "/" }).catch((x) => x)
  expect(e).toBeInstanceOf(ServerError)
  expect((e as ServerError).code).toBe("unavailable")
  expect(await server.request({ type: "view.size", window: 0, columns: 80, rows: 24 })).toEqual({})
})

test("a drop is lost then back; server.stop marks the loss as a stop", async () => {
  const { gw, server, calls } = await setup()
  const seen: string[] = []
  server.onLost((stopped) => seen.push(`lost ${stopped}`))
  server.onBack(() => seen.push("back"))
  await gw.drop()
  await waitFor(() => seen.includes("back"), "the reconnect")
  expect(seen).toEqual(["lost false", "back"])
  await server.request({ type: "server.stop" })
  expect(calls).toContain("stop")
  await gw.drop()
  await waitFor(() => seen.includes("lost true"), "the stop")
})

test("H7Errors become the TUI's ServerErrors: the kind comes from the class", () => {
  expect(toServerError(new H7Error("h7/busy", "slow", { retryAfterMs: 40 }))).toMatchObject({ code: "busy", retry: true, afterMs: 40 })
  // network, state, grant, input, setup, limit, plugin.
  expect(toServerError(H7Error.sdk("h7/sdk_closed")).code).toBe("unavailable")
  expect(toServerError(new H7Error("h7/threads_not_found", "gone")).code).toBe("not_found")
  expect(toServerError(new H7Error("h7/denied", "no")).code).toBe("forbidden")
  expect(toServerError(new H7Error("h7/bad_request", "no")).code).toBe("bad_request")
  expect(toServerError(new H7Error("h7/gateway_no_handler", "no")).code).toBe("unavailable")
  expect(toServerError(new H7Error("h7/files_too_large", "no")).code).toBe("too_large")
  expect(toServerError(new H7Error("h7/manifest_invalid", "no")).code).toBe("internal")
  // A code this client does not know is class h7; a plain error has none.
  expect(toServerError(new H7Error("h7/strange", "?")).code).toBe("internal")
  expect(toServerError(new Error("plain")).code).toBe("internal")
  // Transient gateway states: busy, and the request may be sent again.
  expect(toServerError(new H7Error("h7/gateway_not_attached", "no"))).toMatchObject({ code: "busy", retry: true })
  // A class the server sent that this client does not know.
  const newer = new H7Error("h7/strange", "?", { problem: create(ProblemSchema, { code: "h7/strange", class: 99 as ErrorClass }) })
  expect(toServerError(newer).code).toBe("internal")
  // The next step stays in the message; the code, next and problem in the details.
  const e = toServerError(new H7Error("h7/threads_not_found", "gone", { next: "run h7 threads" }))
  expect(e.message).toBe("gone (run h7 threads)")
  expect(e.details).toMatchObject({ code: "h7/threads_not_found", next: "run h7 threads", problem: { code: "h7/threads_not_found", class: "state" } })
})

test("each class has a ServerError kind", () => {
  for (const cls of ["input", "grant", "config", "setup", "network", "backend", "plugin", "state", "limit", "transient", "h7", "info", "unknown"] as const) {
    expect(KIND_OF_CLASS[cls]).toBeDefined()
  }
})

const T2 = "h7://you/laptop/thread/2"
const text = (t: string) => new TextEncoder().encode(t)
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms))
/** A session.open's outcome: "ok" or the ServerError code. */
const outcome = (p: Promise<unknown>) =>
  p.then(
    () => "ok",
    (e: unknown) => (e instanceof ServerError ? e.code : String(e)),
  )
/** ports.open answers only when let go. */
function slowOpen() {
  let go = () => {}
  const gate = new Promise<void>((r) => (go = r))
  return {
    go: () => go(),
    ports: (p: Ports) => {
      const open = p.open
      p.open = async (req) => {
        await gate
        return open(req)
      }
    },
  }
}

test("two opens of one thread at once share one log: each later entry is one event", async () => {
  const { gw, server, events } = await setup()
  const [a, b] = await Promise.all([server.request({ type: "session.open", cwd: "/w" }), server.request({ type: "session.open", cwd: "/w" })])
  expect(a.session.session_id).toBe(T1)
  expect(b.session.session_id).toBe(T1)
  expect(gw.opens.log).toBe(1)
  gw.append(T1, "thread.text", text("x"))
  await waitFor(() => events.length === 1, "the event")
  await sleep(50)
  expect(events.length).toBe(1)
})

test("a second open while the first waits on its log: both answer from the one log", async () => {
  const { gw, server, events } = await setup({ gateway: (g) => (g.holdLogs = true) })
  const first = outcome(server.request({ type: "session.open", cwd: "/w" }))
  await waitFor(() => gw.opens.log === 1, "the first log")
  const second = outcome(server.request({ type: "session.open", cwd: "/w" }))
  await sleep(20)
  // The held log sends what it has on the next append.
  gw.append(T1, "thread.text", text("first"))
  expect(await first).toBe("ok")
  expect(await second).toBe("ok")
  expect(gw.opens.log).toBe(1)
  gw.append(T1, "thread.text", text("later"))
  await waitFor(() => events.length === 1, "the later event")
  await sleep(50)
  expect(events.length).toBe(1)
})

test("session.close while the log is not live fails the open", async () => {
  const { gw, server } = await setup({ gateway: (g) => (g.holdLogs = true) })
  const open = outcome(server.request({ type: "session.open", cwd: "/w" }))
  await waitFor(() => gw.opens.log === 1, "the log")
  await server.request({ type: "session.close", session_id: T1 })
  expect(await open).toBe("unavailable")
})

test("session.detach while ports.open is on its way: the open fails and no log is followed", async () => {
  const slow = slowOpen()
  const { gw, server, events } = await setup({ ports: slow.ports })
  const open = outcome(server.request({ type: "session.open", cwd: "/w" }))
  await server.request({ type: "session.detach", session_id: T1 })
  slow.go()
  expect(await open).toBe("unavailable")
  expect(gw.opens.log).toBe(0)
  gw.append(T1, "thread.text", text("after the detach"))
  await sleep(50)
  expect(events.length).toBe(0)
  // A later open of the thread is a new one.
  expect(await outcome(server.request({ type: "session.open", cwd: "/w" }))).toBe("ok")
})

test("close() fails an open still waiting on its log", async () => {
  const { gw, server } = await setup({ gateway: (g) => (g.holdLogs = true) })
  const open = outcome(server.request({ type: "session.open", cwd: "/w" }))
  await waitFor(() => gw.opens.log === 1, "the log")
  server.close()
  expect(await open).toBe("unavailable")
})

test("one log per window: opening T2 stops following T1, as a 0.5 connection moved", async () => {
  const { gw, server, events } = await setup()
  gw.set(T1, "Thread", "title", "one", T1)
  gw.set(T2, "Thread", "title", "two", T2)
  await server.request({ type: "session.open", cwd: "/w" })
  const two = await server.request({ type: "session.open", cwd: "/w", session_id: T2 })
  expect(two.session.attached_clients).toBe(1)
  gw.append(T1, "thread.text", text("on T1"))
  gw.append(T2, "thread.text", text("on T2"))
  await waitFor(() => events.some((e) => e.session_id === T2), "the T2 event")
  await sleep(50)
  expect(events.filter((e) => e.session_id === T1)).toEqual([])
  const { sessions } = await server.request({ type: "sessions.list" })
  expect(Object.fromEntries(sessions.map((s) => [s.title, s.attached_clients]))).toEqual({ one: 0, two: 1 })
})

test("a refused subscription other than thread/** fails no open; it is told once", async () => {
  const { server, ui } = await setup({ gateway: (g) => g.refuseTrees.set("notice/**", "h7/gateway_not_granted") })
  const opened = await server.request({ type: "session.open", cwd: "/w" })
  expect(opened.session.session_id).toBe(T1)
  await waitFor(() => ui.some((m) => m.ui_id === "h7:tree:notice/**"), "the refusal notice")
  const told = ui.filter((m) => m.ui_id === "h7:tree:notice/**")
  expect(told.length).toBe(1)
  expect(told[0]!.piece).toMatchObject({ kind: "notice", level: "warn" })
})

test("a refused thread/** fails no open: the session falls back to what the port said", async () => {
  const { server } = await setup({ gateway: (g) => g.refuseTrees.set("thread/**", "h7/gateway_not_granted") })
  const opened = await server.request({ type: "session.open", cwd: "/w" })
  expect(opened.session).toMatchObject({ session_id: T1, title: "" })
})

test("session.open fails with deadline_exceeded when the log is not live in time", async () => {
  const { gw, server } = await setup({ gateway: (g) => (g.holdLogs = true), options: { openTimeoutMs: 50 } })
  expect(await outcome(server.request({ type: "session.open", cwd: "/w" }))).toBe("deadline_exceeded")
  // Nothing stays followed: a later open opens the log again.
  gw.holdLogs = false
  expect(await outcome(server.request({ type: "session.open", cwd: "/w" }))).toBe("ok")
  expect(gw.opens.log).toBe(2)
})

test("a server.stop that fails leaves the next loss one this window did not ask for", async () => {
  const { gw, server } = await setup({
    ports: (p) => {
      p.stop = async () => {
        throw new ServerError("internal", "no")
      }
    },
  })
  const seen: string[] = []
  server.onLost((stopped) => seen.push(`lost ${stopped}`))
  expect(await outcome(server.request({ type: "server.stop" }))).toBe("internal")
  await gw.drop()
  await waitFor(() => seen.length > 0, "the loss")
  expect(seen[0]).toBe("lost false")
})

test("a thread opened after its agents ran gets them in its transcript", async () => {
  const { gw, server } = await setup()
  gw.set(`${T1}/agent/a1`, "Agent", "name", "explore", T1)
  gw.set(`${T1}/agent/a1`, "Agent", "status", "running", T1)
  const opened = await server.request({ type: "session.open", cwd: "/work", session_id: T1 })
  const agents = opened.transcript.filter((e) => e.kind === "agent")
  expect(agents).toHaveLength(1)
  expect(agents[0]).toMatchObject({ kind: "agent", agent: { id: "a1", n: 1, name: "explore", state: "running" } })
})

test("a command's reply goes to the surface; /clear, /resume and /quit are the window's; anything else is text for the thread", async () => {
  const { server, ui, calls } = await setup({
    ports: (p) => {
      p.runCommand = async (req) => {
        calls.push(`run ${req.line}`)
        if (req.line === "/version") return handled({ intents: [create(IntentSchema, { id: "v1", kind: IntentKind.REPLY, from: "server", reply: { text: "H7 0.6.0", tone: Tone.NORMAL } })] })
        if (req.line?.startsWith("/review")) return create(RunReplySchema, { reply: { outcome: Outcome.SEND_TO_AGENT, message: "review the parser" } })
        throw new H7Error("h7/command_unknown", "no such command")
      }
    },
  })
  const run = (name: string, args = "") => server.request({ type: "command.run", session_id: T1, cwd: "/w", name, args })
  expect(await run("version")).toEqual({ handled: true })
  for (const name of ["clear", "resume", "quit"] as const) expect(await run(name)).toEqual({ handled: false, local: name })
  expect(await run("review", "parser")).toEqual({ handled: false, send: "review the parser" })
  expect(await run("nope", "x")).toEqual({ handled: false, send: "/nope x" })
  // The window's own commands never reach the server.
  expect(calls).toEqual(["run /version", "run /review parser", "run /nope x"])
  expect(ui.map((m) => m.piece)).toEqual([{ kind: "reply", text: "H7 0.6.0", tone: "normal" }])
})

test("/rename, /pin, /fork and the agent commands go to commands.run with their whole line", async () => {
  const { server, calls } = await setup()
  const run = (name: string, args = "") => server.request({ type: "command.run", session_id: T1, cwd: "/w", name, args })
  for (const [name, args] of [["rename", "new name"], ["pin", ""], ["fork", "try b"], ["model", "opus high"], ["mode", "plan"], ["backend", "codex --new"]] as const) {
    expect(await run(name, args)).toEqual({ handled: true })
  }
  expect(calls).toEqual([`run /rename new name ${T1}`, `run /pin ${T1}`, `run /fork try b ${T1}`, `run /model opus high ${T1}`, `run /mode plan ${T1}`, `run /backend codex --new ${T1}`])
})

test("the window lists its own commands for the menu only while the catalog does not", async () => {
  const { gw, server } = await setup()
  expect(server.localCommands().map((c) => [c.name, c.source])).toEqual([["clear", "client"], ["quit", "client"], ["resume", "client"]])
  const clear = toBinary(CommandSchema, create(CommandSchema, { name: "clear", description: "New chat", source: "client" }))
  gw.set(`${NODE}/catalog/main`, "Catalog", "commands", [clear])
  await waitFor(() => server.localCommands().length === 2, "clear in the catalog")
})

test("a plugin command's argument completes through plugin.complete at its plugin", async () => {
  const { gw, server } = await setup()
  const asked: string[] = []
  gw.handle("git", "complete", (args) => {
    const req = fromBinary(CompleteRequestSchema, args)
    asked.push(`${req.name} ${req.arg} ${req.partial} ${req.thread ?? ""}`)
    return toBinary(CompleteReplySchema, create(CompleteReplySchema, { choices: [{ id: "main", label: "main" }, { id: "master", label: "master" }] }))
  })
  const review = create(CommandSchema, { name: "review", description: "Review", source: "plugin:git", args: [{ name: "target", kind: ArgKind.CHOICE, complete: true }] })
  gw.set(`${NODE}/catalog/main`, "Catalog", "commands", [toBinary(CommandSchema, review)])
  await waitFor(() => server.catalog.commands().some((c) => c.name === "review"), "review in the catalog")
  expect((await server.completeArg("/review ma", T1)).map((c) => c.line)).toEqual(["/review main", "/review master"])
  expect(asked).toEqual([`review target ma ${T1}`])
})

test("recent chats show the title and pin their Thread node has now", async () => {
  const { gw, server, sessions } = await setup({
    ports: (p) => {
      p.listChats = async () => [{ id: T1, title: "first words", cwd: "/w", updated_at: 1, pinned: false }]
    },
  })
  gw.set(T1, "Thread", "title", "renamed", T1)
  gw.set(T1, "Thread", "pinned", true, T1)
  await waitFor(() => sessions.some((m) => m.sessions.some((x) => x.title === "renamed" && x.pinned)), "the renamed, pinned thread")
  const { chats } = await server.request({ type: "chats.list", cwd: "/w", scope: "all" })
  expect(chats.map((c) => [c.title, c.pinned])).toEqual([["renamed", true]])
})

test("notice.clear clears the newest notice the notices service raised, and only that kind", async () => {
  const { gw, server, ui, calls } = await setup()
  const svc = "h7://you/laptop/svc/notices/notice/n1"
  gw.set(svc, "Notice", "message", "backend crashed")
  gw.set(`${T1}/notice/n2`, "Notice", "message", "disk almost full", T1)
  await waitFor(() => ui.filter((m) => m.piece.kind === "notice").length === 2, "both notices")
  expect(await server.request({ type: "notice.clear" })).toEqual({ cleared: true })
  expect(calls).toEqual([`clear ${svc}`])
})

test("notice.clear with no notice the server can clear clears nothing", async () => {
  const { gw, server, ui, calls } = await setup()
  gw.set(`${T1}/notice/n2`, "Notice", "message", "disk almost full", T1)
  await waitFor(() => ui.some((m) => m.piece.kind === "notice"), "the notice")
  expect(await server.request({ type: "notice.clear" })).toEqual({ cleared: false })
  expect(calls).toEqual([])
})

const queuedMessage = (id: string, rev: bigint, text: string, images = 0) => toBinary(QueuedMessageSchema, create(QueuedMessageSchema, { id, rev, text, images }))

test("Thread.queued is the session's queue; a refused change says whether the message went", async () => {
  let refuse = false
  const { gw, server, sessions } = await setup({
    ports: (p) => {
      p.queue = async () => {
        if (refuse) throw new H7Error("h7/thread_queue_changed", "queued message was sent, withdrawn or changed since")
        return {}
      }
    },
  })
  gw.set(T1, "Thread", "queue_paused", true, T1)
  gw.set(T1, "Thread", "queued", [queuedMessage("q1", 2n, "first", 1), queuedMessage("q3", 1n, "second"), new Uint8Array([0xff])], T1)
  await waitFor(() => (sessions.at(-1)?.sessions[0]?.queued?.length ?? 0) === 2, "the queue")
  // Paused: each waits for a send now. Bytes that are no QueuedMessage are left out.
  expect(sessions.at(-1)!.sessions[0]!.queued).toEqual([
    { id: "q1", rev: 2, text: "first", images: 1, waits: true },
    { id: "q3", rev: 1, text: "second", waits: true },
  ])
  expect(await server.request({ type: "session.queue", session_id: T1, item: "q1", rev: 2, op: { kind: "get" } })).toEqual({ rev: 2, text: "first" })
  expect(await server.request({ type: "session.queue", session_id: T1, item: "q1", rev: 2, op: { kind: "withdraw" } })).toEqual({})
  refuse = true
  // (item, still queued?) -> the App's code
  const cases = [
    ["q1", "bad_request"],
    ["q9", "not_found"],
  ] as const
  for (const [item, code] of cases) {
    const e = await server.request({ type: "session.queue", session_id: T1, item, rev: 1, op: { kind: "edit", text: "x" } }).catch((x) => x)
    expect((e as ServerError).code).toBe(code)
  }
  const gone = await server.request({ type: "session.queue", session_id: T1, item: "q9", rev: 1, op: { kind: "get" } }).catch((x) => x)
  expect((gone as ServerError).code).toBe("not_found")
})

test("a thread's Context nodes are its chips, sent again when one goes", async () => {
  const { gw, server } = await setup()
  const chips: ChipsMessage[] = []
  server.onChips((m) => chips.push(m))
  gw.set(T1, "Thread", "title", "one", T1)
  gw.set(`${T1}/context/2`, "Context", "title", "git: PR #2", T1)
  gw.set(`${T1}/context/2`, "Context", "body", "2 failing checks", T1)
  gw.set(`${T1}/context/10`, "Context", "title", "note", T1)
  await waitFor(() => chips.at(-1)?.chips.length === 2, "two chips")
  expect(chips.at(-1)!.session_id).toBe(T1)
  expect(chips.at(-1)!.chips.map((c) => [c.id, c.title])).toEqual([
    [2, "git: PR #2"],
    [10, "note"],
  ])
  expect(chips.at(-1)!.chips[0]).toMatchObject({ body: "2 failing checks", kind: "text", plugin: "" })
  gw.remove(`${T1}/context/2`, "Context", T1)
  gw.remove(`${T1}/context/10`, "Context", T1)
  await waitFor(() => chips.at(-1)?.chips.length === 0, "the chips gone")
})
