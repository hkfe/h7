// Messages on their way, the queue and the stop: the TUI's queue, stranded
// and reconnect tests, and its tests of `send_id`, on the mock server. Every
// one of them asks the same: no words lost, and none sent twice.

import { afterEach, expect, test } from "bun:test"

import { Client } from "../src/connection/client"
import { Link, type ServerLink } from "../src/connection/link"
import type { ClientMessage, Event, SessionInfo } from "../src/protocol"
import { App } from "../src/state/app"
import type { Picture } from "../src/state/attachments"
import { Start } from "../src/state/start"
import { targetOf } from "../src/state/session"
import { waitFor } from "./helpers"
import { MockServer, noNative } from "./mock"

type Send = Extract<ClientMessage, { type: "session.send" }>

const links: ServerLink[] = []
afterEach(() => {
  for (const link of links.splice(0)) link.close()
})

const TURN_ENDED: Event = { kind: "turn_ended", usage: {}, cost_usd: 0, duration_ms: 1, context_used: 0, context_window: 0 }
const STOPPED: Event = { kind: "ended", reason: "claude stopped" }
const RED: Picture = { media_type: "image/png", data: "cmVk" }
const BLUE: Picture = { media_type: "image/png", data: "Ymx1ZQ==" }

/** A window on a server with `threads`, each with a chat: the first is shown. */
async function window(threads: Partial<SessionInfo>[] = [{ session_id: "t1" }, { session_id: "t2" }]) {
  const mock = new MockServer()
  for (const t of threads) mock.thread({ chat_id: `c-${t.session_id}`, title: t.session_id, ...t }, [{ kind: "user", text: "earlier" }])
  const connect = () => Client.connect(mock.open)
  const link = new Link(await connect(), { connect, sleep: () => Bun.sleep(1) })
  links.push(link)
  const app = new App(link, noNative)
  app.commands.retryMs = 1
  await app.list()
  const open = async (id: string) => {
    await app.session.open(targetOf(mock.record(id)))
    expect(app.session.info?.session_id).toBe(id)
  }
  if (threads.length > 0) await open(threads[0]!.session_id!)
  return {
    mock,
    app,
    link,
    open,
    sends: () => mock.requests("session.send") as Omit<Send, "id">[],
    ids: () => (mock.requests("session.send") as Omit<Send, "id">[]).map((m) => m.send_id),
    ops: () => (mock.requests("session.queue") as { op: unknown }[]).map((m) => m.op),
    /** Types `text` and presses Enter. */
    enter: async (text?: string) => {
      if (text !== undefined) app.composer.type(text)
      await app.composer.enter()
    },
    box: () => app.composer.draft.text,
    said: () => app.composer.said?.text ?? "",
    rows: () => app.sends.shown().map((one) => one.message.text),
    phases: () => app.sends.shown().map((one) => one.phase),
    queue: () => app.sends.queue().map((item) => item.text),
    users: () => app.session.page?.transcript.items.flatMap((item) => (item.kind === "user" ? [item.text] : [])) ?? [],
  }
}
type Window = Awaited<ReturnType<typeof window>>

/** Lets what is on its way arrive. */
const settle = () => Bun.sleep(20)

/** After every change, how often `text` is on the page once the page could draw. */
function watching(w: Window, text: string): number[] {
  const seen: number[] = []
  const count = () => {
    const n = [...w.rows(), ...w.queue(), ...w.users()].filter((t) => t === text).length
    if (seen.at(-1) !== n) seen.push(n)
  }
  let due = false
  const later = () => {
    if (due) return
    due = true
    setTimeout(() => {
      due = false
      count()
    })
  }
  w.app.sends.watch.on(later)
  w.app.session.watch.on(later)
  w.app.session.page?.transcript.watch.on(later)
  return seen
}

/** A turn that runs in the thread shown, and `messages` sent during it. */
async function queued(w: Window, messages: string[]) {
  const id = w.app.session.info!.session_id
  w.mock.sendElsewhere(id, "slow")
  await waitFor(() => w.app.session.info?.busy === true, "the turn")
  for (const text of messages) await w.enter(text)
  await waitFor(() => w.queue().length === messages.length, "the queue")
  await waitFor(() => w.rows().length === 0, "the rows to go")
}

test("a message shows at once, then in the transcript, never twice and without a gap", async () => {
  for (const replyLast of [false, true]) {
    const w = await window()
    w.mock.replyLast = replyLast
    const seen = watching(w, "hello there")
    await w.enter("hello there")
    expect(w.rows()).toEqual(["hello there"])
    expect(w.box()).toBe("")
    await waitFor(() => w.users().includes("hello there"), "the server's row")
    await settle()
    expect(seen).toEqual([1])
    expect(w.rows()).toEqual([])
    expect(w.sends()).toEqual([{ type: "session.send", session_id: "t1", text: "hello there", send_id: expect.any(String) }])
  }
})

test("a message sent while a turn runs goes from its row to the queue, never twice and without a gap", async () => {
  const w = await window()
  w.mock.sendElsewhere("t1", "slow")
  await waitFor(() => w.app.session.info?.busy === true, "the turn")
  const seen = watching(w, "next")
  await w.enter("next")
  await waitFor(() => w.queue().length === 1, "the queue")
  await settle()
  expect(w.rows()).toEqual([])
  // Its turn starts: the queue's row goes as the transcript's comes.
  w.mock.reply("t1")
  await waitFor(() => w.users().includes("next"), "its turn")
  await settle()
  expect(w.queue()).toEqual([])
  expect(seen).toEqual([1])
})

test("two messages with the same words are two, queued too", async () => {
  const w = await window()
  await queued(w, ["again", "again"])
  expect(new Set(w.ids()).size).toBe(2)
  // Another window's with the same words is not one of them.
  w.mock.sendElsewhere("t1", "again")
  await waitFor(() => w.queue().length === 3, "the other one")
  expect(w.rows()).toEqual([])
})

test("messages go in the order written, one after the other's command", async () => {
  const w = await window()
  w.mock.slow.set("command.run", 30)
  await w.enter("/pin")
  await w.enter("then this")
  await w.enter("and this")
  expect(w.phases()).toEqual(["waiting", "waiting", "waiting"])
  await waitFor(() => w.sends().length === 2, "both")
  expect(w.mock.received.filter((m) => m.type === "command.run" || m.type === "session.send").map((m) => ("text" in m ? m.text : m.type))).toEqual(["command.run", "then this", "and this"])
})

test("H7's command is run and not sent; one of Claude's, and a path, are sent", async () => {
  const w = await window()
  await w.enter("/rename a better name")
  await waitFor(() => w.mock.requests("command.run").length === 1, "the command")
  await waitFor(() => w.rows().length === 0, "its row to go")
  expect(w.mock.requests("command.run")).toEqual([{ type: "command.run", session_id: "t1", cwd: "/work/demo", name: "rename", args: "a better name" }])
  expect(w.sends()).toEqual([])
  await w.enter("/usr/bin is full")
  await waitFor(() => w.sends().length === 1, "the text")
  expect(w.sends()[0]!.text).toBe("/usr/bin is full")
})

test("a command that is refused, by the page or by the core, never goes to Claude as words", async () => {
  const w = await window()
  await w.enter("/plugin install x")
  await waitFor(() => w.box() === "/plugin install x", "the words back")
  expect(w.said()).toContain("terminal window only")
  expect(w.mock.requests("command.run")).toEqual([])
  w.mock.refuse.set("command.run", { code: "forbidden", message: "not from this app" })
  await w.enter("/pin")
  await waitFor(() => w.box() === "/pin", "the words back")
  expect(w.said()).toContain("not from this app")
  w.mock.refuse.set("commands.list", { code: "internal", message: "no list" })
  w.app.commands.clear()
  await w.enter("/compact")
  await waitFor(() => w.box() === "/compact", "the words back")
  expect(w.said()).toContain("Could not list the commands: no list")
  expect(w.sends()).toEqual([])
})

test("/mode sets the mode the way the button does, and never bypass", async () => {
  const w = await window()
  await w.enter("/mode plan")
  await waitFor(() => w.mock.record("t1").mode === "plan", "the mode")
  expect(w.mock.requests("command.run")).toEqual([])
  let asked = 0
  w.app.modeAsked.on(() => asked++)
  await w.enter("/mode")
  await waitFor(() => asked === 1, "the list")
  await w.enter("/mode bypassPermissions")
  await waitFor(() => w.box() === "/mode bypassPermissions", "the words back")
  expect(w.said()).toContain("never turns approvals off")
  expect(w.mock.record("t1").mode).toBe("plan")
  expect(w.sends()).toEqual([])
})

test("a command of the user's own plugin runs after one yes, and never goes to Claude as words", async () => {
  const w = await window()
  const ran: string[] = []
  const asked: string[] = []
  let answer: "yes" | "no" = "no"
  w.mock.commands = [...w.mock.commands, { name: "note", description: "", source: "script", detail: "notes/src/init.luau", runs: true }]
  w.mock.onOwn = (plugin, name, args) => (ran.push(`${plugin} ${name} ${args}`), true)
  w.mock.confirm = (dialog) => (asked.push(dialog.text), answer)
  w.app.commands.clear()
  await w.enter("/note one")
  await waitFor(() => w.box() === "/note one", "the words back")
  expect(ran).toEqual([])
  answer = "yes"
  await w.enter("/note one")
  await waitFor(() => ran.length === 1, "the command")
  await w.enter("/note two")
  await waitFor(() => ran.length === 2, "the next one")
  expect(ran).toEqual(["notes note one", "notes note two"])
  expect(asked.length).toBe(2)
  expect(asked[0]).toContain("notes")
  // Turned off since it was listed.
  w.mock.off.add("note")
  w.mock.onOwn = () => false
  await w.enter("/note three")
  await waitFor(() => w.box() === "/note three", "the words back")
  expect(w.said()).toContain("notes has no /note any more")
  expect(w.sends()).toEqual([])
})

test("a command goes by its own thread's list when the user has moved on", async () => {
  const w = await window()
  w.mock.slow.set("commands.list", 20)
  await w.enter("/pin")
  await w.open("t2")
  await waitFor(() => w.mock.requests("command.run").length === 1, "the command")
  expect(w.mock.requests("command.run")[0]).toMatchObject({ session_id: "t1", name: "pin" })
  expect(w.sends()).toEqual([])
  expect(w.mock.requests("commands.list").every((m) => (m as { session_id?: string }).session_id === "t1")).toBe(true)
})

test("a refused message comes back with the reason, and sent again keeps its id; an edited one gets its own", async () => {
  const w = await window()
  w.mock.refuse.set("session.send", { code: "claude_failed", message: "the send was cut off" })
  await w.enter("try again")
  await waitFor(() => w.box() === "try again", "the words back")
  expect(w.said()).toBe("Could not send: the send was cut off")
  expect(w.rows()).toEqual([])
  w.mock.refuse.clear()
  await w.enter()
  await waitFor(() => w.users().includes("try again"), "the message")
  const [first, second] = w.ids()
  expect(second).toBe(first!)
  w.mock.refuse.set("session.send", { code: "claude_failed", message: "no" })
  w.mock.reply("t1")
  await w.enter("another")
  await waitFor(() => w.box() === "another", "it back")
  w.mock.refuse.clear()
  await w.enter("another one")
  await waitFor(() => w.ids().length === 4, "the edited one")
  expect(new Set(w.ids()).size).toBe(3)
})

test("two messages lost on the way each come back, and each keeps its id", async () => {
  const w = await window()
  w.mock.refuse.set("session.send", { code: "claude_failed", message: "no" })
  await w.enter("first")
  await w.enter("second")
  await waitFor(() => w.box() === "first" && w.rows().length === 0, "both back")
  // Its box holds the first: Up brings the second.
  expect(w.said()).toContain("Could not send: no.")
  expect(w.said()).toContain("its input holds another. Up in an empty input brings it back.")
  w.mock.refuse.clear()
  await w.enter()
  for (let i = 0; i < 3 && w.box() !== "second"; i++) w.app.composer.up()
  expect(w.box()).toBe("second")
  await w.enter()
  await waitFor(() => w.ids().length === 4, "both again")
  const ids = w.ids()
  expect(ids[0]).not.toBe(ids[1])
  expect(ids.slice(2)).toEqual(ids.slice(0, 2))
})

test("a refused message goes back to its own thread, not the one shown", async () => {
  const w = await window()
  w.mock.refuse.set("session.send", { code: "claude_failed", message: "no" })
  w.mock.slow.set("session.send", 20)
  await w.enter("private to t1")
  await w.open("t2")
  await waitFor(() => w.said().includes("Could not send to t1"), "the refusal")
  expect(w.box()).toBe("")
  await w.open("t1")
  expect(w.box()).toBe("private to t1")
})

test("a new thread's first message that is refused stays in its box, though no list has the thread yet", async () => {
  const w = await window([])
  w.mock.pick("/work/new")
  w.app.folders.choose("/work/new")
  w.mock.refuse.set("session.send", { code: "claude_failed", message: "claude is not installed" })
  await w.enter("the first message")
  await waitFor(() => w.said().includes("claude is not installed"), "the refusal")
  expect(w.app.session.info).toBeDefined()
  expect(w.box()).toBe("the first message")
})

test("a message Claude may not have had comes back with a warning, and goes under a new id", async () => {
  const w = await window()
  w.mock.refuse.set("session.send", { code: "claude_failed", message: "no" })
  await w.enter("hello")
  await waitFor(() => w.box() === "hello", "the words back")
  w.mock.refuse.clear()
  // A restart since left its receipt unknown.
  w.mock.settleSend("t1", w.ids()[0]!, "unknown")
  await w.enter()
  await waitFor(() => w.ids().length === 2 && w.box() === "hello", "the words back again")
  expect(w.said()).toBe("Sent already, but it may not have reached Claude: check the transcript before sending it again")
  await w.enter()
  await waitFor(() => w.users().includes("hello"), "the message")
  expect(w.ids()[2]).not.toBe(w.ids()[0])
})

test("one still on its way when sent again comes back with its id", async () => {
  const w = await window()
  w.mock.refuse.set("session.send", { code: "claude_failed", message: "no" })
  await w.enter("hello")
  await waitFor(() => w.box() === "hello", "the words back")
  w.mock.refuse.clear()
  w.mock.settleSend("t1", w.ids()[0]!, "sending")
  await w.enter()
  await waitFor(() => w.said().includes("Still being sent"), "the reply")
  expect(w.box()).toBe("hello")
  w.mock.settleSend("t1", w.ids()[0]!, undefined)
  await w.enter()
  await waitFor(() => w.users().includes("hello"), "the message")
  expect(new Set(w.ids()).size).toBe(1)
})

test("one sent already is not sent twice, and the reply says what became of it", async () => {
  for (const state of ["accepted", "queued", "interrupted"] as const) {
    const w = await window()
    w.mock.refuse.set("session.send", { code: "claude_failed", message: "no" })
    await w.enter("hello")
    await waitFor(() => w.box() === "hello", "the words back")
    w.mock.refuse.clear()
    w.mock.settleSend("t1", w.ids()[0]!, state)
    await w.enter()
    await waitFor(() => w.said() === `Sent already: it is ${state}`, "the reply")
    expect(w.box()).toBe("")
    expect(w.rows()).toEqual([])
    // Still in the history.
    w.app.composer.up()
    expect(w.box()).toBe("hello")
  }
})

test("one taken out of the queue meanwhile never went: its words come back, for a new id", async () => {
  const w = await window()
  w.mock.refuse.set("session.send", { code: "claude_failed", message: "no" })
  await w.enter("hello")
  await waitFor(() => w.box() === "hello", "the words back")
  w.mock.refuse.clear()
  w.mock.settleSend("t1", w.ids()[0]!, "withdrawn")
  await w.enter()
  await waitFor(() => w.said().includes("taken out of the queue"), "the reply")
  expect(w.box()).toBe("hello")
  await w.enter()
  await waitFor(() => w.users().includes("hello"), "the message")
  expect(w.ids()[2]).not.toBe(w.ids()[0])
})

test("a message not with Claude yet comes back with its id if Claude stops", async () => {
  const w = await window()
  w.mock.holdSends = 1
  await w.enter("hello")
  await waitFor(() => w.phases()[0] === "taken", "the reply")
  expect(w.box()).toBe("")
  w.mock.play("t1", STOPPED)
  await waitFor(() => w.box() === "hello", "the words back")
  expect(w.rows()).toEqual([])
  w.mock.settleSend("t1", w.ids()[0]!, undefined)
  await w.enter()
  await waitFor(() => w.ids().length === 2, "the second send")
  expect(w.ids()[1]).toBe(w.ids()[0])
})

test("Claude stops in the same read as the reply, or before it: the message comes back", async () => {
  const w = await window()
  w.mock.holdSends = 1
  w.mock.slow.set("session.send", 10)
  await w.enter("hello")
  await waitFor(() => w.ids().length === 1, "the send")
  // Before the reply, that says `sending`.
  w.mock.play("t1", STOPPED)
  await waitFor(() => w.box() === "hello", "the words back")
  expect(w.app.composer.draft.sent?.id).toBe(w.ids()[0]!)
})

test("a message not with Claude yet does not come back once its turn ended", async () => {
  const w = await window()
  w.mock.holdSends = 1
  await w.enter("hello")
  await waitFor(() => w.phases()[0] === "taken", "the reply")
  w.mock.play("t1", { kind: "user", text: "hello", send_id: w.ids()[0]! })
  await waitFor(() => w.rows().length === 0, "its row to go")
  w.mock.play("t1", TURN_ENDED, STOPPED)
  await settle()
  expect(w.box()).toBe("")
})

test("a queued message is the server's: another window's turn and Claude stopping leave it there", async () => {
  const w = await window()
  await queued(w, ["hello"])
  w.mock.play("t1", { kind: "user", text: "hello", send_id: "someone-else" }, STOPPED)
  await settle()
  expect(w.box()).toBe("")
  expect(w.queue()).toEqual(["hello"])
  expect(w.sends()).toHaveLength(1)
})

test("a drop gives every message on its way back with its id; what had gone after all leaves the box again", async () => {
  const w = await window()
  w.mock.cutSends = 1
  await w.enter("hello")
  await waitFor(() => w.box() === "hello", "the words back")
  expect(w.app.composer.draft.sent?.id).toBe(w.ids()[0]!)
  await waitFor(() => w.users().includes("hello"), "the thread again")
  expect(w.box()).toBe("")
  expect(w.said()).toContain("had gone after all")
  expect(w.sends()).toHaveLength(1)
})

test("one that had gone after all stays in the box if it was changed", async () => {
  const w = await window()
  w.mock.cutSends = 1
  await w.enter("hello")
  const off = w.app.composer.watch.on(() => {
    if (w.box() !== "hello") return
    off()
    w.app.composer.type("hello, and more")
  })
  await waitFor(() => w.users().includes("hello"), "the thread again")
  await settle()
  expect(w.box()).toBe("hello, and more")
})

test("a message queued before the drop leaves the box when its turn starts", async () => {
  const w = await window()
  w.mock.sendElsewhere("t1", "slow")
  await waitFor(() => w.app.session.info?.busy === true, "the turn")
  w.mock.cutSends = 1
  await w.enter("hello")
  await waitFor(() => w.queue().length === 1 && !w.app.session.unsettled, "the thread again")
  // Nobody can tell yet: sent now, the server says it has it.
  expect(w.box()).toBe("hello")
  w.mock.reply("t1")
  await waitFor(() => w.users().includes("hello"), "its turn")
  expect(w.box()).toBe("")
  expect(w.sends()).toHaveLength(1)
})

test("a message the drop kept from the server waits in the box, pictures too, and goes once", async () => {
  const w = await window()
  w.mock.silent.add("session.send")
  w.app.composer.type("[Image #1] look", [{ kind: "image", mark: "[Image #1]", image: RED }])
  await w.enter()
  await waitFor(() => w.sends().length === 1, "the send")
  w.mock.drop()
  await waitFor(() => w.box() !== "", "the words back")
  expect(w.app.composer.draft.chips).toHaveLength(1)
  // Nothing goes until the thread is open again.
  expect(w.app.sends.send(w.app.composer.draft)).toBe(false)
  expect(w.said()).toContain("send once it is")
  w.mock.silent.clear()
  await waitFor(() => w.app.sends.blocked() === undefined, "the thread again")
  await w.enter()
  await waitFor(() => w.users().includes("[Image #1] look"), "the message")
  expect(w.ids()[1]).toBe(w.ids()[0])
  expect(w.sends()[1]!.attachments).toEqual([{ kind: "image", ...RED }])
})

test("nothing is sent between the new connection and the thread opened on it", async () => {
  const w = await window()
  w.app.composer.type("hello")
  const tried: (string | undefined)[] = []
  w.link.onBack(() => {
    tried.push(w.app.sends.blocked())
    void w.app.composer.enter()
  })
  w.mock.drop()
  await waitFor(() => tried.length === 1, "the connection")
  expect(tried).toEqual(["Opening the thread: send once it is shown"])
  await waitFor(() => w.app.sends.blocked() === undefined, "the thread again")
  // Then it goes by itself, once: the user pressed Enter, and nothing would say that it did not count.
  await waitFor(() => w.users().includes("hello"), "the message")
  expect(w.box()).toBe("")
  expect(w.said()).toBe("")
  await settle()
  expect(w.sends()).toHaveLength(1)
})

test("Enter while the link is down says that the message goes later, and it goes once", async () => {
  const w = await window()
  w.mock.kill()
  await waitFor(() => w.app.status === "reconnecting", "the drop")
  await w.enter("hello")
  await w.enter()
  expect(w.said()).toBe("Reconnecting to h7-server: this goes once it is back")
  expect(w.box()).toBe("hello")
  w.mock.start()
  await waitFor(() => w.users().includes("hello"), "the message")
  await settle()
  expect(w.sends().map((m) => m.text)).toEqual(["hello"])
  expect([w.box(), w.said()]).toEqual(["", ""])
})

test("Enter while the link is down no longer counts once the user writes on, presses Esc or goes elsewhere", async () => {
  for (const step of ["type", "escape", "home"] as const) {
    const w = await window()
    w.mock.kill()
    await waitFor(() => w.app.status === "reconnecting", "the drop")
    await w.enter("hello")
    if (step === "type") w.app.composer.type("hello you")
    else if (step === "escape") expect(w.app.composer.escape()).toBe(true)
    else w.app.session.home()
    w.mock.start()
    await waitFor(() => w.app.status === "connected" && w.app.sends.blocked() === undefined, "the thread again")
    await settle()
    expect([step, w.sends()]).toEqual([step, []])
    if (step === "home") await w.open("t1")
    expect(w.box()).toBe(step === "type" ? "hello you" : "hello")
  }
})

test("Enter on a message the server may have had is not sent by itself: it says so", async () => {
  const w = await window()
  w.mock.silent.add("session.send")
  await w.enter("hello")
  await waitFor(() => w.sends().length === 1, "the send")
  w.mock.kill()
  await waitFor(() => w.app.status === "reconnecting" && w.box() === "hello", "the words back")
  w.mock.silent.clear()
  await w.enter()
  w.mock.start()
  await waitFor(() => w.said() === "Your message was not sent: Enter sends it", "the word")
  await settle()
  expect(w.sends()).toHaveLength(1)
  expect(w.box()).toBe("hello")
})

test("Enter while the link is down, and the chat comes back in another thread: it goes there, once", async () => {
  const w = await window()
  w.mock.kill()
  await waitFor(() => w.app.status === "reconnecting", "the drop")
  await w.enter("hello")
  w.mock.forget("t1")
  w.mock.start()
  await waitFor(() => w.users().includes("hello"), "the message")
  await settle()
  const { info } = w.app.session
  expect(info!.session_id).not.toBe("t1")
  expect(w.sends().map((m) => [m.session_id, m.text])).toEqual([[info!.session_id, "hello"]])
})

test("Enter after h7 stop: the message goes once a server is there, also one the user has started", async () => {
  for (const by of ["itself", "the user"]) {
    const mock = new MockServer()
    mock.thread({ session_id: "t1", chat_id: "c1", title: "t1" }, [{ kind: "user", text: "earlier" }])
    const connect = () => Client.connect(mock.open)
    const start = new Start(
      async () => new Link(await connect(), { connect, sleep: () => Bun.sleep(1) }),
      (link) => {
        links.push(link)
        return new App(link, noNative)
      },
    )
    await start.begin()
    await start.app!.session.open(targetOf(mock.record("t1")))
    mock.stop()
    await waitFor(() => start.app!.status === "stopped", "the stop")
    start.app!.composer.type("hello")
    await start.app!.composer.enter()
    expect(start.app!.composer.said?.text).toBe("h7-server was stopped: this goes once it is back")
    mock.start()
    if (by === "the user") await start.begin()
    await waitFor(() => mock.requests("session.send").length > 0, "the message")
    await settle()
    expect(mock.requests("session.send")).toHaveLength(1)
    expect(start.app!.composer.draft.text).toBe("")
  }
})

test("Enter once no server came back: the message waits for another Enter, and it says so", async () => {
  const mock = new MockServer()
  mock.thread({ session_id: "t1", chat_id: "c1", title: "t1" }, [{ kind: "user", text: "earlier" }])
  const connect = () => Client.connect(mock.open)
  const start = new Start(
    async () => new Link(await connect(), { connect, windowMs: 0 }),
    (link) => {
      links.push(link)
      return new App(link, noNative)
    },
  )
  await start.begin()
  await start.app!.session.open(targetOf(mock.record("t1")))
  mock.kill()
  await waitFor(() => start.app!.status === "gone", "giving up")
  start.app!.composer.type("hello")
  await start.app!.composer.enter()
  expect(start.app!.composer.said?.text).toBe("No connection to h7-server: send once it is back")
  mock.start()
  await start.begin()
  const { composer } = start.app!
  await waitFor(() => composer.said?.text === "Your message was not sent: Enter sends it", "the word")
  expect(composer.draft.text).toBe("hello")
  expect(mock.requests("session.send")).toEqual([])
  await composer.enter()
  await waitFor(() => mock.requests("session.send").length === 1, "the message")
})

test("a message followed over a drop: its turn ended meanwhile, or the transcript does not have it", async () => {
  const w = await window()
  w.mock.holdSends = 2
  await w.enter("gone")
  await waitFor(() => w.phases()[0] === "taken", "the reply")
  await w.enter("lost")
  await waitFor(() => w.phases()[1] === "taken", "the second reply")
  w.mock.drop()
  w.mock.play("t1", { kind: "user", text: "gone", send_id: w.ids()[0]! }, TURN_ENDED)
  await waitFor(() => w.box() === "lost", "the words back")
  expect(w.app.composer.draft.sent?.id).toBe(w.ids()[1]!)
  expect(w.rows()).toEqual([])
  w.mock.play("t1", STOPPED)
  await settle()
  expect(w.box()).toBe("lost")
  expect(w.app.sends.all).toEqual([])
})

test("a chat that comes back in another thread has the words, without the old thread's id", async () => {
  const w = await window()
  w.mock.holdSends = 1
  await w.enter("hello")
  await waitFor(() => w.phases()[0] === "taken", "the reply")
  w.mock.forget("t1")
  w.mock.drop()
  await waitFor(() => w.app.session.info !== undefined && w.app.session.info.session_id !== "t1", "the chat's new thread")
  await waitFor(() => w.box() === "hello", "the words")
  expect(w.said()).toContain("may not have reached Claude")
  expect(w.app.composer.draft.sent).toBeUndefined()
})

test("a server that starts again knows the message, though its transcript has no ids: it is not sent twice", async () => {
  const w = await window()
  w.mock.silent.add("session.send")
  await w.enter("hello")
  await waitFor(() => w.ids().length === 1, "the send")
  w.mock.kill()
  await waitFor(() => w.box() === "hello", "the words back")
  w.mock.silent.clear()
  // It had the message, and died in its turn.
  w.mock.play("t1", { kind: "user", text: "hello" })
  w.mock.settleSend("t1", w.ids()[0]!, "interrupted")
  w.mock.start()
  await waitFor(() => w.app.sends.blocked() === undefined, "the thread again")
  // Nobody can tell from the transcript.
  expect(w.box()).toBe("hello")
  await w.enter()
  await waitFor(() => w.said() === "Sent already: it is interrupted", "the reply")
  expect(w.ids()[1]).toBe(w.ids()[0])
  expect(w.users().filter((text) => text === "hello")).toHaveLength(1)
  expect(w.box()).toBe("")
})

test("a thread closed with a message on its way: the words are told of and Up brings them back", async () => {
  const w = await window()
  w.mock.holdSends = 1
  await w.enter("do not lose me")
  await waitFor(() => w.phases()[0] === "taken", "the reply")
  await w.open("t2")
  expect(w.rows()).toEqual([])
  w.mock.closeThread("t1")
  await waitFor(() => w.said() !== "", "the word")
  expect(w.said()).toContain("may not have reached Claude")
  expect(w.said()).toContain("A message for a closed thread (t1) was not sent. Up in an empty input brings it back.")
  expect(w.box()).toBe("")
  w.app.composer.up()
  expect(w.box()).toBe("do not lose me")
  expect(w.app.composer.draft.sent).toBeUndefined()
})

test("the shown thread is gone and nobody said so: a send finds out, and the words are kept", async () => {
  const w = await window()
  w.mock.forget("t1")
  await w.enter("hello")
  await waitFor(() => w.app.session.info === undefined, "the home screen")
  expect(w.app.session.problem).toContain("was closed")
  await waitFor(() => w.said().includes("closed thread (t1)"), "the word")
  w.app.composer.up()
  expect(w.box()).toBe("hello")
})

test("a not_found about something else leaves the thread, and the words in its box", async () => {
  const w = await window()
  w.mock.refuse.set("session.send", { code: "not_found", message: "no such picture" })
  await w.enter("hello")
  await waitFor(() => w.box() === "hello", "the words back")
  expect(w.said()).toBe("Could not send: no such picture")
  expect(w.app.session.info?.session_id).toBe("t1")
})

test("a message behind another when its thread closes is not sent, and is kept", async () => {
  const w = await window()
  w.mock.slow.set("command.run", 30)
  await w.enter("/pin")
  await w.enter("behind it")
  await w.open("t2")
  w.mock.closeThread("t1")
  await waitFor(() => w.said().includes("closed thread (t1)"), "the word")
  expect(w.sends()).toEqual([])
  w.app.composer.up()
  expect(w.box()).toBe("behind it")
})

test("a thread left and shown again: what went meanwhile has one row", async () => {
  const w = await window()
  w.mock.slow.set("session.send", 15)
  await w.enter("hello")
  await w.open("t2")
  await waitFor(() => w.mock.log("t1").some((e) => e.kind === "user" && e.text === "hello"), "the message")
  await settle()
  expect(w.app.sends.all).toEqual([])
  await w.open("t1")
  expect(w.users().filter((t) => t === "hello")).toHaveLength(1)
  expect(w.rows()).toEqual([])
})

test("the pictures of a message show on its row, on a queued one's when it goes, and when the thread opens again", async () => {
  const w = await window()
  const row = (text: string) => w.app.session.page!.transcript.items.find((item) => item.kind === "user" && item.text === text)
  const image = (image: Picture) => [{ kind: "image" as const, mark: "[Image #1]", image }]
  w.app.composer.type("a [Image #1]", image(RED))
  await w.enter()
  await waitFor(() => row("a [Image #1]") !== undefined, "the message")
  expect(w.app.sends.picturesOf(row("a [Image #1]")!)).toEqual([RED])
  w.app.composer.type("b [Image #1]", image(BLUE))
  await w.enter()
  await waitFor(() => w.queue().length === 1, "the queue")
  w.mock.reply("t1")
  await waitFor(() => row("b [Image #1]") !== undefined, "its turn")
  expect(w.app.sends.picturesOf(row("b [Image #1]")!)).toEqual([BLUE])
  expect(w.app.sends.picturesOf(row("earlier")!)).toEqual([])
  await w.open("t2")
  await w.open("t1")
  expect(w.app.sends.picturesOf(row("a [Image #1]")!)).toEqual([RED])
  expect(w.app.sends.picturesOf(row("b [Image #1]")!)).toEqual([BLUE])
})

test("a message too large stays in the box", async () => {
  const w = await window()
  w.app.composer.type("x".repeat(12 * 1024 * 1024 + 1))
  await w.enter()
  expect(w.said()).toContain("at most 12 MB")
  expect(w.box()).not.toBe("")
  expect(w.rows()).toEqual([])
  expect(w.sends()).toEqual([])
})

test("nothing is sent while another thread opens", async () => {
  const w = await window()
  w.mock.slow.set("session.open", 20)
  const opening = w.app.session.open(targetOf(w.mock.record("t2")))
  await w.enter("hello")
  expect(w.said()).toBe("Opening the thread: send once it is shown")
  await opening
  expect(w.sends()).toEqual([])
})

test("no server came back, and Try again: what was on its way comes with the new connection", async () => {
  const mock = new MockServer()
  mock.thread({ session_id: "t1", chat_id: "c1", title: "t1" }, [{ kind: "user", text: "earlier" }])
  const connect = () => Client.connect(mock.open)
  const start = new Start(
    async () => new Link(await connect(), { connect, windowMs: 0 }),
    (link) => {
      links.push(link)
      return new App(link, noNative)
    },
  )
  await start.begin()
  const old = start.app!
  await old.session.open(targetOf(mock.record("t1")))
  mock.holdSends = 1
  old.composer.type("one")
  await old.composer.enter()
  await waitFor(() => old.sends.shown()[0]?.phase === "taken", "the reply")
  mock.silent.add("session.send")
  old.composer.type("two")
  await old.composer.enter()
  await waitFor(() => mock.requests("session.send").length === 2, "the second")
  mock.kill()
  await waitFor(() => old.status === "gone", "giving up")
  expect(old.composer.draft.text).toBe("two")
  expect(old.sends.blocked()).toBe("No connection to h7-server: send once it is back")
  mock.silent.clear()
  mock.start()
  await start.begin()
  const app = start.app!
  expect(app).not.toBe(old)
  await waitFor(() => app.composer.said?.text.includes("holds another") === true, "the first one back too")
  expect(app.composer.draft.text).toBe("two")
  app.composer.type("")
  app.composer.up()
  expect(app.composer.draft.text).toBe("one")
  expect(app.sends.all).toEqual([])
})

test("a reply that comes to a window already replaced is the new one's", async () => {
  const w = await window()
  w.mock.silent.add("session.send")
  await w.enter("hello")
  await waitFor(() => w.sends().length === 1, "the send")
  const connect = () => Client.connect(w.mock.open)
  const link = new Link(await connect(), { connect })
  links.push(link)
  const app = new App(link, noNative)
  app.takeOver(w.app)
  expect(app.sends.shown().map((one) => one.message.text)).toEqual(["hello"])
  w.link.close()
  await waitFor(() => app.composer.draft.text === "hello", "the words in the new window")
  expect(app.sends.all).toEqual([])
})

test("the queue: edit, move, take out and send now, at the rev the window saw", async () => {
  const w = await window()
  await queued(w, ["one", "two", "three"])
  const [one, two, three] = w.app.sends.queue()
  expect(await w.app.sends.edit(one!, "one, better")).toBe("done")
  await waitFor(() => w.queue()[0] === "one, better", "the edit")
  expect(await w.app.sends.move(three!, 0)).toBe("done")
  await waitFor(() => w.queue()[0] === "three", "the move")
  expect(await w.app.sends.withdraw(two!)).toBe("done")
  await waitFor(() => w.queue().length === 2, "the withdraw")
  expect(w.ops()).toEqual([{ kind: "edit", text: "one, better" }, { kind: "move", to: 0 }, { kind: "withdraw" }])
  // Esc means stop: the queue waits until one is sent.
  w.app.sends.stop()
  await waitFor(() => w.app.session.info?.busy === false && w.app.sends.queue().every((q) => q.waits), "the stop")
  expect(w.queue()).toEqual(["three", "one, better"])
  expect(await w.app.sends.sendNow(w.app.sends.queue()[1]!)).toBe("done")
  await waitFor(() => w.users().includes("one, better"), "its turn")
  expect(w.sends()).toHaveLength(3)
})

/** Types `text` and presses ctrl+Enter. */
async function steer(w: Window, text: string) {
  w.app.composer.type(text)
  await w.app.composer.enter(true)
}

const ASK: Event = { kind: "approval_needed", request_id: "r", tool: "Bash", input: { command: "ls" } }
const notices = (w: Window) => w.app.session.page!.transcript.items.flatMap((item) => (item.kind === "notice" ? [item.text] : []))

test("steered while a card waits, a message goes into the turn with its picture and answers nothing", async () => {
  for (const replyLast of [false, true]) {
    const w = await window()
    await queued(w, ["later"])
    w.mock.replyLast = replyLast
    w.mock.play("t1", ASK)
    await waitFor(() => w.app.session.cards.length === 1 && w.app.session.info?.waiting === true, "the card")
    const seen = watching(w, "use docs [Image #1]")
    w.app.composer.put({ text: "use docs [Image #1]", chips: [{ kind: "image", mark: "[Image #1]", image: RED }] })
    await w.app.composer.enter(true)
    expect([w.box(), w.rows()]).toEqual(["", ["use docs [Image #1]"]])
    await waitFor(() => w.users().includes("use docs [Image #1]") && w.app.sends.all.length === 0, "its row")
    await settle()
    expect(seen).toEqual([1])
    expect(w.sends().at(-1)).toMatchObject({ steer: true, attachments: [{ kind: "image", ...RED }] })
    expect(w.sends()[0]!.steer).toBeUndefined()
    const row = w.app.session.page!.transcript.items.findLast((item) => item.kind === "user")!
    expect(w.app.sends.picturesOf(row)).toHaveLength(1)
    expect([w.queue(), w.app.session.cards.length, w.mock.requests("session.approve").length]).toEqual([["later"], 1, 0])
  }
})

test("a message the turn cannot take goes first in the queue, and the chat says why", async () => {
  for (const [text, can, why] of [["also this", true, "waits on an approval"], ["also this", false, "this CLI cannot"], ["/compact", true, "a command never"]] as const) {
    const w = await window()
    await queued(w, ["one"])
    w.mock.steers = can
    await steer(w, text)
    await waitFor(() => w.queue()[0] === text && w.app.sends.all.length === 0, "it first")
    expect(w.queue()).toEqual([text, "one"])
    await waitFor(() => notices(w).some((said) => said.startsWith("Queued first") && said.includes(why)), "the reason")
  }
})

test("H7's own command is run and not sent, steered or not", async () => {
  const w = await window()
  await queued(w, ["one"])
  await steer(w, "/pin")
  await waitFor(() => w.mock.record("t1").pinned, "the pin")
  expect([w.sends().length, w.queue(), w.box()]).toEqual([1, ["one"], ""])
})

test("a turn that ends before the steered message arrives: it starts the next one", async () => {
  const w = await window()
  await queued(w, [])
  // Not awaited: the window still shows the turn.
  w.mock.reply("t1")
  expect(w.app.session.info?.busy).toBe(true)
  await steer(w, "too late")
  await waitFor(() => w.users().includes("too late") && w.app.session.info?.busy === true, "its own turn")
  expect([w.queue(), w.rows(), w.box()]).toEqual([[], [], ""])
})

test("a steered message that is refused comes back, and Enter then sends it as any other under its id", async () => {
  const w = await window()
  await queued(w, [])
  w.mock.refuse.set("session.send", { code: "unavailable", message: "the server is stopping" })
  await steer(w, "keep me")
  await waitFor(() => w.box() === "keep me", "the words back")
  expect(w.said()).toBe("Could not send: the server is stopping")
  w.mock.refuse.clear()
  await w.enter()
  await waitFor(() => w.queue().includes("keep me"), "the queue")
  const [first, second] = w.sends().slice(-2)
  expect([first!.steer, second!.steer, second!.send_id === first!.send_id]).toEqual([true, undefined, true])
})

test("a change to a queued message another window changed first, or that went, says so", async () => {
  const w = await window()
  await queued(w, ["one", "two"])
  const [one, two] = w.app.sends.queue()
  w.mock.changeQueue("t1", one!.id, { kind: "edit", text: "theirs" })
  expect(await w.app.sends.edit(one!, "mine")).toBe("stale")
  // The composer says it of an edit: the text is there.
  expect(w.said()).toBe("")
  expect(await w.app.sends.withdraw(one!)).toBe("stale")
  expect(w.said()).toBe("That message changed in another window: look again")
  expect(w.queue()).toEqual(["theirs", "two"])
  w.mock.changeQueue("t1", two!.id, { kind: "withdraw" })
  expect(await w.app.sends.edit(two!, "mine")).toBe("gone")
  expect(await w.app.sends.sendNow(two!)).toBe("gone")
  expect(w.said()).toBe("That message is no longer queued: it was sent or withdrawn")
  w.mock.refuse.set("session.queue", { code: "unavailable", message: "the server is stopping" })
  expect(await w.app.sends.edit(one!, "mine")).toBe("failed")
  expect(w.said()).toBe("Could not save the queued message: the server is stopping")
})

test("a queued message listed by its start is read whole", async () => {
  const w = await window()
  const long = `${"x".repeat(5000)} the end`
  await queued(w, [long])
  const [item] = w.app.sends.queue()
  expect(item!.cut).toBe(true)
  expect(await w.app.sends.whole(item!)).toMatchObject({ id: item!.id, text: long, cut: false })
  w.mock.changeQueue("t1", item!.id, { kind: "withdraw" })
  expect(await w.app.sends.whole(item!)).toBeUndefined()
  expect(w.said()).toContain("no longer queued")
})

test("with the link down the queue is not changed and nothing is stopped: it says why", async () => {
  const w = await window()
  await queued(w, ["one"])
  const [one] = w.app.sends.queue()
  w.mock.kill()
  await waitFor(() => w.app.status === "reconnecting", "the drop")
  expect(await w.app.sends.withdraw(one!)).toBe("failed")
  expect(w.said()).toBe("Reconnecting to h7-server: change the queue once it is back")
  w.app.sends.stop()
  expect(w.said()).toBe("Reconnecting to h7-server: stop it once it is back")
  expect(w.ops()).toEqual([])
  expect(w.mock.requests("session.interrupt")).toEqual([])
})

test("a stop that is refused says so", async () => {
  const w = await window()
  await queued(w, [])
  w.mock.refuse.set("session.interrupt", { code: "internal", message: "no" })
  w.app.sends.stop()
  await waitFor(() => w.said() === "Could not stop it: no", "the word")
})

const act = (name: string, arg?: string) => ({ type: "ui" as const, ui_id: "u", piece: { kind: "action" as const, name, ...(arg === undefined ? {} : { arg }) } })

test("a thread a plugin opens shows once the server listed it, unless the user went elsewhere first", async () => {
  const w = await window()
  const app = w.app as unknown as { act(message: unknown): void }
  app.act(act("open_session", "fork"))
  await settle()
  expect(w.app.session.info?.session_id).toBe("t1")
  w.mock.thread({ session_id: "fork", chat_id: "c-fork" }, [{ kind: "user", text: "earlier" }])
  await waitFor(() => w.app.session.info?.session_id === "fork", "the fork")
  app.act(act("open_session", "later"))
  await w.open("t2")
  w.mock.thread({ session_id: "later", chat_id: "c-later" }, [{ kind: "user", text: "earlier" }])
  await settle()
  expect(w.app.session.info?.session_id).toBe("t2")
})

test("what H7's commands do shows in their own thread only: a toast, the chat list, the home screen", async () => {
  const w = await window()
  let lists = 0
  w.app.pickChat = () => void lists++
  await w.enter("/pin")
  await waitFor(() => w.app.tells.now?.text === "pinned", "the toast")
  await w.enter("/resume")
  await waitFor(() => lists === 1, "the chat list")
  w.mock.slow.set("command.run", 20)
  await w.enter("/unpin")
  await w.open("t2")
  await waitFor(() => w.app.sends.all.length === 0 && w.mock.record("t1").pinned === false, "the command")
  await settle()
  expect(w.app.tells.now?.text).not.toBe("unpinned")
  const app = w.app as unknown as { act(message: unknown): void }
  app.act({ ...act("clear_screen"), session_id: "t1" })
  expect(w.app.session.info?.session_id).toBe("t2")
  const { calls } = w.app.composer
  app.act({ ...act("clear_screen"), session_id: "t2" })
  expect(w.app.session.info).toBeUndefined()
  // The text box takes the keys.
  expect(w.app.composer.calls).toBe(calls + 1)
})

test("a drop forgets the thread a plugin asked for, and the command list", async () => {
  const w = await window()
  await w.app.commands.load(w.app.composer.place)
  expect(w.app.commands.list).toBeDefined()
  ;(w.app as unknown as { act(message: unknown): void }).act(act("open_session", "later"))
  w.mock.kill()
  await waitFor(() => w.app.status === "reconnecting", "the drop")
  expect(w.app.commands.list).toBeUndefined()
  w.mock.start()
  await waitFor(() => w.app.sends.blocked() === undefined, "the thread again")
  w.mock.thread({ session_id: "later", chat_id: "c-later" }, [{ kind: "user", text: "earlier" }])
  await settle()
  expect(w.app.session.info?.session_id).toBe("t1")
  // From the home screen too, where no thread shows again.
  w.app.newThread()
  ;(w.app as unknown as { act(message: unknown): void }).act(act("open_session", "last"))
  await again(w, () => w.mock.drop())
  w.mock.thread({ session_id: "last", chat_id: "c-last" }, [{ kind: "user", text: "earlier" }])
  await settle()
  expect(w.app.session.info).toBeUndefined()
})

/** The server's list, with the file `/clear` comes from. */
const clearOf = (w: Window, detail: string) => (w.mock.commands = w.mock.commands.map((c) => (c.name === "clear" ? { ...c, detail } : c)))

test("/clear goes to the home screen in the same folder and makes no thread; what was sent after it goes to its own thread, or back there", async () => {
  const w = await window()
  clearOf(w, "chats/src/init.luau")
  await w.enter("/clear")
  await w.enter("for the old one")
  await waitFor(() => w.app.session.info === undefined, "the home screen")
  expect(w.app.folders.current()).toBe("/work/demo")
  await waitFor(() => w.app.sends.all.length === 0, "the message to settle")
  expect(w.mock.requests("command.run")).toEqual([])
  expect(w.app.sessions).toHaveLength(2)
  // Never in the home screen's box.
  expect(w.box()).toBe("")
  await w.open("t1")
  expect([w.box(), ...w.users()].filter((text) => text === "for the old one")).toHaveLength(1)
})

test("the box takes nothing while /clear waits for the command list: what comes next is for the new thread", async () => {
  const w = await window()
  clearOf(w, "chats/src/init.luau")
  w.mock.slow.set("commands.list", 30)
  await w.enter("/clear")
  expect(w.app.composer.busy).toBe(true)
  await w.enter("a new task")
  await waitFor(() => w.app.session.info === undefined, "the home screen")
  expect(w.app.composer.busy).toBe(false)
  await settle()
  expect(w.sends()).toEqual([])
  await w.enter("a new task")
  await waitFor(() => w.sends().length === 1, "the message")
  expect(["t1", "t2"]).not.toContain(w.sends()[0]!.session_id)
  // A command that only begins so holds nothing back.
  w.app.commands.clear()
  await w.enter("/clearly wrong")
  expect(w.app.composer.busy).toBe(false)
})

test("/clear that ran once the user had gone to another thread leaves them there", async () => {
  const w = await window()
  clearOf(w, "chats/src/init.luau")
  w.mock.slow.set("commands.list", 20)
  await w.enter("/clear")
  await w.open("t2")
  expect(w.app.composer.busy).toBe(false)
  await waitFor(() => w.app.sends.all.length === 0 && w.mock.requests("commands.list").length > 0, "the command")
  await settle()
  expect(w.app.session.info?.session_id).toBe("t2")
})

test("a script's own /clear is run, and the window goes to the thread it makes", async () => {
  const w = await window()
  clearOf(w, "mine.luau")
  await w.enter("/clear")
  await waitFor(() => w.app.session.info !== undefined && w.app.session.info.session_id !== "t1", "the new thread")
  expect(w.mock.requests("command.run")).toHaveLength(1)
  expect(w.users()).toEqual([])
})

/** Cuts the link by `drop`, and waits until the thread is there again. */
async function again(w: Window, drop: () => void) {
  let back = false
  w.link.onBack(() => void (back = true))
  drop()
  await waitFor(() => back && w.app.sends.blocked() === undefined, "the thread again")
}

/** A message whose reply never comes, though its turn has started; `more` is what follows of it. */
async function unheard(w: Window, ...more: Event[]) {
  w.mock.silent.add("session.send")
  await w.enter("hello")
  await waitFor(() => w.ids().length === 1, "the send")
  w.mock.play("t1", { kind: "user", text: "hello", send_id: w.ids()[0]! }, ...more)
  await waitFor(() => w.rows().length === 0, "its own row")
}

test("one in the transcript is not given back when the link drops before its reply, answered or not", async () => {
  for (const more of [[TURN_ENDED], []]) {
    const w = await window()
    await unheard(w, ...more)
    const seen: string[] = []
    w.app.composer.watch.on(() => seen.push(w.box()))
    await again(w, () => w.mock.drop())
    expect(seen.filter((text) => text !== "")).toEqual([])
    expect(w.said()).toBe("")
    expect(w.users().filter((text) => text === "hello")).toHaveLength(1)
  }
})

test("one whose turn Claude stopped comes back with its id, live or found out after a drop", async () => {
  const w = await window()
  await unheard(w, STOPPED)
  w.mock.drop()
  await waitFor(() => w.box() === "hello", "the words back")
  expect(w.app.composer.draft.sent?.id).toBe(w.ids()[0]!)
  await waitFor(() => w.app.sends.blocked() === undefined, "the thread again")
  await settle()
  // In the transcript, but its turn did not end well: it stays.
  expect(w.box()).toBe("hello")
})

test("a message the server has: what its transcript says after a drop decides, a turn that ended or Claude that stopped", async () => {
  for (const [end, box] of [[TURN_ENDED, ""], [STOPPED, "hello"]] as const) {
    const w = await window()
    w.mock.holdSends = 1
    await w.enter("hello")
    await waitFor(() => w.phases()[0] === "taken", "the reply")
    await again(w, () => {
      w.mock.drop()
      w.mock.play("t1", { kind: "user", text: "hello", send_id: w.ids()[0]! }, end)
    })
    expect(w.box()).toBe(box)
    expect(w.app.sends.all).toEqual([])
  }
})

test("a long transcript is gone through once, however many messages have ids", async () => {
  const w = await window()
  const events = Array.from({ length: 500 }, (_, i): Event[] => [{ kind: "user", text: "x", send_id: `s${i}` }, { kind: "text", text: "y" }, { kind: "text", text: "z" }, TURN_ENDED]).flat()
  let read = 0
  const counted = new Proxy(events, {
    get(target, key) {
      if (typeof key === "string" && /^\d+$/.test(key)) read++
      return Reflect.get(target, key)
    },
  })
  w.app.sends.opened(w.app.session.info!, counted, w.app.session.info)
  expect(read).toBeLessThanOrEqual(2 * events.length)
})

/** The window that takes the place of `w`, on a connection of its own. */
async function after(w: Window, listed = false): Promise<App> {
  const connect = () => Client.connect(w.mock.open)
  const link = new Link(await connect(), { connect })
  links.push(link)
  // The server says its threads right after hello.
  if (listed) await Bun.sleep(10)
  const app = new App(link, noNative)
  app.takeOver(w.app)
  return app
}

test("a reply that says the message went, to a window already replaced, is the new one's too", async () => {
  const w = await window()
  w.mock.holdSends = 1
  w.mock.slow.set("session.send", 40)
  await w.enter("hello")
  await waitFor(() => w.sends().length === 1, "the send")
  const app = await after(w)
  expect(app.sends.shown().map((one) => one.phase)).toEqual(["asked"])
  await waitFor(() => app.sends.shown()[0]?.phase === "taken", "the reply")
})

test("a thread the new window's server does not have: the message on its way there is kept", async () => {
  for (const listed of [true, false]) {
    const w = await window()
    w.mock.holdSends = 1
    await w.enter("hello")
    await waitFor(() => w.phases()[0] === "taken", "the reply")
    await w.open("t2")
    w.mock.forget("t1")
    const app = await after(w, listed)
    await waitFor(() => app.composer.said?.text.includes("may not have reached Claude") === true, "the word")
    app.composer.up()
    expect(app.composer.draft.text).toBe("hello")
  }
})

test("the window is replaced while a refused send asks whether its thread is there: the new one has the words", async () => {
  const w = await window()
  w.mock.refuse.set("session.send", { code: "not_found", message: "no such picture" })
  w.mock.slow.set("sessions.list", 40)
  const { length } = w.mock.requests("sessions.list")
  await w.enter("hello")
  await waitFor(() => w.mock.requests("sessions.list").length > length, "the question")
  const app = await after(w)
  await waitFor(() => app.composer.draft.text === "hello", "the words in the new window")
  expect(app.sends.all).toEqual([])
})

test("a thread left and shown again before the reply: its transcript says what the reply does not", async () => {
  for (const [end, box] of [[TURN_ENDED, ""], [STOPPED, "hello"]] as const) {
    const w = await window()
    w.mock.holdSends = 1
    w.mock.slow.set("session.send", 60)
    await w.enter("hello")
    await waitFor(() => w.ids().length === 1, "the send")
    await w.open("t2")
    w.mock.play("t1", { kind: "user", text: "hello", send_id: w.ids()[0]! }, end)
    await w.open("t1")
    await waitFor(() => (w.app.sends as unknown as { followed: unknown[] }).followed.length === 0, "the reply")
    expect(w.box()).toBe(box)
  }
})

test("a server that starts again without the thread left: the message on its way there is kept", async () => {
  const w = await window()
  w.mock.holdSends = 1
  await w.enter("hello")
  await waitFor(() => w.phases()[0] === "taken", "the reply")
  await w.open("t2")
  w.mock.kill()
  await waitFor(() => w.app.status === "reconnecting", "the drop")
  w.mock.forget("t1")
  w.mock.start()
  await waitFor(() => w.said().includes("may not have reached Claude"), "the word")
  w.app.composer.up()
  expect(w.box()).toBe("hello")
})

test("a queued message another window takes out before a record listed it has no row left", async () => {
  const w = await window()
  await queued(w, [])
  w.mock.silent.add("session.send")
  await w.enter("next")
  await waitFor(() => w.sends().length === 1, "the send")
  const { sends } = w.app
  const f = (sends as unknown as { followed: { one: unknown }[] }).followed[0]!
  const answered = (sends as unknown as { answered(f: unknown, result: unknown): void }).answered.bind(sends)
  answered(f, { send_id: w.ids()[0], state: "queued" })
  expect(w.rows()).toEqual(["next"])
  // The same record once more says nothing; a newer one without it does.
  sends.threadsChanged({ type: "sessions_changed", sessions: [w.app.session.info!] })
  expect(w.rows()).toEqual(["next"])
  sends.threadsChanged({ type: "sessions_changed", sessions: [{ ...w.app.session.info!, rev: w.app.session.info!.rev! + 1 }] })
  expect(w.rows()).toEqual([])
})

test("a queued /claude: command has one row, though the queue lists it without the claude:", async () => {
  const w = await window()
  await queued(w, [])
  w.mock.silent.add("session.send")
  await w.enter("/claude:review it")
  await waitFor(() => w.sends().length === 1, "the send")
  w.mock.sendElsewhere("t1", "/review it")
  await waitFor(() => w.queue().length === 1, "the queue")
  expect(w.rows()).toEqual([])
})

test("another window's queued message with the same words, there before ours or claimed by one of ours, is not ours", async () => {
  const w = await window()
  await queued(w, [])
  w.mock.sendElsewhere("t1", "again")
  await waitFor(() => w.queue().length === 1, "theirs")
  w.mock.silent.add("session.send")
  await w.enter("again")
  await waitFor(() => w.sends().length === 1, "ours")
  w.mock.update("t1", {})
  await settle()
  expect(w.rows()).toEqual(["again"])
  // Listed, it is that one; the next one sent is another, also in later records.
  w.mock.sendElsewhere("t1", "again")
  await waitFor(() => w.rows().length === 0, "ours listed")
  const { sends } = w.app
  const followed = () => (sends as unknown as { followed: { covered: boolean; before: ReadonlySet<string> }[] }).followed
  await w.enter("again")
  await waitFor(() => w.sends().length === 2, "the second")
  // As if it had left before the first was listed.
  followed()[1]!.before = new Set(["q1"])
  w.mock.update("t1", {})
  await settle()
  expect(w.rows()).toEqual(["again"])
})

test("to a thread in bypass mode the first message asks: a no brings the words back, a yes is for the rest too", async () => {
  const w = await window([{ session_id: "t1", mode: "bypassPermissions" }])
  let answer: "yes" | "no" = "no"
  w.mock.confirm = () => answer
  await w.enter("go on")
  await waitFor(() => w.box() === "go on", "the words back")
  expect(w.said()).toBe("Could not send: declined in the system's dialog")
  expect(w.users()).toEqual(["earlier"])
  answer = "yes"
  await w.enter()
  await waitFor(() => w.users().length === 2, "the message")
  expect(w.mock.asked.map((dialog) => dialog.yes)).toEqual(["Send", "Send"])
  await w.enter("and on")
  await waitFor(() => w.queue().length + w.users().length === 3, "the next one")
  expect(w.mock.asked).toHaveLength(2)
})
