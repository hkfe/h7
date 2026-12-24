// What the window tells the server of its user: its size (`view.size`),
// the terminal's focus and how long since the last input (`window.state`),
// each only with the capability, and again after a reconnect.

import { expect, test } from "bun:test"

import { char } from "../src/input/key"
import { INPUT_EVERY_MS, Presence, type PresenceServer } from "../src/state/presence"
import { waitFor, world } from "./helpers"

function fake(caps = ["view", "window.state"], conn: number | null = 7) {
  let now = 1_000_000
  const sent: Record<string, unknown>[] = []
  const timers: { at: number; run: () => void; cleared: boolean }[] = []
  const server: PresenceServer & { caps: string[]; conn: number | undefined } = {
    caps,
    conn: conn ?? undefined,
    request: async (request) => {
      sent.push(request)
      return {}
    },
  }
  const presence = new Presence(server, {
    now: () => now,
    setTimer: (run, ms) => {
      const timer = { at: now + ms, run, cleared: false }
      timers.push(timer)
      return timer
    },
    clearTimer: (timer) => void ((timer as { cleared: boolean }).cleared = true),
  })
  /** Moves the clock, running the timers due. */
  const advance = (ms: number) => {
    now += ms
    for (const timer of timers.splice(0)) {
      if (timer.cleared) continue
      if (timer.at <= now) timer.run()
      else timers.push(timer)
    }
  }
  const pending = () => timers.filter((t) => !t.cleared).length
  return { server, presence, sent, advance, pending }
}

/** Lets the size request's `finally` run. */
const settle = () => new Promise((resolve) => setTimeout(resolve, 0))

test("a new connection hears the size, focus and idle time known", async () => {
  const f = fake()
  f.presence.connected()
  // Starting the window counts as input.
  expect(f.sent).toEqual([{ type: "window.state", window: 7, idle_ms: 0 }])
  f.presence.resized(120, 40)
  expect(f.sent.at(-1)).toEqual({ type: "view.size", window: 7, columns: 120, rows: 40 })
  await settle()
  // The same size again is not sent.
  f.presence.resized(120, 40)
  expect(f.sent.length).toBe(2)
  f.presence.focus(false)
  expect(f.sent.at(-1)).toEqual({ type: "window.state", window: 7, focused: false })
  f.presence.focus(false)
  expect(f.sent.length).toBe(3)

  // A reconnect is a new window (a new conn): it hears it all again.
  f.advance(5_000)
  f.server.conn = 9
  f.sent.length = 0
  f.presence.connected()
  expect(f.sent).toEqual([
    { type: "view.size", window: 9, columns: 120, rows: 40 },
    { type: "window.state", window: 9, focused: false, idle_ms: 5_000 },
  ])
})

test("input is reported at once, then at most every few seconds, with the end of a burst", () => {
  const f = fake()
  f.presence.connected()
  f.sent.length = 0
  // Within INPUT_EVERY_MS of the last report: it waits for the window's end.
  f.advance(500)
  f.presence.input()
  expect(f.sent).toEqual([])
  f.advance(300)
  f.presence.input()
  expect(f.pending()).toBe(1)
  f.advance(INPUT_EVERY_MS - 800)
  // Sent when due, saying how long since the last key.
  expect(f.sent).toEqual([{ type: "window.state", window: 7, idle_ms: INPUT_EVERY_MS - 800 }])
  // Quiet for long: the next key goes at once.
  f.advance(10_000)
  f.presence.input()
  expect(f.sent.at(-1)).toEqual({ type: "window.state", window: 7, idle_ms: 0 })
  expect(f.pending()).toBe(0)
  f.presence.dispose()
})

test("nothing is sent, nor a timer left, without the capabilities", async () => {
  const f = fake(["clipboard"])
  f.presence.connected()
  f.presence.resized(80, 24)
  f.presence.focus(true)
  f.presence.input()
  f.presence.input()
  await settle()
  expect(f.sent).toEqual([])
  expect(f.pending()).toBe(0)
  // `view` alone: the size, nothing else.
  const v = fake(["view"])
  v.presence.connected()
  v.presence.resized(80, 24)
  v.presence.focus(false)
  v.presence.input()
  expect(v.sent).toEqual([{ type: "view.size", window: 7, columns: 80, rows: 24 }])
  // An older server says no conn: nothing either.
  const old = fake(["view", "window.state"], null)
  old.presence.connected()
  old.presence.resized(80, 24)
  old.presence.input()
  expect(old.sent).toEqual([])
})

test("a resize while a size is on its way sends only the latest after it", async () => {
  const f = fake(["view"])
  let answer: () => void = () => {}
  f.server.request = (request) => {
    f.sent.push(request)
    return new Promise((resolve) => (answer = () => resolve({})))
  }
  f.presence.resized(100, 30)
  f.presence.resized(101, 30)
  f.presence.resized(102, 31)
  expect(f.sent).toEqual([{ type: "view.size", window: 7, columns: 100, rows: 30 }])
  answer()
  await settle()
  expect(f.sent.at(-1)).toEqual({ type: "view.size", window: 7, columns: 102, rows: 31 })
  expect(f.sent.length).toBe(2)
  answer()
  await settle()
  expect(f.sent.length).toBe(2)
})

test("the window tells a server that grants them its size, focus and input", async () => {
  const w = await world()
  try {
    const conn = w.client.conn
    expect(conn).toBeDefined()
    const states = () => w.server.received.filter((m) => m.type === "window.state")
    const sizes = () => w.server.received.filter((m) => m.type === "view.size")
    // Opening the window counts as input.
    await waitFor(() => states().length === 1, "the first window.state")
    expect(states()[0]).toMatchObject({ window: conn, idle_ms: 0 })
    w.app.laidOut(132, 41)
    await waitFor(() => sizes().length === 1, "view.size")
    expect(sizes()[0]).toMatchObject({ window: conn, columns: 132, rows: 41 })
    w.app.focusChanged(false)
    await waitFor(() => states().length === 2, "the focus report")
    expect(states()[1]).toMatchObject({ window: conn, focused: false })
    w.advance(INPUT_EVERY_MS)
    w.app.input(char("x"))
    await waitFor(() => states().length === 3, "the input report")
    expect(states()[2]).toMatchObject({ window: conn, idle_ms: 0 })
  } finally {
    await w.close()
  }
})
