// The mock server is what the other tests and `npm run dev:mock` believe,
// so what it does as h7-server and the Rust core do is tested here.

import { expect, test } from "bun:test"

import { fill, LONG, liveTurn, long } from "../dev/scenes"
import { Client, type EventMessage, type ViewMessage } from "../src/connection/client"
import type { OpenTransport } from "../src/connection/transport"
import type { Event } from "../src/protocol"
import { DRAWN } from "../src/view/node"
import { type FloatView, Views } from "../src/view/store"
import { waitFor } from "./helpers"
import { MockServer } from "./mock"

const text = (said: string): Event => ({ kind: "text", text: said })
const user = (said: string): Event => ({ kind: "user", text: said })
const delta = (said: string): Event => ({ kind: "text_delta", text: said })
const approval = (request_id: string): Event => ({ kind: "approval_needed", request_id, tool: "Bash", input: { command: "ls" } })

/** A client, and the events it heard. */
async function client(mock: MockServer) {
  const made = await Client.connect(mock.open)
  const heard: EventMessage[] = []
  made.onEvent((m) => heard.push(m))
  return { client: made, heard, kinds: () => heard.map((m) => m.event.kind) }
}

test("a window hears the threads, opens one and follows it in order", async () => {
  const mock = new MockServer()
  const id = mock.thread({ title: "one" }, [user("hi"), text("hello")])
  const { client: a, heard } = await client(mock)
  const named: string[] = []
  a.onSessions((m) => named.push(...m.sessions.map((s) => s.title)))
  await waitFor(() => named.length > 0, "the list")
  expect(named).toEqual(["one"])

  // What comes right after the reply is read in the same go: only `attached` is before it.
  mock.after.push([text("more")])
  const order: string[] = []
  a.onEvent((m) => m.event.kind === "text" && order.push(m.event.text))
  const reply = await a.request({ type: "session.open", session_id: id, cwd: "/work/demo", full: true }, (r) => order.push(`reply ${r.transcript.length}`))
  expect(order).toEqual(["reply 2", "more"])
  expect(reply.session.attached_clients).toBe(1)
  mock.play(id, text("last"))
  await waitFor(() => order.length === 3, "the live event")
  expect(heard.filter((m) => m.event.kind === "text").map((m) => m.seq)).toEqual([3, 4])
  // On it already: nothing again, unless it asks for all of it.
  expect((await a.request({ type: "session.open", session_id: id, cwd: "/work/demo" })).transcript).toEqual([])
  expect((await a.request({ type: "session.open", session_id: id, cwd: "/work/demo", full: true })).transcript).toHaveLength(4)
})

test("a long transcript comes in parts, whole and in order", async () => {
  const mock = new MockServer({ part: 300 })
  const id = mock.thread({}, long(1000))
  const { client: a } = await client(mock)
  await a.request({ type: "sessions.list" })
  const { transcript } = await a.request({ type: "session.open", session_id: id, cwd: "/work/demo", full: true })
  expect(transcript.map((e) => (e.kind === "tool_call" ? e.id : ""))).toEqual(mock.log(id).map((e) => (e.kind === "tool_call" ? e.id : "")))
  expect(transcript.length).toBeGreaterThan(1000)
})

test("only what this connection named passes, as in the Rust core", async () => {
  const mock = new MockServer()
  mock.chat({ id: "old", title: "stored" }, [user("then")])
  mock.chat({ id: "lost", title: "no folder", cwd: "" }, [user("then")])
  const { client: a } = await client(mock)
  const code = (request: Parameters<Client["request"]>[0]) => a.request(request).then(() => "ok", (e: { code: string }) => e.code)
  expect(await code({ type: "session.open", chat_id: "old", cwd: "/" })).toBe("forbidden")
  expect(await code({ type: "session.open", session_id: "guess", cwd: "/" })).toBe("forbidden")
  expect(await code({ type: "session.open", cwd: "/" })).toBe("forbidden")
  expect(await code({ type: "server.stop" })).toBe("forbidden")
  const id = mock.thread()
  expect(await code({ type: "session.detach", session_id: id })).toBe("forbidden")
  await a.request({ type: "chats.list", cwd: "/", scope: "all" })
  const { session, transcript } = await a.request({ type: "session.open", chat_id: "old", cwd: "/work/demo", full: true })
  // In its own folder or a known one, never a strange one.
  expect(await code({ type: "session.open", chat_id: "old", cwd: "/" })).toBe("forbidden")
  expect(await code({ type: "session.open", session_id: session.session_id, chat_id: "old", cwd: "/elsewhere" })).toBe("forbidden")
  expect(await code({ type: "session.open", chat_id: "old", cwd: "/work/demo/" })).toBe("ok")
  expect([session.title, transcript.length]).toEqual(["stored", 1])
  // A chat with no folder is known by that.
  expect(await code({ type: "session.open", chat_id: "lost", cwd: "/" })).toBe("forbidden")
  expect(await code({ type: "session.open", chat_id: "lost", cwd: "" })).toBe("ok")
  // The next connection was told nothing yet.
  mock.drop()
  const { client: b } = await client(mock)
  expect(await b.request({ type: "session.open", chat_id: "none", cwd: "/" }).catch((e: { code: string }) => e.code)).toBe("forbidden")
})

test("a stale session id alone makes a new thread; with its chat it opens the chat", async () => {
  const mock = new MockServer()
  const id = mock.thread({ chat_id: "c", title: "kept" }, [user("hi")])
  const { client: a } = await client(mock)
  await a.request({ type: "sessions.list" })
  mock.forget(id)
  expect((await a.request({ type: "session.open", session_id: id, cwd: "/work/demo", full: true })).transcript).toEqual([])
  const again = await a.request({ type: "session.open", session_id: id, chat_id: "c", cwd: "/work/demo", full: true })
  expect([again.session.title, again.transcript.length]).toEqual(["kept", 1])
})

test("the log keeps what a later window needs: whole texts, open asks, the newest of an agent", async () => {
  const mock = new MockServer()
  const id = mock.thread({}, [user("go"), { kind: "status", mode: "default", busy: true }])
  const kinds = () => mock.log(id).map((e) => e.kind)
  mock.play(id, { kind: "thinking_delta", text: "h" }, delta("he"), delta("llo"))
  expect(kinds()).toEqual(["user", "status", "thinking_delta", "text_delta", "text_delta"])
  mock.play(id, text("hello"), approval("r1"), approval("r2"))
  expect(kinds()).toEqual(["user", "status", "text", "approval_needed", "approval_needed"])
  expect(mock.record(id)).toMatchObject({ busy: true, waiting: true, asks: "Run ls" })
  mock.answer(id, "r1")
  expect(mock.record(id).waiting).toBe(true)
  mock.answer(id, "r2")
  expect(mock.record(id)).toMatchObject({ waiting: false, asks: undefined })
  // A turn that ends mid-word leaves the word.
  mock.play(id, delta("cut sh"), { kind: "notice", text: "interrupted", level: "info" }, { kind: "turn_ended", usage: {}, cost_usd: 0, duration_ms: 1, context_used: 0, context_window: 0 })
  expect(mock.log(id).slice(2)).toMatchObject([text("hello"), text("cut sh"), { kind: "notice" }, { kind: "turn_ended" }])
})

test("a stop is said, a crash is not, and the next server has the threads but no turn", async () => {
  const mock = new MockServer()
  const id = mock.thread({ chat_id: "c" }, [user("go"), { kind: "status", mode: "default", busy: true }, approval("r")])
  const first = await client(mock)
  let ends = 0
  first.client.onClose(() => ends++)
  mock.stop()
  await waitFor(() => ends === 1, "the end")
  expect(first.client.stopping).toBe(true)
  expect(await Client.connect(mock.open).catch((e: { kind: string }) => e.kind)).toBe("nothing_listens")
  mock.start()
  const { client: b } = await client(mock)
  expect(b.serverEpoch).toBeGreaterThan(first.client.serverEpoch)
  expect((await b.request({ type: "sessions.list" })).sessions).toMatchObject([{ session_id: id, busy: false, waiting: false, interrupted: true }])
  let stopped = true
  b.onClose(() => (stopped = b.stopping))
  mock.kill()
  await waitFor(() => !stopped, "the crash")
})

test("a subagent's own events are numbered, and asked for whole", async () => {
  const mock = new MockServer()
  const agent = { id: "x", n: 1, name: "look", kind: "general-purpose", state: "running" as const, started_at: 0, tools: 0, tokens: 0, todos: [] }
  const id = mock.thread({}, [user("go"), { kind: "agent", agent }])
  const { client: a, heard } = await client(mock)
  await a.request({ type: "sessions.list" })
  await a.request({ type: "session.open", session_id: id, cwd: "/work/demo", full: true })
  mock.playAgent(id, "x", text("one"), text("two"))
  const { events, next } = await a.request({ type: "session.agent", session_id: id, agent_id: "x" })
  expect([events.length, next]).toEqual([2, 2])
  expect(heard.flatMap((m) => (m.event.kind === "agent_event" ? [m.event.index] : []))).toEqual([0, 1])
  // They are not in the thread's own log.
  expect(mock.log(id).map((e) => e.kind)).toEqual(["user", "agent"])
})

test("the sample threads of dev:mock play, and the long one is as long as it says", async () => {
  const mock = new MockServer()
  fill(mock)
  const items = mock.log("long").filter((e) => e.kind !== "tool_result")
  expect(items).toHaveLength(LONG)
  expect(mock.record("approval")).toMatchObject({ busy: true, waiting: true })
  expect(mock.record("agents").asks).toContain("sqlx")
  await liveTurn(mock, "live", 1, 0)
  expect(mock.record("live").busy).toBe(false)
  expect(mock.log("live").some((e) => e.kind === "text_delta" || e.kind === "thinking_delta")).toBe(false)
}, 20_000)

/** A client that draws floats, on a thread, and the plugin views it has. */
async function picking(mock: MockServer) {
  const id = mock.thread({ title: "one", model: "opus" })
  const open: OpenTransport = (declared, handlers) =>
    mock.open({ ...declared, view: { components: [...DRAWN, "List"], surfaces: ["segment", "float"], anim: false, color: "truecolor" } }, handlers)
  const a = await Client.connect(open)
  const views = new Views()
  const said: string[] = []
  a.onView((m: ViewMessage) => void views.take(m))
  a.onUi((m) => m.piece.kind === "action" && said.push(`${m.piece.name}: ${m.piece.arg}`))
  await a.request({ type: "sessions.list" })
  const run = (name: string, args = "") => a.request({ type: "command.run", session_id: id, cwd: "/work/demo", name, args })
  await a.request({ type: "session.open", session_id: id, cwd: "/work/demo" })
  const float = (): FloatView | undefined => views.floats()[0]
  const title = () => float()?.tree.c?.[0]?.p?.text
  const press = (value: string) => a.request({ type: "view.event", view: float()!.view, node: [], event: "key", value, rev: float()!.rev })
  const select = (value: string, rev = float()!.rev) => a.request({ type: "view.event", view: float()!.view, node: [1], event: "select", value, rev })
  return { a, id, run, float, title, press, select, said }
}

/** What a refused request says. */
const code = (asked: Promise<unknown>) => asked.then(() => "ok", (e: { code: string }) => e.code)

test("the models plugin's list: a model, then an effort, as h7-server 0.5 does it", async () => {
  const mock = new MockServer()
  const { id, run, float, title, press, select, said } = await picking(mock)
  expect(await run("model")).toEqual({ handled: true })
  await waitFor(() => title() === "model", "the models")
  expect(float()!.view).toStartWith("models/pick#w")
  expect(float()!.tree.c![1]!.p!.selected).toBe("opus")
  await select("sonnet")
  await waitFor(() => float()?.rev === 2, "the highlight")
  // On the tree before the last change: it says so and does nothing.
  expect(await select("haiku", 1)).toEqual({ stale: true })
  expect(float()!.tree.c![1]!.p!.selected).toBe("sonnet")
  await press("enter")
  await waitFor(() => title() === "effort", "the efforts")
  expect(mock.record(id)).toMatchObject({ model: "sonnet" })
  await select("high")
  await press("enter")
  await waitFor(() => float() === undefined && said.length === 1, "the end")
  expect(said).toEqual(["toast: effort high: from your next message"])
  expect(mock.record(id)).toMatchObject({ model: "sonnet", effort: "high" })
})

test("Esc closes the list and the server says nothing of it", async () => {
  const mock = new MockServer()
  const { a, run, float, press } = await picking(mock)
  await run("model")
  await waitFor(() => float() !== undefined, "the list")
  await press("esc")
  await a.request({ type: "sessions.list" })
  // The page takes it away itself.
  expect(float()).toBeDefined()
  expect(await code(press("esc"))).toBe("forbidden")
})

test("a float is only sent to a window that draws them, and a plugin that is off handles nothing", async () => {
  const mock = new MockServer()
  const { run, float } = await picking(mock)
  mock.off.add("model")
  expect(await run("model")).toEqual({ handled: false })
  mock.off.clear()
  const id = mock.thread()
  const plain = await Client.connect((declared, handlers) => mock.open({ ...declared, view: { components: [], surfaces: ["segment"], anim: false, color: "none" } }, handlers))
  let mounts = 0
  plain.onView(() => mounts++)
  await plain.request({ type: "sessions.list" })
  await plain.request({ type: "session.open", session_id: id, cwd: "/work/demo" })
  await plain.request({ type: "command.run", session_id: id, cwd: "/work/demo", name: "model", args: "" })
  expect([mounts, float()]).toEqual([0, undefined])
})

test("only a model or an effort can be chosen: the list of modes, under the same id, can only be closed", async () => {
  const mock = new MockServer()
  const { a, id, run, float, title, press, select } = await picking(mock)
  for (const name of ["mode", "plugin", "MODEL"]) expect(await code(run(name))).toBe("forbidden")
  await run("model")
  await waitFor(() => title() === "model", "the models")
  expect(await code(select("bypassPermissions"))).toBe("forbidden")
  for (const key of ["2", "ctrl+c"]) expect(await code(press(key))).toBe("forbidden")
  const { view } = float()!
  expect(await code(a.request({ type: "view.event", view, node: [1], event: "activate", value: "opus", rev: 1 }))).toBe("forbidden")
  expect(await code(a.request({ type: "view.event", view, node: [0], event: "select", value: "opus", rev: 1 }))).toBe("forbidden")
  mock.openModes(id)
  await waitFor(() => title() === "permission mode", "the modes")
  expect(float()!.view).toBe(view)
  for (const key of ["enter", "4"]) expect(await code(press(key))).toBe("forbidden")
  expect(await code(select("bypassPermissions"))).toBe("forbidden")
  expect(await code(press("esc"))).toBe("ok")
  expect(mock.record(id).mode).toBe("default")
})
