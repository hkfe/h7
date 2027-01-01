// The link's adapter (src/connection/sdk/server.ts): the same cases as the
// TUI's copy of it (clients/tui/test/sdk_server.test.ts), until the two
// adapters are one in @h7/client.

import { afterEach, expect, test } from "bun:test"
import { H7Error } from "@h7/client"
import { FakeGateway } from "@h7/client/testing"

import type { EventMessage, SessionsChangedMessage, UiMessage } from "../src/connection/messages"
import { ServerError } from "../src/connection/errors"
import { toServerError } from "../src/connection/sdk/errors"
import { threadOf } from "../src/connection/sdk/model"
import type { SdkServerOptions } from "../src/connection/sdk/server"
import { WAITING_UI } from "../src/connection/sdk/prompts"
import { SdkServer, TREE_PATTERNS } from "../src/connection/sdk/server"
import type { Ports } from "../src/connection/sdk/types"
import { waitFor } from "./helpers"
import { decoders, fakeClient, fakePorts, NODE, say, T1, setStatus } from "./sdk_fakes"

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
  expect(threadOf("h7://you/laptop/client/desktop")).toBeUndefined()
})

test("session.open answers the session and the transcript so far; later entries are events", async () => {
  const { gw, server, events, calls } = await setup()
  gw.set(T1, "Thread", "title", "hello", T1)
  setStatus(gw, T1, "running")
  gw.append(T1, "thread.text", new TextEncoder().encode("first"))
  let early: string | undefined
  const opened = await server.request({ type: "session.open", cwd: "/work" }, (r) => (early = r.session.session_id))
  expect(calls).toEqual(["open /work"])
  expect(early).toBe(T1)
  expect(opened.session.title).toBe("hello")
  expect(opened.session.busy).toBe(true)
  expect(opened.transcript).toEqual([{ kind: "text", text: "first" }])
  gw.append(T1, "thread.text", new TextEncoder().encode("second"))
  await waitFor(() => events.length === 1, "the live event")
  expect(events[0]).toEqual({ type: "event", session_id: T1, seq: 2, event: { kind: "text", text: "second" } })
  expect(await server.request({ type: "session.send", session_id: T1, text: "hi", send_id: "s1" })).toMatchObject({})
  expect(calls).toContain("send hi")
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
  expect(gw.answers).toEqual([{ prompt: p, answer: "no", from: "h7://you/laptop/client/desktop" }])
  gw.set(p, "Prompt", "status", "answered", T1)
  await waitFor(() => ui.some((m) => m.piece.kind === "answered"), "the answered piece")
})

test("notices and live deltas", async () => {
  const { gw, ports, ui, events } = await setup()
  gw.set(`${T1}/notice/n1`, "Notice", "level", "warn", T1)
  gw.set(`${T1}/notice/n1`, "Notice", "message", "disk almost full", T1)
  await waitFor(() => ui.some((m) => m.piece.kind === "notice"), "the notice")
  const notice = ui.find((m) => m.piece.kind === "notice")!.piece
  expect(notice).toMatchObject({ kind: "notice", level: "warn" })
  ports.delta({ thread: T1, kind: "text", text: "par" })
  expect(events.at(-1)).toEqual({ type: "event", session_id: T1, seq: 0, event: { kind: "text_delta", text: "par" } })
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

test("rate-limited calls show as N waiting (spec 10.1): shown on a rise, closed at 0", async () => {
  const { client, ui } = await setup()
  const waiting = () => ui.filter((m) => m.ui_id === WAITING_UI)
  client.transport.waiting.fire(3)
  await waitFor(() => waiting().some((m) => m.piece.kind === "notice" && m.piece.text.startsWith("3 waiting")), "3 waiting")
  // A fall is not a new line in the transcript; a rise past the shown count is.
  client.transport.waiting.fire(2)
  client.transport.waiting.fire(5)
  expect(waiting().map((m) => (m.piece.kind === "notice" ? m.piece.text.split(" ")[0] : m.piece.kind))).toEqual(["3", "5"])
  client.transport.waiting.fire(0)
  await waitFor(() => waiting().some((m) => m.piece.kind === "answered"), "the waiting notice closed")
  // Back from 0, the count shows again.
  client.transport.waiting.fire(1)
  expect(waiting().at(-1)!.piece).toMatchObject({ kind: "notice" })
})

test("window.state is presence: the focused window's thread, typing, and the last known focus", async () => {
  const { gw, server } = await setup()
  expect(server.up).toBe(true)
  await server.request({ type: "session.open", cwd: "/work" })
  await server.request({ type: "window.state", focused: true, idle_ms: 100 })
  await waitFor(() => gw.presences.length === 1, "the presence")
  expect(gw.presences[0]).toMatchObject({ focus: T1, typing: true })
  // A report with only idle_ms keeps the focus it knew.
  await server.request({ type: "window.state", idle_ms: 5000 })
  await waitFor(() => gw.presences.length === 2, "the idle presence")
  expect(gw.presences[1]).toMatchObject({ focus: T1, typing: false })
  await server.request({ type: "window.state", focused: false })
  await waitFor(() => gw.presences.length === 3, "the unfocused presence")
  expect(gw.presences[2]!.focus).toBeUndefined()
  expect(gw.presences[2]!.typing).toBe(false)
})

test("a drop is lost then back; server.stop marks the loss as a stop", async () => {
  const { gw, server, calls } = await setup()
  const seen: string[] = []
  server.onLost((stopped) => seen.push(`lost ${stopped}`))
  server.onBack(() => seen.push("back"))
  await gw.drop()
  await waitFor(() => seen.includes("back"), "the reconnect")
  expect(seen).toEqual(["lost false", "back"])
  await server.stopServer(false)
  expect(calls).toContain("stop")
  await gw.drop()
  await waitFor(() => seen.includes("lost true"), "the stop")
})

test("H7Errors become the app's ServerErrors", () => {
  expect(toServerError(new H7Error("h7/busy", "slow", { retryAfterMs: 40 }))).toMatchObject({ code: "busy", retry: true, afterMs: 40 })
  expect(toServerError(H7Error.sdk("h7/sdk_closed")).code).toBe("unavailable")
  expect(toServerError(new H7Error("h7/thread_not_found", "gone")).code).toBe("not_found")
  expect(toServerError(new H7Error("h7/gateway_not_granted", "no")).code).toBe("forbidden")
  expect(toServerError(new H7Error("h7/strange", "?")).code).toBe("internal")
  expect(toServerError(new Error("plain")).code).toBe("internal")
  // Plan 5's built-in codes.
  expect(toServerError(new H7Error("h7/denied", "no")).code).toBe("forbidden")
  expect(toServerError(new H7Error("h7/bad_request", "no")).code).toBe("bad_request")
  expect(toServerError(new H7Error("h7/unknown_method", "no")).code).toBe("unavailable")
  expect(toServerError(new H7Error("h7/conflict", "no")).code).toBe("bad_request")
  // Transient gateway states.
  expect(toServerError(new H7Error("h7/gateway_not_attached", "no")).code).toBe("unavailable")
  expect(toServerError(new H7Error("h7/gateway_session_failed", "no")).code).toBe("unavailable")
  expect(toServerError(new H7Error("h7/gateway_too_many_subs", "no")).code).toBe("unavailable")
  // The next step stays in the message and the details.
  const e = toServerError(new H7Error("h7/thread_not_found", "gone", { next: "run h7 threads" }))
  expect(e.message).toBe("gone (run h7 threads)")
  expect(e.details).toEqual({ code: "h7/thread_not_found", next: "run h7 threads" })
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

test("one log per window: opening T2 stops following T1", async () => {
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
  expect(await outcome(server.stopServer(false))).toBe("internal")
  await gw.drop()
  await waitFor(() => seen.length > 0, "the loss")
  expect(seen[0]).toBe("lost false")
})

test("a live thread's record has its folder from its first entry, its address as its chat, and is busy while it waits", async () => {
  const { gw, server, sessions } = await setup({ ports: (p) => (p.folder = async (t) => (t === T1 ? "/work/one" : undefined)) })
  gw.set(T1, "Thread", "title", "one", T1)
  setStatus(gw, T1, "waiting")
  await waitFor(() => sessions.some((m) => m.sessions.some((x) => x.cwd === "/work/one")), "the folder")
  const { sessions: all } = await server.request({ type: "sessions.list" })
  expect(all[0]).toMatchObject({ session_id: T1, cwd: "/work/one", chat_id: T1, busy: true, waiting: true })
})

test("a thread whose turn is over works on while a subagent does: its record has no open turn, and says so", async () => {
  const { gw, server } = await setup()
  gw.set(T1, "Thread", "title", "one", T1)
  setStatus(gw, T1, "idle")
  gw.set(T1, "Thread", "busy", true, T1)
  const record = async () => (await server.request({ type: "sessions.list" })).sessions[0]!
  await waitFor(() => server.threadRow(T1)?.busy === true, "the work")
  expect(await record()).toMatchObject({ busy: false, works: true })
  gw.set(T1, "Thread", "busy", false, T1)
  await waitFor(() => server.threadRow(T1)?.busy === false, "its end")
  expect((await record()).works).toBeUndefined()
})

test("a thread made by session.open is in the folder it was made in", async () => {
  const { gw, server } = await setup({ ports: (p) => (p.folder = async () => undefined) })
  gw.set(T1, "Thread", "title", "new", T1)
  const opened = await server.request({ type: "session.open", cwd: "/work/new" })
  expect(opened.session.cwd).toBe("/work/new")
})

test("the user row of this window's send takes the send's id", async () => {
  const { gw, server, events } = await setup()
  gw.set(T1, "Thread", "title", "one", T1)
  await server.request({ type: "session.open", session_id: T1, cwd: "/work" })
  await server.request({ type: "session.send", session_id: T1, text: "hi", send_id: "s1" })
  say(gw, { kind: "user", text: "someone else" })
  say(gw, { kind: "user", text: "hi" })
  await waitFor(() => events.length === 2, "the rows")
  expect(events.map((m) => m.event)).toEqual([
    { kind: "user", text: "someone else" },
    { kind: "user", text: "hi", send_id: "s1" },
  ])
})

test("a message without an answer has its row in the log read again after a drop, never an older one with its words", async () => {
  const { gw, server } = await setup({ ports: (p) => (p.send = () => new Promise(() => {})) })
  setStatus(gw, T1, "idle")
  const users = async () => {
    const { transcript } = await server.request({ type: "session.open", session_id: T1, cwd: "/work" })
    return transcript.flatMap((e) => (e.kind === "user" ? [[e.text, e.send_id]] : []))
  }
  say(gw, { kind: "user", text: "hi" })
  expect(await users()).toEqual([["hi", undefined]])
  void server.request({ type: "session.send", session_id: T1, text: "hi", send_id: "s1" }).catch(() => undefined)
  await gw.drop()
  // The server does not have it yet: the older row is not its.
  expect(await users()).toEqual([["hi", undefined]])
  say(gw, { kind: "user", text: "hi" })
  const both = [["hi", undefined], ["hi", "s1"]]
  // As often as the log is read.
  for (let i = 0; i < 2; i++) {
    await server.request({ type: "session.detach", session_id: T1 })
    expect(await users()).toEqual(both as never)
  }
})

test("a request on its way when the connection dropped fails if the server that came back never answers it", async () => {
  let started!: () => void
  const sending = new Promise<void>((resolve) => (started = resolve))
  const { gw, server } = await setup({
    options: { answerAfterBackMs: 20 },
    ports: (p) =>
      (p.send = () => {
        started()
        return new Promise(() => {})
      }),
  })
  const sent = server.request({ type: "session.send", session_id: T1, text: "hi", send_id: "s1" })
  await sending
  await gw.drop()
  const e = await sent.catch((error: unknown) => error)
  expect(e).toBeInstanceOf(ServerError)
  expect((e as ServerError).code).toBe("unavailable")
})

test("a send that failed leaves its id to no later message with the same words", async () => {
  let refuse = true
  const { gw, server, events } = await setup({
    ports: (p) =>
      (p.send = async () => {
        if (!refuse) return {}
        refuse = false
        throw new Error("refused")
      }),
  })
  gw.set(T1, "Thread", "title", "one", T1)
  await server.request({ type: "session.open", session_id: T1, cwd: "/work" })
  await expect(server.request({ type: "session.send", session_id: T1, text: "hi", send_id: "s1" })).rejects.toThrow("refused")
  await server.request({ type: "session.send", session_id: T1, text: "hi", send_id: "s2" })
  say(gw, { kind: "user", text: "hi" })
  await waitFor(() => events.length === 1, "the row")
  expect(events[0]?.event).toEqual({ kind: "user", text: "hi", send_id: "s2" })
})
