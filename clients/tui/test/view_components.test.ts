// Components wave A beyond layout and Text: Badge, KeyHint, Time, Spinner
// and Progress, and the component schemas the TUI shares with the server.

import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import type { ViewNode } from "../src/model"
import { SCHEMA } from "../src/view/components"
import { COMPONENTS, measure, renderView } from "../src/view/node"
import { type Line, plain } from "../src/view/text"

const n = (t: string, p: Record<string, unknown> = {}, c?: ViewNode[]): ViewNode => ({ t, p, ...(c ? { c } : {}) })
const NOW = Date.UTC(2026, 11, 20, 12, 0, 0)
const draw = (tree: ViewNode, columns: number, more: { color?: "none"; now?: number } = {}) =>
  renderView(tree, columns, { now: NOW, ...more }).lines.map((l) => plain(l))
const styleOf = (lines: Line[], text: string) => lines.flat().find((s) => s.text.includes(text))?.style

test("the TUI's schemas are the 0.5 protocol's (clients/desktop/protocol/rust/src/view/components.json)", () => {
  const json = JSON.parse(readFileSync(join(import.meta.dir, "..", "..", "desktop", "protocol", "rust", "src", "view", "components.json"), "utf8"))
  expect(SCHEMA).toEqual(json)
})

test("the renderer draws every component of the schemas", () => {
  expect([...COMPONENTS].sort()).toEqual(Object.keys(SCHEMA.components).sort())
})

// Badge

test("Badge: the text with a space each side, in the badge colours", () => {
  const { lines } = renderView(n("Badge", { text: "dev" }), 8)
  expect(lines.map((l) => plain(l))).toEqual([" dev    "])
  expect(styleOf(lines, "dev")).toEqual({ fg: "badge_fg", bg: "badge_bg", bold: true })
  expect(measure(n("Badge", { text: "dev" }))).toBe(5)
})

test("Badge: its own colours by token; a colour value is ignored", () => {
  const { lines } = renderView(n("Badge", { text: "ok", color: "t0", bg: "#00ff00" }), 4)
  expect(styleOf(lines, "ok")).toEqual({ fg: "t0", bg: "badge_bg", bold: true })
})

test("Badge: too narrow, the text is cut inside its spaces", () => {
  expect(draw(n("Badge", { text: "feature" }), 6)).toEqual([" fea… "])
  expect(draw(n("Badge", { text: "feature" }), 2)).toEqual(["f…"])
})

test("Badge: without colour it is bracketed", () => {
  const { lines } = renderView(n("Badge", { text: "dev" }), 5, { color: "none" })
  expect(plain(lines[0]!)).toBe("[dev]")
  expect(styleOf(lines, "dev")).toEqual({ bold: true })
})

// KeyHint

test("KeyHint: each key bold, then what it does, joined by dots", () => {
  const tree = n("KeyHint", { keys: [["enter", "open"], ["esc", "back"]] })
  const { lines } = renderView(tree, 24)
  expect(plain(lines[0]!)).toBe("enter open · esc back   ")
  expect(styleOf(lines, "enter")).toEqual({ fg: "t1", bold: true })
  expect(styleOf(lines, "open")).toEqual({ fg: "t3" })
  expect(measure(tree)).toBe(21)
})

test("KeyHint: hints that do not fit drop, the last first", () => {
  const tree = n("KeyHint", { keys: [["enter", "open"], ["esc", "back"], ["?", "help"]] })
  expect(draw(tree, 20)).toEqual(["enter open          "])
  expect(draw(tree, 21)).toEqual(["enter open · esc back"])
  expect(draw(tree, 3)).toEqual(["en…"])
})

test("KeyHint: a key alone; entries that are not string pairs are skipped", () => {
  expect(draw(n("KeyHint", { keys: [["q"], ["x", 1], "y", ["?", "help"]] }), 12)).toEqual(["q · ? help  "])
  expect(draw(n("KeyHint", { keys: "q quit" }), 4)).toEqual(["    "])
})

// Time

test("Time: ago, elapsed and clock", () => {
  expect(draw(n("Time", { at_ms: NOW - 3 * 60_000 }), 4)).toEqual(["3m  "])
  expect(draw(n("Time", { at_ms: NOW - 72_000, format: "elapsed" }), 5)).toEqual(["1:12 "])
  expect(draw(n("Time", { at_ms: NOW - 3_723_000, format: "elapsed" }), 7)).toEqual(["1:02:03"])
  const at = new Date(2026, 11, 20, 14, 5).getTime()
  expect(draw(n("Time", { at_ms: at, format: "clock" }), 5)).toEqual(["14:05"])
})

test("Time: styled as Text", () => {
  const { lines } = renderView(n("Time", { at_ms: NOW - 9000, color: "t3" }), 3, { now: NOW })
  expect(styleOf(lines, "9s")).toEqual({ fg: "t3" })
})

test("Time: the view says when it next changes", () => {
  expect(renderView(n("Time", { at_ms: NOW - 9400 }), 3, { now: NOW }).next).toBe(NOW + 600)
  expect(renderView(n("Time", { at_ms: NOW - 3 * 60_000 - 5000 }), 3, { now: NOW }).next).toBe(NOW + 55_000)
  expect(renderView(n("Time", { at_ms: NOW - 1500, format: "elapsed" }), 4, { now: NOW }).next).toBe(NOW + 500)
  expect(renderView(n("Time", { at_ms: NOW, format: "clock" }), 5, { now: NOW }).next).toBeUndefined()
  const two = n("Row", {}, [n("Time", { at_ms: NOW - 30_500 }), n("Time", { at_ms: NOW - 200, format: "elapsed" })])
  expect(renderView(two, 10, { now: NOW }).next).toBe(NOW + 500)
  expect(renderView(n("Text", { text: "x" }), 1, { now: NOW }).next).toBeUndefined()
})

test("Time: none, or a bad one, draws nothing", () => {
  expect(draw(n("Time", { at_ms: 0 }), 2)).toEqual(["  "])
  expect(draw(n("Time", { at_ms: "soon" }), 2)).toEqual(["  "])
  // Past the range of a Date: no `NaN:NaN`.
  expect(draw(n("Time", { at_ms: 9e15, format: "clock" }), 5)).toEqual(["     "])
})

// Spinner

test("Spinner: the preset's still frame, spun by the client", () => {
  const { lines } = renderView(n("Spinner", { color: "accent" }), 2)
  expect(plain(lines[0]!)).toBe("⠋ ")
  expect(styleOf(lines, "⠋")).toEqual({ fg: "accent", anim: { preset: "spinner" } })
  const line = renderView(n("Spinner", { preset: "spinner_line" }), 1, { presets: { spinner_line: { kind: "spin", frames: ["-", "\\"] } } })
  expect(plain(line.lines[0]!)).toBe("-")
  expect(styleOf(line.lines, "-")).toEqual({ anim: { preset: "spinner_line" } })
})

test("Spinner: Spinning false shows the still frame, not moving", () => {
  const { lines } = renderView(n("Spinner", { spinning: false }), 1)
  expect(plain(lines[0]!)).toBe("⠋")
  expect(styleOf(lines, "⠋")).toBeUndefined()
})

test("Spinner: without sent presets, the still frame is the built-in preset's", () => {
  const { lines } = renderView(n("Spinner", { preset: "spinner_line", spinning: false }), 1)
  expect(plain(lines[0]!)).toBe("-")
})

test("Spinner: a preset that is not a name is the default one; without colour it still spins", () => {
  const { lines } = renderView(n("Spinner", { preset: "#fff", color: "accent" }), 1, { color: "none" })
  expect(styleOf(lines, "⠋")).toEqual({ bold: true, anim: { preset: "spinner" }, mono: true })
})

// Progress

test("Progress: a bar filled to its share in half cells, the rest its track", () => {
  const { lines } = renderView(n("Progress", { progress: 0.45 }), 10)
  expect(plain(lines[0]!)).toBe("████▌─────")
  expect(styleOf(lines, "█")).toEqual({ fg: "meter_on" })
  expect(styleOf(lines, "─")).toEqual({ fg: "meter_off" })
  expect(draw(n("Progress", { progress: 1 }), 4)).toEqual(["████"])
  expect(draw(n("Progress", { progress: 0 }), 4)).toEqual(["────"])
})

test("Progress: out of range is kept in 0..1", () => {
  expect(draw(n("Progress", { progress: 7 }), 3)).toEqual(["███"])
  expect(draw(n("Progress", { progress: -1 }), 3)).toEqual(["───"])
  expect(draw(n("Progress", { progress: "half" }), 3)).toEqual(["───"])
})

test("Progress: a label after the bar; its own colours by token", () => {
  const { lines } = renderView(n("Progress", { progress: 0.5, label: "50%", color: "ok", track: "hair" }), 8)
  expect(plain(lines[0]!)).toBe("██── 50%")
  expect(styleOf(lines, "█")).toEqual({ fg: "ok" })
  expect(styleOf(lines, "─")).toEqual({ fg: "hair" })
  expect(styleOf(lines, "50%")).toEqual({ fg: "t2" })
  expect(draw(n("Progress", { progress: 0.5, label: "downloading" }), 6)).toEqual(["downl…"])
})

test("Progress: it wants ten cells and its label", () => {
  expect(measure(n("Progress", { progress: 0.5 }))).toBe(10)
  expect(measure(n("Progress", { progress: 0.5, label: "3/4" }))).toBe(14)
})

test("a client that did not declare a component draws its fallback", () => {
  expect(draw(n("Progress", { progress: 0.5, fallback: "50%" }), 3, {}).length).toBe(1)
  const { lines } = renderView(n("Progress", { progress: 0.5, fallback: "50%" }), 3, { components: ["Text"] })
  expect(plain(lines[0]!)).toBe("50%")
})

test("a component without a required prop draws its fallback", () => {
  expect(draw(n("Progress", { fallback: "50%" }), 3)).toEqual(["50%"])
  expect(draw(n("Badge", { fallback: "new", color: "accent" }), 3)).toEqual(["new"])
  expect(draw(n("Badge", { text: null, fallback: "new" }), 3)).toEqual(["new"])
  expect(draw(n("KeyHint", { fallback: "keys" }), 4)).toEqual(["keys"])
  // With it, the component is drawn.
  expect(draw(n("Progress", { progress: 1, fallback: "50%" }), 3)).toEqual(["███"])
})
