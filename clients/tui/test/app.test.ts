import { afterEach, describe, expect, test } from "bun:test"

import { withView } from "../mock/view"
import { char, ctrl, key } from "../src/input/key"
import { frameText, screen } from "../src/ui/screen"
import { App, GUARD_MS } from "../src/state/app"
import { GAP_MS } from "../src/input/burst"
import { MAX_CLIPBOARD_READ } from "../src/input/attach"
import { approvalOptions } from "../src/state/cards"
import type { ClientMessage, Command } from "../src/protocol"
import { demo, hasReply, hasText, press, type, waitFor, type World, world } from "./helpers"

let w: World
afterEach(() => w?.close())

const sent = (w: World, type: ClientMessage["type"]) => w.server.received.filter((m) => m.type === type)
/** True once `n` turns ended and the app shows no turn running. */
const idle =
  (w: World, n = 1) =>
  () =>
    w.turns() >= n && w.app.session?.busy === false && w.app.workingFor() === undefined

test("Enter sends the message and the reply streams in", async () => {
  w = await world()
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  expect(w.app.composer.isEmpty()).toBe(true)
  await waitFor(() => hasReply(w.app, "pong") && idle(w)(), "the reply")
  expect(w.app.transcript.items[0]).toEqual({ kind: "user", text: "Reply with exactly: pong" })
  expect(w.app.context).toEqual({ used: 8000, window: 200000 })
})

test("Shift+Enter makes a new line and Ctrl+C clears, then quits on a second press", async () => {
  w = await world()
  let now = 1_000_000
  Object.assign(w.app, { now: () => now })
  type(w.app, "a")
  press(w.app, key("enter", { shift: true }))
  type(w.app, "b")
  expect(w.app.composer.text()).toBe("a\nb")
  press(w.app, ctrl("c"))
  expect(w.app.composer.isEmpty()).toBe(true)
  expect(w.app.quit).toBe(false)
  press(w.app, ctrl("c"))
  expect(w.app.quit).toBe(false)
  expect(w.app.toastText()).toBe("Press Ctrl+C again to quit")
  now += 1000
  press(w.app, ctrl("c"))
  expect(w.app.quit).toBe(true)
})

/** A selection the window would have, with what it copied. */
function fakeSelection(text: string) {
  const state = { text, copied: [] as string[] }
  return {
    state,
    selection: {
      text: () => state.text,
      clear: () => void (state.text = ""),
      copy: (t: string) => (state.copied.push(t), true),
    },
  }
}

// The owner: Ctrl+C with text selected quit H7 instead of copying it.
test("Ctrl+C with text selected copies it, clears the selection and does not quit", async () => {
  w = await world()
  const fake = fakeSelection("cargo test --workspace")
  w.app.selection = fake.selection
  press(w.app, ctrl("c"))
  expect(fake.state.copied).toEqual(["cargo test --workspace"])
  expect(fake.state.text).toBe("")
  expect(w.app.quit).toBe(false)
  expect(w.app.toastText()).toBe("Copied to the clipboard")
  // A second press, with nothing selected now, does not quit either: it only warns.
  press(w.app, ctrl("c"))
  expect(w.app.quit).toBe(false)
  expect(fake.state.copied).toHaveLength(1)
})

test("a plugin copies and reads through the window when the server asks", async () => {
  w = await world(demo, "/work/demo", { clipboardText: async () => "from the clipboard" })
  const fake = fakeSelection("")
  w.app.selection = fake.selection
  w.server.clipboard("copied by a plugin")
  await waitFor(() => sent(w, "clipboard.reply").length === 1, "the copy's answer")
  expect(fake.state.copied).toEqual(["copied by a plugin"])
  expect(sent(w, "clipboard.reply")[0]).toMatchObject({ ok: true })
  w.server.clipboard()
  await waitFor(() => sent(w, "clipboard.reply").length === 2, "the read's answer")
  expect(sent(w, "clipboard.reply")[1]).toMatchObject({ ok: true, text: "from the clipboard" })
})

test("a read of an empty clipboard is no text, and a long one is cut to 1 MiB", async () => {
  let clip = ""
  w = await world(demo, "/work/demo", { clipboardText: async () => clip })
  w.server.clipboard()
  await waitFor(() => sent(w, "clipboard.reply").length === 1, "the empty read's answer")
  expect(sent(w, "clipboard.reply")[0]).toMatchObject({ ok: false })
  // One byte short of the limit, then a two-byte character that would cross it.
  clip = `${"x".repeat(MAX_CLIPBOARD_READ - 1)}é and more`
  w.server.clipboard()
  await waitFor(() => sent(w, "clipboard.reply").length === 2, "the long read's answer")
  const reply = sent(w, "clipboard.reply")[1] as unknown as { ok: boolean; text: string }
  expect(reply.ok).toBe(true)
  expect(reply.text).toBe("x".repeat(MAX_CLIPBOARD_READ - 1))
})

test("a second Ctrl+C after more than 1.5 s warns again instead of quitting", async () => {
  w = await world()
  let now = 1_000_000
  Object.assign(w.app, { now: () => now })
  press(w.app, ctrl("c"))
  now += 1600
  press(w.app, ctrl("c"))
  expect(w.app.quit).toBe(false)
  // Another key in between starts over too.
  now += 100
  press(w.app, "left")
  press(w.app, ctrl("c"))
  expect(w.app.quit).toBe(false)
  now += 100
  press(w.app, ctrl("c"))
  expect(w.app.quit).toBe(true)
})

test("while Claude works, the first Ctrl+C stops the turn and does not quit", async () => {
  w = await world()
  // As the server says while a turn runs.
  w.app.session!.busy = true
  press(w.app, ctrl("c"))
  await waitFor(() => sent(w, "session.interrupt").length === 1, "the interrupt")
  expect(w.app.quit).toBe(false)
})

test("Esc in an idle thread asks the server to cancel a resume wait", async () => {
  w = await world()
  expect(w.app.session!.busy).toBe(false)
  press(w.app, "escape")
  await waitFor(() => sent(w, "session.interrupt").length === 1, "the interrupt")
})

test("Esc while reconnecting sends nothing and shows no error", async () => {
  w = await world()
  w.app.reconnecting = true
  press(w.app, "escape")
  await Bun.sleep(50)
  expect(sent(w, "session.interrupt")).toEqual([])
  expect(w.app.transcript.items.some((i) => i.kind === "notice" && i.level === "error")).toBe(false)
  expect(w.app.toastText()).toBeUndefined()
  // Busy, it says why the turn did not stop.
  w.app.session!.busy = true
  press(w.app, "escape")
  expect(w.app.toastText()).toBe("Reconnecting to h7-server: stop it once it is back")
  expect(sent(w, "session.interrupt")).toEqual([])
})

test("composer keys make new lines and recall sent messages", async () => {
  w = await world()
  type(w.app, "a")
  press(w.app, key("enter", { shift: true }))
  type(w.app, "b")
  press(w.app, ctrl("j"))
  type(w.app, "c")
  expect(w.app.composer.text()).toBe("a\nb\nc")
  press(w.app, "enter")
  await waitFor(idle(w), "the turn")
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "a\nb\nc" })
  press(w.app, "up")
  expect(w.app.composer.text()).toBe("a\nb\nc")
  press(w.app, "down")
  expect(w.app.composer.text()).toBe("")
})

test("a large paste shows as a placeholder and is sent whole", async () => {
  w = await world()
  const big = Array.from({ length: 40 }, (_, i) => `row ${i + 1}\n`).join("")
  w.app.pasted(big)
  expect(w.app.composer.text()).toBe("[Pasted 40 lines]")
  type(w.app, " summarize")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  expect(sent(w, "session.send")[0]).toMatchObject({ text: `${big} summarize` })
})

test("a paste that arrives as fast keys is not sent line by line", async () => {
  w = await world()
  let now = 0
  Object.assign(w.app, { now: () => now })
  for (const c of "one\rtwo") {
    w.app.input(c === "\r" ? key("enter") : { name: "char", char: c })
    now += 1
  }
  now += 200
  w.app.tick()
  expect(w.app.composer.text()).toBe("one\ntwo")
  expect(sent(w, "session.send")).toEqual([])
})

test("a key held back for paste detection still tells the screen, which then ticks it in", async () => {
  w = await world()
  let now = 0
  Object.assign(w.app, { now: () => now })
  let changes = 0
  w.app.onChange(() => changes++)
  w.app.input({ name: "char", char: "y" })
  // The screen schedules the tick when told of a change; without one the key waits for the next.
  expect(changes).toBe(1)
  expect(w.app.composer.text()).toBe("")
  now = w.app.burst.deadline()!
  w.app.tick()
  expect(w.app.composer.text()).toBe("y")
})

// R5: the window never gave a send_id, so a message sent again after a
// send cut off could go twice.
test("a message sent again after it failed keeps its send_id; a new one gets its own", async () => {
  w = await world()
  w.server.refuseSends = 1
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "Reply with exactly: pong", "the message back in the input")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => hasReply(w.app, "pong") && idle(w)(), "the reply")
  const [first, second] = sent(w, "session.send") as Extract<ClientMessage, { type: "session.send" }>[]
  expect(first!.send_id).toBeString()
  expect(second!.send_id).toBe(first!.send_id)
  type(w.app, "Reply with exactly: pong")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 3, "the third send")
  const third = sent(w, "session.send")[2] as Extract<ClientMessage, { type: "session.send" }>
  expect(third.send_id).not.toBe(first!.send_id)
})

// R5 round 2: one slot held the last unsent message, so a second lost
// send took the first one's id, and its draft was never given back.
test("two messages lost on the way each come back, and each keeps its send_id", async () => {
  w = await world()
  w.server.refuseSends = 2
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  type(w.app, "second message")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "Reply with exactly: pong", "the first message back in the input")
  // The input holds the first: the second is kept, and Up brings it back.
  await waitFor(() => w.app.draft().includes("second message"), "the second one kept")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 3, "the first sent again")
  for (let i = 0; i < 3 && w.app.composer.text() !== "second message"; i++) press(w.app, "up")
  expect(w.app.composer.text()).toBe("second message")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 4, "both sent again")
  const ids = sent(w, "session.send").map((m) => (m as Extract<ClientMessage, { type: "session.send" }>).send_id)
  expect(ids[0]).not.toBe(ids[1])
  expect(ids[2]).toBe(ids[0])
  expect(ids[3]).toBe(ids[1])
})

test("a message the server may not have had comes back to the input, and goes with a new send_id", async () => {
  w = await world()
  w.server.refuseSends = 1
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "Reply with exactly: pong", "the message back in the input")
  const first = sent(w, "session.send")[0] as Extract<ClientMessage, { type: "session.send" }>
  // A restart since left its receipt unknown.
  w.server.receipt(w.app.session!.session_id, first.send_id!, "unknown")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "Reply with exactly: pong", "the message back again")
  expect(w.app.toastText()).toContain("may not have reached Claude")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 3, "the third send")
  const third = sent(w, "session.send")[2] as Extract<ClientMessage, { type: "session.send" }>
  expect(third.send_id).not.toBe(first.send_id)
})

test("a second Enter before the turn shows sends no second continue", async () => {
  w = await world()
  w.server.record(w.app.session!.session_id, { interrupted: true })
  await waitFor(() => w.app.session?.interrupted === true, "the interrupted record")
  press(w.app, "enter")
  press(w.app, "enter")
  await waitFor(() => idle(w)(), "the turn")
  expect(sent(w, "session.send")).toHaveLength(1)
  expect(w.app.session?.interrupted).not.toBe(true)
})

// R5 round 3: a typed message cleared the input, so a second Enter
// before the turn showed sent "continue" too.
test("a second Enter after a typed message on an interrupted thread sends nothing more", async () => {
  w = await world()
  w.server.record(w.app.session!.session_id, { interrupted: true })
  await waitFor(() => w.app.session?.interrupted === true, "the interrupted record")
  type(w.app, "go on please")
  press(w.app, "enter")
  press(w.app, "enter")
  await waitFor(() => idle(w)(), "the turn")
  expect(sent(w, "session.send")).toHaveLength(1)
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "go on please" })
})

// R5 round 3: a draft that waited had no thread, and came back in
// whatever thread was open next.
test("a message that could not be sent comes back only in its own thread", async () => {
  w = await world()
  const first = w.app.session!.session_id
  // A thread with a turn: it stays once its window leaves.
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  await waitFor(() => idle(w)(), "the first turn")
  w.server.refuseSends = 2
  type(w.app, "one")
  press(w.app, "enter")
  type(w.app, "two")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "one", "the first message back in the input")
  // The input holds the first: the second is kept, never put in another thread's input.
  await waitFor(() => w.app.draft().includes("two"), "the second one kept")
  press(w.app, ctrl("c"))
  await w.app.open()
  expect(w.app.session!.session_id).not.toBe(first)
  expect(w.app.composer.isEmpty()).toBe(true)
  await w.app.openSession(first)
  expect(w.app.composer.isEmpty()).toBe(true)
  expect(w.app.draft()).toContain("two")
})

// R5 round 3: the toast of a draft that waits hid the warning that the
// message may not have reached Claude.
test("the warning that a message may not have reached Claude stays when the input has text", async () => {
  w = await world()
  w.server.refuseSends = 1
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "Reply with exactly: pong", "the message back in the input")
  const first = sent(w, "session.send")[0] as Extract<ClientMessage, { type: "session.send" }>
  w.server.receipt(w.app.session!.session_id, first.send_id!, "unknown")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  type(w.app, "something else")
  await waitFor(() => sent(w, "session.send").length === 2, "the second send")
  await waitFor(() => w.app.toastText()?.includes("may not have reached Claude") === true, "the warning")
  expect(w.app.composer.text()).toBe("something else")
})

test("Enter on an empty input goes on with a turn a server crash cut short", async () => {
  w = await world()
  w.server.record(w.app.session!.session_id, { interrupted: true })
  await waitFor(() => w.app.session?.interrupted === true, "the interrupted record")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "continue" })
})

type Send = Extract<ClientMessage, { type: "session.send" }>

// R5 round 4: a reply that the message was still on its way dropped the
// draft and its id: if that send then failed, the message was lost.
test("a message still on its way when sent again comes back, and keeps its send_id", async () => {
  w = await world()
  w.server.refuseSends = 1
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "Reply with exactly: pong", "the message back in the input")
  const first = sent(w, "session.send")[0] as Send
  w.server.receipt(w.app.session!.session_id, first.send_id!, "sending")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "Reply with exactly: pong", "the message back again")
  expect(w.app.toastText()).toContain("Still being sent")
  // That send failed after all: the server forgot the id.
  w.server.receipt(w.app.session!.session_id, first.send_id!, undefined)
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => hasReply(w.app, "pong") && idle(w)(), "the reply")
  const ids = sent(w, "session.send").map((m) => (m as Send).send_id)
  expect(ids).toEqual([first.send_id, first.send_id, first.send_id])
})

// R5 round 4: the id was found by the message's text, so a later message
// with the same text took the id of one that failed, and was taken for it.
test("a send_id goes with the message given back, not with its text", async () => {
  w = await world()
  w.server.refuseSends = 1
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "Reply with exactly: pong", "the message back in the input")
  press(w.app, ctrl("c"))
  type(w.app, "something else")
  press(w.app, "enter")
  await waitFor(() => idle(w)(), "the other turn")
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  await waitFor(() => hasReply(w.app, "pong") && idle(w, 2)(), "the reply")
  const ids = sent(w, "session.send").map((m) => (m as Send).send_id)
  expect(new Set(ids).size).toBe(3)
})

// R5 round 4: a reply that the message was sent already started no turn,
// but Enter on the empty input no longer sent "continue".
test("Enter on an empty input still goes on after a message that was sent already", async () => {
  w = await world()
  const id = w.app.session!.session_id
  w.server.record(id, { interrupted: true })
  await waitFor(() => w.app.session?.interrupted === true, "the interrupted record")
  w.server.refuseSends = 1
  type(w.app, "go on please")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "go on please", "the message back in the input")
  const first = sent(w, "session.send")[0] as Send
  // The server had it before it restarted.
  w.server.receipt(id, first.send_id!, "interrupted")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => w.app.toastText()?.includes("Sent already") === true, "the reply")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 3, "the continue")
  expect(sent(w, "session.send")[2]).toMatchObject({ text: "continue" })
})

// R5 round 4: a command left the input empty at once, so a second Enter
// while it ran sent "continue".
test("a second Enter while a command runs on an interrupted thread sends no continue", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  w.server.record(w.app.session!.session_id, { interrupted: true })
  await waitFor(() => w.app.session?.interrupted === true, "the interrupted record")
  type(w.app, "/hello")
  press(w.app, "enter")
  press(w.app, "enter")
  await waitFor(() => sent(w, "command.run").length === 1, "the command")
  await waitFor(() => w.app.transcript.items.some((i) => i.kind === "notice" || i.kind === "info"), "its notice")
  await new Promise((resolve) => setTimeout(resolve, 100))
  expect(sent(w, "session.send")).toHaveLength(0)
})

// R5 round 4: a message waiting for its thread came back before a command
// ran, so after /clear it was in the new thread's input, and went there.
test("a message waiting for its thread does not cross to the thread /clear opens", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  const first = w.app.session!.session_id
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  await waitFor(() => idle(w)(), "the first turn")
  w.server.refuseSends = 2
  type(w.app, "one")
  press(w.app, "enter")
  type(w.app, "two")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "one", "the first message back in the input")
  await waitFor(() => w.app.draft().includes("two"), "the second one kept")
  press(w.app, ctrl("c"))
  type(w.app, "/clear")
  press(w.app, "enter")
  await waitFor(() => w.app.session?.session_id !== first, "the new thread")
  await new Promise((resolve) => setTimeout(resolve, 100))
  expect(w.app.composer.isEmpty()).toBe(true)
  expect(w.app.draft()).toContain("two")
})

// R5 round 5: an approval's input edited over a message given back took
// that message's send_id, so sent again it went with a new one.
test("a message given back keeps its send_id across editing an approval", async () => {
  w = await world()
  w.server.refuseSends = 1
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "Reply with exactly: pong", "the message back in the input")
  serverSays(w, { kind: "approval_needed", request_id: "e1", tool: "Bash", input: { command: "ls" } })
  w.advance(GUARD_MS)
  press(w.app, { name: "char", char: "e" })
  expect(w.app.editing).toBe("e1")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  expect(w.app.composer.text()).toBe("Reply with exactly: pong")
  serverSays(w, { kind: "approval_resolved", request_id: "e1" })
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 2, "the second send")
  const ids = sent(w, "session.send").map((m) => (m as Send).send_id)
  expect(ids[1]).toBe(ids[0])
})

// R5 round 5: a window that moved to another thread while editing an
// approval put the thread it left's message, given back, in the new one.
test("a message given back stays with its thread when the window leaves mid-edit", async () => {
  w = await world()
  const first = w.app.session!.session_id
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  await waitFor(() => idle(w)(), "the first turn")
  w.server.refuseSends = 1
  type(w.app, "one")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "one", "the message back in the input")
  serverSays(w, { kind: "approval_needed", request_id: "e2", tool: "Bash", input: { command: "ls" } })
  w.advance(GUARD_MS)
  press(w.app, { name: "char", char: "e" })
  expect(w.app.editing).toBe("e2")
  await w.app.open()
  expect(w.app.session!.session_id).not.toBe(first)
  expect(w.app.composer.isEmpty()).toBe(true)
  await w.app.openSession(first)
  await waitFor(() => w.app.composer.text() === "one", "the message back in its thread")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 3, "the send")
  const ids = sent(w, "session.send").map((m) => (m as Send).send_id)
  expect(ids[2]).toBe(ids[1])
})

// R5 round 5: a first reply that the message was not with Claude yet was
// dropped: if Claude then stopped, the message was lost.
test("a message not with Claude yet comes back with its send_id if Claude stops", async () => {
  w = await world()
  const id = w.app.session!.session_id
  w.server.holdSends = 1
  type(w.app, "hello there")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  await Bun.sleep(30)
  expect(w.app.composer.isEmpty()).toBe(true)
  w.server.play(id, { kind: "ended", reason: "claude stopped" })
  await waitFor(() => w.app.composer.text() === "hello there", "the message back in the input")
  const first = sent(w, "session.send")[0] as Send
  // The write never began: the server forgot the id.
  w.server.receipt(id, first.send_id!, undefined)
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 2, "the second send")
  expect((sent(w, "session.send")[1] as Send).send_id).toBe(first.send_id)
})

test("a message not with Claude yet does not come back once its turn ended", async () => {
  w = await world()
  const id = w.app.session!.session_id
  w.server.holdSends = 1
  type(w.app, "hello there")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  await Bun.sleep(30)
  w.server.play(id, { kind: "turn_ended", cost_usd: 0, duration_ms: 1, context_used: 0, context_window: 0 } as import("../src/protocol").Event)
  w.server.play(id, { kind: "ended", reason: "claude stopped" })
  await Bun.sleep(50)
  expect(w.app.composer.isEmpty()).toBe(true)
})

// R5 round 5: messages waiting for a thread that was closed (here, by
// another window) stayed keyed to it, and never came back.
test("messages waiting for a thread that was replaced come back in the new one", async () => {
  w = await world()
  const first = w.app.session!.session_id
  w.server.refuseSends = 2
  type(w.app, "one")
  press(w.app, "enter")
  type(w.app, "two")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "one", "the first message back in the input")
  await waitFor(() => w.app.draft().includes("two"), "the second one kept")
  w.server.forget(first)
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => w.app.session?.session_id !== first, "the new thread")
  // The one sent to the thread gone comes back in the new one; the kept one stays kept.
  await waitFor(() => w.app.composer.text() === "one", "the message back in the new thread's input")
  expect(w.app.draft()).toContain("two")
})

// R5 round 3 (minor): a send still on its way when its thread was replaced
// came back twice: once with the thread, once from its own failure.
test("a send on its way when its thread is replaced comes back once", async () => {
  w = await world()
  const first = w.app.session!.session_id
  w.server.slow.set("session.send", 200)
  type(w.app, "two")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the slow send")
  w.server.slow.delete("session.send")
  w.server.forget(first)
  type(w.app, "one")
  press(w.app, "enter")
  await waitFor(() => w.app.session?.session_id !== first, "the new thread")
  await Bun.sleep(400)
  // Each comes back once: in the input, or kept with a notice.
  const draft = w.app.draft()
  const times = (text: string) => draft.split("\n").filter((line) => line === text).length
  expect(times("one")).toBe(1)
  expect(times("two")).toBe(1)
})

// R5 round 5: Ctrl+C cleared a message given back but kept its send_id:
// typed again, it went as the old one.
test("a message given back and cleared with Ctrl+C goes with a new send_id", async () => {
  w = await world()
  w.server.refuseSends = 1
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "Reply with exactly: pong", "the message back in the input")
  press(w.app, ctrl("c"))
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 2, "the second send")
  const ids = sent(w, "session.send").map((m) => (m as Send).send_id)
  expect(ids[1]).not.toBe(ids[0])
})

test("an empty message is not sent", async () => {
  w = await world()
  type(w.app, "   ")
  press(w.app, "enter")
  await Bun.sleep(20)
  expect(sent(w, "session.send")).toEqual([])
  expect(sent(w, "command.run")).toEqual([])
})

/** Asks for an approval and waits out the guard, so the card takes its keys. */
async function approval(w: World) {
  type(w.app, "create a file")
  press(w.app, "enter")
  await waitFor(() => w.app.cards.length > 0, "the approval")
  w.advance(GUARD_MS)
}

test("y allows the tool and the turn goes on", async () => {
  w = await world()
  await approval(w)
  // Typing goes to the card, not the input; it holds the guard a second more.
  press(w.app, { name: "char", char: "x" })
  expect(w.app.composer.isEmpty()).toBe(true)
  w.advance(GUARD_MS)
  press(w.app, { name: "char", char: "y" })
  expect(w.app.cards).toEqual([])
  await waitFor(idle(w), "the turn")
  expect(sent(w, "session.approve")[0]).toMatchObject({ request_id: "r1", decision: "allow" })
  expect(hasText(w.app, "Created `probe.txt`.")).toBe(true)
})

test("an approval drawn on screen is told to the server once: session.seen", async () => {
  w = await world()
  type(w.app, "create a file")
  press(w.app, "enter")
  await waitFor(() => w.app.cards.length > 0, "the approval")
  // Waiting in the thread is not shown yet: only a drawn card is.
  await Bun.sleep(20)
  expect(sent(w, "session.seen")).toEqual([])
  screen(w.app, 80, 24)
  screen(w.app, 80, 24)
  await waitFor(() => sent(w, "session.seen").length > 0, "the seen")
  await Bun.sleep(20)
  expect(sent(w, "session.seen")).toHaveLength(1)
  expect(sent(w, "session.seen")[0]).toMatchObject({ request_id: "r1" })
})

test("arrow keys choose an approval option; No denies and stops the turn", async () => {
  w = await world()
  await approval(w)
  press(w.app, "down")
  press(w.app, "down")
  // Yes and No: Claude offered no "don't ask again".
  expect(w.app.cardChoice).toBe(1)
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.interrupt").length > 0, "the interrupt")
  expect(sent(w, "session.approve")[0]).toMatchObject({ decision: "deny" })
  await waitFor(idle(w), "the turn")
})

test("Ctrl+C on the main agent's approval card says no, then stops the turn", async () => {
  w = await world()
  await approval(w)
  press(w.app, ctrl("c"))
  await waitFor(() => sent(w, "session.interrupt").length > 0, "the interrupt")
  expect(sent(w, "session.approve")[0]).toMatchObject({ request_id: "r1", decision: "deny" })
  const types = w.server.received.map((m) => m.type).filter((t) => t === "session.approve" || t === "session.interrupt")
  expect(types).toEqual(["session.approve", "session.interrupt"])
  await waitFor(idle(w), "the turn")
})

test("ctrl+enter never answers an approval card: it steers the draft kept under it", async () => {
  w = await world()
  await approval(w)
  // Nothing typed before the card: nothing goes, and the card stays.
  press(w.app, key("enter", { ctrl: true }))
  expect(w.app.toastText()).toContain("Nothing to steer")
  expect(w.app.cards.length).toBe(1)
  // A draft kept from before the card goes as a steer; Yes, highlighted, is not sent.
  w.app.composer.set("use the docs folder")
  press(w.app, key("enter", { ctrl: true }))
  await waitFor(() => sent(w, "session.send").length === 2, "the steered message")
  const steered = sent(w, "session.send")[1] as Extract<ClientMessage, { type: "session.send" }>
  expect([steered.text, steered.steer]).toEqual(["use the docs folder", true])
  expect(sent(w, "session.approve")).toEqual([])
  expect(w.app.cards.length).toBe(1)
})

test("ctrl+enter while editing an approval's input does not allow it", async () => {
  w = await world()
  await approval(w)
  press(w.app, { name: "char", char: "e" })
  w.advance(GUARD_MS)
  press(w.app, key("enter", { ctrl: true }))
  expect(w.app.toastText()).toContain("does not answer an approval")
  expect(w.app.editing).toBe("r1")
  await Bun.sleep(20)
  expect(sent(w, "session.approve")).toEqual([])
})

test("number keys answer an approval: 1 allows", async () => {
  w = await world()
  await approval(w)
  press(w.app, { name: "char", char: "1" })
  await waitFor(idle(w), "the turn")
  expect(sent(w, "session.approve")[0]).toMatchObject({ decision: "allow" })
  expect(sent(w, "session.interrupt")).toEqual([])
})

test("2 allows and stops asking for the rest of the session, when Claude offers it", async () => {
  w = await world()
  await approval(w)
  const card = w.app.cards[0]!
  if (card.kind === "approval") card.always = "Write"
  press(w.app, { name: "char", char: "2" })
  await waitFor(() => sent(w, "session.approve").length > 0, "the answer")
  expect(sent(w, "session.approve")[0]).toMatchObject({ request_id: "r1", decision: "always" })
  expect(sent(w, "session.interrupt")).toEqual([])
})

test("don't ask again is offered where the server may keep it: 3 keeps it for the folder", async () => {
  w = await world()
  await approval(w)
  const card = w.app.cards[0]!
  if (card.kind !== "approval") throw new Error("not an approval")
  card.always = "Write"
  card.scopes = ["global", "session", "folder"]
  expect(approvalOptions(card).map((o) => o.label)).toEqual([
    "Yes",
    "Yes, and don't ask again for Write this session",
    "Yes, and don't ask again for Write in this folder",
    "Yes, and don't ask again for Write everywhere",
    "No, and tell it what to do differently (esc)",
  ])
  press(w.app, { name: "char", char: "3" })
  await waitFor(() => sent(w, "session.approve").length > 0, "the answer")
  expect(sent(w, "session.approve")[0]).toMatchObject({ request_id: "r1", decision: "always", scope: "folder" })
})

test("without scopes, or with only some, don't ask again offers just those", async () => {
  w = await world()
  await approval(w)
  const card = w.app.cards[0]!
  if (card.kind !== "approval") throw new Error("not an approval")
  card.always = "Write"
  expect(approvalOptions(card).map((o) => o.scope)).toEqual([undefined, "session", undefined])
  card.scopes = ["session", "global"]
  expect(approvalOptions(card).map((o) => o.scope)).toEqual([undefined, "session", "global", undefined])
  // The session's needs no scope on the wire.
  press(w.app, { name: "char", char: "2" })
  await waitFor(() => sent(w, "session.approve").length > 0, "the answer")
  expect(Object.keys(sent(w, "session.approve")[0]!)).not.toContain("scope")
  expect(sent(w, "session.approve")[0]).toMatchObject({ decision: "always" })
})

// An interrupt waits for an open approval: a card the server still waits
// on must stay where the user can answer it, and the interrupt goes once
// the answer is taken. A subagent's card: Ctrl+C on the main agent's says
// no first, so nothing would hold the interrupt.
test("an answer the server refuses brings the card back, and the held interrupt goes after the retry", async () => {
  w = await world()
  await approval(w)
  const card = w.app.cards[0]!
  if (card.kind === "approval") {
    card.always = "Write"
    card.agentId = "a1"
  }
  press(w.app, ctrl("c"))
  await waitFor(() => hasText(w.app, "The interrupt waits"), "the held interrupt")
  expect(w.app.cards).toHaveLength(1)
  w.server.refuse.set("session.approve", "could not keep the rule")
  press(w.app, { name: "char", char: "2" })
  await waitFor(() => hasText(w.app, "could not keep the rule"), "the error")
  await waitFor(() => w.app.cards.length === 1, "the card back")
  expect(w.app.session!.busy).toBe(true)
  w.server.refuse.delete("session.approve")
  w.advance(GUARD_MS)
  press(w.app, { name: "char", char: "1" })
  await waitFor(idle(w), "the turn")
  expect(sent(w, "session.approve").at(-1)).toMatchObject({ request_id: "r1", decision: "allow" })
  expect(sent(w, "session.interrupt")).toHaveLength(1)
  // The held interrupt goes at the server's next look after the answer, so
  // the approved tool may start first (server test:
  // a_held_interrupt_goes_after_the_answer_and_the_tool_may_run). This
  // tool takes 200 ms: the turn stops while it runs, before its reply.
  expect(hasText(w.app, "interrupted")).toBe(true)
  expect(hasText(w.app, "Created `probe.txt`.")).toBe(false)
})

// A refusal that comes after the turn ended does not bring its dead card back.
test("a refused answer after the turn ended brings no card back", async () => {
  w = await world()
  await approval(w)
  w.server.refuse.set("session.approve", "could not keep the rule")
  w.server.slow.set("session.approve", 50)
  press(w.app, { name: "char", char: "1" })
  w.server.play(w.app.session!.session_id, { kind: "turn_ended", usage: {}, cost_usd: 0.01, duration_ms: 1, context_used: 1, context_window: 2 })
  await waitFor(() => hasText(w.app, "could not keep the rule"), "the error")
  await Bun.sleep(20)
  expect(w.app.cards).toEqual([])
})

test("Esc on an approval says no", async () => {
  w = await world()
  await approval(w)
  press(w.app, "escape")
  await waitFor(() => sent(w, "session.approve").length > 0, "the answer")
  expect(sent(w, "session.approve")[0]).toMatchObject({ decision: "deny" })
  await waitFor(idle(w), "the turn")
})

test("? on an empty input shows the shortcuts; any key hides them", async () => {
  w = await world()
  type(w.app, "?")
  expect(w.app.shortcuts).toBe(true)
  expect(w.app.composer.text()).toBe("")
  type(w.app, "a?")
  expect(w.app.shortcuts).toBe(false)
  expect(w.app.composer.text()).toBe("a?")
})

test("e edits the input before allowing", async () => {
  w = await world()
  await approval(w)
  press(w.app, { name: "char", char: "e" })
  expect(w.app.composer.text()).toContain('"content": "probe\\n"')
  w.app.composer.set('{"file_path": "x.txt", "content": "edited"}')
  // A reflex Enter right after e does not allow yet.
  press(w.app, "enter")
  expect(w.app.editing).toBe("r1")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(idle(w), "the turn")
  expect(sent(w, "session.approve")[0]).toMatchObject({
    decision: "allow",
    input: { file_path: "x.txt", content: "edited" },
  })
})

test("questions are answered from the card", async () => {
  w = await world()
  type(w.app, "ask me")
  press(w.app, "enter")
  await waitFor(() => w.app.cards.length > 0, "the question")
  w.advance(GUARD_MS)
  press(w.app, "down")
  press(w.app, "enter")
  expect(w.app.cards).toEqual([])
  await waitFor(idle(w), "the turn")
  expect(sent(w, "session.answer")[0]).toMatchObject({ request_id: "q1", answers: { "Which colour?": "Blue" } })
})

test("the slash menu completes and runs commands on the server", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/mod")
  expect(w.app.menu()?.map((c) => c.name)).toEqual(["model", "mode"])
  press(w.app, "down")
  press(w.app, "tab")
  expect(w.app.composer.text()).toBe("/mode ")
  expect(w.app.menu()).toBeUndefined()
  type(w.app, "plan")
  press(w.app, "enter")
  await waitFor(() => w.app.session?.mode === "plan", "the mode")
  expect(sent(w, "command.run")[0]).toMatchObject({ name: "mode", args: "plan" })
  expect(sent(w, "session.send")).toEqual([])
})

test("a command typed in full runs itself, not the first one starting with it", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/mode")
  const menu = w.app.menu()!
  expect(menu[w.app.menuSelected]!.name).toBe("mode")
  press(w.app, "enter")
  await waitFor(() => sent(w, "command.run").length === 1, "the command")
  expect(sent(w, "command.run")[0]).toMatchObject({ name: "mode" })
})

// #684: a plugin's command took the name of Claude Code's, which could not be
// reached. The server lists Claude's as /claude:status, which sends /status;
// the TUI sends what is typed and the server maps it (server.e2e.test.ts).
const shadowedStatus = {
  ...demo,
  commands: [
    { name: "claude:status", description: "Claude's status", source: "claude" as const, runs: true, sends: "status" },
    { name: "pick", description: "Claude's pick", source: "project" as const, runs: false },
  ],
}

test("Claude's command picked in the menu under a plugin's of the same name is sent by its claude: name", async () => {
  w = await world(shadowedStatus)
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/status")
  const menu = w.app.menu()!
  expect(menu.filter((c) => c.name.endsWith("status")).map((c) => [c.name, c.source])).toEqual([
    ["status", "script"],
    ["claude:status", "claude"],
  ])
  expect(menu[w.app.menuSelected]!.source).toBe("script")
  press(w.app, "down")
  expect(menu[w.app.menuSelected]!.name).toBe("claude:status")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "/claude:status" })
})

test("Claude's command completed with Tab under a plugin's keeps its claude: name and arguments", async () => {
  w = await world(shadowedStatus)
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/status")
  press(w.app, "down")
  press(w.app, "tab")
  type(w.app, "now")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "/claude:status now" })
})

test("a shadowed row is not picked: it would run the command that shadows it", async () => {
  w = await world(shadowedStatus)
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/pick")
  const menu = w.app.menu()!
  expect(menu.filter((c) => c.name === "pick").map((c) => [c.source, c.runs])).toEqual([
    ["script", true],
    ["project", false],
  ])
  press(w.app, "down")
  press(w.app, "enter")
  press(w.app, "tab")
  expect(w.app.toastText()).toContain("shadowed")
  expect(w.app.composer.text()).toBe("/pick")
  await Bun.sleep(20)
  expect(sent(w, "command.run")).toEqual([])
  expect(sent(w, "session.send")).toEqual([])
})

test("a typed claude: name is sent as typed, before the command list comes and on recall", async () => {
  w = await world(shadowedStatus)
  // Before the list: what is sent does not hang on it.
  type(w.app, "/claude:status x")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "/claude:status x" })
  await waitFor(() => w.app.commands.length > 0, "the commands")
  // Typed in full, the plain name runs the plugin's.
  type(w.app, "/status")
  press(w.app, "enter")
  await waitFor(() => sent(w, "command.run").some((m) => "name" in m && m.name === "status"), "the command")
  // Recalled from history, the claude: name goes the same way.
  press(w.app, "up")
  press(w.app, "up")
  expect(w.app.composer.text()).toBe("/claude:status x")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 2, "the second send")
  expect(sent(w, "session.send")[1]).toMatchObject({ text: "/claude:status x" })
})

test("a new command list keeps the highlighted row, though the typed name runs another", async () => {
  w = await world(shadowedStatus)
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/status")
  press(w.app, "down")
  expect(w.app.menu()![w.app.menuSelected]!.name).toBe("claude:status")
  // The list comes again (a thread started, a script's keys changed).
  await w.app.refreshCommands()
  expect(w.app.menu()![w.app.menuSelected]!.name).toBe("claude:status")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "/claude:status" })
  expect(sent(w, "command.run")).toEqual([])
})

// A script that adds /review renames the project's to /claude:review: the
// highlight stays on it, not on the script's row that now takes the name.
test("a new command list keeps the highlighted row when shadowing renames it", async () => {
  const script = { ...demo, commands: [{ name: "review", description: "Review the diff", source: "project", runs: true }] as Command[] }
  w = await world(script)
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/review")
  expect(w.app.menu()![w.app.menuSelected]!.source).toBe("project")
  script.commands = [
    { name: "review", description: "A script's review", source: "script", runs: true },
    { name: "claude:review", description: "Review the diff", source: "project", runs: true, sends: "review" },
  ]
  await w.app.refreshCommands()
  expect(w.app.menu()![w.app.menuSelected]!.name).toBe("claude:review")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "/claude:review" })
  expect(sent(w, "command.run")).toEqual([])
})

test("a picked claude: row goes straight to Claude: a message after it does not overtake it", async () => {
  w = await world({ ...shadowedStatus, runDelay: 100 })
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/status")
  press(w.app, "down")
  press(w.app, "enter")
  type(w.app, "and then this")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 2, "both sends")
  expect(sent(w, "session.send").map((m) => ("text" in m ? m.text : undefined))).toEqual(["/claude:status", "and then this"])
  expect(sent(w, "command.run")).toEqual([])
})

// A server older than commands.claude (protocol 6, or 7 before it) lists
// Claude's /status under the plugin's as not running, with no claude: row.
const olderServer = {
  ...demo,
  without: ["commands.claude"],
  commands: [{ name: "status", description: "Claude's status", source: "claude" as const, runs: false }],
}

test("from an older server, Claude's row picked under a plugin's goes to Claude as typed", async () => {
  w = await world(olderServer)
  await waitFor(() => w.app.commands.length > 0, "the commands")
  expect(w.app.claudePicks()).toBe(true)
  type(w.app, "/status")
  press(w.app, "down")
  expect(w.app.menu()![w.app.menuSelected]!.source).toBe("claude")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "/status" })
  expect(sent(w, "command.run")).toEqual([])
})

test("a client without commands.claude gets Claude's row under its own name, not running", async () => {
  w = await world({ ...shadowedStatus, without: ["commands.claude"] })
  await waitFor(() => w.app.commands.length > 0, "the commands")
  expect(w.app.commands.filter((c) => c.source === "claude")).toEqual([
    { name: "status", description: "Claude's status", source: "claude", runs: false },
  ])
})

test("from an older server, a pick with Tab keeps its arguments, and typing the name again undoes it", async () => {
  w = await world(olderServer)
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/status")
  press(w.app, "down")
  press(w.app, "tab")
  type(w.app, "now")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "/status now" })
  type(w.app, "/status")
  press(w.app, "down")
  press(w.app, "tab")
  press(w.app, "backspace")
  press(w.app, "backspace")
  type(w.app, "s")
  press(w.app, "enter")
  await waitFor(() => sent(w, "command.run").length === 1, "the command")
  expect(sent(w, "command.run")[0]).toMatchObject({ name: "status" })
})

test("a command the server does not handle goes to Claude as typed", async () => {
  w = await world()
  type(w.app, "/h7probe alpha")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  expect(sent(w, "command.run")[0]).toMatchObject({ name: "h7probe", args: "alpha" })
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "/h7probe alpha" })
})

test("a command whose plugin does not answer is an error, never sent to Claude", async () => {
  w = await world({ ...demo, busy: ["h7slow"] })
  type(w.app, "/h7slow now")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "/h7slow now", "the command back in the input")
  expect(sent(w, "command.run")[0]).toMatchObject({ name: "h7slow", args: "now" })
  expect(sent(w, "session.send")).toEqual([])
  expect(hasText(w.app, "no answer from the plugins")).toBe(true)
})

test("Ctrl+R opens the chat picker and Enter opens a chat", async () => {
  w = await world()
  const fresh = w.app.session!.session_id
  press(w.app, ctrl("r"))
  await waitFor(() => w.app.picker !== undefined, "the picker")
  const picker = w.app.picker!
  expect(picker.kind === "chats" && picker.picker.items[0]?.title).toBe("Earlier question")
  press(w.app, "enter")
  expect(w.app.picker).toBeUndefined()
  await waitFor(() => w.app.session?.chat_id === "chat-1", "the chat")
  expect(w.app.transcript.items[0]).toEqual({ kind: "user", text: "What is in this folder?" })
  // The new chat it leaves was never written in: the server ends it as
  // the window leaves, and the window sends neither close nor detach.
  await waitFor(() => !w.app.threads.has(fresh), "the fresh chat to end")
  expect(sent(w, "session.close").length).toBe(0)
  expect(sent(w, "session.detach").length).toBe(0)
  // A chat with a message is only left: it keeps running.
  const first = w.app.session!.session_id
  press(w.app, ctrl("r"))
  await waitFor(() => w.app.picker !== undefined, "the picker")
  press(w.app, "down")
  press(w.app, "enter")
  await waitFor(() => w.app.session?.session_id !== first, "the other chat")
  await waitFor(() => w.app.threads.get(first)?.attached_clients === 0, "the window to be off it")
  expect(sent(w, "session.detach").length).toBe(0)
  expect(sent(w, "session.close").length).toBe(0)
})

test("help, resume, quit and clear are actions the server asks for", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  const run = async (text: string, done: () => boolean) => {
    type(w.app, text)
    press(w.app, key("enter"))
    await waitFor(done, text)
  }
  await run("/help", () => w.app.transcript.items.some((i) => i.kind === "info"))
  await run("/resume", () => w.app.picker !== undefined)
  press(w.app, "escape")
  const before = w.app.session!.session_id
  await run("/clear", () => w.app.session?.session_id !== before)
  expect(w.app.transcript.items).toEqual([])
  await run("/quit", () => w.app.quit)
})

test("plugin pieces: footer status, notice, panel and a pick-list answered with ui.reply", async () => {
  w = await world()
  const run = async (text: string, done: () => boolean) => {
    type(w.app, text)
    press(w.app, "enter")
    await waitFor(done, text)
  }
  await run("/status", () => w.app.segments.get("demo")?.spans[0]?.text === "demo on")
  expect(w.app.segments.get("demo")?.spans[0]?.style).toEqual({ fg: "green" })
  await run("/status", () => !w.app.segments.has("demo"))
  await run("/panel", () => w.app.panels.has("demo"))
  await run("/hello", () => hasText(w.app, "Hello from hello.luau"))
  await run("/pick", () => w.app.picker?.kind === "pick")
  w.advance(GUARD_MS)
  // It opens on what is set now (Cherry); a number chooses, enter applies.
  expect(w.app.picker?.picker.selected).toBe(2)
  const rows = frameText(screen(w.app, 60, 24))
  const options = rows.filter((r) => /^ │ [❯ ] \d\. /.test(r)).map((r) => r.replace(/\s*│$/, ""))
  expect(options).toEqual([" │   1. Apple   crisp", " │   2. Banana", " │ ❯ 3. Cherry  small ✓"])
  expect(rows.join("\n")).toContain("1-3 or ↑↓ · enter choose · esc cancel")
  press(w.app, char("2"))
  expect(w.app.picker?.picker.selected).toBe(1)
  expect(sent(w, "ui.reply")).toEqual([])
  press(w.app, "enter")
  await waitFor(() => hasText(w.app, "you picked Banana"), "the pick")
  expect(sent(w, "ui.reply")[0]).toMatchObject({ value: 1 })
  w.advance(GUARD_MS)
  await run("/pick", () => w.app.picker?.kind === "pick")
  w.advance(GUARD_MS)
  press(w.app, "escape")
  await waitFor(() => hasText(w.app, "nothing picked"), "the dismissal")
  expect(sent(w, "ui.reply")[1]).toMatchObject({ value: null })
})

test("Esc interrupts a running turn", async () => {
  w = await world()
  type(w.app, "slow")
  press(w.app, "enter")
  await waitFor(() => w.app.session?.busy === true, "the turn to start")
  press(w.app, "escape")
  await waitFor(idle(w), "the interrupt")
  expect(sent(w, "session.interrupt").length).toBe(1)
})

test("a message sent during a turn waits for it and then runs, as the server queues it", async () => {
  w = await world()
  type(w.app, "slow")
  press(w.app, "enter")
  await waitFor(() => w.app.session?.busy === true, "the turn to start")
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  await waitFor(() => hasText(w.app, "Queued: this message is sent when the current turn ends."), "the queued notice")
  expect(w.app.composer.isEmpty()).toBe(true)
  expect(w.turns()).toBe(0)
  // The turn ends on its own; the queued message's turn follows.
  await waitFor(() => hasText(w.app, "pong") && idle(w, 2)(), "the queued turn")
})

test("Esc means stop: the queued message waits until it is sent now", async () => {
  w = await world()
  type(w.app, "slow")
  press(w.app, "enter")
  await waitFor(() => w.app.session?.busy === true, "the turn to start")
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  await waitFor(() => w.app.session?.queued?.length === 1, "the queued message")
  press(w.app, "escape")
  await waitFor(() => hasText(w.app, "Stopped: the queued messages wait.") && idle(w)(), "the stop")
  expect(w.app.session?.queued?.map((q) => [q.text, q.waits])).toEqual([["Reply with exactly: pong", true]])
  expect(sent(w, "session.send").length).toBe(2)
  expect(w.turns()).toBe(1)
})

test("an approval Claude withdraws leaves the screen", async () => {
  w = await world()
  await approval(w)
  press(w.app, "escape")
  await waitFor(idle(w), "the interrupt")
  expect(w.app.cards).toEqual([])
  expect(sent(w, "session.interrupt").length).toBe(1)
})

test("a session opened with a transcript shows it, and --resume of a missing chat fails", async () => {
  w = await world()
  await w.app.open("chat-1")
  expect(w.app.transcript.items.map((i) => i.kind)).toEqual(["user", "tool", "assistant"])
  expect(w.app.session?.chat_id).toBe("chat-1")
  expect(String(await w.app.open("nope").catch((e) => e))).toContain("no chat nope")
})

test("a second window on the same chat gets its status and panel pieces after the open reply", async () => {
  w = await world()
  type(w.app, "pong")
  press(w.app, "enter")
  await waitFor(idle(w), "the turn")
  const run = async (text: string, done: () => boolean) => {
    type(w.app, text)
    press(w.app, "enter")
    await waitFor(done, text)
  }
  await run("/status", () => w.app.segments.has("demo"))
  await run("/panel", () => w.app.panels.has("demo"))
  const { Client } = await import("../src/connection/client")
  const second = await Client.connect(w.address)
  try {
    const other = new App(second, { cwd: "/work/demo", version: "0.1.0" })
    await other.open(w.app.session!.chat_id)
    expect(other.session?.session_id).toBe(w.app.session!.session_id)
    await waitFor(() => other.segments.has("demo") && other.panels.has("demo"), "the replayed pieces")
  } finally {
    second.close()
  }
})

// The owner: a recalled `/command` opened the `/` menu, which took Up, so
// going further back through history stopped there.
test("Up and Down keep moving through history past a recalled /command", async () => {
  w = await world()
  type(w.app, "first message")
  press(w.app, "enter")
  await waitFor(idle(w), "the first turn")
  type(w.app, "/tidy")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 2 && idle(w, 2)(), "the second turn")
  type(w.app, "last message")
  press(w.app, "enter")
  await waitFor(idle(w, 3), "the third turn")
  press(w.app, "up")
  expect(w.app.composer.text()).toBe("last message")
  press(w.app, "up")
  expect(w.app.composer.text()).toBe("/tidy")
  // A recalled command does not open the menu...
  expect(w.app.menu()).toBeUndefined()
  press(w.app, "up")
  expect(w.app.composer.text()).toBe("first message")
  press(w.app, "down")
  expect(w.app.composer.text()).toBe("/tidy")
  press(w.app, "down")
  expect(w.app.composer.text()).toBe("last message")
  press(w.app, "up")
  expect(w.app.composer.text()).toBe("/tidy")
  // ...until the user types.
  press(w.app, "backspace")
  type(w.app, "y")
  expect(w.app.menu()?.map((c) => c.name)).toContain("tidy")
})

/** Hands the app an event as if the server sent it. */
/** Numbers for events a test makes up: after any the mock sends. */
let madeUp = 1_000_000

function serverSays(w: World, event: import("../src/protocol").Event) {
  const app = w.app as unknown as { event(m: { type: "event"; session_id: string; seq: number; event: unknown }): void }
  // As h7-server sends it: a tool call or an approval with its view.
  app.event({ type: "event", session_id: w.app.session!.session_id, seq: ++madeUp, event: withView(event, w.app.transcript.cwd) })
}

test("Ctrl+C on a card keeps the hidden draft, and a second press does not quit", async () => {
  w = await world()
  type(w.app, "my draft")
  serverSays(w, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "ls" } })
  press(w.app, ctrl("c"))
  press(w.app, ctrl("c"))
  expect(w.app.composer.text()).toBe("my draft")
  expect(w.app.quit).toBe(false)
  expect(w.app.cards).toHaveLength(1)
})

test("a paste goes into a question's Other answer being typed, as one line", async () => {
  w = await world()
  type(w.app, "draft")
  serverSays(w, {
    kind: "question",
    request_id: "q9",
    questions: [{ question: "Which?", header: "Pick", multi_select: false, options: [{ label: "A", description: "" }] }],
  })
  w.advance(GUARD_MS)
  press(w.app, "down")
  press(w.app, "enter")
  const card = w.app.cards[0]!
  if (card.kind !== "questions") throw new Error("not a question card")
  expect(card.questions.typing).toBe("")
  w.app.pasted("two\nlines\x07")
  expect(card.questions.typing).toBe("two lines")
  expect(w.app.composer.text()).toBe("draft")
})

test("a paste into a question's Other does not hold its Enter, as typed characters do not", async () => {
  w = await world()
  serverSays(w, {
    kind: "question",
    request_id: "q9",
    questions: [{ question: "Which?", header: "Pick", multi_select: false, options: [{ label: "A", description: "" }] }],
  })
  w.advance(GUARD_MS)
  press(w.app, "down")
  press(w.app, "enter")
  w.app.pasted("deep blue")
  press(w.app, "enter")
  await waitFor(() => w.app.cards.length === 0, "the answer")
})

// An approval answered in another window stayed open in this one.
test("an approval answered elsewhere leaves this window", async () => {
  w = await world()
  await approval(w)
  serverSays(w, { kind: "approval_resolved", request_id: "r1" })
  expect(w.app.cards).toEqual([])
})

// Two running Bash calls, one asking: only that one is marked as waiting.
test("only the tool call an approval is about shows as waiting", async () => {
  w = await world()
  serverSays(w, { kind: "user", text: "run both" })
  serverSays(w, { kind: "tool_call", id: "b1", name: "Bash", input: { command: "ls" } })
  serverSays(w, { kind: "tool_call", id: "b2", name: "Bash", input: { command: "rm -rf build" } })
  serverSays(w, { kind: "approval_needed", request_id: "r9", tool: "Bash", input: { command: "rm -rf build" }, tool_use_id: "b2" })
  const { frameText, screen } = await import("../src/ui/screen")
  const text = frameText(screen(w.app, 100, 40))
  expect(text.filter((t) => t.includes("waiting for you"))).toHaveLength(1)
  expect(text.find((t) => t.includes("waiting for you"))).toContain("rm -rf build")
})

// The owner: in a narrow window the input box split words across rows.
test("the input box wraps a long message by word in a narrow window", async () => {
  w = await world()
  type(w.app, "please implement the evaluations from bunsen-cli and do the research")
  const { frameText, screen } = await import("../src/ui/screen")
  const rows = frameText(screen(w.app, 40, 24))
  const box = rows.filter((r) => r.startsWith("│")).map((r) => r.slice(4, -1).trimEnd())
  expect(box).toEqual(["please implement the evaluations", "from bunsen-cli and do the", "research"])
})

// The TUI kept the first id it saw, so the exit line named an id the
// chat no longer had if Claude resumed it under a new one.
test("the chat's id is the one Claude started with last", async () => {
  w = await world()
  serverSays(w, { kind: "started", session_id: "old-id", model: "m", cwd: "/w", tools: [], mcp_servers: [], slash_commands: [] })
  serverSays(w, { kind: "started", session_id: "new-id", model: "m", cwd: "/w", tools: [], mcp_servers: [], slash_commands: [] })
  expect(w.app.session!.chat_id).toBe("new-id")
})

// Staging's guard: a key meant for the input, or a reflex Enter as the
// card shows, never answers it.
describe("the approval guard", () => {
  /** A world on a clock the test moves. */
  async function guarded() {
    const clock = { t: 1_000_000 }
    w = await world(undefined, undefined, { now: () => clock.t })
    type(w.app, "create a file")
    press(w.app, "enter")
    await waitFor(() => w.app.cards.length > 0, "the approval")
    w.app.changed()
    return clock
  }

  test("ctrl+enter steers the kept draft while the guard runs", async () => {
    const clock = await guarded()
    clock.t += 100
    w.app.composer.set("use the docs folder")
    press(w.app, key("enter", { ctrl: true }))
    await waitFor(() => sent(w, "session.send").length === 2, "the steered message")
    const steered = sent(w, "session.send")[1] as Extract<ClientMessage, { type: "session.send" }>
    expect([steered.text, steered.steer]).toEqual(["use the docs folder", true])
    expect(sent(w, "session.approve")).toEqual([])
    expect(w.app.cards.length).toBe(1)
  })

  test("answer keys do nothing for a second after the card shows", async () => {
    const clock = await guarded()
    clock.t += 500
    for (const k of ["enter", "escape"] as const) press(w.app, k)
    for (const c of "yne1") press(w.app, char(c))
    expect(w.app.cards).toHaveLength(1)
    expect(w.app.editing).toBeUndefined()
    expect(sent(w, "session.approve")).toEqual([])
    // The swallowed y, n, e and 1 did not restart it: a second after the card showed, y allows.
    clock.t += 499
    press(w.app, char("y"))
    expect(w.app.cards).toHaveLength(1)
    clock.t += 1
    press(w.app, char("y"))
    expect(w.app.cards).toEqual([])
    await waitFor(() => sent(w, "session.approve").length > 0, "the answer")
    expect(sent(w, "session.approve")[0]).toMatchObject({ decision: "allow" })
  })

  test("each typed character holds the answer keys for another second", async () => {
    const clock = await guarded()
    clock.t += 1500
    // Typing "only" as the card shows: the y does not allow.
    for (const c of "only") {
      press(w.app, char(c))
      clock.t += 300
    }
    expect(w.app.cards).toHaveLength(1)
    press(w.app, "enter")
    expect(w.app.cards).toHaveLength(1)
    clock.t += 1000
    // The arrows still move; Enter then answers.
    press(w.app, "down")
    expect(w.app.cardChoice).toBe(1)
    press(w.app, "enter")
    await waitFor(() => sent(w, "session.approve").length > 0, "the answer")
    expect(sent(w, "session.approve")[0]).toMatchObject({ decision: "deny" })
  })

  // A key held back by paste detection was judged when it was handed on,
  // up to GAP_MS later: a y pressed just before the guard ended allowed.
  test("a key held by paste detection is judged by when it was pressed", async () => {
    const clock = await guarded()
    clock.t += GUARD_MS - 5
    w.app.input(char("y"))
    clock.t += GAP_MS + 1
    w.app.tick()
    expect(w.app.cards).toHaveLength(1)
    w.app.input(char("y"))
    clock.t += GAP_MS + 1
    w.app.tick()
    expect(w.app.cards).toEqual([])
  })

  test("the options dim while the guard holds", async () => {
    const clock = await guarded()
    const options = (now: number) =>
      screen(w.app, 80, 30, now)
        .bottom.flat()
        .filter((s) => s.text.includes("Yes") || s.text.includes("No, and"))
    expect(w.app.guardLeft()).toBe(1000)
    expect(options(clock.t).every((s) => s.style?.fg === "t4")).toBe(true)
    clock.t += 1000
    expect(w.app.guardLeft()).toBe(0)
    expect(options(clock.t).some((s) => s.style?.fg === "t4")).toBe(false)
  })

  test("pressing an answer key again answers once the guard ends: swallowed keys do not hold it", async () => {
    const clock = await guarded()
    for (let i = 0; i < 5; i++) {
      press(w.app, char("y"))
      clock.t += 200
    }
    expect(w.app.cards).toHaveLength(1)
    press(w.app, char("y"))
    expect(w.app.cards).toEqual([])
  })

  test("a paste or a backspace is typing too: it holds the guard", async () => {
    w = await world()
    serverSays(w, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "ls" } })
    w.advance(500)
    // A paste is typing, but it does not go into the composer the card hides.
    w.app.pasted("more")
    expect(w.app.composer.isEmpty()).toBe(true)
    w.advance(600)
    press(w.app, char("y"))
    expect(w.app.cards).toHaveLength(1)
    w.advance(400)
    press(w.app, "backspace")
    w.advance(GUARD_MS - 1)
    press(w.app, char("y"))
    expect(w.app.cards).toHaveLength(1)
    w.advance(1)
    press(w.app, char("y"))
    expect(w.app.cards).toEqual([])
  })

  // A paste went into the hidden composer, never into the question's Other.
  test("a paste goes into a question's Other while it is typed, as one line", async () => {
    w = await world()
    type(w.app, "ask me")
    press(w.app, "enter")
    await waitFor(() => w.app.cards.length > 0, "the question")
    w.advance(GUARD_MS)
    press(w.app, "down")
    press(w.app, "down")
    press(w.app, "enter")
    const card = w.app.cards[0]!
    expect(card.kind === "questions" && card.questions.typing).toBe("")
    w.app.pasted("deep\r\nblue\x1b")
    expect(card.kind === "questions" && card.questions.typing).toBe("deep blue")
    expect(w.app.composer.text()).toBe("")
  })

  // G1: a card under the picker was past its guard when the picker closed.
  test("a card that arrives under the picker waits out its guard once the picker closes", async () => {
    w = await world()
    press(w.app, ctrl("r"))
    await waitFor(() => w.app.picker !== undefined, "the picker")
    serverSays(w, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "ls" } })
    w.advance(5 * GUARD_MS)
    press(w.app, "escape")
    expect(w.app.picker).toBeUndefined()
    press(w.app, "enter")
    press(w.app, char("y"))
    expect(w.app.cards).toHaveLength(1)
    w.advance(GUARD_MS)
    press(w.app, char("y"))
    expect(w.app.cards).toEqual([])
  })

  test("the / menu's Enter waits out the guard after a card closes", async () => {
    w = await world()
    await waitFor(() => w.app.commands.length > 0, "the commands")
    serverSays(w, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "ls" } })
    w.app.composer.set("/mod")
    w.advance(5 * GUARD_MS)
    press(w.app, char("y"))
    expect(w.app.cards).toEqual([])
    expect(w.app.menu()?.map((c) => c.name)).toEqual(["model", "mode"])
    press(w.app, "enter")
    expect(w.app.composer.text()).toBe("/mod")
    w.advance(GUARD_MS)
    press(w.app, "enter")
    expect(w.app.composer.text()).not.toBe("/mod")
  })

  // G2: Esc out of editing brought the card back with no guard.
  test("leaving e-editing shows the card under a fresh guard", async () => {
    w = await world()
    await approval(w)
    press(w.app, char("e"))
    w.advance(5 * GUARD_MS)
    press(w.app, "escape")
    expect(w.app.editing).toBeUndefined()
    press(w.app, "enter")
    expect(w.app.cards).toHaveLength(1)
    w.advance(GUARD_MS)
    press(w.app, "enter")
    expect(w.app.cards).toEqual([])
  })

  // G3 and two windows: the top card answered in another window; the next starts on its first option, guarded.
  test("the next card starts on its first option, under its own guard, when the top one is answered elsewhere", async () => {
    w = await world()
    serverSays(w, { kind: "approval_needed", request_id: "a", tool: "Bash", input: { command: "ls" } })
    serverSays(w, { kind: "approval_needed", request_id: "b", tool: "Bash", input: { command: "rm -rf x" } })
    press(w.app, "down")
    expect(w.app.cardChoice).toBe(1)
    w.advance(5 * GUARD_MS)
    serverSays(w, { kind: "approval_resolved", request_id: "a" })
    expect(w.app.cardChoice).toBe(0)
    expect(w.app.guardLeft()).toBe(GUARD_MS)
  })

  test("a question card waits out the guard too", async () => {
    const clock = { t: 1_000_000 }
    w = await world(undefined, undefined, { now: () => clock.t })
    type(w.app, "ask me")
    press(w.app, "enter")
    await waitFor(() => w.app.cards.length > 0, "the question")
    w.app.changed()
    press(w.app, char("1"))
    press(w.app, "enter")
    expect(w.app.cards).toHaveLength(1)
    clock.t += 1000
    press(w.app, char("2"))
    expect(w.app.cards).toEqual([])
    await waitFor(() => sent(w, "session.answer").length > 0, "the answer")
    expect(sent(w, "session.answer")[0]).toMatchObject({ answers: { "Which colour?": "Blue" } })
  })
})

// A6-new-1: `e` put the tool's input over the user's draft, which was lost.
describe("editing an approval's input keeps the draft", () => {
  async function editing() {
    w = await world()
    await approval(w)
    w.app.composer.set("my half-written next message")
    press(w.app, { name: "char", char: "e" })
    expect(w.app.editing).toBe("r1")
    expect(w.app.composer.text()).toContain('"content": "probe\\n"')
  }

  test("Esc leaves editing and the draft comes back", async () => {
    await editing()
    press(w.app, "escape")
    expect(w.app.editing).toBeUndefined()
    expect(w.app.composer.text()).toBe("my half-written next message")
    expect(w.app.cards).toHaveLength(1)
  })

  test("Ctrl+C leaves editing and the draft comes back; the turn goes on", async () => {
    await editing()
    expect(w.app.session?.busy).toBe(true)
    press(w.app, ctrl("c"))
    expect(w.app.editing).toBeUndefined()
    expect(w.app.composer.text()).toBe("my half-written next message")
    expect(w.app.cards).toHaveLength(1)
    await Bun.sleep(20)
    expect(sent(w, "session.interrupt")).toEqual([])
  })

  test("allowing the edited input puts the draft back", async () => {
    await editing()
    w.app.composer.set('{"file_path": "x.txt", "content": "edited"}')
    w.advance(GUARD_MS)
    press(w.app, "enter")
    expect(w.app.composer.text()).toBe("my half-written next message")
    // A second Enter right after does not send the draft mid-turn.
    press(w.app, "enter")
    expect(w.app.composer.text()).toBe("my half-written next message")
    expect(sent(w, "session.send")).toHaveLength(1)
    await waitFor(idle(w), "the turn")
    expect(sent(w, "session.approve")[0]).toMatchObject({ decision: "allow", input: { content: "edited" } })
    expect(w.app.composer.text()).toBe("my half-written next message")
  })

  test("an approval answered elsewhere while editing puts the draft back", async () => {
    await editing()
    serverSays(w, { kind: "approval_resolved", request_id: "r1" })
    expect(w.app.editing).toBeUndefined()
    expect(w.app.composer.text()).toBe("my half-written next message")
  })
})

// The next queued card took the first card's start time.
test("the waiting clock counts from when the card on top came", async () => {
  w = await world()
  serverSays(w, { kind: "approval_needed", request_id: "a", tool: "Bash", input: { command: "ls" } })
  w.advance(5000)
  serverSays(w, { kind: "approval_needed", request_id: "b", tool: "Bash", input: { command: "pwd" } })
  w.advance(3000)
  expect(w.app.waitingFor()).toBe(8000)
  serverSays(w, { kind: "approval_resolved", request_id: "a" })
  expect(w.app.waitingFor()).toBe(3000)
})

// The main turn ending ended an edit of a subagent's card that still waits.
test("the main turn ending keeps an edit of a subagent's approval", async () => {
  w = await world()
  serverSays(w, { kind: "approval_needed", request_id: "s1", tool: "Write", input: { file_path: "x", content: "abc" }, agent_id: "a1" })
  w.advance(5 * GUARD_MS)
  w.app.composer.set("draft")
  press(w.app, char("e"))
  expect(w.app.editing).toBe("s1")
  serverSays(w, { kind: "turn_ended", usage: {}, cost_usd: 0, duration_ms: 1, context_used: 1, context_window: 2 })
  expect(w.app.cards).toHaveLength(1)
  expect(w.app.editing).toBe("s1")
  expect(w.app.composer.text()).toContain('"content": "abc"')
})

// Saying no to one subagent's tool call stopped the main turn and every other subagent.
test("no to a subagent's approval denies it without stopping the turn", async () => {
  w = await world()
  w.app.session!.busy = true
  serverSays(w, { kind: "approval_needed", request_id: "s1", tool: "Bash", input: { command: "ls" }, agent_id: "a1" })
  w.advance(5 * GUARD_MS)
  press(w.app, char("n"))
  await waitFor(() => sent(w, "session.approve").length > 0, "the answer")
  expect(sent(w, "session.approve")[0]).toMatchObject({ request_id: "s1", decision: "deny" })
  // An interrupt would go right after the answer, on the same connection.
  await new Promise((done) => setTimeout(done, 100))
  expect(sent(w, "session.interrupt")).toEqual([])
})

// A cut input (too large to send whole) edited and allowed gave Claude the cut text.
test("e does not edit an approval whose input was cut; y then allow typed allows it", async () => {
  w = await world()
  serverSays(w, { kind: "approval_needed", request_id: "big", tool: "Write", input: { file_path: "x", content: "abc\n[9 more bytes cut]" }, cut: true })
  w.advance(5 * GUARD_MS)
  press(w.app, char("e"))
  expect(w.app.editing).toBeUndefined()
  expect(w.app.composer.isEmpty()).toBe(true)
  expect(w.app.toastText()).toContain("too large to edit")
  expect(w.app.cards).toHaveLength(1)
  press(w.app, char("y"))
  type(w.app, "allow")
  press(w.app, key("enter"))
  await waitFor(() => sent(w, "session.approve").length > 0, "the answer")
  expect(sent(w, "session.approve")[0]).toMatchObject({ request_id: "big", decision: "allow" })
  expect((sent(w, "session.approve")[0] as { input?: unknown }).input).toBeUndefined()
})

describe("every thread, from any window", () => {
  test("a thread another window left waiting shows as N need you, here and in a window on no thread", async () => {
    w = await world()
    const { Client } = await import("../src/connection/client")
    const other = await Client.connect(w.address)
    try {
      const { session } = await other.request({ type: "session.open", cwd: "/work/demo" })
      await waitFor(() => w.app.threads.has(session.session_id), "the other window's thread")
      expect(w.app.needYou()).toBe(0)
      await other.request({ type: "session.send", session_id: session.session_id, text: "write it" })
      await waitFor(() => w.app.threads.get(session.session_id)?.waiting === true, "the thread to wait")
      // Its window shows it: the card is that window's to answer.
      expect(w.app.needYou()).toBe(0)
      // The window goes (it quit mid-approval): now nobody would see it.
      await other.request({ type: "session.detach", session_id: session.session_id })
      await waitFor(() => w.app.needYou() === 1, "the thread to need you")
      expect(frameText(screen(w.app, 100, 30, 1_000_000)).join("\n")).toContain("◆ 1 need you")
      // A window that comes later hears of it at once, and counts it too.
      let asked = ""
      const late = await Client.connect(w.address)
      const lateApp = new App(late, { cwd: "/work/demo", version: "0.1.0", now: () => 1_000_000, clipboard: async () => undefined })
      try {
        await waitFor(() => lateApp.needYou() === 1, "the late window's count")
      // The thread it waits on is its own once it shows it: no count.
      await lateApp.openSession(session.session_id)
      expect(lateApp.needYou()).toBe(0)
      expect(lateApp.cards.length).toBe(1)
      const card = lateApp.cards[0]!
      if (card.kind === "approval") asked = card.requestId
      } finally {
        late.close()
      }
      // An interrupt is held for the open approval: the thread still needs you.
      await other.request({ type: "session.interrupt", session_id: session.session_id })
      // Answered, nobody waits.
      await other.request({ type: "session.approve", session_id: session.session_id, request_id: asked, decision: "allow" })
      await waitFor(() => w.app.needYou() === 0, "the count to go")
      expect(frameText(screen(w.app, 100, 30, 1_000_000)).join("\n")).not.toContain("need you")
    } finally {
      other.close()
    }
  })

  // T4a-6: the count could not be acted on. ctrl+n opens the thread that
  // has waited longest, its card and all.
  test("ctrl+n opens the thread that needs you", async () => {
    w = await world()
    const { Client } = await import("../src/connection/client")
    const other = await Client.connect(w.address)
    try {
      press(w.app, ctrl("n"))
      expect(w.app.toastText()).toContain("No other thread")
      const { session } = await other.request({ type: "session.open", cwd: "/work/demo" })
      await other.request({ type: "session.send", session_id: session.session_id, text: "write it" })
      await other.request({ type: "session.detach", session_id: session.session_id })
      await waitFor(() => w.app.needYou() === 1, "the thread to need you")
      expect(frameText(screen(w.app, 100, 30, 1_000_000)).join("\n")).toContain("◆ 1 need you ctrl+n")
      press(w.app, ctrl("n"))
      await waitFor(() => w.app.session?.session_id === session.session_id, "the switch")
      expect(w.app.cards).toHaveLength(1)
      expect(w.app.needYou()).toBe(0)
    } finally {
      other.close()
    }
  })

  test("the need-you count names ctrl+n, even with agents.threads bound", async () => {
    w = await world({ ...demo, ui: [{ kind: "keys", bindings: [{ key: "ctrl+g", description: "threads" }, { key: "ctrl+b", description: "threads", action: "agents.threads" }] }] })
    await waitFor(() => w!.app.bindings.length > 0, "the bindings")
    const { Client } = await import("../src/connection/client")
    const other = await Client.connect(w.address)
    try {
      const { session } = await other.request({ type: "session.open", cwd: "/work/demo" })
      await other.request({ type: "session.send", session_id: session.session_id, text: "write it" })
      await other.request({ type: "session.detach", session_id: session.session_id })
      await waitFor(() => w!.app.needYou() === 1, "the thread to need you")
      expect(frameText(screen(w.app, 100, 30, 1_000_000)).join("\n")).toContain("◆ 1 need you ctrl+n")
    } finally {
      other.close()
    }
  })

  test("a dormant thread stays in the store and needs nobody", async () => {
    w = await world()
    const { Client } = await import("../src/connection/client")
    const other = await Client.connect(w.address)
    try {
      const { session } = await other.request({ type: "session.open", cwd: "/work/demo" })
      await waitFor(() => w.app.threads.has(session.session_id), "the thread")
      w.server.record(session.session_id, { dormant: true, waiting: true })
      await waitFor(() => w.app.threads.get(session.session_id)?.dormant === true, "the dormant record")
      expect(w.app.needYou()).toBe(0)
    } finally {
      other.close()
    }
  })

  test("a closed thread leaves the store of every window", async () => {
    w = await world()
    const { Client } = await import("../src/connection/client")
    const other = await Client.connect(w.address)
    try {
      const { session } = await other.request({ type: "session.open", cwd: "/work/demo" })
      await waitFor(() => w.app.threads.has(session.session_id), "the thread")
      await other.request({ type: "session.close", session_id: session.session_id })
      await waitFor(() => !w.app.threads.has(session.session_id), "the thread to go")
      expect(w.app.threads.has(w.app.session!.session_id)).toBe(true)
    } finally {
      other.close()
    }
  })

  test("leaving a fresh chat another window is on keeps it: the server decides", async () => {
    w = await world()
    const { Client } = await import("../src/connection/client")
    const other = await Client.connect(w.address)
    try {
      const first = w.app.session!.session_id
      await other.request({ type: "session.open", session_id: first, cwd: "/work/demo" })
      await w.app.open()
      expect(sent(w, "session.close")).toEqual([])
      // Still there, for the other window.
      await waitFor(() => w.app.threads.get(first)?.attached_clients === 1, "the window to be off it")
      const { sessions } = await other.request({ type: "sessions.list" })
      expect(sessions.some((s) => s.session_id === first)).toBe(true)
    } finally {
      other.close()
    }
  })
})

test("the folder is shortened to ~ only inside the home folder, not in a sibling named like it", async () => {
  w = await world(undefined, "/work/demo", { home: "/work/de" })
  expect(w.app.folder()).toBe("/work/demo")
  await w.close()
  w = await world(undefined, "/work/demo", { home: "/work/" })
  expect(w.app.folder()).toBe("~/demo")
  await w.close()
  w = await world(undefined, "/work/demo", { home: "/work/demo" })
  expect(w.app.folder()).toBe("~")
})

// Issue #290: a plugin installed while H7 ran said "scripts reloaded", but
// its commands were not in the `/` menu until the chat was opened again.
test("when the scripts reload, the commands are listed again", async () => {
  const commands: import("../src/protocol").Command[] = []
  w = await world({ ...demo, commands })
  await waitFor(() => w.app.commands.length > 0, "the commands")
  commands.push({ name: "celebrate", description: "A popup that sparkles", source: "script", runs: true })
  // A reload sends the folder's theme, motion, keys and words again.
  w.server.ui({ kind: "keys", bindings: [] }, w.app.session!.session_id)
  await waitFor(() => w.app.commands.some((c) => c.name === "celebrate"), "the new command")
})

// R5 round 6: a message given back with its send_id lost it when the
// command it is ran again failed: the next try went with a new id, though
// the first may have reached Claude.
test("a command given back keeps its send_id when running it again fails", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  w.server.refuseSends = 1
  type(w.app, "/nope do it")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "/nope do it", "the message back in the input")
  w.server.refuseCommands = 1
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sent(w, "command.run").length === 2, "the second try")
  await waitFor(() => w.app.composer.text() === "/nope do it", "the message back again")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 2, "the third try")
  const ids = sent(w, "session.send").map((m) => (m as Send).send_id)
  expect(ids[1]).toBe(ids[0])
})

// R5 round 6: the reply and an `ended` read in one chunk: `ended` was
// handled first, before the message was followed, so it never came back.
test("a message not with Claude yet comes back if Claude stops in the same read as the reply", async () => {
  w = await world()
  w.server.holdSends = 1
  w.server.withReply = [{ kind: "ended", reason: "claude stopped" }]
  type(w.app, "hello there")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "hello there", "the message back in the input")
  const first = sent(w, "session.send")[0] as Send
  w.server.receipt(w.app.session!.session_id, first.send_id!, undefined)
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 2, "the second send")
  expect((sent(w, "session.send")[1] as Send).send_id).toBe(first.send_id)
})

// R5 round 6: a first reply of `unknown` (Claude stopped as it went) did
// nothing: no message back, no warning.
test("a message Claude may not have had comes back with a warning", async () => {
  w = await world()
  const id = w.app.session!.session_id
  type(w.app, "hello there")
  const app = w.app as unknown as { server: { request: (r: unknown) => Promise<unknown> } }
  const real = app.server.request.bind(app.server)
  app.server.request = async (r: unknown) =>
    (r as { type: string }).type === "session.send" ? { send_id: (r as Send).send_id, state: "unknown" } : real(r)
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "hello there", "the message back in the input")
  expect(w.app.toastText()).toContain("may not have reached Claude")
  expect(w.app.session!.session_id).toBe(id)
})

// R5 round 6: a message sent again and found queued was only toasted: if
// Claude then stopped, it was lost. On v2 the server's queue keeps it
// (paused, across a restart too): back in the input, it would go twice.
test("a message found queued again stays the server queue's if Claude stops", async () => {
  w = await world()
  const id = w.app.session!.session_id
  w.server.refuseSends = 1
  type(w.app, "hello there")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "hello there", "the message back in the input")
  const first = sent(w, "session.send")[0] as Send
  w.server.receipt(id, first.send_id!, "queued")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => w.app.toastText()?.includes("queued") === true, "the reply")
  expect(w.app.composer.isEmpty()).toBe(true)
  w.server.play(id, { kind: "ended", reason: "claude stopped" })
  await waitFor(() => w.app.session?.busy === false, "the stop")
  await Bun.sleep(30)
  expect(w.app.composer.isEmpty()).toBe(true)
})

// R5 round 6: a queued message was taken as with Claude when any message
// of the same text started a turn, another window's too. On v2 a queued
// one is the server's queue's: another window's turn, and Claude
// stopping, leave it there, never back in the input (it would go twice).
test("a queued message is the server queue's, whatever another window's turn says", async () => {
  w = await world()
  const id = w.app.session!.session_id
  w.server.record(id, { busy: true })
  w.app.session!.busy = true
  type(w.app, "hello there")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  await Bun.sleep(30)
  // Another window's message, of the same text.
  w.server.play(id, { kind: "user", text: "hello there", send_id: "someone-else" })
  w.server.play(id, { kind: "ended", reason: "claude stopped" })
  await Bun.sleep(80)
  expect(w.app.composer.isEmpty()).toBe(true)
  expect(sent(w, "session.send").length).toBe(1)
})

test("typing allow fast enough to come as a paste still fills the field", async () => {
  w = await world()
  let now = 0
  Object.assign(w.app, { now: () => now })
  const app = w.app as unknown as { event(m: { type: "event"; session_id: string; seq: number; event: unknown }): void }
  app.event({ type: "event", session_id: w.app.session!.session_id, seq: 1, event: { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "x" }, cut: true, always: "x", always_scopes: ["session"] } })
  now += 5 * GUARD_MS
  w.app.input({ name: "char", char: "1" })
  now += 200
  w.app.tick()
  const card = w.app.cards[0] as { confirm?: { typed: string } }
  expect(card.confirm?.typed).toBe("")
  for (const c of "allow") {
    w.app.input({ name: "char", char: c })
    now += 1
  }
  now += 200
  w.app.tick()
  expect(card.confirm?.typed).toBe("allow")
})

// Two claude: rows, one name the start of the other: in the menu the
// longer one comes first (the user's group is before the project's).
const prefixed = (extra: Partial<typeof demo> = {}) => ({
  ...demo,
  ...extra,
  commands: [
    { name: "claude:deploy", description: "The user's", source: "user" as const, runs: true, sends: "deploy" },
    { name: "claude:dep", description: "The project's", source: "project" as const, runs: true, sends: "dep" },
  ] as Command[],
})

test("a claude: name that did not send is sent again as typed, not as the first row", async () => {
  const script = prefixed({ refuseSend: ["/claude:dep"] })
  w = await world(script)
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/claude:dep")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "/claude:dep", "the text back in the input")
  expect(w.app.menu()![w.app.menuSelected]!.name).toBe("claude:dep")
  script.refuseSend = []
  // A draft put back waits out the guard before Enter sends it.
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 2, "the second send")
  expect(sent(w, "session.send").map((m) => ("text" in m ? m.text : undefined))).toEqual(["/claude:dep", "/claude:dep"])
})

// The list moves while the send is out: /claude:dep's row is gone, and
// the first row (/claude:deploy) is not highlighted in its place.
test("a send that failed after its row went highlights none: Enter sends what is typed", async () => {
  const script = prefixed({ refuseSend: ["/claude:dep"] })
  w = await world(script)
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/claude:dep")
  w.server.slow.set("session.send", 300)
  press(w.app, "enter")
  script.commands = script.commands!.filter((c) => c.name !== "claude:dep")
  await w.app.refreshCommands()
  await waitFor(() => w.app.composer.text() === "/claude:dep", "the text back in the input")
  expect(w.app.menu()!.map((c) => c.name)).toEqual(["claude:deploy"])
  expect(w.app.menuSelected).toBe(-1)
  script.refuseSend = []
  // A draft put back waits out the guard before Enter sends it.
  w.advance(GUARD_MS)
  w.server.slow.delete("session.send")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 2, "the second send")
  expect(sent(w, "session.send").map((m) => ("text" in m ? m.text : undefined))).toEqual(["/claude:dep", "/claude:dep"])
})

// /claude:status-all is listed first; typed in full, /claude:status comes
// first. Picked while the link is down, the highlight follows the name.
test("a row picked while reconnecting stays highlighted by name, not by its old place", async () => {
  w = await world({
    ...demo,
    commands: [
      { name: "claude:status-all", description: "All", source: "project", runs: true, sends: "status-all" },
      { name: "claude:status", description: "One", source: "project", runs: true, sends: "status" },
    ] as Command[],
  })
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/claude:stat")
  expect(w.app.menu()!.map((c) => c.name)).toEqual(["claude:status-all", "claude:status"])
  press(w.app, "down")
  press(w.app, "down")
  Object.assign(w.app, { reconnecting: true })
  press(w.app, "enter")
  expect(w.app.composer.text()).toBe("/claude:status")
  expect(w.app.menu()![w.app.menuSelected]!.name).toBe("claude:status")
  Object.assign(w.app, { reconnecting: false })
  await w.app.refreshCommands()
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "/claude:status" })
})

// The plugins were busy once (a script running): the list comes a moment
// later, with no error.
test("a busy command list is asked for again, without an error", async () => {
  w = await world({ ...demo, busyLists: 1 })
  await waitFor(() => w.app.commands.length > 0, "the commands")
  expect(sent(w, "commands.list").length).toBe(2)
  expect(hasText(w.app, "could not list commands")).toBe(false)
})

test("a command pasted in full is highlighted, not the first row", async () => {
  w = await world(prefixed())
  await waitFor(() => w.app.commands.length > 0, "the commands")
  w.app.pasted("/claude:dep")
  expect(w.app.menu()![w.app.menuSelected]!.name).toBe("claude:dep")
})

test("while the link is down, the list keeps the meaning it came with: a shadowed row is not picked", async () => {
  w = await world({
    ...demo,
    commands: [{ name: "status", description: "Claude's status", source: "user", runs: false }],
  })
  await waitFor(() => w.app.commands.length > 0, "the commands")
  // Down: the link grants nothing, but the list is still the new server's.
  Object.assign(w.client, { caps: [] })
  expect(w.app.claudePicks()).toBe(false)
  type(w.app, "/status")
  press(w.app, "down")
  press(w.app, "tab")
  expect(w.app.toastText()).toContain("shadowed")
  expect(w.app.composer.text()).toBe("/status")
})

// A script's /review is gone: Claude's /claude:review is /review again,
// and no longer matches what is typed.
test("a new list without the highlighted row keeps what is typed: Enter does not pick a longer name", async () => {
  const script = {
    ...demo,
    commands: [
      { name: "claude:review", description: "Review", source: "project", runs: true, sends: "review" },
      { name: "claude:review-all", description: "Review all", source: "project", runs: true, sends: "review-all" },
    ] as Command[],
  }
  w = await world(script)
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/claude:review")
  expect(w.app.menu()![w.app.menuSelected]!.name).toBe("claude:review")
  script.commands = [
    { name: "review", description: "Review", source: "project", runs: true },
    { name: "claude:review-all", description: "Review all", source: "project", runs: true, sends: "review-all" },
  ]
  await w.app.refreshCommands()
  expect(w.app.menu()!.map((c) => c.name)).toEqual(["claude:review-all"])
  // The list comes again (a script's keys, a thread started): still none.
  await w.app.refreshCommands()
  expect(w.app.menuSelected).toBe(-1)
  // No row highlighted: Enter sends what is typed (Tab would complete the first row).
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "/claude:review" })
})

// The server could not name Claude's /status claude:status (a real
// command has that name): it marks the row to be picked, as typed.
test("Claude's row whose claude: name is taken is reached by picking it", async () => {
  w = await world({
    ...demo,
    commands: [
      { name: "status", description: "Claude's status", source: "claude", runs: false, sends: "status" },
      { name: "claude:status", description: "A skill", source: "skill", runs: true },
    ],
  })
  await waitFor(() => w.app.commands.length > 0, "the commands")
  expect(w.app.claudePicks()).toBe(false)
  type(w.app, "/status")
  press(w.app, "down")
  expect(w.app.menu()![w.app.menuSelected]!.source).toBe("claude")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "/status" })
  expect(sent(w, "command.run")).toEqual([])
  // Typed, the name runs the plugin's.
  type(w.app, "/status")
  press(w.app, "enter")
  await waitFor(() => sent(w, "command.run").length === 1, "the command")
  expect(sent(w, "command.run")[0]).toMatchObject({ name: "status" })
})

// Claude's /status, picked under a real /claude:status: sent again after a
// failed send or recalled from history, it still goes to Claude.
const takenName = (extra: Partial<typeof demo> = {}) => ({
  ...demo,
  ...extra,
  commands: [
    { name: "status", description: "Claude's status", source: "claude", runs: false, sends: "status" },
    { name: "claude:status", description: "A skill", source: "skill", runs: true },
  ] as Command[],
})

test("a picked Claude row is sent to Claude again after a failed send and on recall", async () => {
  const script = takenName({ refuseSend: ["/status"] })
  w = await world(script)
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/status")
  press(w.app, "down")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "/status", "the text back in the input")
  expect(w.app.menu()![w.app.menuSelected]!.source).toBe("claude")
  script.refuseSend = []
  // A draft put back waits out the guard before Enter sends it.
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 2, "the second send")
  press(w.app, "up")
  expect(w.app.composer.text()).toBe("/status")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 3, "the recalled send")
  expect(sent(w, "session.send").map((m) => ("text" in m ? m.text : undefined))).toEqual(["/status", "/status", "/status"])
  expect(sent(w, "command.run")).toEqual([])
})

// Back after a failed send, "/status" with Claude's row picked: arguments
// typed after it keep the pick; a changed name drops it.
test("arguments added to a restored Claude pick keep it", async () => {
  const script = takenName({ refuseSend: ["/status"] })
  w = await world(script)
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/status")
  press(w.app, "down")
  press(w.app, "enter")
  await waitFor(() => w.app.composer.text() === "/status", "the text back in the input")
  type(w.app, " now")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 2, "the second send")
  expect(sent(w, "session.send")[1]).toMatchObject({ text: "/status now" })
  expect(sent(w, "command.run")).toEqual([])
})

// Tab completes /claude:review; Delete takes the space after it: the menu
// opens again on the row typed in full, not on the old index.
test("Delete highlights the command typed in full, as typing does", async () => {
  w = await world({
    ...demo,
    commands: [
      { name: "claude:rev", description: "Rev", source: "user", runs: true, sends: "rev" },
      { name: "claude:revert", description: "Revert", source: "user", runs: true, sends: "revert" },
      { name: "claude:review", description: "Review", source: "project", runs: true, sends: "review" },
      { name: "claude:review-all", description: "Review all", source: "project", runs: true, sends: "review-all" },
    ] as Command[],
  })
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/claude:rev")
  const menu = w.app.menu()!
  expect(menu.length).toBe(4)
  while (menu[w.app.menuSelected]!.name !== "claude:review") press(w.app, "down")
  expect(w.app.menuSelected).toBe(2)
  press(w.app, "tab")
  expect(w.app.composer.text()).toBe("/claude:review ")
  press(w.app, "left")
  press(w.app, "delete")
  expect(w.app.menu()!.map((c) => c.name)).toEqual(["claude:review", "claude:review-all"])
  expect(w.app.menu()![w.app.menuSelected]!.name).toBe("claude:review")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "/claude:review" })
})

test("the server sends Claude a claude: name as /name, and refuses a built-in's", async () => {
  w = await world(shadowedStatus)
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/claude:status now")
  press(w.app, "enter")
  await waitFor(() => w.app.transcript.items.some((i) => i.kind === "user"), "the message")
  expect(w.app.transcript.items.find((i) => i.kind === "user")).toEqual({ kind: "user", text: "/status now" })
  await waitFor(idle(w), "the turn")
  type(w.app, "/claude:help")
  press(w.app, "enter")
  await waitFor(() => hasText(w.app, "stands in for Claude's"), "the refusal")
  expect(w.app.composer.text()).toBe("/claude:help")
})

test("in a narrow window a long tag gives way: the highlighted name stays", async () => {
  w = await world({
    ...demo,
    commands: [
      { name: "claude:security-review", description: "Review", source: "skill", detail: "project", runs: true, sends: "security-review" },
    ],
  })
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/claude:sec")
  press(w.app, "down")
  const rows = frameText(screen(w.app, 40, 24))
  const row = rows.find((r) => r.includes("▌"))
  expect(row).toContain("/claude:security-review")
  expect(row).toContain("sends /")
})

// Claude's /review: no plugin shadows it, so it is listed as /review and
// /claude:review has no row; /claude:review-all has one. Typed in full,
// Enter sends /claude:review, not the longer row.
test("a claude: name typed in full highlights no longer row: Enter sends it as typed", async () => {
  w = await world({
    ...demo,
    commands: [
      { name: "review", description: "Review", source: "project", runs: true },
      { name: "claude:review-all", description: "Review all", source: "project", runs: true, sends: "review-all" },
    ] as Command[],
  })
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/claude:review")
  expect(w.app.menu()!.map((c) => c.name)).toEqual(["claude:review-all"])
  expect(w.app.menuSelected).toBe(-1)
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "/claude:review" })
})

// Before the CLI reports /review, /claude:review has no row and
// /claude:review-all has one: typed in full, Enter still sends it as typed.
test("a claude: name the CLI has not reported yet highlights no longer row", async () => {
  w = await world({
    ...demo,
    commands: [{ name: "claude:review-all", description: "Review all", source: "project", runs: true, sends: "review-all" }] as Command[],
  })
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/claude:review")
  expect(w.app.menuSelected).toBe(-1)
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "/claude:review" })
})

// The server reads `/claude:` in any case: /Claude:usage 3 goes out as
// typed, and the server sends Claude /usage 3.
test("a claude: name typed in another case is sent as typed", async () => {
  w = await world({
    ...demo,
    commands: [
      { name: "claude:usage", description: "Usage", source: "project", runs: true, sends: "usage" },
      { name: "usage", description: "Mine", source: "script", detail: "mine.luau", runs: true },
    ] as Command[],
  })
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/Claude:usage 3")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "/Claude:usage 3" })
})

// In another case too, a claude: name with no row of its own highlights no longer row.
test("a claude: name typed in another case with no row highlights nothing", async () => {
  w = await world({
    ...demo,
    commands: [{ name: "claude:review-all", description: "Review all", source: "project", runs: true, sends: "review-all" }] as Command[],
  })
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/Claude:review")
  expect(w.app.menuSelected).toBe(-1)
})

// A script's claude:Review and Claude's renamed claude:review: the server
// tells them apart by case, and so does the highlight.
test("a name typed in the same case as a row is highlighted over one in another case", async () => {
  w = await world({
    ...demo,
    commands: [
      { name: "claude:Review", description: "Mine", source: "script", detail: "mine.luau", runs: true },
      { name: "claude:review", description: "Review", source: "project", runs: true, sends: "review" },
    ] as Command[],
  })
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/claude:review")
  expect(w.app.menu()![w.app.menuSelected]).toMatchObject({ name: "claude:review", source: "project" })
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "/claude:review" })
  expect(sent(w, "command.run")).toEqual([])
})

// The server sends `/claude:review` to Claude, not to a script whose name
// differs only in case: with only that script listed, none is highlighted.
test("a claude: name typed in another case than the only row highlights none", async () => {
  w = await world({
    ...demo,
    commands: [{ name: "claude:Review", description: "Mine", source: "script", detail: "mine.luau", runs: true }] as Command[],
  })
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/claude:review")
  expect(w.app.menuSelected).toBe(-1)
  press(w.app, "enter")
  await waitFor(() => sent(w, "command.run").length === 1, "the command")
  expect(sent(w, "command.run")[0]).toMatchObject({ name: "claude:review" })
})

test("Tab completes a partial claude: name to the first row", async () => {
  w = await world({
    ...demo,
    commands: [
      { name: "claude:review", description: "Review", source: "project", runs: true, sends: "review" },
      { name: "claude:review-all", description: "Review all", source: "project", runs: true, sends: "review-all" },
    ] as Command[],
  })
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/claude:rev")
  expect(w.app.menuSelected).toBe(-1)
  press(w.app, "tab")
  expect(w.app.composer.text()).toBe("/claude:review ")
})

// /claude:review highlighted, then an approval card hides the menu while
// a new list drops the row: back, the highlight is not on /claude:review-all.
test("a new list while a card shows does not move the highlight to another row", async () => {
  const script = {
    ...demo,
    commands: [
      { name: "claude:review", description: "Review", source: "project", runs: true, sends: "review" },
      { name: "claude:review-all", description: "Review all", source: "project", runs: true, sends: "review-all" },
    ] as Command[],
  }
  w = await world(script)
  await waitFor(() => w.app.commands.length > 0, "the commands")
  await approval(w)
  w.app.composer.set("/claude:review")
  w.app.menuSelected = 0
  script.commands = script.commands.filter((c) => c.name !== "claude:review")
  await w.app.refreshCommands()
  press(w.app, { name: "char", char: "y" })
  expect(w.app.cards).toEqual([])
  expect(w.app.menu()!.map((c) => c.name)).toEqual(["claude:review-all"])
  expect(w.app.menuSelected).toBe(-1)
})

// An unlisted /claude:x asks command.run first; a listed claude: row
// typed after it waits for it rather than overtaking it.
test("a listed claude: row sent after an unlisted claude: name goes after it", async () => {
  w = await world({ ...shadowedStatus, runDelay: 100 })
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/claude:other")
  press(w.app, "enter")
  type(w.app, "/claude:status")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 2, "both sends")
  expect(sent(w, "session.send").map((m) => ("text" in m ? m.text : undefined))).toEqual(["/claude:other", "/claude:status"])
  expect(sent(w, "command.run")).toMatchObject([{ name: "claude:other" }])
})

// Picked as Claude's on an older server, "/status now" is reconnected to
// a newer one: it takes the claude: name, not the plugin's /status.
test("a Claude pick from an older server takes its claude: name on a newer one", async () => {
  w = await world({ ...shadowedStatus, without: ["commands.claude"] })
  await waitFor(() => w.app.commands.length > 0, "the commands")
  expect(w.app.claudePicks()).toBe(true)
  type(w.app, "/status")
  press(w.app, "down")
  expect(w.app.menu()![w.app.menuSelected]!.source).toBe("claude")
  press(w.app, "tab")
  type(w.app, "now")
  // The newer server: it grants commands.claude and lists claude:status.
  const connections = (w.server as unknown as { connections: Set<{ caps?: string[] }> }).connections
  for (const c of connections) c.caps = [...(c.caps ?? []), "commands.claude"]
  Object.assign(w.client, { caps: [...w.client.caps, "commands.claude"] })
  await w.app.refreshCommands()
  expect(w.app.claudePicks()).toBe(false)
  expect(w.app.composer.text()).toBe("/claude:status now")
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 1, "the send")
  expect(sent(w, "session.send")[0]).toMatchObject({ text: "/claude:status now" })
  expect(sent(w, "command.run")).toEqual([])
})

// "/status", Claude's row picked, waits while an approval's input is
// edited: back in the input its menu is open, and Enter still sends it to
// Claude rather than running the first row.
test("editing an approval keeps a bare Claude pick highlighted", async () => {
  w = await world(olderServer)
  await waitFor(() => w.app.commands.length > 0, "the commands")
  await approval(w)
  w.app.composer.set("/status")
  Object.assign(w.app, { pickedForClaude: "status" })
  press(w.app, { name: "char", char: "e" })
  expect(w.app.editing).toBe("r1")
  type(w.app, " ")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  expect(w.app.composer.text()).toBe("/status")
  expect(w.app.menu()![w.app.menuSelected]!.source).toBe("claude")
  await waitFor(idle(w), "the turn")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 2, "the send")
  expect(sent(w, "session.send")[1]).toMatchObject({ text: "/status" })
  expect(sent(w, "command.run")).toEqual([])
})

// "/status now", Claude's row picked, waits while an approval's input is
// edited: back in the input, it still goes to Claude.
test("editing an approval keeps the draft's Claude pick", async () => {
  w = await world(olderServer)
  await waitFor(() => w.app.commands.length > 0, "the commands")
  await approval(w)
  w.app.composer.set("/status now")
  Object.assign(w.app, { pickedForClaude: "status" })
  press(w.app, { name: "char", char: "e" })
  expect(w.app.editing).toBe("r1")
  type(w.app, " ")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  expect(w.app.composer.text()).toBe("/status now")
  await waitFor(idle(w), "the turn")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sent(w, "session.send").length === 2, "the send")
  expect(sent(w, "session.send")[1]).toMatchObject({ text: "/status now" })
  expect(sent(w, "command.run")).toEqual([])
})
