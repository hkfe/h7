// The queue above the composer: the server's queued messages, shown in
// every window on the thread, and picked, edited, moved, sent now or
// withdrawn from any of them.

import { afterEach, expect, test } from "bun:test"

import { Client } from "../src/connection/client"
import { char, key } from "../src/input/key"
import type { ClientMessage } from "../src/protocol"
import { App, GUARD_MS } from "../src/state/app"
import { frameText, screen } from "../src/ui/screen"
import { hasText, press, type, waitFor, type World, world } from "./helpers"

let w: World
const others: Client[] = []
afterEach(async () => {
  for (const c of others.splice(0)) c.close()
  await w?.close()
})

const sent = (w: World, type: ClientMessage["type"]) => w.server.received.filter((m) => m.type === type)
const queueOps = (w: World) => sent(w, "session.queue").map((m) => (m as Extract<ClientMessage, { type: "session.queue" }>).op)
const texts = (app: App) => (app.session?.queued ?? []).map((q) => q.text)
const frame = (app: App) => frameText(screen(app, 80, 30, 1_000_000))

/** A turn running, with `messages` sent during it and so queued. */
async function queue(w: World, messages: string[]) {
  type(w.app, "slow")
  press(w.app, "enter")
  await waitFor(() => w.app.session?.busy === true, "the turn to start")
  for (const m of messages) {
    type(w.app, m)
    press(w.app, "enter")
  }
  await waitFor(() => w.app.session?.queued?.length === messages.length, "the queued messages")
}

/** As `queue`, then Esc: the turn stops and the queue waits, so nothing in it goes by itself. */
async function waiting(w: World, messages: string[]) {
  await queue(w, messages)
  press(w.app, "escape")
  await waitFor(() => w.app.session?.busy === false && w.app.session?.queued?.every((q) => q.waits) === true, "the stop")
}

test("Enter while a turn runs queues, and the queue shows just above the composer", async () => {
  w = await world()
  await queue(w, ["first thing", "second thing"])
  expect(sent(w, "session.send").map((m) => (m as { text: string }).text)).toEqual(["slow", "first thing", "second thing"])
  expect(w.app.composer.isEmpty()).toBe(true)
  const rows = frame(w.app)
  const title = rows.findIndex((r) => r.includes("queued 2"))
  const composer = rows.findIndex((r) => r.startsWith("┌"))
  expect(title).toBeGreaterThan(0)
  expect(rows[title + 1]).toContain("1  first thing")
  expect(rows[title + 2]).toContain("2  second thing")
  expect(rows[title + 3]).toContain("↑ edit the queue")
  // Its bottom edge touches the composer's top one.
  expect(composer).toBe(title + 4)
})

test("Up on an empty composer picks the last queued message; Up and Down move; Down past the end leaves", async () => {
  w = await world()
  await waiting(w, ["one", "two", "three"])
  press(w.app, "up")
  expect(w.app.queuePick).toBe(w.app.session!.queued![2]!.id)
  press(w.app, "up")
  press(w.app, "up")
  expect(w.app.queuePick).toBe(w.app.session!.queued![0]!.id)
  expect(frame(w.app).find((r) => r.includes("1  one"))).toContain("› 1  one")
  expect(frame(w.app).join("\n")).toContain("enter edit")
  press(w.app, "down")
  press(w.app, "down")
  press(w.app, "down")
  expect(w.app.queuePick).toBeUndefined()
  expect(w.app.composer.isEmpty()).toBe(true)
})

test("Up past the first queued message goes on to the messages sent before", async () => {
  w = await world()
  await waiting(w, ["one"])
  press(w.app, "up")
  expect(w.app.queuePick).toBeDefined()
  press(w.app, "up")
  expect(w.app.queuePick).toBeUndefined()
  expect(w.app.composer.text()).toBe("one")
})

test("Enter edits the picked message in the composer, and Enter saves it in place", async () => {
  w = await world()
  await waiting(w, ["fix the tset", "then commit"])
  press(w.app, "up")
  press(w.app, "up")
  press(w.app, "enter")
  expect(w.app.queueEdit?.item).toBe(w.app.session!.queued![0]!.id)
  expect(w.app.composer.text()).toBe("fix the tset")
  expect(frame(w.app).join("\n")).toContain("editing queued 1")
  for (let i = 0; i < 4; i++) press(w.app, "backspace")
  type(w.app, "test")
  press(w.app, "enter")
  await waitFor(() => texts(w.app)[0] === "fix the test", "the edit")
  expect(queueOps(w)).toEqual([{ kind: "edit", text: "fix the test" }])
  expect(sent(w, "session.queue")[0]).toMatchObject({ rev: 1 })
  expect(w.app.queueEdit).toBeUndefined()
  expect(w.app.composer.isEmpty()).toBe(true)
  // Not sent as a new message, and the queue still waits.
  expect(sent(w, "session.send").length).toBe(3)
  expect(texts(w.app)).toEqual(["fix the test", "then commit"])
})

// Enter on an approval's edited input saved it over the queued message being edited.
test("an approval edited while a queued message is edited: Enter answers the approval, then the queue edit comes back", async () => {
  w = await world()
  await waiting(w, ["one"])
  press(w.app, "up")
  press(w.app, "enter")
  type(w.app, " more")
  const app = w.app as unknown as { event(m: { type: "event"; session_id: string; seq: number; event: unknown }): void }
  app.event({ type: "event", session_id: w.app.session!.session_id, seq: 1_000_000, event: { kind: "approval_needed", request_id: "a", tool: "Bash", input: { command: "ls" } } })
  w.advance(5 * GUARD_MS)
  press(w.app, char("e"))
  expect(w.app.editing).toBe("a")
  const rows = frame(w.app).join("\n")
  expect(rows).not.toContain("editing queued 1")
  expect(rows).not.toContain("enter saves")
  expect(rows).toContain("the edit waits for the approval")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.approve").length > 0, "the answer")
  expect(sent(w, "session.approve")[0]).toMatchObject({ request_id: "a", decision: "allow", input: { command: "ls" } })
  expect(queueOps(w)).toEqual([])
  // The queued message's edit is back, as it was.
  expect(w.app.editing).toBeUndefined()
  expect(w.app.queueEdit).toBeDefined()
  expect(w.app.composer.text()).toBe("one more")
  expect(frame(w.app).join("\n")).toContain("editing queued 1")
})

// A pick left in place took the keys of an approval's edited input: Delete withdrew the message.
test("an approval edited while a queued message is picked: the keys go to the input, and Enter answers it", async () => {
  w = await world()
  await waiting(w, ["one", "two"])
  press(w.app, "up")
  expect(w.app.queuePick).toBeDefined()
  const app = w.app as unknown as { event(m: { type: "event"; session_id: string; seq: number; event: unknown }): void }
  app.event({ type: "event", session_id: w.app.session!.session_id, seq: 1_000_000, event: { kind: "approval_needed", request_id: "a", tool: "Bash", input: { command: "ls" } } })
  w.advance(5 * GUARD_MS)
  press(w.app, char("e"))
  expect(w.app.editing).toBe("a")
  expect(w.app.queuePick).toBeUndefined()
  press(w.app, "delete")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.approve").length > 0, "the answer")
  expect(sent(w, "session.approve")[0]).toMatchObject({ request_id: "a", decision: "allow", input: { command: "ls" } })
  await Bun.sleep(100)
  expect(queueOps(w)).toEqual([])
  expect(texts(w.app)).toEqual(["one", "two"])
})

// The approval's input held the queued text to give back: a switch gave it to the new thread.
test("switching threads while an approval's input is edited over a queue edit leaves the composer empty", async () => {
  w = await world()
  await waiting(w, ["one"])
  press(w.app, "up")
  press(w.app, "enter")
  type(w.app, " more")
  const app = w.app as unknown as { event(m: { type: "event"; session_id: string; seq: number; event: unknown }): void }
  app.event({ type: "event", session_id: w.app.session!.session_id, seq: 1_000_000, event: { kind: "approval_needed", request_id: "a", tool: "Bash", input: { command: "ls" } } })
  w.advance(5 * GUARD_MS)
  press(w.app, char("e"))
  expect(w.app.editing).toBe("a")
  await w.app.open()
  expect(w.app.editing).toBeUndefined()
  expect(w.app.queueEdit).toBeUndefined()
  expect(w.app.composer.isEmpty()).toBe(true)
  w.advance(5 * GUARD_MS)
  press(w.app, "enter")
  await Bun.sleep(100)
  expect(sent(w, "session.send").length).toBe(2)
  expect(queueOps(w)).toEqual([])
})

test("Esc leaves the queue, and Esc while editing drops the edit", async () => {
  w = await world()
  await waiting(w, ["one"])
  press(w.app, "up")
  press(w.app, "escape")
  expect(w.app.queuePick).toBeUndefined()
  press(w.app, "up")
  press(w.app, "enter")
  type(w.app, " more")
  press(w.app, "escape")
  expect(w.app.queueEdit).toBeUndefined()
  expect(w.app.composer.isEmpty()).toBe(true)
  expect(queueOps(w)).toEqual([])
})

test("a letter typed in the queue leaves it and goes to the composer", async () => {
  w = await world()
  await waiting(w, ["one"])
  press(w.app, "up")
  type(w.app, "hi")
  expect(w.app.queuePick).toBeUndefined()
  expect(w.app.composer.text()).toBe("hi")
})

test("Delete withdraws the picked message, and the pick goes to the next one", async () => {
  w = await world()
  await waiting(w, ["one", "two"])
  press(w.app, "up")
  press(w.app, "up")
  press(w.app, "delete")
  await waitFor(() => texts(w.app).length === 1, "the withdraw")
  expect(queueOps(w)).toEqual([{ kind: "withdraw" }])
  expect(texts(w.app)).toEqual(["two"])
  expect(w.app.queuePick).toBe(w.app.session!.queued![0]!.id)
})

test("a paste ends the pick: Delete and Enter then edit and send the pasted text", async () => {
  w = await world()
  await waiting(w, ["one", "two"])
  press(w.app, "up")
  w.app.paste("hello")
  expect(w.app.queuePick).toBeUndefined()
  press(w.app, "delete")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 4, "the pasted message")
  expect(queueOps(w)).toEqual([])
  expect((sent(w, "session.send")[3] as { text: string }).text).toBe("hello")
})

test("a withdraw the server refuses leaves the pick where it is: the message going later ends it", async () => {
  w = await world()
  await waiting(w, ["one", "two"])
  const request = w.client.request.bind(w.client)
  let refuse = true
  w.client.request = ((m: Parameters<typeof request>[0]) => {
    if (refuse && m.type === "session.queue" && m.op.kind === "withdraw") {
      refuse = false
      return Promise.reject(Object.assign(new Error("changed"), { code: "bad_request" }))
    }
    return request(m)
  }) as typeof w.client.request
  press(w.app, "up")
  press(w.app, "up")
  press(w.app, "delete")
  await waitFor(() => w.app.toastText()?.includes("another window") === true, "the refusal")
  expect(w.app.queuePick).toBe(w.app.session!.queued![0]!.id)
  // Another window withdraws it: this window's pick ends, not moves to "two".
  const client = await Client.connect(w.address)
  others.push(client)
  const other = new App(client, { cwd: "/work/demo", version: "0.1.0", now: () => 1_000_000, clipboard: async () => undefined })
  await other.open(w.app.session!.chat_id)
  press(other, "up")
  press(other, "up")
  press(other, "delete")
  await waitFor(() => texts(w.app).length === 1, "this window to hear of it")
  expect(w.app.queuePick).toBeUndefined()
})

test("only plain Delete withdraws: Backspace and ctrl or alt+Delete leave the message queued", async () => {
  w = await world()
  await waiting(w, ["one", "two"])
  for (const k of [key("backspace"), key("delete", { ctrl: true }), key("delete", { alt: true })]) {
    press(w.app, "up")
    press(w.app, k)
  }
  // A plain Delete after them is the only change the server gets.
  press(w.app, "up")
  press(w.app, "delete")
  await waitFor(() => texts(w.app).length === 1, "the withdraw")
  await Bun.sleep(100)
  expect(queueOps(w)).toEqual([{ kind: "withdraw" }])
  expect(texts(w.app)).toEqual(["one"])
})

test("switching threads while editing a queued message drops the edit", async () => {
  w = await world()
  await waiting(w, ["one"])
  const first = w.app.session!.chat_id
  press(w.app, "up")
  press(w.app, "enter")
  type(w.app, " more")
  await w.app.open()
  expect(w.app.session!.chat_id).not.toBe(first)
  expect(w.app.queueEdit).toBeUndefined()
  expect(w.app.composer.isEmpty()).toBe(true)
  // Enter now sends nothing to the new thread.
  press(w.app, "enter")
  expect(sent(w, "session.send").length).toBe(2)
  expect(queueOps(w)).toEqual([])
})

test("shift+Up and shift+Down move the picked message, and it stays picked", async () => {
  w = await world()
  await waiting(w, ["one", "two", "three"])
  press(w.app, "up")
  const picked = w.app.queuePick
  press(w.app, key("up", { shift: true }))
  await waitFor(() => texts(w.app)[1] === "three", "the move up")
  press(w.app, key("up", { shift: true }))
  await waitFor(() => texts(w.app)[0] === "three", "the second move up")
  press(w.app, key("down", { shift: true }))
  await waitFor(() => texts(w.app)[1] === "three", "the move down")
  expect(queueOps(w)).toEqual([
    { kind: "move", to: 1 },
    { kind: "move", to: 0 },
    { kind: "move", to: 1 },
  ])
  expect(w.app.queuePick).toBe(picked)
})

test("s sends the picked message now: a waiting queue goes on", async () => {
  w = await world()
  await waiting(w, ["Reply with exactly: pong", "later"])
  expect(frame(w.app).join("\n")).toContain("queued 2 · waits")
  press(w.app, "up")
  press(w.app, "up")
  press(w.app, char("s"))
  await waitFor(() => hasText(w.app, "pong"), "the sent message's turn")
  expect(queueOps(w)[0]).toEqual({ kind: "send_now" })
  expect(w.app.queuePick).toBeUndefined()
})

test("a cut message is read whole before it is edited", async () => {
  w = await world()
  const long = `${"x".repeat(5000)} the end`
  await waiting(w, [long])
  expect(w.app.session!.queued![0]!.cut).toBe(true)
  press(w.app, "up")
  press(w.app, "enter")
  await waitFor(() => w.app.queueEdit !== undefined, "the whole message")
  expect(queueOps(w)).toEqual([{ kind: "get" }])
  expect(w.app.composer.text()).toBe(long)
})

test("an edit of a message sent meanwhile keeps the text in the composer", async () => {
  w = await world()
  await queue(w, ["Reply with exactly: pong"])
  press(w.app, "up")
  press(w.app, "enter")
  type(w.app, " now")
  // The running turn ends, and the queued message goes before the edit is saved.
  await waitFor(() => (w.app.session?.queued ?? []).length === 0, "the queued message to go")
  expect(w.app.queueEdit).toBeUndefined()
  expect(w.app.composer.text()).toBe("Reply with exactly: pong now")
  expect(w.app.toastText()).toContain("no longer queued (sent or withdrawn)")
})

test("another window on the thread sees the queue and can change it", async () => {
  w = await world()
  await waiting(w, ["one", "two"])
  const client = await Client.connect(w.address)
  others.push(client)
  const other = new App(client, { cwd: "/work/demo", version: "0.1.0", now: () => 1_000_000, clipboard: async () => undefined })
  await other.open(w.app.session!.chat_id)
  expect(texts(other)).toEqual(["one", "two"])
  expect(frame(other).join("\n")).toContain("1  one")
  // The other window withdraws the first; this one stops showing it.
  press(other, "up")
  press(other, "up")
  press(other, "delete")
  await waitFor(() => texts(w.app).length === 1, "this window to hear of it")
  expect(frame(w.app).join("\n")).not.toContain("1  one")
  expect(frame(w.app).join("\n")).toContain("1  two")
})

test("a picked message another window withdraws ends the pick: Delete then withdraws nothing", async () => {
  w = await world()
  await waiting(w, ["one", "two"])
  press(w.app, "up")
  press(w.app, "up")
  expect(w.app.queuePick).toBe(w.app.session!.queued![0]!.id)
  const client = await Client.connect(w.address)
  others.push(client)
  const other = new App(client, { cwd: "/work/demo", version: "0.1.0", now: () => 1_000_000, clipboard: async () => undefined })
  await other.open(w.app.session!.chat_id)
  press(other, "up")
  press(other, "up")
  press(other, "delete")
  await waitFor(() => texts(w.app).length === 1, "this window to hear of it")
  expect(w.app.queuePick).toBeUndefined()
  press(w.app, "delete")
  await Bun.sleep(100)
  // Only the other window's withdraw reached the server.
  expect(queueOps(w)).toEqual([{ kind: "withdraw" }])
  expect(texts(w.app)).toEqual(["two"])
})

test("a picked message the turn's end sends ends the pick", async () => {
  w = await world()
  await queue(w, ["Reply with exactly: pong", "later"])
  press(w.app, "up")
  press(w.app, "up")
  const picked = w.app.session!.queued![0]!.id
  expect(w.app.queuePick).toBe(picked)
  await waitFor(() => !texts(w.app).includes("Reply with exactly: pong"), "the picked message to go")
  expect(w.app.queuePick).toBeUndefined()
})

// A withdraw left set by Esc moved a pick in another thread, where the same id is another message.
test("a withdraw in one thread does not move a pick in another: the picked message going there ends it", async () => {
  w = await world()
  await waiting(w, ["one", "two"])
  press(w.app, "up")
  press(w.app, "up")
  press(w.app, "delete")
  press(w.app, "escape")
  await waitFor(() => texts(w.app).length === 1, "the withdraw")
  await w.app.open()
  await waiting(w, ["three", "four"])
  press(w.app, "up")
  press(w.app, "up")
  expect(w.app.queuePick).toBe(w.app.session!.queued![0]!.id)
  const client = await Client.connect(w.address)
  others.push(client)
  const other = new App(client, { cwd: "/work/demo", version: "0.1.0", now: () => 1_000_000, clipboard: async () => undefined })
  await other.open(w.app.session!.chat_id)
  press(other, "up")
  press(other, "up")
  press(other, "delete")
  await waitFor(() => texts(w.app).length === 1, "this window to hear of it")
  expect(w.app.queuePick).toBeUndefined()
})

// A save that failed otherwise dropped the edit: the next Enter sent the text as a new message.
test("a queue edit the server fails to save stays an edit: Enter saves it again, not sends it", async () => {
  w = await world()
  await waiting(w, ["one"])
  const request = w.client.request.bind(w.client)
  let fail = true
  w.client.request = ((m: Parameters<typeof request>[0]) => {
    if (fail && m.type === "session.queue" && m.op.kind === "edit") {
      fail = false
      return Promise.reject(Object.assign(new Error("busy"), { code: "unavailable" }))
    }
    return request(m)
  }) as typeof w.client.request
  press(w.app, "up")
  press(w.app, "enter")
  type(w.app, " more")
  press(w.app, "enter")
  await waitFor(() => w.app.queueEdit !== undefined, "the edit to come back")
  expect(w.app.composer.text()).toBe("one more")
  press(w.app, "enter")
  await waitFor(() => texts(w.app)[0] === "one more", "the second save")
  expect(queueOps(w)).toEqual([{ kind: "edit", text: "one more" }])
  expect(sent(w, "session.send").length).toBe(2)
})

test("A short window shows fewer queued messages, and none with no room, where Up does not pick", async () => {
  w = await world()
  await queue(w, ["one", "two", "three", "four"])
  const at = (rows: number) => frameText(screen(w.app, 80, rows, 1_000_000))
  // Nine rows: the box keeps one message, and the picked one is it.
  expect(at(9).some((r) => r.includes("1  one"))).toBe(true)
  press(w.app, "up")
  expect(w.app.queuePick).toBe(w.app.session?.queued?.[3]?.id)
  const short = at(9)
  expect(short.some((r) => r.includes("› 4  four"))).toBe(true)
  expect(short.some((r) => r.includes("+3 more"))).toBe(true)
  expect(short.some((r) => r.includes("1  one"))).toBe(false)
  // Seven rows: no room for the box; the pick ends and Up does not start one.
  expect(at(7).some((r) => r.includes("queued 4"))).toBe(false)
  expect(w.app.queuePick).toBeUndefined()
  press(w.app, "up")
  expect(w.app.queuePick).toBeUndefined()
})

test("ctrl+enter steers: the message goes with steer, Enter does not", async () => {
  w = await world()
  type(w.app, "slow")
  press(w.app, "enter")
  await waitFor(() => w.app.session?.busy === true, "the turn to start")
  type(w.app, "also the docs")
  press(w.app, key("enter", { ctrl: true }))
  await waitFor(() => sent(w, "session.send").length === 2, "the steered message")
  const sends = sent(w, "session.send") as Extract<ClientMessage, { type: "session.send" }>[]
  expect(sends.map((m) => [m.text, m.steer ?? false])).toEqual([["slow", false], ["also the docs", true]])
  expect(w.app.composer.isEmpty()).toBe(true)
})
