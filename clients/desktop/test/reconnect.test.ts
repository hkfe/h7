// A link whose connection drops: it says so and gets a new one, starting a
// server only when the last one was not stopped on purpose.

import { expect, test } from "bun:test"

import { Client, OpenError } from "../src/connection/client"
import { Link, type LinkOptions } from "../src/connection/link"
import { freshHome, sessionInfo, TestServer, type TestServerOptions, textOf, waitFor } from "./helpers"
import { socketTransport } from "./socket"

async function linked(options: Partial<LinkOptions> = {}, script: TestServerOptions = {}) {
  // A restarted server listens on a new pipe: Windows may hold the old
  // name a moment. The link finds it there, as it would the old one.
  let server = await new TestServer(freshHome(), script).listen()
  const find = () => Client.connect(socketTransport(server.home))
  let started = 0
  const connect = () => {
    started++
    return find()
  }
  const link = new Link(await find(), { connect, find, ...options })
  const lost: boolean[] = []
  let back = 0
  let gone: Error | undefined
  link.onLost((stopped) => lost.push(stopped))
  link.onBack(() => back++)
  link.onGone((error) => (gone = error))
  return {
    link,
    lost,
    back: () => back,
    gone: () => gone,
    /** How often it opened a connection in the way that may start a server. */
    started: () => started,
    server: () => server,
    /** A new server, with nothing of the old one's; `script`: what it says. */
    restart: async (next: TestServerOptions = script) => {
      await server.close()
      server = await new TestServer(freshHome(), next).listen()
    },
    close: async () => {
      link.close()
      await server.close()
    },
  }
}

test("a dropped link reconnects, and its handlers hear the new connection, each event once", async () => {
  const w = await linked()
  const heard: string[] = []
  w.link.onEvent((m) => heard.push(textOf(m.event)))
  const say = (text: string) => w.server().say({ type: "event", session_id: "s1", seq: 1, event: { kind: "user", text } })
  try {
    say("before")
    await waitFor(() => heard.length === 1, "an event")
    // Read as it drops: the first try to come back may be quick.
    let down: unknown[] = []
    let refused: Promise<unknown> | undefined
    w.link.onLost(() => {
      down = [w.link.up, w.link.serverVersion, w.link.epoch, w.link.protocol, w.link.caps]
      refused = w.link.request({ type: "sessions.list" }).catch((e) => e)
    })
    w.server().drop()
    await waitFor(() => refused !== undefined, "the drop")
    expect(down).toEqual([false, "", 0, 0, []])
    expect(String(await refused)).toContain("reconnecting")
    await waitFor(() => w.back() === 1, "the reconnect")
    expect(w.link.up).toBe(true)
    say("after")
    await waitFor(() => heard.length === 2, "a live event")
    expect(heard).toEqual(["before", "after"])
    expect(w.lost).toEqual([false])
    expect(w.gone()).toBeUndefined()
    await w.link.request({ type: "sessions.list" })
  } finally {
    await w.close()
  }
})

test("after a server restart the link says what the new server is and granted", async () => {
  const w = await linked()
  try {
    const epoch = w.link.epoch
    expect(w.link.caps).toContain("view")
    await w.restart({ hello: () => ({ caps: [], server_version: "0.2.0-test" }) })
    await waitFor(() => w.back() === 1, "the reconnect")
    expect(w.link.epoch).toBeGreaterThan(epoch)
    expect(w.link.serverVersion).toBe("0.2.0-test")
    expect(w.link.caps).toEqual([])
  } finally {
    await w.close()
  }
})

test("a request on its way when the link drops fails", async () => {
  const w = await linked({}, { answer: () => {} })
  try {
    const sent = w.link.request({ type: "session.send", session_id: "s1", text: "x" }).catch((e) => e)
    await waitFor(() => w.server().received.length === 1, "the send")
    w.server().drop()
    expect(String(await sent)).toContain("closed")
  } finally {
    await w.close()
  }
})

test("a link that cannot reconnect in time gives up", async () => {
  const w = await linked({ windowMs: 300 })
  try {
    await w.server().close()
    await waitFor(() => w.gone() !== undefined, "giving up")
    expect((w.gone() as OpenError).kind).toBe("nothing_listens")
    expect(w.started()).toBeGreaterThan(1)
    expect(w.link.up).toBe(false)
  } finally {
    await w.close()
  }
})

test("a server of another version ends the tries at once", async () => {
  const w = await linked({ windowMs: 60_000 })
  try {
    await w.restart({ hello: () => ({ type: "error", code: "protocol_mismatch", message: "the server speaks protocol 9" }) })
    await waitFor(() => w.gone() !== undefined, "giving up")
    expect((w.gone() as OpenError).kind).toBe("protocol_mismatch")
    // The restart leaves a moment without a server; after it, one try is enough.
    expect(w.server().hellos).toHaveLength(1)
  } finally {
    await w.close()
  }
})

test("closing the link never reconnects", async () => {
  const w = await linked()
  try {
    w.link.close()
    await Bun.sleep(50)
    expect(w.lost).toEqual([])
    expect(w.started()).toBe(0)
  } finally {
    await w.close()
  }
})

test("closing the link while it reconnects ends the tries", async () => {
  const w = await linked()
  try {
    await w.server().close()
    await waitFor(() => w.lost.length === 1, "the drop")
    w.link.close()
    await w.restart()
    await Bun.sleep(400)
    expect(w.back()).toBe(0)
    expect(w.gone()).toBeUndefined()
  } finally {
    await w.close()
  }
})

// Link forwarded what the server sends after hello to nobody: the app
// registered a moment later, and started with no threads.
test("the thread list and views that come with hello reach the app", async () => {
  const w = await linked(
    {},
    {
      greeting: [
        { type: "sessions_changed", sessions: [sessionInfo("s1")], full: true },
        { type: "view.mount", view: "p/a#w1", window: 1, surface: { kind: "segment", bar: "bottom", order: 0 }, rev: 1, tree: { t: "Text", p: {} } },
      ],
    },
  )
  try {
    await Bun.sleep(50)
    const seen: unknown[] = []
    w.link.onSessions((m) => seen.push(m.sessions.length))
    w.link.onView((m) => seen.push(m.type))
    expect(seen).toEqual([1, "view.mount"])
    // Each new connection says them again.
    w.server().drop()
    await waitFor(() => seen.length === 4, "them again")
  } finally {
    await w.close()
  }
})

// After `h7 stop` every open window started the server again at once, so
// the server never stayed stopped and an upgrade found its file in use.
test("after h7 stop a link waits for a server to appear instead of starting one", async () => {
  const w = await linked({ stoppedMs: 10_000, windowMs: 100 })
  try {
    await w.server().stop()
    await waitFor(() => w.lost.length === 1, "the drop")
    expect(w.lost).toEqual([true])
    await Bun.sleep(400)
    expect(w.started()).toBe(0)
    expect(w.gone()).toBeUndefined()
    // An upgrade starts the new server: the link finds it.
    await w.restart()
    await waitFor(() => w.back() === 1, "the reconnect")
    expect(w.started()).toBe(0)
  } finally {
    await w.close()
  }
})

test("a link whose stopped server never comes back leaves, saying why", async () => {
  const w = await linked({ stoppedMs: 300 })
  try {
    await w.server().stop()
    await waitFor(() => w.gone() !== undefined, "the link to give up")
    expect(w.gone()!.message).toContain("stopped")
    expect(w.started()).toBe(0)
  } finally {
    await w.close()
  }
})
