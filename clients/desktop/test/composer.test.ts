// What is written: drafts per thread, what Up brings back, the queue's keys
// and edits, and that no word is lost. From the TUI's tests: composer,
// drafts, stranded, queue and the "continue" of app.test.ts. On H7 0.6
// over the SDK's FakeGateway (`world`); what only the 0.5 link has (its
// queue, refusals, slow and silent requests, restarts, modes) is still on
// the 0.5 mock (`worldMock`), until that link goes.

import { afterEach, describe, expect, test } from "bun:test"

import { Client, ServerError } from "../src/connection/client"
import { Link } from "../src/connection/link"
import { SdkServer } from "../src/connection/sdk/server"
import type { ClientMessage, Event, QueueOp, SessionInfo } from "../src/protocol"
import { App } from "../src/state/app"
import { type Chip, type Draft, EMPTY } from "../src/state/attachments"
import type { Press } from "../src/state/composer"
import { targetOf } from "../src/state/session"
import { waitFor } from "./helpers"
import { MockServer, noNative } from "./mock"
import { decoders, fakeClient, fakePorts, say as sayIn, sdkGateway } from "./sdk_fakes"

const links: { close(): void }[] = []
afterEach(() => links.splice(0).forEach((link) => link.close()))

async function linkTo(mock: MockServer): Promise<Link> {
  const connect = () => Client.connect(mock.open)
  const link = new Link(await connect(), { connect, sleep: () => Bun.sleep(1) })
  links.push(link)
  return link
}

/** What a server was asked, by request type. */
interface Heard {
  requests(type: string): unknown[]
}

/**
 * A window on H7 0.6 on thread `a` of a FakeGateway that holds `a` and `b`
 * (thread/1 and thread/2). What is sent comes back in the thread's log, as
 * the server's thread actor logs it. `server` hears the sends.
 */
async function world() {
  const { gw, threads } = await sdkGateway([{ title: "first" }, { title: "second" }])
  const ids = new Map([["a", threads[0]!], ["b", threads[1]!]])
  const asked: Record<string, unknown>[] = []
  const ports = fakePorts([], gw)
  ports.send = async (req) => {
    asked.push({ type: "session.send", session_id: req.thread, text: req.text, ...(req.steer ? { steer: true } : {}) })
    sayIn(gw, { kind: "user", text: req.text, ...(req.sendId ? { send_id: req.sendId } : {}) } as Event, req.thread)
    return {}
  }
  ports.open = async (req) => {
    asked.push({ type: "session.open", ...req })
    if (req.thread && !threads.includes(req.thread)) throw new ServerError("not_found", `no thread ${req.thread}`)
    return { thread: req.thread ?? threads[0]! }
  }
  ports.approve = async (req) => void asked.push({ type: "session.approve", ...req })
  const link = new SdkServer(await fakeClient(gw), ports, decoders)
  links.push(link)
  const app = new App(link, noNative)
  await app.enter()
  await waitFor(() => app.sessions.length === 2, "the threads")
  /** Thread `id`'s record, as the list has it. */
  const record = (id: string) => app.threads.get(ids.get(id)!)!
  const open = async (id: string) => {
    await app.session.open(targetOf(record(id)))
    expect(app.session.info?.session_id).toBe(ids.get(id))
  }
  await open("a")
  const server: Heard = { requests: (type) => asked.filter((m) => m.type === type) }
  /** Something happens in thread `a`. */
  const play = (event: Event) => sayIn(gw, event, ids.get("a")!)
  return { server, app, open, record, play, ids }
}

/** A window on thread `a` of a 0.5 mock that holds `a` and `b`: for what only the 0.5 link does. */
async function worldMock(change: Partial<SessionInfo> = {}) {
  const mock = new MockServer()
  mock.thread({ session_id: "a", chat_id: "chat-a", name: "first", ...change })
  mock.thread({ session_id: "b", chat_id: "chat-b", name: "second" })
  const app = new App(await linkTo(mock), noNative)
  await app.enter()
  const open = async (id: string) => {
    await app.session.open(targetOf(mock.record(id)))
    expect(app.session.info?.session_id).toBe(id)
  }
  await open("a")
  return { mock, app, open }
}

const press = (key: string, more: Partial<Press> = {}): Press => ({ key, shiftKey: false, ctrlKey: false, altKey: false, metaKey: false, ...more })
const sent = (mock: Heard) => mock.requests("session.send").map((m) => (m as Extract<ClientMessage, { type: "session.send" }>).text)
const ops = (mock: Heard): QueueOp[] => mock.requests("session.queue").map((m) => (m as Extract<ClientMessage, { type: "session.queue" }>).op)
const texts = (app: App) => app.sends.queue().map((item) => item.text)
const shown = (app: App) => app.composer.draft.text
const said = (app: App) => app.composer.said?.text ?? ""

/** Sends `text` and waits until it left the window. */
async function say(app: App, text: string) {
  app.composer.type(text)
  await app.composer.enter()
  await waitFor(() => app.sends.all.length === 0, `"${text}" to go`)
}

/** `messages` in the queue, which waits: nothing in it goes by itself. */
async function waiting(messages: string[]) {
  const w = await worldMock({ queued: messages.map((text, i) => ({ id: `q${i + 1}`, rev: 1, text, waits: true })) })
  expect(texts(w.app)).toEqual(messages)
  return w
}

describe("drafts", () => {
  test("each thread and the home screen keeps its own", async () => {
    const { app, open } = await world()
    app.composer.type("for a")
    await open("b")
    expect(shown(app)).toBe("")
    app.composer.type("for b")
    app.newThread()
    expect(shown(app)).toBe("")
    app.composer.type("for a new one")
    await open("a")
    expect(shown(app)).toBe("for a")
    await open("b")
    expect(shown(app)).toBe("for b")
    app.newThread()
    expect(shown(app)).toBe("for a new one")
  })

  test("the box is told only of text it did not type", async () => {
    const { app, open } = await world()
    const { puts } = app.composer
    app.composer.type("a")
    app.composer.type("ab")
    expect(app.composer.puts).toBe(puts)
    await open("b")
    expect(app.composer.puts).toBeGreaterThan(puts)
  })

  test("a draft stays through a dropped link, and what is typed meanwhile", async () => {
    const { mock, app } = await worldMock()
    app.composer.type("before")
    mock.kill()
    await waitFor(() => app.status === "reconnecting")
    app.composer.type("before and during")
    await app.composer.enter()
    expect(said(app)).toContain("Reconnecting to h7-server")
    expect(shown(app)).toBe("before and during")
    // Else it would go by itself (sends.test.ts).
    expect(app.composer.escape()).toBe(true)
    mock.start()
    await waitFor(() => app.status === "connected" && app.sends.blocked() === undefined, "the link")
    expect(shown(app)).toBe("before and during")
    // Nothing keeps it from going any more.
    expect(app.composer.said).toBeUndefined()
    await app.composer.enter()
    await waitFor(() => sent(mock).length === 1)
    expect(sent(mock)).toEqual(["before and during"])
  })

  test("after a restart that holds the chat in another thread, its draft moves there: of the one shown and of another", async () => {
    const { mock, app, open } = await worldMock()
    app.composer.type("for a")
    await open("b")
    app.composer.type("for b")
    mock.kill()
    await waitFor(() => app.status === "reconnecting")
    mock.forget("a")
    mock.forget("b")
    mock.thread({ session_id: "a2", chat_id: "chat-a", name: "first" })
    mock.start()
    await waitFor(() => app.session.info !== undefined && app.session.info.session_id !== "b" && app.status === "connected", "b's chat in another thread")
    expect(app.session.info?.chat_id).toBe("chat-b")
    expect(shown(app)).toBe("for b")
    await open("a2")
    expect(shown(app)).toBe("for a")
  })

  test("the draft of a thread that is closed is said, and Up brings it back", async () => {
    const { mock, app, open } = await worldMock()
    app.composer.type("for a")
    await open("b")
    mock.closeThread("a")
    await waitFor(() => app.composer.said !== undefined, "the words")
    expect(said(app)).toBe("A message for a closed thread (first) was not sent. Up in an empty input brings it back.")
    expect(app.composer.up()).toBe(true)
    expect(shown(app)).toBe("for a")
  })

  test("the thread shown is closed: its draft waits for Up on the home screen, whose own draft stays", async () => {
    const { mock, app, open } = await worldMock()
    app.newThread()
    app.composer.type("home")
    await open("a")
    app.composer.type("for a")
    mock.closeThread("a")
    await waitFor(() => app.session.info === undefined)
    await waitFor(() => said(app).includes("closed thread (first)"), "the words")
    expect(shown(app)).toBe("home")
    app.composer.type("")
    app.composer.up()
    expect(shown(app)).toBe("for a")
  })

  /** The words written for a thread that went: told of, and brought back by Up. */
  const kept = (app: App, name: string, text: string) => {
    expect(said(app)).toBe(`A message for a closed thread (${name}) was not sent. Up in an empty input brings it back.`)
    app.composer.type("")
    expect(app.composer.up()).toBe(true)
    expect(shown(app)).toBe(text)
  }

  test("the thread shown is closed while another opens, or then the home screen: what was written in it is kept", async () => {
    for (const home of [false, true]) {
      const { mock, app } = await worldMock()
      mock.slow.set("session.open", 30)
      app.composer.type("for a")
      const opening = app.session.open(targetOf(mock.record("b")))
      mock.closeThread("a")
      await waitFor(() => app.threads.get("a") === undefined, "the word that it closed")
      if (home) app.newThread()
      await opening
      await waitFor(() => app.session.info?.session_id !== "a", "the other one")
      kept(app, "first", "for a")
    }
  })

  test("a server that starts again without the thread shown, and the user goes elsewhere: what was written in it is kept", async () => {
    // Before there is a connection, and once its list is there.
    for (const early of [true, false]) {
      const { mock, app } = await worldMock()
      app.composer.type("for a")
      mock.kill()
      await waitFor(() => app.status === "reconnecting")
      mock.closeThread("a")
      if (early) void app.session.open(targetOf(mock.record("b")))
      else mock.slow.set("sessions.list", 40)
      mock.start()
      await waitFor(() => app.status === "connected" && app.threads.get("a") === undefined, "the list")
      if (!early) app.newThread()
      await waitFor(() => app.session.info?.session_id !== "a", "the other one")
      kept(app, "first", "for a")
    }
  })

  test("a thread no list has yet is not taken for a closed one", async () => {
    const { app, open } = await worldMock()
    app.newThread("/work/demo")
    app.composer.type("start here")
    await app.composer.enter()
    app.composer.type("the next")
    const id = app.session.info!.session_id
    await open("b")
    expect(said(app)).toBe("")
    await waitFor(() => app.threads.get(id) !== undefined, "it in the list")
    await app.session.open(targetOf(app.threads.get(id)!))
    expect(shown(app)).toBe("the next")
  })

  test("the App after this one keeps the words of threads the new server does not have", async () => {
    // Its list came before it took over, or after.
    for (const early of [true, false]) {
      const { mock, app, open } = await worldMock()
      app.composer.type("for a")
      await open("b")
      app.composer.type("for b")
      mock.forget("a")
      mock.forget("b")
      const link = await linkTo(mock)
      if (early) await Bun.sleep(10)
      const next = new App(link, noNative)
      next.takeOver(app)
      await waitFor(() => said(next).includes("closed thread (first)"), "the words")
      expect(shown(next)).toBe("for b")
      next.newThread()
      expect(said(next)).toContain("closed thread (second)")
      next.composer.up()
      expect(shown(next)).toBe("for b")
      next.composer.up()
      expect(shown(next)).toBe("for a")
    }
  })

  test("a chat that comes back under another of its ids has its draft", async () => {
    const { mock, app, open } = await worldMock()
    app.composer.type("draft")
    await open("b")
    mock.thread({ session_id: "n", chat_id: "new", aliases: ["chat-a"] })
    mock.closeThread("a")
    await waitFor(() => app.threads.get("a") === undefined && app.threads.get("n") !== undefined)
    await open("n")
    expect(shown(app)).toBe("draft")
  })

  test("they move to the App after this one, with the history and an edit of the queue", async () => {
    const { mock, app } = await waiting(["one"])
    await say(app, "earlier")
    app.composer.type("draft")
    await app.composer.edit(app.sends.queue()[0]!)
    app.composer.type("one more")
    const next = new App(await linkTo(mock), noNative)
    next.takeOver(app)
    expect(shown(next)).toBe("one more")
    next.composer.leaveQueue()
    expect(shown(next)).toBe("draft")
    next.composer.type("")
    next.composer.picked = undefined
    expect(next.composer.queueKey(press("ArrowUp"))).toBe(false)
    next.composer.up()
    next.composer.queueKey(press("ArrowUp"))
    expect(shown(next)).toBe("earlier")
  })
})

describe("sending", () => {
  test("a message goes, the box is empty, and nothing goes twice", async () => {
    const { server, app } = await world()
    app.composer.type("hello")
    const both = [app.composer.enter(), app.composer.enter()]
    expect(shown(app)).toBe("")
    await Promise.all(both)
    await waitFor(() => sent(server).length > 0)
    await Bun.sleep(20)
    expect(sent(server)).toEqual(["hello"])
  })

  test("blank text is not sent, and stays", async () => {
    const { server, app } = await world()
    app.composer.type("  \n ")
    await app.composer.enter()
    await Bun.sleep(10)
    expect(sent(server)).toEqual([])
    expect(shown(app)).toBe("  \n ")
  })

  test("a refusal gives the words back; sent again as they were they keep their id, changed they get another", async () => {
    const { mock, app } = await worldMock()
    mock.refuse.set("session.send", { code: "unavailable", message: "not now" })
    app.composer.type("again")
    await app.composer.enter()
    await waitFor(() => shown(app) === "again", "the words")
    expect(said(app)).toContain("not now")
    const id = app.composer.draft.sent?.id
    expect(id).toBeDefined()
    // It is in the box, not also among those sent.
    app.composer.type("")
    expect(app.composer.up()).toBe(false)
    app.composer.put({ text: "again", chips: [], sent: { session_id: "a", id: id! } })
    app.composer.type("again!")
    expect(app.composer.draft.sent).toBeUndefined()
  })

  test("its box holds another by then: it says so, and Up brings the first back with its id", async () => {
    const { mock, app } = await worldMock()
    mock.refuse.set("session.send", { code: "unavailable", message: "not now" })
    app.composer.type("first try")
    await app.composer.enter()
    app.composer.type("second")
    await waitFor(() => app.composer.said !== undefined, "the words")
    expect(said(app)).toContain("A message to first was not sent: its input holds another. Up in an empty input brings it back.")
    expect(shown(app)).toBe("second")
    app.composer.type("")
    app.composer.up()
    expect(shown(app)).toBe("first try")
    expect(app.composer.draft.sent?.session_id).toBe("a")
    mock.refuse.clear()
    await app.composer.enter()
    await waitFor(() => app.sends.all.length === 0 && mock.requests("session.send").length === 2)
    const ids = mock.requests("session.send").map((m) => (m as { send_id?: string }).send_id)
    expect(ids[1]).toBe(ids[0]!)
    // Now it is a sent one, and there once.
    app.composer.up()
    app.composer.up()
    expect(shown(app)).toBe("first try")
    expect(app.composer.down()).toBe(true)
    expect(shown(app)).toBe("")
  })

  test("what is typed while another thread opens goes to that thread, and the draft left behind is as it was", async () => {
    const { server, app, record } = await world()
    app.composer.type("for a")
    const opened = app.session.open(targetOf(record("b")))
    app.composer.type("for a and")
    app.composer.type("for a and this")
    await opened
    expect(shown(app)).toBe(" and this")
    await app.session.open(targetOf(record("a")))
    expect(shown(app)).toBe("for a")
    // Behind what waits there already.
    const again = app.session.open(targetOf(record("b")))
    app.composer.type("for a!")
    await again
    expect(shown(app)).toBe(" and this!")
    // Into the middle of what was there.
    const back = app.session.open(targetOf(record("a")))
    app.composer.type(" and now this!")
    await back
    expect(shown(app)).toBe("for a now")
    await app.session.open(targetOf(record("b")))
    expect(shown(app)).toBe(" and this!")
  })

  test("what is typed while a thread opens stays where it is when that fails, or the draft there was changed", async () => {
    const { server, app, record, ids } = await world()
    app.composer.type("one two")
    const gone = app.session.open({ cwd: "/work", title: "gone", session_id: "nobody" })
    app.composer.type("one two three")
    await gone
    expect(app.session.info?.session_id).toBe(ids.get("a"))
    expect(shown(app)).toBe("one two three")
    const opened = app.session.open(targetOf(record("b")))
    app.composer.type("one")
    await opened
    expect(shown(app)).toBe("")
    await app.session.open(targetOf(record("a")))
    expect(shown(app)).toBe("one")
  })

  test("one given back while another thread shows waits in its own box", async () => {
    const { mock, app, open } = await worldMock()
    mock.refuse.set("session.send", { code: "unavailable", message: "not now" })
    mock.slow.set("session.send", 40)
    app.composer.type("for a")
    await app.composer.enter()
    await open("b")
    app.composer.type("for b")
    await waitFor(() => app.composer.said !== undefined, "the words")
    expect(shown(app)).toBe("for b")
    await open("a")
    expect(shown(app)).toBe("for a")
  })

  test("what was said about a thread stays with it; what names one, or says what Up brings, goes along", async () => {
    const { mock, app, open } = await worldMock()
    mock.refuse.set("session.send", { code: "unavailable", message: "nope" })
    app.composer.type("hi")
    await app.composer.enter()
    await waitFor(() => said(app) === "Could not send: nope", "the refusal")
    await open("b")
    expect(said(app)).toBe("")
    app.composer.say("about b", "error")
    app.newThread()
    expect(said(app)).toBe("")
    await open("b")
    mock.closeThread("a")
    await waitFor(() => said(app).includes("closed thread (first)"), "the words")
    app.newThread()
    expect(said(app)).toContain("Up in an empty input brings it back")
    await open("b")
    mock.slow.set("session.send", 30)
    app.composer.type("to b")
    await app.composer.enter()
    app.newThread()
    await waitFor(() => said(app) === "Could not send to second: nope", "the refusal")
    await open("b")
    expect(said(app)).toBe("Could not send to second: nope")
  })

  test("a message that had arrived after all is taken out of the box, unless it was changed", async () => {
    const { app } = await world()
    const back: Draft = { text: "did it go?", chips: [], sent: { session_id: "a", id: "x1" } }
    app.composer.put(back)
    app.composer.arrived("other")
    expect(shown(app)).toBe("did it go?")
    app.composer.arrived("x1")
    expect(shown(app)).toBe("")
    app.composer.put(back)
    app.composer.type("did it go? yes")
    app.composer.arrived("x1")
    expect(shown(app)).toBe("did it go? yes")
  })
})

describe("the home screen", () => {
  test("the first message starts the thread and goes into it; the box takes nothing meanwhile", async () => {
    const { mock, app } = await worldMock()
    app.newThread("/work/demo")
    mock.slow.set("session.open", 20)
    app.composer.type("start here")
    const gone = app.composer.enter()
    expect(app.composer.busy).toBe(true)
    expect(shown(app)).toBe("start here")
    await gone
    await waitFor(() => sent(mock).length === 1)
    expect(sent(mock)).toEqual(["start here"])
    expect(app.session.info).toBeDefined()
    expect(shown(app)).toBe("")
    app.newThread()
    expect(shown(app)).toBe("")
  })

  test("a thread that does not start leaves the words", async () => {
    const { mock, app } = await worldMock()
    app.newThread("/work/demo")
    mock.refuse.set("session.open", { code: "bad_request", message: "no such folder" })
    app.composer.type("start here")
    await app.composer.enter()
    expect(shown(app)).toBe("start here")
    expect(app.session.problem).toContain("no such folder")
    expect(app.composer.busy).toBe(false)
  })

  test("something else opened while it starts: the words stay on the home screen", async () => {
    const { mock, app, open } = await worldMock()
    app.newThread("/work/demo")
    mock.slow.set("session.open", 20)
    app.composer.type("start here")
    const gone = app.composer.enter()
    await open("b")
    await gone
    expect(shown(app)).toBe("")
    expect(sent(mock)).toEqual([])
    app.newThread()
    expect(shown(app)).toBe("start here")
  })

  test("another folder chosen while the command list is awaited: nothing starts, and Enter again starts in it", async () => {
    const { mock, app } = await worldMock()
    mock.thread({ session_id: "o", cwd: "/other" })
    await waitFor(() => app.threads.get("o") !== undefined)
    app.newThread("/work/demo")
    mock.slow.set("commands.list", 20)
    for (const text of ["/usr/bin is full", "/review the code"]) {
      app.folders.choose("/work/demo")
      app.commands.clear()
      app.composer.type(text)
      const gone = app.composer.enter()
      expect(app.composer.busy).toBe(true)
      app.folders.choose("/other")
      await gone
      expect(shown(app)).toBe(text)
      expect(said(app)).toContain("The folder is another one now")
    }
    expect(app.session.info).toBeUndefined()
    expect(sent(mock)).toEqual([])
    await app.composer.enter()
    await waitFor(() => sent(mock).length === 1)
    expect(app.session.info?.cwd).toBe("/other")
  })

  test("a config that starts threads in bypass mode: the first message waits until the user has seen it", async () => {
    const { mock, app } = await worldMock()
    app.newThread("/work/demo")
    mock.newMode = "bypassPermissions"
    app.composer.type("delete it all")
    await app.composer.enter()
    expect(app.session.info?.mode).toBe("bypassPermissions")
    expect(shown(app)).toBe("delete it all")
    expect(app.composer.said).toMatchObject({ level: "warn", text: expect.stringContaining("bypass permissions") })
    await Bun.sleep(10)
    expect(sent(mock)).toEqual([])
    await app.composer.enter()
    await waitFor(() => sent(mock).length === 1)
    expect(sent(mock)).toEqual(["delete it all"])
  })

  test("so does Claude's own settings' bypass mode, while the thread's mode is not known", async () => {
    const { mock, app } = await worldMock()
    app.newThread("/work/demo")
    mock.newMayBypass = true
    app.composer.type("delete it all")
    await app.composer.enter()
    expect(app.session.info?.mode).toBe("default")
    expect(shown(app)).toBe("delete it all")
    expect(app.composer.said).toMatchObject({ level: "warn", text: expect.stringContaining("Claude's own settings") })
    await Bun.sleep(10)
    expect(sent(mock)).toEqual([])
    await app.composer.enter()
    await waitFor(() => sent(mock).length === 1)
    expect(mock.asked.map((dialog) => dialog.title)).toEqual(["Write to a thread that may not ask you?"])
  })

  test("/resume opens the chat list, another command of H7's says what it needs, and one of Claude's is a message", async () => {
    const { mock, app } = await worldMock()
    let lists = 0
    app.pickChat = () => lists++
    app.newThread("/work/demo")
    app.composer.type("/resume")
    await app.composer.enter()
    expect(lists).toBe(1)
    expect(shown(app)).toBe("")
    app.composer.type("/pin")
    await app.composer.enter()
    expect(said(app)).toContain("/pin needs a thread")
    expect(shown(app)).toBe("/pin")
    expect(mock.requests("session.open").length).toBe(1)
    app.composer.type("/compact")
    await app.composer.enter()
    await waitFor(() => sent(mock).length === 1)
    expect(sent(mock)).toEqual(["/compact"])
  })
})

describe("history", () => {
  test("Up goes back through what was sent, Down on to the empty box", async () => {
    const { app } = await worldMock()
    await say(app, "one")
    app.composer.type("two")
    await app.composer.enter()
    const { composer } = app
    // The second waits in the queue: the turn of the first still runs.
    await waitFor(() => texts(app).length === 1)
    composer.up()
    expect(composer.picked).toBeDefined()
    expect(composer.queueKey(press("ArrowUp"))).toBe(true)
    expect(composer.picked).toBeUndefined()
    expect(shown(app)).toBe("two")
    expect(composer.recalling).toBe(true)
    composer.up()
    expect(shown(app)).toBe("one")
    composer.up()
    expect(shown(app)).toBe("one")
    composer.down()
    composer.down()
    expect(shown(app)).toBe("")
    expect(composer.recalling).toBe(false)
    expect(composer.down()).toBe(false)
  })

  test("Up is the caret's while the user's own text is there", async () => {
    const { app } = await world()
    await say(app, "one")
    app.composer.type("mine")
    expect(app.composer.up()).toBe(false)
    expect(shown(app)).toBe("mine")
  })

  test("a message only recalled is no draft of the thread; changed, it is", async () => {
    const { app, open } = await world()
    await say(app, "one")
    app.composer.up()
    await open("b")
    await open("a")
    expect(shown(app)).toBe("")
    app.composer.up()
    app.composer.type("one more")
    await open("b")
    await open("a")
    expect(shown(app)).toBe("one more")
  })

  test("the newest 100 are kept, pictures only in the newest 5; one that was not sent stays whole", async () => {
    const { app } = await world()
    const { composer } = app
    const image: Chip = { kind: "image", mark: "[Image #1]", image: { media_type: "image/png", data: "AAAA" } }
    composer.giveBack({ session: { ...app.session.info!, session_id: "gone", chat_id: "none" }, gone: true, draft: { text: "[Image #1] kept", chips: [image] } })
    // Only what was sent is asked of here.
    app.sends.send = () => true
    for (let i = 0; i < 150; i++) {
      composer.put({ text: `message ${i} [Image #1]`, chips: [image] })
      await composer.enter()
    }
    for (let i = 0; i < 5; i++) {
      composer.up()
      expect(shown(app)).toBe(`message ${149 - i} [Image #1]`)
      expect(composer.draft.chips).toEqual([image])
    }
    composer.up()
    expect(shown(app)).toBe("message 144 [Image #1]")
    expect(composer.draft.chips).toEqual([])
    for (let i = 0; i < 95; i++) composer.up()
    expect(shown(app)).toBe("[Image #1] kept")
    expect(composer.draft.chips).toEqual([image])
  })
})

describe("the queue", () => {
  test("Up on an empty box picks the last; Up and Down move; Down past the end leaves", async () => {
    const { app } = await waiting(["one", "two", "three"])
    const { composer } = app
    expect(composer.up()).toBe(true)
    expect(composer.picked).toBe("q3")
    composer.queueKey(press("ArrowUp"))
    composer.queueKey(press("ArrowUp"))
    expect(composer.picked).toBe("q1")
    for (let i = 0; i < 3; i++) composer.queueKey(press("ArrowDown"))
    expect(composer.picked).toBeUndefined()
  })

  test("Enter edits the picked message, and Enter saves it in its place", async () => {
    const { mock, app } = await waiting(["fix the tset", "then commit"])
    const { composer } = app
    composer.up()
    composer.queueKey(press("ArrowUp"))
    composer.queueKey(press("Enter"))
    await waitFor(() => composer.editing !== undefined)
    expect(shown(app)).toBe("fix the tset")
    composer.type("fix the test")
    await composer.enter()
    await waitFor(() => texts(app)[0] === "fix the test", "the edit")
    expect(ops(mock)).toEqual([{ kind: "edit", text: "fix the test" }])
    expect(composer.editing).toBeUndefined()
    expect(shown(app)).toBe("")
    expect(sent(mock)).toEqual([])
  })

  test("what the thread's box held waits under an edit, and Esc drops the edit", async () => {
    const { mock, app } = await waiting(["one"])
    const { composer } = app
    composer.type("my draft")
    await composer.edit(app.sends.queue()[0]!)
    composer.type("one more")
    expect(composer.escape()).toBe(true)
    expect(shown(app)).toBe("my draft")
    expect(ops(mock)).toEqual([])
  })

  test("Edit on another message keeps what was changed of the first, for Up", async () => {
    const { app } = await waiting(["one", "two"])
    const { composer } = app
    await composer.edit(app.sends.queue()[0]!)
    composer.type("one, much changed")
    await composer.edit(app.sends.queue()[1]!)
    expect(shown(app)).toBe("two")
    composer.leaveQueue()
    composer.up()
    for (let i = 0; i < 2; i++) composer.queueKey(press("ArrowUp"))
    expect(shown(app)).toBe("one, much changed")
  })

  test("Esc while an edit is saved does not leave it: refused, the text is still there", async () => {
    const { mock, app } = await waiting(["one"])
    await app.composer.edit(app.sends.queue()[0]!)
    app.composer.type("one more")
    mock.slow.set("session.queue", 20)
    mock.refuse.set("session.queue", { code: "unavailable", message: "no" })
    const saving = app.composer.enter()
    expect(app.composer.escape()).toBe(true)
    await saving
    expect(shown(app)).toBe("one more")
    expect(app.composer.editing).toBeDefined()
  })

  test("an edit emptied is not saved, and says how to leave it", async () => {
    const { mock, app } = await waiting(["one"])
    await app.composer.edit(app.sends.queue()[0]!)
    app.composer.type(" ")
    await app.composer.enter()
    expect(said(app)).toContain("Nothing is left of that message")
    expect(ops(mock)).toEqual([])
  })

  test("an edit with nothing changed gives the thread's draft back when its message goes", async () => {
    const { mock, app } = await waiting(["one"])
    app.composer.type("my draft")
    await app.composer.edit(app.sends.queue()[0]!)
    mock.changeQueue("a", "q1", { kind: "withdraw" })
    await waitFor(() => app.composer.editing === undefined)
    expect(shown(app)).toBe("my draft")
  })

  test("a message that goes while its whole text is fetched is not edited", async () => {
    const { mock, app } = await worldMock({ busy: true })
    mock.sendElsewhere("a", "x".repeat(9000))
    await waitFor(() => texts(app).length === 1)
    const item = app.sends.queue()[0]!
    const { sends } = app
    const whole = sends.whole.bind(sends)
    sends.whole = async (one) => {
      const got = await whole(one)
      mock.changeQueue("a", item.id, { kind: "withdraw" })
      await waitFor(() => texts(app).length === 0)
      return got
    }
    await app.composer.edit(item)
    expect(app.composer.editing).toBeUndefined()
    expect(said(app)).toContain("no longer queued")
  })

  test("a restart puts the chat in another thread: its q1 is another message, so the edit is over and its text a draft", async () => {
    const { mock, app } = await waiting(["one"])
    await app.composer.edit(app.sends.queue()[0]!)
    app.composer.type("one, changed")
    app.composer.shows({ ...mock.record("a"), session_id: "n" }, mock.record("a"))
    expect(app.composer.editing).toBeUndefined()
    expect(app.composer.picked).toBeUndefined()
  })

  test("a menu opens on what is typed, but `/` not in a queued message, which is saved and not run", async () => {
    const { mock, app } = await waiting(["/compact"])
    app.composer.type("/comp")
    expect(app.composer.suggests).toBe(true)
    await app.composer.edit(app.sends.queue()[0]!)
    app.composer.type("/compac")
    expect(app.composer.suggests).toBe(false)
    app.composer.type("/compact @src")
    expect(app.composer.suggests).toBe(true)
    app.composer.leaveQueue()
    mock.play("a", { kind: "approval_needed", request_id: "r", tool: "Bash", input: { command: "ls" } })
    await waitFor(() => app.session.cards.length === 1)
    expect(app.composer.suggests).toBe(false)
  })

  test("a cut message is read whole before it is edited", async () => {
    const long = `${"x".repeat(9000)} the end`
    const { mock, app } = await worldMock({ busy: true })
    mock.sendElsewhere("a", long)
    await waitFor(() => texts(app).length === 1)
    expect(app.sends.queue()[0]!.cut).toBe(true)
    await app.composer.edit(app.sends.queue()[0]!)
    expect(ops(mock)).toEqual([{ kind: "get" }])
    expect(shown(app)).toBe(long)
  })

  test("another window changed it first: the text stays, and Enter again saves it over theirs", async () => {
    const { mock, app } = await waiting(["one"])
    const { composer } = app
    await composer.edit(app.sends.queue()[0]!)
    composer.type("mine")
    mock.changeQueue("a", "q1", { kind: "edit", text: "theirs" })
    await waitFor(() => texts(app)[0] === "theirs")
    await composer.enter()
    expect(said(app)).toBe("Another window changed that message first: Enter again saves yours over it")
    expect(shown(app)).toBe("mine")
    await composer.enter()
    await waitFor(() => texts(app)[0] === "mine", "the second save")
    expect(composer.editing).toBeUndefined()
  })

  test("a save that fails otherwise stays an edit: Enter saves it again, not sends it", async () => {
    const { mock, app } = await waiting(["one"])
    await app.composer.edit(app.sends.queue()[0]!)
    app.composer.type("one more")
    mock.refuse.set("session.queue", { code: "unavailable", message: "busy" })
    await app.composer.enter()
    expect(shown(app)).toBe("one more")
    expect(app.composer.editing).toBeDefined()
    expect(app.composer.busy).toBe(false)
    mock.refuse.clear()
    await app.composer.enter()
    await waitFor(() => texts(app)[0] === "one more", "the second save")
    expect(sent(mock)).toEqual([])
  })

  test("the message being edited goes: its text stays in the box as a draft, and what waited under it is for Up", async () => {
    const { mock, app } = await waiting(["one"])
    const { composer } = app
    composer.type("my draft")
    await composer.edit(app.sends.queue()[0]!)
    composer.type("one more")
    mock.changeQueue("a", "q1", { kind: "withdraw" })
    await waitFor(() => composer.editing === undefined)
    expect(shown(app)).toBe("one more")
    expect(said(app)).toContain("no longer queued (sent or withdrawn): your text stays in the composer")
    composer.type("")
    composer.up()
    expect(shown(app)).toBe("my draft")
  })

  test("going to another thread leaves the edit, and Up has what was changed", async () => {
    const { mock, app, open } = await waiting(["one"])
    await app.composer.edit(app.sends.queue()[0]!)
    app.composer.type("one more")
    await open("b")
    expect(app.composer.editing).toBeUndefined()
    expect(shown(app)).toBe("")
    await app.composer.enter()
    expect(ops(mock)).toEqual([])
    app.composer.up()
    expect(shown(app)).toBe("one more")
  })

  test("Delete takes the picked one out and goes to the next; Backspace and Delete with a modifier leave it", async () => {
    const { mock, app } = await waiting(["one", "two", "three"])
    const { composer } = app
    for (const key of [press("Backspace"), press("Delete", { ctrlKey: true }), press("Delete", { altKey: true }), press("Delete", { metaKey: true })]) {
      composer.up()
      expect(composer.queueKey(key)).toBe(false)
      expect(composer.picked).toBeUndefined()
    }
    composer.up()
    composer.queueKey(press("ArrowUp"))
    composer.queueKey(press("Delete"))
    await waitFor(() => texts(app).length === 2, "the withdraw")
    expect(texts(app)).toEqual(["one", "three"])
    expect(composer.picked).toBe("q3")
    expect(ops(mock)).toEqual([{ kind: "withdraw" }])
  })

  test("a picked message another window takes out ends the pick: Delete then takes nothing out", async () => {
    const { mock, app } = await waiting(["one", "two"])
    const { composer } = app
    composer.up()
    mock.changeQueue("a", "q2", { kind: "withdraw" })
    await waitFor(() => texts(app).length === 1)
    expect(composer.picked).toBeUndefined()
    expect(composer.queueKey(press("Delete"))).toBe(false)
    expect(ops(mock)).toEqual([])
  })

  test("a withdraw the server refuses leaves the pick, and does not move it when the message goes later", async () => {
    const { mock, app } = await waiting(["one", "two"])
    const { composer } = app
    composer.up()
    composer.queueKey(press("ArrowUp"))
    mock.refuse.set("session.queue", { code: "bad_request", message: "changed" })
    composer.queueKey(press("Delete"))
    await waitFor(() => composer.said !== undefined)
    expect(composer.picked).toBe("q1")
    mock.changeQueue("a", "q1", { kind: "withdraw" })
    await waitFor(() => texts(app).length === 1)
    expect(composer.picked).toBeUndefined()
  })

  test("shift+Up and shift+Down move it, and it stays picked", async () => {
    const { mock, app } = await waiting(["one", "two", "three"])
    const { composer } = app
    composer.up()
    composer.queueKey(press("ArrowUp", { shiftKey: true }))
    await waitFor(() => texts(app)[1] === "three")
    composer.queueKey(press("ArrowDown", { shiftKey: true }))
    await waitFor(() => texts(app)[2] === "three")
    expect(composer.picked).toBe("q3")
    // No further than the end.
    composer.queueKey(press("ArrowDown", { shiftKey: true }))
    expect(ops(mock)).toEqual([
      { kind: "move", to: 1 },
      { kind: "move", to: 2 },
    ])
  })

  test("s sends it now; a letter leaves the queue and is the box's", async () => {
    const { mock, app } = await waiting(["one", "two"])
    const { composer } = app
    composer.up()
    expect(composer.queueKey(press("h"))).toBe(false)
    expect(composer.picked).toBeUndefined()
    composer.up()
    expect(composer.queueKey(press("s"))).toBe(true)
    await waitFor(() => texts(app).length === 1, "it to go")
    expect(ops(mock)).toEqual([{ kind: "send_now" }])
    expect(texts(app)).toEqual(["one"])
  })
})

describe("steering", () => {
  const steers = (mock: Heard) => mock.requests("session.send").map((m) => (m as Extract<ClientMessage, { type: "session.send" }>).steer)

  test("with nothing written it answers no card, and says so", async () => {
    const { server, app, play } = await world()
    await say(app, "go")
    play({ kind: "approval_needed", request_id: "r", tool: "Bash", input: { command: "ls" } })
    await waitFor(() => app.session.cards.length === 1)
    await app.composer.enter(true)
    expect(said(app)).toBe("Nothing to steer: type the message first, or answer the card")
    expect([app.session.cards.length, server.requests("session.approve").length, sent(server)]).toEqual([1, 0, ["go"]])
  })

  test("on a queued message being edited it saves, as Enter does", async () => {
    const { mock, app } = await waiting(["one"])
    await app.composer.edit(app.sends.queue()[0]!)
    app.composer.type("one, better")
    await app.composer.enter(true)
    expect(ops(mock)).toEqual([{ kind: "edit", text: "one, better" }])
    expect(sent(mock)).toEqual([])
  })

  test("idle, and with a cut turn, it does what Enter does", async () => {
    const { mock, app } = await worldMock({ interrupted: true })
    await app.composer.enter(true)
    await waitFor(() => sent(mock).length === 1, "the continue")
    expect([sent(mock), steers(mock)]).toEqual([["continue"], [true]])
  })
})

describe("stopping and going on", () => {
  test("Esc stops the turn, but not while a card waits; an idle thread's cancels a wait to resume, which only the server knows", async () => {
    const { mock, app } = await worldMock()
    expect(app.composer.escape()).toBe(false)
    await waitFor(() => mock.requests("session.interrupt").length === 1, "the idle one")
    expect(mock.requests("session.interrupt")).toEqual([{ type: "session.interrupt", session_id: "a" }])
    await say(app, "go")
    await waitFor(() => app.session.info?.busy === true)
    mock.play("a", { kind: "approval_needed", request_id: "r", tool: "Bash", input: { command: "ls" } })
    await waitFor(() => app.session.cards.length === 1)
    expect(app.composer.escape()).toBe(false)
    mock.answer("a", "r")
    await waitFor(() => app.session.cards.length === 0)
    expect(mock.requests("session.interrupt")).toHaveLength(1)
    expect(app.composer.escape()).toBe(true)
    await waitFor(() => mock.requests("session.interrupt").length === 2)
    app.newThread()
    expect(app.composer.escape()).toBe(false)
    await Bun.sleep(10)
    expect(mock.requests("session.interrupt")).toHaveLength(2)
  })

  test("Enter in the empty box goes on with a cut turn, once", async () => {
    const { mock, app } = await worldMock({ interrupted: true })
    mock.silent.add("session.send")
    expect(app.composer.goesOn).toBe(true)
    await app.composer.enter()
    expect(app.composer.goesOn).toBe(false)
    await app.composer.enter()
    await waitFor(() => sent(mock).length > 0)
    await Bun.sleep(10)
    expect(sent(mock)).toEqual(["continue"])
  })

  test("a message to a cut turn is what goes on with it; one that does not go leaves it to Enter again", async () => {
    const { mock, app } = await worldMock({ interrupted: true })
    mock.refuse.set("session.send", { code: "unavailable", message: "not now" })
    app.composer.type("go on, but slowly")
    await app.composer.enter()
    expect(app.composer.goesOn).toBe(false)
    await waitFor(() => shown(app) !== "")
    app.composer.type("")
    expect(app.composer.goesOn).toBe(true)
  })

  test("no turn is gone on with while a card waits or none was cut", async () => {
    const { app } = await worldMock()
    expect(app.composer.goesOn).toBe(false)
    const { app: other, mock } = await worldMock({ interrupted: true })
    mock.play("a", { kind: "approval_needed", request_id: "r", tool: "Bash", input: { command: "ls" } })
    await waitFor(() => other.session.cards.length === 1)
    expect(other.composer.goesOn).toBe(false)
  })
})

test("what is said goes when the user writes, and one word takes the place of another", async () => {
  const { app } = await world()
  app.composer.say("one")
  app.composer.say("two", "error")
  expect(app.composer.said).toEqual({ text: "two", level: "error" })
  app.composer.type("x")
  expect(app.composer.said).toBeUndefined()
  app.composer.put(EMPTY)
  expect(shown(app)).toBe("")
})

