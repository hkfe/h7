// Motion: the frame clock, the animations spans carry, transitions, and
// the motion piece. The window tests run OpenTUI's test renderer on a
// manual clock: time moves a millisecond at a time and every frame the
// renderer paints is recorded.

import { afterEach, expect, test } from "bun:test"
import { ManualClock } from "@opentui/core/testing"
import { testRender } from "@opentui/solid"

import type { EventMessage, UiMessage } from "../src/connection/client"
import type { Anim, Transition, UiPiece } from "../src/protocol"
import { App, type Server } from "../src/state/app"
import { Blends, cellsOf } from "../src/view/blend"
import type { FrameClock } from "../src/ui/clock"
import { FALLBACK_MOTION, animate, ease, motionFrom, resolve, spinAt } from "../src/view/motion"
import { frame, frameText, screen } from "../src/ui/screen"
import { FALLBACK, mix } from "../src/view/palette"
import { Window } from "../src/ui/window"
import { type Line, plain, span } from "../src/view/text"

const T0 = 1_000_000

/** An app on a server that only hands it UI pieces. */
function harness(now: () => number) {
  let toUi: (m: UiMessage) => void = () => {}
  let n = 0
  const server: Server = {
    request: (async () => ({ handled: false, pieces: [] })) as Server["request"],
    onEvent: (_: (m: EventMessage) => void) => {},
    onUi: (h) => {
      toUi = h
    },
    caps: [],
  }
  const app = new App(server, { cwd: "/work/demo", version: "0.1.0", now })
  const piece = (p: UiPiece) => toUi({ type: "ui", ui_id: `u${++n}`, piece: p })
  return { app, piece }
}

/** A chat with something in it, so the home screen (and its light) is not shown. */
function chatting(app: App) {
  app.transcript.apply({ kind: "user", text: "hello" })
  app.transcript.apply({ kind: "text", text: "hi there" })
}

/** The turn runs since `at`. */
function working(app: App, at: number) {
  ;(app as unknown as { turnStarted: number | undefined }).turnStarted = at
}

const idle = (app: App) => working(app, undefined as unknown as number)

interface Mounted {
  clock: ManualClock
  app: App
  piece: (p: UiPiece) => void
  frames: number[]
  fc: () => FrameClock
  run: (ms: number) => Promise<void>
  text: () => string
  close: () => void
}

let mounted: Mounted | undefined
afterEach(() => {
  mounted?.close()
  mounted = undefined
})

/** The window on a manual clock; `cost` makes each frame take that long (ms). */
async function mount(setupApp: (app: App, piece: (p: UiPiece) => void) => void, cost = 0): Promise<Mounted> {
  const clock = new ManualClock()
  clock.setTime(T0)
  const { app, piece } = harness(() => clock.now())
  setupApp(app, piece)
  let fc: FrameClock | undefined
  let spent = 0
  // Each frame reads it as it starts and once it has painted: `cost` apart.
  const perf = () => clock.now() + (spent += cost)
  const setup = await testRender(() => <Window app={app} timers={clock} perf={perf} onClock={(c) => (fc = c)} />, {
    width: 100,
    height: 30,
    clock,
  })
  const frames: number[] = []
  setup.renderer.on("frame", () => frames.push(clock.now()))
  app.changed()
  // A millisecond at a time; a frame that starts finishes before time moves on.
  const run = async (ms: number) => {
    for (let i = 0; i < ms; i++) {
      clock.advance(1)
      await Bun.sleep(0)
      for (let n = 0; n < 50 && setup.renderer.getSchedulerState().isRendering; n++) await Bun.sleep(0)
    }
  }
  await run(5)
  mounted = {
    clock,
    app,
    piece,
    frames,
    fc: () => fc!,
    run,
    text: () => setup.captureCharFrame(),
    close: () => setup.renderer.destroy(),
  }
  return mounted
}

/** Gaps between the frames painted in [from, to). */
function gaps(frames: number[], from: number, to: number): number[] {
  const inside = frames.filter((t) => t >= from && t < to)
  return inside.slice(1).map((t, i) => t - inside[i]!)
}

/** Every animation at once: the working spinner, its flicker, the composer's light, a pulse and a sweep on the status line, a popup fading in. */
function busy(n: number) {
  return (app: App, piece: (p: UiPiece) => void) => {
    chatting(app)
    working(app, T0)
    const spans = Array.from({ length: n }, (_, i) => ({
      text: `seg${i} `,
      style: { fg: "t2", anim: i % 2 ? ({ preset: "pulse" } as Anim) : ({ kind: "sweep", ms: 900, to: "accent" } as Anim) },
    }))
    piece({ kind: "status", key: "a", text: "", spans })
    piece({
      kind: "popup",
      key: "tasks",
      title: "tasks",
      lines: [[{ text: "one", style: { anim: { preset: "spinner" } } }], [{ text: "two" }]],
      transition: { kind: "fade", ms: 240 },
    })
  }
}

test("frames come at a steady 60 fps while things move: no bursts, no stalls", async () => {
  const m = await mount(busy(6))
  await m.run(1000)
  const from = T0 + 100
  const g = gaps(m.frames, from, from + 800)
  const fps = (g.length * 1000) / g.reduce((a, b) => a + b, 0)
  expect(fps).toBeGreaterThan(57)
  expect(fps).toBeLessThan(63)
  // Every gap is one frame, give or take the millisecond the test clock steps in.
  expect(Math.min(...g)).toBeGreaterThanOrEqual(14)
  expect(Math.max(...g)).toBeLessThanOrEqual(19)
  expect(m.fc().fps).toBe(60)
}, 30_000)

test("one paint a frame, however many animations run", async () => {
  const counts: number[] = []
  for (const n of [1, 24]) {
    const m = await mount(busy(n))
    const before = m.frames.length
    const draws = m.fc().draws
    await m.run(500)
    counts.push(m.frames.length - before)
    // Each frame is laid out and drawn at most once.
    expect(m.fc().draws - draws).toBeLessThanOrEqual(m.frames.length - before + 1)
    m.close()
    mounted = undefined
  }
  expect(counts[0]).toBeGreaterThanOrEqual(29)
  expect(counts[0]).toBeLessThanOrEqual(31)
  expect(counts[1]).toBe(counts[0]!)
}, 30_000)

test("the clock idles when nothing moves, and wakes for a change", async () => {
  const m = await mount((app) => {
    chatting(app)
    working(app, T0)
  })
  await m.run(300)
  expect(m.fc().ticking).toBe(true)
  // The turn ends: one frame draws it, then nothing.
  idle(m.app)
  m.app.changed()
  await m.run(100)
  const settled = m.frames.length
  await m.run(2000)
  expect(m.frames.length).toBe(settled)
  expect(m.fc().ticking).toBe(false)
  expect(m.clock.pendingTimerCount).toBe(0)
  // A change draws one frame.
  m.app.transcript.notice("later")
  m.app.changed()
  await m.run(50)
  expect(m.frames.length).toBe(settled + 1)
  expect(m.text()).toContain("later")
}, 30_000)

test("between the home screen's light sweeps the clock sleeps until the next", async () => {
  const m = await mount(() => {})
  const sweep = resolve(FALLBACK_MOTION, { preset: "ember_sweep" })
  const cycle = sweep.ms + sweep.delay
  // Into the rest of the first cycle after T0 (T0 is a whole number of cycles? not needed).
  const restStart = T0 - (T0 % cycle) + cycle + sweep.ms + 50
  await m.run(restStart - m.clock.now())
  const before = m.frames.length
  await m.run(sweep.delay - 200)
  expect(m.frames.length - before).toBeLessThanOrEqual(1)
  expect(m.fc().ticking).toBe(false)
  // Then it sweeps at frame rate again.
  await m.run(600)
  expect(m.frames.length - before).toBeGreaterThan(15)
}, 30_000)

test("slow frames lower the rate; the pace stays steady at the lower rate", async () => {
  const m = await mount(busy(4), 30)
  await m.run(1500)
  expect(m.fc().fps).toBeLessThanOrEqual(30)
  const g = gaps(m.frames, T0 + 900, T0 + 1500)
  expect(Math.min(...g)).toBeGreaterThanOrEqual(1000 / m.fc().fps - 2)
  expect(Math.max(...g)).toBeLessThanOrEqual(1000 / m.fc().fps + 2)
}, 30_000)

test("reduced motion: still frames, and the clock only wakes for the seconds", async () => {
  const m = await mount((app, piece) => {
    piece({ kind: "motion", ...motionPiece(), reduced: true })
    chatting(app)
    working(app, T0)
  })
  const first = m.text()
  await m.run(400)
  expect(m.text()).toBe(first)
  const before = m.frames.length
  const draws = m.fc().draws
  await m.run(3000)
  // The working line's clock: a frame a second, and nothing between.
  expect(m.fc().draws - draws).toBe(3)
  expect(m.frames.length - before).toBeLessThanOrEqual(6)
  expect(m.fc().ticking).toBe(false)
}, 30_000)

/** The bundled motion plugin's piece. */
function motionPiece(): Omit<Extract<UiPiece, { kind: "motion" }>, "kind"> {
  return {
    tokens: FALLBACK_MOTION.tokens,
    easings: FALLBACK_MOTION.easings,
    presets: FALLBACK_MOTION.presets,
    reduced: false,
    fps: 60,
  }
}

test("easings, tokens and presets come from the motion piece; the built-ins match the plugin's defaults", () => {
  const { app, piece } = harness(() => 0)
  // The built-in values.
  expect(ease(app.motion, "linear", 0.25)).toBeCloseTo(0.25, 5)
  expect(ease(app.motion, "standard", 0.5)).toBeCloseTo(0.78, 2)
  expect(app.spin(0)).toBe("⠋")
  expect(app.spin(80)).toBe("⠙")
  // A motion piece: a slower spinner of its own, a different standard curve, a token.
  piece({
    kind: "motion",
    tokens: { normal: 500 },
    easings: { standard: [0, 0, 1, 1] },
    presets: { spinner: { kind: "spin", frames: ["a", "b", "c"], ms: 200 } },
    reduced: false,
  })
  expect(app.spin(0)).toBe("a")
  expect(app.spin(199)).toBe("a")
  expect(app.spin(200)).toBe("b")
  expect(ease(app.motion, "standard", 0.5)).toBeCloseTo(0.5, 5)
  // Kept from the built-ins: what the piece leaves out.
  expect(app.motion.tokens.fast).toBe(120)
  expect(ease(app.motion, "enter", 1)).toBe(1)
  // A fade without its own `ms` takes the `normal` token.
  expect(resolve(app.motion, { kind: "fade" }).ms).toBe(500)
  // The working spinner uses them.
  chatting(app)
  working(app, 0)
  expect(frameText(screen(app, 80, 20, 450)).some((r) => r.startsWith(" c Thinking…") || r.startsWith(" c "))).toBe(true)
})

test("each kind of animation, frame by frame", () => {
  const m = FALLBACK_MOTION
  const p = FALLBACK
  const s = span("abc", { fg: "t1" })
  // spin: a frame every `ms`, and when the next comes, as wide as the text it stands in for.
  expect(animate(s, { preset: "spinner" }, 85, 0, m, p)).toEqual({ spans: [span("⠙  ", { fg: "t1", anim: undefined })], next: 75 })
  expect(plain(animate(span("a"), { kind: "spin", frames: ["wide"] }, 0, 0, m, p).spans)).toBe("w")
  expect(plain(animate(span(""), { kind: "spin", frames: ["x"] }, 0, 0, m, p).spans)).toBe("x")
  // pulse: towards `to` and back, eased, on the clock's own phase.
  const pulse = (t: number) => animate(s, { kind: "pulse", ms: 1000, to: "#ffffff", ease: "linear" }, t, 0, m, p).spans[0]!.style!.fg
  expect(pulse(0)).toBe(mix("t1", "#ffffff", 0, p))
  expect(pulse(500)).toBe("#ffffff")
  expect(pulse(250)).toBe(mix("t1", "#ffffff", 0.5, p))
  // sweep: the light crosses, cell by cell, then rests till the next cycle.
  const sweep: Anim = { kind: "sweep", ms: 1000, delay_ms: 1000, width: 2, to: "#ffffff" }
  const mid = animate(span("abcdef", { fg: "t1" }), sweep, 500, 0, m, p)
  // Half way, the light's middle is on the middle cell.
  expect(mid.spans.map((x) => x.style!.fg)).toContain("#ffffff")
  expect(mid.spans[0]!.style!.fg).toBe(FALLBACK.t1)
  expect(mid.spans.length).toBeGreaterThan(2)
  expect(animate(s, sweep, 1500, 0, m, p).next).toBe(500)
  // fade: from the background to its own colour, once, from when it first showed.
  const fade = (t: number) => animate(s, { kind: "fade", ms: 200, ease: "linear" }, t, 1000, m, p)
  expect(fade(1000).spans[0]!.style!.fg).toBe(p.bg)
  expect(fade(1100).spans[0]!.style!.fg).toBe(mix("bg", "t1", 0.5, p))
  expect(fade(1200)).toEqual({ spans: [span("abc", { fg: p.t1, anim: undefined })], next: undefined })
  // tween: a number counts up to the one in the text, padded at the start to its width.
  const tween = (t: number) => plain(animate(span("42% used"), { kind: "tween", from_value: 0, ms: 100, ease: "linear" }, t, 0, m, p).spans)
  expect(tween(0)).toBe(" 0% used")
  expect(tween(50)).toBe("21% used")
  expect(tween(100)).toBe("42% used")
  // Reduced: the still frame, never a next.
  const still = { ...m, reduced: true }
  expect(animate(s, { preset: "spinner" }, 85, 0, still, p)).toEqual({ spans: [span("⠋  ", { fg: "t1", anim: undefined })] })
  expect(animate(s, { preset: "pulse" }, 300, 0, still, p).next).toBeUndefined()
  expect(animate(s, { preset: "fade_in" }, 0, 0, still, p).spans[0]!.style!.fg).toBe(p.t1)
  expect(spinAt(still, 500)).toEqual({ frame: "⠋" })
})

// parity: P-MOTION-03
// Status's `✓ N done` and saver's caption star use `twinkle`, sparkle's
// old star: it spins through its frames, and reduced motion holds the first.
test("twinkle spins through sparkle's star; reduced motion holds its first frame", () => {
  const p = FALLBACK
  const star = span("✓", { fg: "ok" })
  const at = (t: number, motion = FALLBACK_MOTION) => animate(star, { preset: "twinkle" }, t, 0, motion, p)
  expect([0, 120, 240, 360].map((t) => plain(at(t).spans))).toEqual(["·", "+", "×", "*"])
  const still = { ...FALLBACK_MOTION, reduced: true }
  expect([0, 120, 240].map((t) => plain(at(t, still).spans))).toEqual(["·", "·", "·"])
  expect(at(120, still).next).toBeUndefined()
})

/** Rows of braille from 0/1 dot rows (4 per character row, 2 per column). */
function braille(dots: string[]): Line[] {
  const map = [
    [0x01, 0x08],
    [0x02, 0x10],
    [0x04, 0x20],
    [0x40, 0x80],
  ]
  const out: Line[] = []
  for (let y = 0; y < dots.length; y += 4) {
    let text = ""
    for (let x = 0; x < dots[0]!.length; x += 2) {
      let bits = 0
      for (let dy = 0; dy < 4; dy++) for (let dx = 0; dx < 2; dx++) if (dots[y + dy]?.[x + dx] === "1") bits |= map[dy]![dx]!
      text += bits ? String.fromCharCode(0x2800 + bits) : " "
    }
    out.push([span(text, { fg: "#7a3a18" })])
  }
  return out
}

const bitsOf = (ch: string) => (ch === " " ? 0 : ch.charCodeAt(0) - 0x2800)

test("the screensaver's generations dissolve into each other, dot by dot, with no jump when the next comes early", () => {
  const blends = new Blends()
  const m = FALLBACK_MOTION
  const needs: number[] = []
  const need = (ms: number) => needs.push(ms)
  const tr: Transition = { kind: "dissolve", ms: 330, ease: "linear" }
  const gen1 = braille(["11110000", "11110000", "00001111", "00001111", "10101010", "01010101", "11111111", "00000000"])
  const gen2 = braille(["00001111", "00001111", "11110000", "11110000", "01010101", "10101010", "00000000", "11111111"])
  const show = (lines: Line[], t: number) => blends.show("screen:saver", lines, tr, t, m, FALLBACK, need)
  // The first generation dissolves in from nothing.
  expect(show(gen1, 0).map(plain).join("").trim()).toBe("")
  expect(show(gen1, 400)).toBe(gen1)
  const text = (lines: Line[]) => lines.map(plain)
  // The next generation: at first what showed, at the end the new one.
  expect(text(show(gen2, 1000))).toEqual(text(gen1))
  const mid = show(gen2, 1165)
  expect(text(mid)).not.toEqual(text(gen1))
  expect(text(mid)).not.toEqual(text(gen2))
  // Every dot is the old one's or the new one's: dots that stay never blink.
  const a = text(gen1).join("")
  const b = text(gen2).join("")
  const c = text(mid).join("")
  for (let i = 0; i < c.length; i++) {
    const [x, y, z] = [bitsOf(a[i]!), bitsOf(b[i]!), bitsOf(c[i]!)]
    expect(z & ~(x | y)).toBe(0)
    expect(x & y & ~z).toBe(0)
  }
  // More of the new one shows as time goes.
  const share = (lines: Line[]) => {
    const t = text(lines).join("")
    let same = 0
    for (let i = 0; i < t.length; i++) for (let d = 0; d < 8; d++) if (((bitsOf(t[i]!) ^ bitsOf(b[i]!)) & (1 << d)) === 0) same++
    return same
  }
  expect(share(show(gen2, 1100))).toBeLessThan(share(show(gen2, 1250)))
  expect(needs.length).toBeGreaterThan(0)
  // A generation that comes before the blend ends starts from what shows, not from a jump.
  const before = text(show(gen2, 1200))
  expect(text(show(gen1, 1200))).toEqual(before)
  expect(text(show(gen1, 1530))).toEqual(text(gen1))
  // Colours blend too.
  const dim = gen1.map((l) => l.map((s) => span(s.text, { fg: "#000000" })))
  blends.show("screen:c", dim, tr, 0, m, FALLBACK, need)
  blends.show("screen:c", dim, tr, 400, m, FALLBACK, need)
  blends.show("screen:c", gen1, tr, 1000, m, FALLBACK, need)
  const tinted = blends.show("screen:c", gen1, tr, 1165, m, FALLBACK, need)
  expect(tinted.flatMap((l) => l.map((s) => s.style?.fg))).toContain(mix("#000000", "#7a3a18", 0.5, FALLBACK))
})

test("a popup with a fade transition fades in from nothing; reduced shows it at once", () => {
  const blends = new Blends()
  const tr: Transition = { kind: "fade", ms: 200, ease: "linear" }
  const lines: Line[] = [[span("┌─┐", { fg: "#ffffff" })]]
  const first = blends.show("popup:p", lines, tr, 0, FALLBACK_MOTION, FALLBACK, () => {})
  expect(plain(first[0]!)).toBe("┌─┐")
  expect(first[0]![0]!.style!.fg).toBe(FALLBACK.bg)
  const half = blends.show("popup:p", lines, tr, 100, FALLBACK_MOTION, FALLBACK, () => {})
  expect(half[0]![0]!.style!.fg).toBe(mix("bg", "#ffffff", 0.5, FALLBACK))
  expect(blends.show("popup:p", lines, tr, 200, FALLBACK_MOTION, FALLBACK, () => {})).toBe(lines)
  const still = new Blends()
  expect(still.show("popup:p", lines, tr, 0, { ...FALLBACK_MOTION, reduced: true }, FALLBACK, () => {})).toBe(lines)
  expect(cellsOf([span("a界b")]).map((c) => c.ch)).toEqual(["a", "界", "", "b"])
})

test("a script's screen with a transition blends on the window's frame clock", () => {
  let now = 0
  const { app, piece } = harness(() => now)
  const gen = (ch: string): UiPiece => ({
    kind: "screen",
    key: "saver",
    lines: [[{ text: ch.repeat(10), style: { fg: "#a04c1c" } }]],
    transition: { kind: "dissolve", ms: 330 },
  })
  piece(gen("⣿"))
  // It dissolves in, then holds.
  expect(frameText(screen(app, 20, 5, 0))[0]).toBe("")
  expect(app.animator.next).toBe(0)
  expect(frameText(screen(app, 20, 5, 400))[0]).toBe("⣿".repeat(10))
  expect(app.animator.next).toBeUndefined()
  // The next state blends from it: half way, some dots of each.
  piece(gen(" "))
  expect(frameText(screen(app, 20, 5, 1000))[0]).toBe("⣿".repeat(10))
  expect(app.animator.next).toBe(1000)
  const mid = frameText(screen(app, 20, 5, 1165))[0]!
  expect(mid).not.toBe("⣿".repeat(10))
  expect(mid.trim()).not.toBe("")
  expect(frameText(screen(app, 20, 5, 1400))[0]!.trim()).toBe("")
  expect(app.animator.next).toBeUndefined()
  // A label's fade in, through the frame's one animation pass.
  piece({ kind: "close", key: "saver" })
  chatting(app)
  app.transcript.apply({ kind: "thinking", id: "t1", text: "parse argv first", duration_ms: 2000 })
  piece({ kind: "label", target: "t1", text: "parse argv", style: { anim: { preset: "fade_in" } } })
  const labelColour = (t: number) =>
    frame(screen(app, 60, 12, t))
      .flat()
      .find((s) => s.text.includes("parse argv") && !s.text.includes("first"))?.style?.fg
  expect(labelColour(1000)).toBe(FALLBACK.bg)
  expect(labelColour(1240)).toBe(FALLBACK.t3)
})

test("motionFrom keeps the built-ins for what a piece leaves out", () => {
  const motion = motionFrom({ kind: "motion", tokens: {}, easings: {}, presets: {}, reduced: false, fps: 30 })
  expect(motion.fps).toBe(30)
  expect(motion.presets.ember_sweep).toEqual(FALLBACK_MOTION.presets.ember_sweep!)
})
