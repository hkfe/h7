// A window whose connection drops: it says so, gets a new one, and opens
// its thread again (the same session, or its chat after a restart).

import { expect, test } from "bun:test"

import { MockServer } from "../mock/server"
import { Client } from "../src/connection/client"
import { Link } from "../src/connection/link"
import { App } from "../src/state/app"
import { statusLine } from "../src/ui/chrome"
import { plain } from "../src/view/text"
import { demo, freshAddress, hasText, press, type, waitFor } from "./helpers"

async function linked(options: { windowMs?: number } = {}) {
  // A restarted server listens on a new pipe: Windows may hold the old
  // name a moment. The window finds it there, as it would the old one.
  let address = freshAddress()
  let server = new MockServer(demo)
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
    /** A new server on the same address, with nothing of the old one's sessions. */
    restart: async () => {
      await server.close()
      server = new MockServer(demo)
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
    await waitFor(() => !w.app.session!.busy && hasText(w.app, "pong"), "the turn")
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
    expect(w.server().received.filter((m) => m.type === "session.attach")).toHaveLength(1)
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
