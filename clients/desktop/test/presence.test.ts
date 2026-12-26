// What the window tells the server of its user (`window.state`): whether it
// is looked at and how long since the last input, again after a reconnect,
// and which events of the page say so.

import { expect, test } from "bun:test"

import { INPUT_EVERY_MS, Presence, type PresenceLink } from "../src/state/presence"
import { watchPresence } from "../src/ui/presence"

function fake(caps = ["window.state"]) {
  let now = 1_000_000
  const sent: Record<string, unknown>[] = []
  let timers: { at: number; run: () => void }[] = []
  const link = {
    caps,
    conn: 7 as number | undefined,
    request: async (request) => void sent.push(request),
  } satisfies PresenceLink
  const presence = new Presence(link, {
    now: () => now,
    setTimer: (run, ms) => {
      const timer = { at: now + ms, run }
      timers.push(timer)
      return timer
    },
    clearTimer: (timer) => void (timers = timers.filter((t) => t !== timer)),
  })
  return {
    link,
    presence,
    /** What was sent since the last call, without what all have. */
    sent: () => sent.splice(0).map(({ type, window, ...state }) => (expect([type, window]).toEqual(["window.state", link.conn]), state)),
    /** Moves the clock, running the timers due. */
    advance(ms: number) {
      now += ms
      const due = timers.filter((t) => t.at <= now)
      timers = timers.filter((t) => t.at > now)
      due.forEach((t) => t.run())
    },
    pending: () => timers.length,
  }
}

test("a new connection hears all that is known, and a change of the focus is told once", () => {
  const f = fake()
  f.presence.connected()
  expect(f.sent()).toEqual([{ idle_ms: 0 }])
  f.presence.focus(false)
  f.presence.focus(false)
  expect(f.sent()).toEqual([{ focused: false }])
  // While the link is down nothing goes, and nothing is lost.
  f.link.conn = undefined
  f.presence.focus(true)
  f.presence.input()
  expect(f.sent()).toEqual([])
  expect(f.pending()).toBe(0)
  f.advance(5_000)
  // The next connection is another window to the server.
  f.link.conn = 9
  f.presence.connected()
  expect(f.sent()).toEqual([{ focused: true, idle_ms: 5_000 }])
})

test("input is told at most every few seconds, with the end of a burst", () => {
  const f = fake()
  f.presence.connected()
  f.sent()
  f.advance(500)
  f.presence.input()
  f.advance(300)
  f.presence.input()
  expect(f.sent()).toEqual([])
  expect(f.pending()).toBe(1)
  f.advance(INPUT_EVERY_MS - 800)
  expect(f.sent()).toEqual([{ idle_ms: INPUT_EVERY_MS - 800 }])
  f.advance(10_000)
  f.presence.input()
  expect(f.sent()).toEqual([{ idle_ms: 0 }])
  expect(f.pending()).toBe(0)
})

test("a server that does not take it is told nothing", () => {
  const f = fake(["view"])
  f.presence.connected()
  f.presence.focus(true)
  f.presence.input()
  expect(f.sent()).toEqual([])
  expect(f.pending()).toBe(0)
})

test("the page's events say whether the window is looked at", () => {
  const f = fake()
  const document = Object.assign(new EventTarget(), { visibilityState: "visible", focus: true, hasFocus: () => document.focus })
  const page = Object.assign(new EventTarget(), { document })
  const tell = watchPresence(() => f.presence, page as unknown as Window)
  f.presence.connected()
  f.sent()
  tell(f.presence)
  expect(f.sent()).toEqual([{ focused: true }])
  f.advance(INPUT_EVERY_MS)

  // Another app. The page may still say that it has the focus.
  page.dispatchEvent(new Event("blur"))
  expect(f.sent()).toEqual([{ focused: false }])
  f.advance(200_000)
  // Back with the app switcher: someone is there, and pressed nothing here.
  page.dispatchEvent(new Event("focus"))
  expect(f.sent()).toEqual([{ focused: true }, { idle_ms: 0 }])

  // Minimised or covered, and back.
  document.visibilityState = "hidden"
  document.dispatchEvent(new Event("visibilitychange"))
  expect(f.sent()).toEqual([{ focused: false }])
  page.dispatchEvent(new Event("focus"))
  expect(f.sent()).toEqual([])
  document.visibilityState = "visible"
  document.dispatchEvent(new Event("visibilitychange"))
  expect(f.sent()).toEqual([{ focused: true }])
  // In sight beside the app that has the focus.
  document.focus = false
  document.dispatchEvent(new Event("visibilitychange"))
  expect(f.sent()).toEqual([{ focused: false }])

  for (const type of ["keydown", "pointerdown", "wheel", "input", "paste"]) {
    f.advance(INPUT_EVERY_MS)
    page.dispatchEvent(new Event(type))
    expect(f.sent()).toEqual([{ idle_ms: 0 }])
  }
  f.advance(INPUT_EVERY_MS)
  page.dispatchEvent(new Event("pointermove"))
  expect(f.sent()).toEqual([])
})
