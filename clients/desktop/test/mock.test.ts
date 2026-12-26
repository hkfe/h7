// The mock server is what the other tests and `npm run dev:mock` believe,
// so what it does as h7-server and the Rust core do is tested here.

import { expect, test } from "bun:test"

import { answerTurn, fill, LONG, liveTurn, long, SHOWS, systemOf } from "../dev/scenes"
import { Client, type EventMessage, type ViewMessage } from "../src/connection/client"
import { Link } from "../src/connection/link"
import type { OpenTransport } from "../src/connection/transport"
import type { Event, QueueOp } from "../src/protocol"
import { App } from "../src/state/app"
import { targetOf } from "../src/state/session"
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

/** A window on a new idle thread, with what the tests below ask in it. */
async function writing(mock = new MockServer()) {
  const id = mock.thread({ chat_id: "c", title: "one" })
  const made = await client(mock)
  const { client: a } = made
  await a.request({ type: "sessions.list" })
  await a.request({ type: "session.open", session_id: id, cwd: "/work/demo", full: true })
  const refusal = (e: { code: string }) => e.code
  return {
    ...made,
    mock,
    id,
    send: (text: string, send_id: string = text) => a.request({ type: "session.send", session_id: id, text, send_id }),
    change: (item: string, rev: number, op: QueueOp) => a.request({ type: "session.queue", session_id: id, item, rev, op }).then(() => "ok", refusal),
    stop: () => a.request({ type: "session.interrupt", session_id: id }),
    code: (request: Parameters<Client["request"]>[0]) => a.request(request).then(() => "ok", refusal),
    queue: () => (mock.record(id).queued ?? []).map((q) => `${q.id} ${q.text}${q.waits ? " waits" : ""}`),
    said: () => mock.log(id).flatMap((e) => (e.kind === "user" ? [e.text] : [])),
  }
}

test("a message starts a turn, the next ones wait, and each goes as a turn of its own", async () => {
  const w = await writing()
  expect(await w.send("one")).toEqual({ send_id: "one", state: "accepted" })
  expect(await w.send("two")).toEqual({ send_id: "two", state: "queued" })
  await w.send("three")
  expect(w.queue()).toEqual(["q1 two", "q2 three"])
  expect(w.said()).toEqual(["one"])
  w.mock.reply(w.id, [text("first")])
  expect([w.said(), w.queue(), w.mock.record(w.id).busy]).toEqual([["one", "two"], ["q2 three"], true])
  w.mock.reply(w.id)
  w.mock.reply(w.id)
  expect([w.said(), w.queue(), w.mock.record(w.id).busy]).toEqual([["one", "two", "three"], [], false])
  await waitFor(() => w.heard.filter((m) => m.event.kind === "turn_ended").length === 3, "the last turn")
  // Each with the id it was sent with, and an id goes at most once.
  expect(w.heard.flatMap((m) => (m.event.kind === "user" ? [m.event.send_id] : []))).toEqual(["one", "two", "three"])
  expect(await w.send("two")).toEqual({ send_id: "two", state: "accepted", duplicate: true })
  expect(w.said()).toHaveLength(3)
})

test("the queue is edited, moved and withdrawn at the rev it was seen", async () => {
  const w = await writing()
  for (const said of ["run", "a", "b", "c"]) await w.send(said)
  expect(await w.change("q1", 1, { kind: "edit", text: "a2" })).toBe("ok")
  expect(await w.change("q1", 1, { kind: "withdraw" })).toBe("bad_request")
  expect(await w.change("q3", 1, { kind: "move", to: 0 })).toBe("ok")
  expect(w.queue()).toEqual(["q3 c", "q1 a2", "q2 b"])
  expect(await w.change("q2", 1, { kind: "withdraw" })).toBe("ok")
  expect(await w.change("q2", 1, { kind: "send_now" })).toBe("not_found")
  expect(await w.send("b")).toMatchObject({ state: "withdrawn", duplicate: true })
  expect(await w.change("q1", 2, { kind: "send_now" })).toBe("ok")
  expect(w.queue()).toEqual(["q1 a2", "q3 c"])
  // Sent now, it goes even if the turn fails; the others then wait.
  w.mock.reply(w.id, [], true)
  expect([w.said(), w.queue()]).toEqual([["run", "a2"], ["q3 c waits"]])
})

test("a stop makes the queue wait, a new message goes ahead of it, and one sent now goes on", async () => {
  const w = await writing()
  for (const said of ["run", "a", "b"]) await w.send(said)
  await w.stop()
  expect([w.queue(), w.mock.record(w.id).busy]).toEqual([["q1 a waits", "q2 b waits"], false])
  await w.send("new")
  await w.send("newer")
  expect(w.queue()).toEqual(["q3 newer", "q1 a waits", "q2 b waits"])
  // Behind one that waits, it waits too; ahead, it goes too.
  await w.change("q3", 1, { kind: "move", to: 1 })
  expect(w.queue()).toEqual(["q1 a waits", "q3 newer waits", "q2 b waits"])
  await w.change("q3", 1, { kind: "move", to: 0 })
  w.mock.reply(w.id)
  expect([w.said(), w.mock.record(w.id).busy]).toEqual([["run", "new"], false])
  await w.change("q2", 1, { kind: "send_now" })
  w.mock.reply(w.id)
  expect(w.said()).toEqual(["run", "new", "b", "newer"])
})

test("while an ask is open a stop waits for it, and one sent now goes into the turn", async () => {
  const w = await writing()
  for (const said of ["run", "a", "/compact"]) await w.send(said)
  w.mock.play(w.id, approval("r"))
  await w.change("q1", 1, { kind: "send_now" })
  await w.change("q2", 1, { kind: "send_now" })
  expect([w.said(), w.queue()]).toEqual([["run", "a"], ["q2 /compact"]])
  await w.stop()
  expect(w.mock.record(w.id)).toMatchObject({ busy: true, waiting: true })
  w.mock.answer(w.id, "r")
  expect([w.mock.record(w.id).busy, w.queue()]).toEqual([false, ["q2 /compact waits"]])
})

test("a steered message goes into the turn while an ask is open, else first in the queue, and starts a turn when none runs", async () => {
  const w = await writing()
  const steer = (text: string, send_id?: string) => w.client.request({ type: "session.send", session_id: w.id, text, steer: true, ...(send_id ? { send_id } : {}) })
  await steer("run")
  await w.send("later")
  expect(await steer("first", "f")).toMatchObject({ state: "queued" })
  w.mock.play(w.id, approval("r"))
  expect(await steer("now", "n")).toMatchObject({ state: "accepted" })
  await steer("/compact")
  expect([w.said(), w.queue()]).toEqual([["run", "now"], ["q3 /compact", "q2 first", "q1 later"]])
  w.mock.steers = false
  await steer("older")
  expect(w.queue()[0]).toBe("q4 older")
  expect(w.mock.record(w.id).waiting).toBe(true)
})

test("a long queued text is listed by its start, and read whole", async () => {
  const w = await writing()
  const long = "\u00e9".repeat(3000)
  await w.send("run")
  await w.send(long, "l")
  const [item] = w.mock.record(w.id).queued!
  expect([item!.cut, item!.text.length]).toEqual([true, 2048])
  const whole: object = await w.client.request({ type: "session.queue", session_id: w.id, item: "q1", rev: 1, op: { kind: "get" } })
  expect(whole).toEqual({ rev: 1, text: long })
})

test("the server's restart keeps the queue, forgets the ids in the transcript, and says what became of each", async () => {
  const w = await writing()
  w.mock.holdSends = 1
  expect((await w.send("held")).state).toBe("sending")
  await w.send("run")
  await w.send("next")
  w.mock.kill()
  w.mock.start()
  expect(w.queue()).toEqual(["q1 next waits"])
  expect(w.mock.log(w.id).filter((e): boolean => e.kind === "user")).toEqual([user("run")])
  expect(["held", "run", "next"].map((id) => w.mock.receipt(w.id, id))).toEqual(["unknown", "interrupted", "queued"])
})

test("a connection cut as a message is taken leaves it with the server, once", async () => {
  const w = await writing()
  w.mock.cutSends = 1
  expect(await w.send("one").then(() => "ok", () => "lost")).toBe("lost")
  expect(w.said()).toEqual(["one"])
  const { client: b } = await client(w.mock)
  await b.request({ type: "sessions.list" })
  await b.request({ type: "session.open", session_id: w.id, cwd: "/work/demo", full: true })
  expect(await b.request({ type: "session.send", session_id: w.id, text: "one", send_id: "one" })).toMatchObject({ state: "accepted", duplicate: true })
})

test("what the core refuses to write never reaches the server", async () => {
  const w = await writing()
  const other = w.mock.thread({ title: "not opened here" })
  const send = (more: object) => w.code({ type: "session.send", session_id: w.id, text: "x", ...more })
  expect(await w.code({ type: "session.send", session_id: other, text: "x" })).toBe("forbidden")
  expect(await w.code({ type: "session.queue", session_id: other, item: "q1", rev: 1, op: { kind: "withdraw" } })).toBe("forbidden")
  expect(await w.code({ type: "session.interrupt", session_id: other })).toBe("forbidden")
  const image = (media_type: string, data: string) => ({ kind: "image" as const, media_type, data })
  expect(await send({ attachments: [image("image/svg+xml", "AAAA")] })).toBe("bad_request")
  expect(await send({ attachments: [image("image/png", "AAA")] })).toBe("bad_request")
  expect(await send({ attachments: Array.from({ length: 11 }, () => image("image/png", "AAAA")) })).toBe("bad_request")
  expect(await send({ send_id: "" })).toBe("bad_request")
  expect(await send({ text: "x".repeat(12 * 1024 * 1024 + 64 * 1024) })).toBe("too_large")
  expect(await w.code({ type: "session.close", session_id: w.id })).toBe("forbidden")
  expect(await w.code({ type: "session.set_mode", session_id: w.id, mode: "bypassPermissions" })).toBe("forbidden")
  expect(w.said()).toEqual([])
  expect(await send({ attachments: [image("image/png", "AAAA")] })).toBe("ok")
})

test("H7's commands do what the plugins do; those the core refuses run nothing", async () => {
  const w = await writing()
  const acts: string[] = []
  w.client.onUi((m) => m.piece.kind === "action" && acts.push(`${m.piece.name} ${m.piece.arg ?? ""}`.trim()))
  const run = (name: string, args = "") => w.client.request({ type: "command.run", session_id: w.id, cwd: "/work/demo", name, args }).then((r) => r.handled, (e: { code: string }) => e.code)
  for (const [name, args] of [["plugin", "install x"], ["mode", "plan"], ["compact", ""], ["pin", "x"], ["model", "-p"], ["rename", "a\nb"]] as const) expect([name, await run(name, args)]).toEqual([name, "forbidden"])
  expect(acts).toEqual([])
  expect([await run("rename", "Two words"), await run("pin"), await run("tag", "web"), await run("resume"), await run("model", "sonnet")]).toEqual([true, true, true, true, true])
  expect(w.mock.record(w.id)).toMatchObject({ name: "Two words", pinned: true, model: "sonnet" })
  expect(acts).toEqual(["toast renamed to Two words", "toast pinned", "toast tagged web", "resume"])
  // The server makes the thread and sends the window there.
  expect(await run("clear")).toBe(true)
  const id = acts.at(-1)!.split(" ")[1]!
  expect(acts.at(-1)).toStartWith("open_session ")
  expect(w.mock.record(id)).toMatchObject({ cwd: "/work/demo", title: "" })
  expect(w.said()).toEqual([])
})

test("a picked folder may be used, by the next connection too", async () => {
  const mock = new MockServer()
  const { client: a } = await client(mock)
  const start = (c: Client) => c.request({ type: "session.open", cwd: "/work/new" }).then(() => "ok", (e: { code: string }) => e.code)
  expect(await start(a)).toBe("forbidden")
  mock.pick("/work/new/")
  expect(await start(a)).toBe("ok")
  mock.drop()
  expect(await start((await client(mock)).client)).toBe("ok")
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
test("a turn that is stopped, or taken over by a message, plays no further", async () => {
  const mock = new MockServer()
  fill(mock)
  mock.onTurn = (id, said) => void answerTurn(mock, id, said, 0)
  mock.sendElsewhere("empty", "hello")
  await waitFor(() => !mock.record("empty").busy, "the answer")
  expect(mock.log("empty").filter((e) => e.kind === "user" || e.kind === "text")).toHaveLength(2)
  const live = liveTurn(mock, "live", 1, 1)
  await waitFor(() => mock.log("live").some((e) => e.kind === "thinking_delta"), "the turn")
  mock.sendElsewhere("live", "fail at once")
  mock.changeQueue("live", "q1", { kind: "send_now" })
  mock.reply("live")
  await live
  await waitFor(() => !mock.record("live").busy, "the failure")
  expect(mock.log("live").at(-2)).toMatchObject({ kind: "turn_ended", is_error: true })
})

for (const [name, { thread, act }] of Object.entries(SHOWS)) {
  test(`the sample window "${name}" shows, and loses no words`, async () => {
    const mock = new MockServer()
    fill(mock)
    const connect = () => Client.connect(mock.open)
    const app = new App(new Link(await connect(), { connect }), systemOf(mock))
    await app.list()
    if (thread) {
      await app.session.open(targetOf(app.threads.get(thread)!))
      expect(app.session.info?.session_id).toBe(thread)
    }
    await act(app, mock)
    await SETTLED[name]!(app)
    app.link.close()
  })
}

const isWritten = (words: string) => (app: App) => waitFor(() => app.composer.draft.text.includes(words), `"${words}" in the box`)

/** What each of them comes to. */
const SETTLED: Record<string, (app: App) => Promise<void>> = {
  commands: (app) => waitFor(() => (app.complete.menu?.entries.length ?? 0) > 5, "the commands"),
  "command-search": (app) => waitFor(() => app.complete.menu?.entries.some((e) => e.name === "/resume") === true, "the commands"),
  "no-commands": (app) => waitFor(() => !!app.complete.menu?.note, "why there are none"),
  files: (app) => waitFor(() => app.complete.menu?.entries.some((e) => e.name === "src/rows.rs") === true, "the files"),
  "home-files": (app) => waitFor(() => app.complete.menu?.kind === "file" && app.complete.menu.entries.length > 5, "the files"),
  "chips-draft": isWritten("[Pasted 45 lines]"),
  "long-draft": isWritten("Line 30"),
  "queue-edit": isWritten("Is that the same fault?"),
  "queue-stale": async (app) => {
    await waitFor(() => app.composer.said !== undefined, "what happened")
    expect(app.composer.draft.text).toBe("Then run the whole suite, twice.")
    expect(app.sends.queue()[0]).toMatchObject({ text: "Another window wrote this." })
  },
  sending: async (app) => {
    await waitFor(() => app.sends.shown().length === 2 && app.sends.shown().every((one) => one.phase === "asked"), "both on their way")
    expect(app.sends.shown()[0]!.message.pictures).toHaveLength(1)
  },
  taken: (app) => waitFor(() => app.sends.shown()[0]?.phase === "taken", "the message taken"),
  refused: async (app) => {
    await isWritten("Nothing of this is lost:")(app)
    expect(app.composer.said).toMatchObject({ level: "error" })
    expect(app.composer.said!.text).toContain("is it installed?")
    expect(app.composer.draft.chips).toHaveLength(2)
  },
  terminal: isWritten("/plugin install tracker"),
  starting: async (app) => {
    await waitFor(() => app.session.starting !== undefined, "the start")
    await isWritten("The first message")(app)
  },
  "folder-gone": async (app) => {
    await waitFor(() => !!app.session.problem, "the reason")
    expect(app.session.problem).toContain("is not a folder")
    await isWritten("The first message")(app)
  },
  "no-folder": async (app) => expect(app.folders.problem).toContain("too many dialogs"),
  closed: async (app) => {
    await waitFor(() => app.session.info === undefined, "the home screen")
    app.composer.up()
    await isWritten("This thread closes")(app)
  },
}
