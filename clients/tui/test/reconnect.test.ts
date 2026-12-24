// A window whose connection drops: it says so, gets a new one, and opens
// its thread again (the same session, or its chat after a restart).

import { expect, test } from "bun:test"

import { MockServer, type Script } from "../mock/server"
import { Client } from "../src/connection/client"
import { Link } from "../src/connection/link"
import { App, GUARD_MS } from "../src/state/app"
import { statusLine } from "../src/ui/chrome"
import { plain } from "../src/view/text"
import { demo, freshAddress, hasReply, hasText, press, type, waitFor } from "./helpers"

async function linked(options: { windowMs?: number } = {}, script: Script = demo) {
  // A restarted server listens on a new pipe: Windows may hold the old
  // name a moment. The window finds it there, as it would the old one.
  let address = freshAddress()
  let server = new MockServer(script)
  await server.listen(address)
  const connect = () => Client.connect(address)
  const link = new Link(await connect(), { connect, ...options })
  let now = 1_000_000
  const app = new App(link, { cwd: "/work/demo", version: "0.1.0", now: () => now, clipboard: async () => undefined })
  const lost: number[] = []
  let gone: Error | undefined
  link.onLost(() => {
    lost.push(1)
    app.lost()
  })
  link.onBack(() => void app.reconnected())
  link.onGone((error) => (gone = error))
  return {
    link,
    app,
    lost: () => lost.length,
    gone: () => gone,
    server: () => server,
    advance: (ms: number) => (now += ms),
    /** A new server on the same address, with nothing of the old one's sessions; `caps`: what it grants. */
    restart: async (options: { caps?: string[] } = {}) => {
      await server.close()
      server = new MockServer(script, options)
      const next = freshAddress()
      await server.listen(next)
      address = next
    },
    close: async () => {
      link.close()
      await server.close()
    },
  }
}

const count = (app: App, kind: string) => app.transcript.items.filter((item) => item.kind === kind).length

test("a dropped window reconnects and keeps its session, and what it missed shows once", async () => {
  const w = await linked()
  try {
    await w.app.open()
    type(w.app, "Reply with exactly: pong")
    press(w.app, "enter")
    await waitFor(() => !w.app.session!.busy && hasReply(w.app, "pong"), "the turn")
    const id = w.app.session!.session_id
    const users = count(w.app, "user")

    // The next hello takes a moment, so the window is seen reconnecting.
    w.server().slow.set("hello", 100)
    w.server().drop()
    await waitFor(() => w.lost() === 1, "the drop")
    expect(w.app.reconnecting).toBe(true)
    expect(plain(statusLine(w.app, 80))).toContain("reconnecting to h7-server")
    // While it is down, the thread goes on.
    w.server().play(id, { kind: "notice", text: "while you were away", level: "info" })

    await waitFor(() => !w.app.reconnecting, "the reconnect")
    expect(w.app.session!.session_id).toBe(id)
    expect(hasText(w.app, "while you were away")).toBe(true)
    expect(count(w.app, "user")).toBe(users)
    expect(w.gone()).toBeUndefined()
    // Attached again: live events come, each once.
    w.server().play(id, { kind: "notice", text: "and now", level: "info" })
    await waitFor(() => hasText(w.app, "and now"), "a live event")
    expect(JSON.stringify(w.app.transcript.items).split("and now").length).toBe(2)
    // One request to come back: the thread by id.
    expect(w.server().received.filter((m) => m.type === "session.open" && m.session_id === id)).toHaveLength(1)
    expect(w.server().received.filter((m) => m.type === "sessions.list")).toHaveLength(0)
  } finally {
    await w.close()
  }
})

// A rejoin rebuilt every card from the replay: the answer typed so far
// was lost, though the server still waited on the same question.
test("a rejoin keeps what was done on a card the server still waits on", async () => {
  const w = await linked()
  try {
    await w.app.open()
    type(w.app, "ask me")
    press(w.app, "enter")
    await waitFor(() => w.app.cards.length > 0, "the question")
    const card = w.app.cards[0]!
    if (card.kind !== "questions") throw new Error("not a question")
    card.questions.cursor = 2
    card.questions.choose()
    card.questions.typing = "teal"
    w.server().drop()
    await waitFor(() => w.lost() === 1, "the drop")
    await waitFor(() => !w.app.reconnecting, "the reconnect")
    expect(w.app.cards).toHaveLength(1)
    const back = w.app.cards[0]!
    expect(back.kind === "questions" && back.questions.typing).toBe("teal")
  } finally {
    await w.close()
  }
})

test("after a server restart the window opens its chat again by id", async () => {
  const w = await linked()
  try {
    await w.app.open("chat-1")
    expect(w.app.session!.chat_id).toBe("chat-1")
    const before = w.app.transcript.items.length
    await w.restart()
    await waitFor(() => w.lost() === 1, "the drop")
    await waitFor(() => !w.app.reconnecting, "the reconnect")
    expect(w.app.session!.chat_id).toBe("chat-1")
    expect(w.app.transcript.items.length).toBe(before)
    const opens = w.server().received.filter((m) => m.type === "session.open")
    expect(opens).toEqual([expect.objectContaining({ chat_id: "chat-1" })])
  } finally {
    await w.close()
  }
})

test("a chat nobody wrote in comes back as a new one after a restart", async () => {
  const w = await linked()
  try {
    await w.app.open()
    await w.restart()
    await waitFor(() => w.lost() === 1, "the drop")
    await waitFor(() => !w.app.reconnecting, "the reconnect")
    expect(w.app.session).toBeDefined()
    expect(w.app.session!.chat_id).toBeUndefined()
    expect(w.server().received.filter((m) => m.type === "session.open")).toHaveLength(1)
  } finally {
    await w.close()
  }
})

test("while it reconnects, a message waits in the input", async () => {
  const w = await linked({ windowMs: 5000 })
  try {
    await w.app.open()
    await w.server().close()
    await waitFor(() => w.lost() === 1, "the drop")
    type(w.app, "hello")
    press(w.app, "enter")
    expect(w.app.composer.text()).toBe("hello")
    expect(w.app.toastText()).toContain("Reconnecting")
  } finally {
    await w.close()
  }
})

test("a window that cannot reconnect in time gives up", async () => {
  const w = await linked({ windowMs: 300 })
  try {
    await w.app.open()
    await w.server().close()
    await waitFor(() => w.gone() !== undefined, "giving up")
    expect(w.link.up).toBe(false)
  } finally {
    await w.close()
  }
})

test("closing the link never reconnects", async () => {
  const w = await linked()
  try {
    await w.app.open()
    w.link.close()
    await Bun.sleep(50)
    expect(w.lost()).toBe(0)
  } finally {
    await w.close()
  }
})

// Link forwarded the list the server sends after hello to nobody: the app
// registered a moment later, and started with no threads.
test("the thread list that comes with hello reaches the app", async () => {
  const address = freshAddress()
  const server = new MockServer(demo)
  await server.listen(address)
  try {
    const other = await Client.connect(address)
    await other.request({ type: "session.open", cwd: "/work/demo" })
    const connect = () => Client.connect(address)
    const link = new Link(await connect(), { connect })
    // The list came with hello_ok, before anyone listened.
    await Bun.sleep(50)
    const app = new App(link, { cwd: "/work/demo", version: "0.1.0", clipboard: async () => undefined })
    expect(app.threads.size).toBe(1)
    link.close()
    other.close()
  } finally {
    await server.close()
  }
})

// After `h7 stop` every open window started the server again at once, so
// the server never stayed stopped and an upgrade found its file in use.
test("after h7 stop a window waits for a server to appear instead of starting one", async () => {
  let address = freshAddress()
  let server = new MockServer(demo)
  await server.listen(address)
  let started = 0
  const connect = () => {
    started++
    return Client.connect(address)
  }
  const find = () => Client.connect(address)
  const link = new Link(await Client.connect(address), { connect, find, stoppedMs: 10_000 })
  const app = new App(link, { cwd: "/work/demo", version: "0.1.0", clipboard: async () => undefined })
  link.onLost((stopped) => app.lost(stopped))
  link.onBack(() => void app.reconnected())
  let gone: Error | undefined
  link.onGone((error) => (gone = error))
  try {
    await app.open()
    const stopper = await Client.connect(address)
    await stopper.request({ type: "server.stop" }).catch(() => {})
    await waitFor(() => app.reconnecting, "the drop")
    expect(app.serverStopped).toBe(true)
    expect(plain(statusLine(app, 100))).toContain("h7-server stopped, waiting")
    await Bun.sleep(400)
    expect(started).toBe(0)
    expect(gone).toBeUndefined()
    // An upgrade starts the new server: the window finds it.
    address = freshAddress()
    server = new MockServer(demo)
    await server.listen(address)
    await waitFor(() => !app.reconnecting, "the reconnect")
    expect(app.serverStopped).toBe(false)
    expect(started).toBe(0)
  } finally {
    link.close()
    await server.close()
  }
})

test("a window whose stopped server never comes back leaves, saying why", async () => {
  const address = freshAddress()
  const server = new MockServer(demo)
  await server.listen(address)
  const connect = () => Client.connect(address)
  const link = new Link(await connect(), { connect, find: connect, stoppedMs: 300 })
  let gone: Error | undefined
  link.onGone((error) => (gone = error))
  try {
    const stopper = await Client.connect(address)
    await stopper.request({ type: "server.stop" }).catch(() => {})
    await waitFor(() => gone !== undefined, "the window to give up")
    expect(gone!.message).toContain("stopped")
  } finally {
    link.close()
    await server.close()
  }
})

// Session ids start over on a new server. A window on a chat nobody wrote
// in found another window's new chat under its old id, and joined it.
test("after a restart a window on a fresh chat never joins another window's by its old id", async () => {
  let address = freshAddress()
  let server = new MockServer(demo)
  await server.listen(address)
  const window = async (delayMs: number) => {
    const connect = async () => {
      await Bun.sleep(delayMs)
      return Client.connect(address)
    }
    const link = new Link(await Client.connect(address), { connect })
    const app = new App(link, { cwd: "/work/demo", version: "0.1.0", clipboard: async () => undefined })
    const w = { link, app, back: 0 }
    link.onLost((stopped) => app.lost(stopped))
    link.onBack(() => void app.reconnected().then(() => w.back++))
    return w
  }
  const b = await window(1500)
  const a = await window(0)
  try {
    await b.app.open()
    await a.app.open()
    await server.close()
    address = freshAddress()
    server = new MockServer(demo)
    await server.listen(address)
    await waitFor(() => a.back === 1 && b.back === 1, "both back")
    expect(b.app.session!.session_id).not.toBe(a.app.session!.session_id)
  } finally {
    a.link.close()
    b.link.close()
    await server.close()
  }
})

// On a rejoin of the same session, what came in the reply's chunk (plugin
// pieces, live events) was applied to the old view and then wiped.
test("a rejoin keeps the plugin pieces that come with its reply", async () => {
  const w = await linked()
  try {
    await w.app.open()
    // Written in: it outlives the drop (a fresh one would end with it).
    type(w.app, "Reply with exactly: pong")
    press(w.app, "enter")
    await waitFor(() => !w.app.session!.busy && hasReply(w.app, "pong"), "the turn")
    type(w.app, "/status")
    press(w.app, "enter")
    await waitFor(() => w.app.segments.has("demo"), "the segment")
    const id = w.app.session!.session_id
    w.server().drop()
    await waitFor(() => w.lost() === 1, "the drop")
    await waitFor(() => !w.app.reconnecting, "the reconnect")
    expect(w.app.session!.session_id).toBe(id)
    expect(w.app.segments.has("demo")).toBe(true)
  } finally {
    await w.close()
  }
})

// A message whose send failed with the connection was gone, images too.
test("a message the dropped connection did not send waits in the input, images too", async () => {
  const w = await linked()
  try {
    await w.app.open()
    w.app.composer.attach({ media_type: "image/png", data: "iVBORw0KGgo=" })
    type(w.app, " look")
    w.server().slow.set("session.send", 300)
    press(w.app, "enter")
    expect(w.app.composer.isEmpty()).toBe(true)
    w.server().drop()
    await waitFor(() => !w.app.composer.isEmpty(), "the message back")
    expect(w.app.composer.text()).toBe("[Image #1] look")
    expect(w.app.composer.images()).toHaveLength(1)
  } finally {
    await w.close()
  }
})

// R5 round 6: after a reconnect, a message on its way stayed followed
// though the transcript showed its turn ended: a later `ended` gave back a
// message that had gone.
test("a rejoin stops following a message whose turn ended meanwhile", async () => {
  const w = await linked()
  try {
    await w.app.open()
    const id = w.app.session!.session_id
    // Used: the thread outlives the drop.
    type(w.app, "Reply with exactly: pong")
    press(w.app, "enter")
    await waitFor(() => !w.app.session!.busy && hasReply(w.app, "pong"), "the turn")
    w.server().holdSends = 1
    type(w.app, "hello there")
    press(w.app, "enter")
    const sends = () => w.server().received.filter((m) => m.type === "session.send")
    await waitFor(() => sends().length === 2, "the send")
    await Bun.sleep(30)
    const send = sends()[1] as { send_id: string }
    // The next hello takes a moment: what follows happens while it is away.
    w.server().slow.set("hello", 100)
    w.server().drop()
    await waitFor(() => w.lost() === 1, "the drop")
    w.server().play(id, { kind: "user", text: "hello there", send_id: send.send_id })
    w.server().play(id, { kind: "turn_ended", cost_usd: 0, duration_ms: 1, context_used: 0, context_window: 0 } as never)
    await waitFor(() => !w.app.reconnecting, "the reconnect")
    expect(w.app.session!.session_id).toBe(id)
    w.server().play(id, { kind: "ended", reason: "claude stopped" })
    await Bun.sleep(50)
    expect(w.app.composer.isEmpty()).toBe(true)
  } finally {
    await w.close()
  }
})

// R5 round 6: a reconnect that landed on another thread dropped the
// messages on their way in the one lost.
test("a message on its way comes back in the thread that replaced its own", async () => {
  const w = await linked()
  try {
    await w.app.open()
    const id = w.app.session!.session_id
    w.server().holdSends = 1
    type(w.app, "hello there")
    press(w.app, "enter")
    await waitFor(() => w.server().received.some((m) => m.type === "session.send"), "the send")
    await Bun.sleep(30)
    await w.restart()
    await waitFor(() => w.lost() === 1, "the drop")
    await waitFor(() => !w.app.reconnecting, "the reconnect")
    expect(w.app.session!.session_id).not.toBe(id)
    await waitFor(() => w.app.composer.text() === "hello there", "the message back in the input")
  } finally {
    await w.close()
  }
})

// R5 round 3 (minor): a server that restarted keeps the thread's id but no
// send_id in its transcript; a message on its way stayed followed, and the
// next turn's end dropped it without a word.
test("a rejoin whose transcript does not show a message on its way gives it back with its id", async () => {
  const w = await linked()
  try {
    await w.app.open()
    const id = w.app.session!.session_id
    // Used: the thread outlives the drop.
    type(w.app, "Reply with exactly: pong")
    press(w.app, "enter")
    await waitFor(() => !w.app.session!.busy && hasReply(w.app, "pong"), "the turn")
    w.server().holdSends = 1
    type(w.app, "hello there")
    press(w.app, "enter")
    const sends = () => (w.server().received.filter((m) => m.type === "session.send") as { send_id: string }[]).slice(1)
    await waitFor(() => sends().length === 1, "the send")
    await Bun.sleep(30)
    w.server().drop()
    await waitFor(() => w.lost() === 1, "the drop")
    await waitFor(() => !w.app.reconnecting, "the reconnect")
    expect(w.app.session!.session_id).toBe(id)
    await waitFor(() => w.app.composer.text() === "hello there", "the message back in the input")
    w.advance(GUARD_MS)
    press(w.app, "enter")
    await waitFor(() => sends().length === 2, "the send again")
    expect(sends()[1]!.send_id).toBe(sends()[0]!.send_id)
  } finally {
    await w.close()
  }
})

// R5 round 4 (minor): a queued message's `user` event comes only when its
// turn starts; a rejoin on the busy thread gave it back while the server
// still had it queued, so it ran and waited in the input too.
test("a message queued on a thread still busy after a drop stays sent", async () => {
  const w = await linked()
  try {
    await w.app.open()
    const id = w.app.session!.session_id
    type(w.app, "slow")
    press(w.app, "enter")
    await waitFor(() => w.app.session?.busy === true, "the turn to start")
    type(w.app, "hello there")
    press(w.app, "enter")
    await waitFor(() => hasText(w.app, "Queued: this message is sent when the current turn ends."), "the queued notice")
    w.server().drop()
    await waitFor(() => w.lost() === 1, "the drop")
    await waitFor(() => !w.app.reconnecting, "the reconnect")
    expect(w.app.session!.session_id).toBe(id)
    expect(w.app.session!.busy).toBe(true)
    await Bun.sleep(50)
    expect(w.app.composer.isEmpty()).toBe(true)
    // Esc stops the turn: it waits in the server's queue (paused), and
    // still does not come back.
    press(w.app, "escape")
    await waitFor(() => !w.app.session!.busy && w.app.session!.queued?.length === 1, "the stop")
    expect(count(w.app, "user")).toBe(1)
    expect(w.app.composer.isEmpty()).toBe(true)
  } finally {
    await w.close()
  }
})

test("tool output is joined mid-line through the link only while the server grants output.delta", async () => {
  const w = await linked()
  try {
    await w.app.open()
    expect(w.link.caps).toContain("output.delta")
    const id = w.app.session!.session_id
    const live = (tool: string) => {
      const item = w.app.transcript.items.find((i) => i.kind === "tool" && i.tool.id === tool)
      return item?.kind === "tool" ? item.tool.live : undefined
    }
    w.server().play(id, { kind: "tool_call", id: "t1", name: "Bash", input: { command: "make" } })
    for (const text of ["working", " 50%"]) w.server().play(id, { kind: "tool_output", id: "t1", text })
    await waitFor(() => live("t1")?.length === 1 && live("t1")![0] === "working 50%", "the joined line")

    // An older server after a reconnect grants none: each event is whole lines.
    await w.restart({ caps: [] })
    await waitFor(() => w.lost() === 1, "the drop")
    await waitFor(() => !w.app.reconnecting, "the reconnect")
    expect(w.link.caps).toEqual([])
    const again = w.app.session!.session_id
    w.server().play(again, { kind: "tool_call", id: "t2", name: "Bash", input: { command: "make" } })
    for (const text of ["working", "working 50%"]) w.server().play(again, { kind: "tool_output", id: "t2", text })
    await waitFor(() => live("t2")?.length === 2, "the whole lines")
    expect(live("t2")).toEqual(["working", "working 50%"])
  } finally {
    await w.close()
  }
})

// The window's Link said nothing of the caps, so the app took every server
// for one older than commands.claude: a shadowed row went to Claude.
test("over a link the app knows the server names Claude's commands, before and after a reconnect", async () => {
  const script = { ...demo, commands: [{ name: "pick", description: "A project's pick", source: "project" as const, runs: false }] }
  const w = await linked({}, script)
  try {
    await w.app.open()
    const shadowed = async () => {
      await waitFor(() => w.app.commands.some((c) => c.name === "pick"), "the commands")
      expect(w.link.caps).toContain("commands.claude")
      expect(w.app.claudePicks()).toBe(false)
      type(w.app, "/pick")
      press(w.app, "down")
      expect(w.app.menu()![w.app.menuSelected]!.source).toBe("project")
      press(w.app, "enter")
      expect(w.app.toastText()).toContain("shadowed")
      w.app.composer.clear()
      await Bun.sleep(20)
      expect(w.server().received.filter((m) => m.type === "session.send")).toEqual([])
    }
    await shadowed()
    await w.restart()
    await waitFor(() => w.lost() === 1, "the drop")
    await waitFor(() => !w.app.reconnecting, "the reconnect")
    await shadowed()
  } finally {
    await w.close()
  }
})
