// What moves in a plugin's view: frames by the time, and CSS by classes and
// variables of the page's own; and all of it still when nothing may move.

import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import type { ViewNode } from "../src/protocol"
import { fitFrame, movesBy, PRESETS, spinAt, spins } from "../src/view/motion"
import { type Drawn, draw } from "../src/view/node"
import { colorVar } from "../src/view/palette"

const n = (t: string, p: Record<string, unknown> = {}, c?: ViewNode[]): ViewNode => ({ t, p, ...(c ? { c } : {}) })
const txt = (text: string, p: Record<string, unknown> = {}) => n("Text", { text, ...p })
const at = (tree: ViewNode, now = 0): Drawn => draw(tree, { now, moves: true })
const first = (tree: ViewNode, now = 0): Drawn => at(tree, now).children[0]!

test("a Spinner shows its frame by the time, and the view says when the next one comes", () => {
  const frames = [0, 79, 80, 160, 800].map((now) => first(n("Spinner"), now).text)
  expect(frames).toEqual(["⠋", "⠋", "⠙", "⠹", "⠋"])
  expect(at(n("Spinner"), 85).next).toBe(160)
  expect([0, 120].map((now) => first(n("Spinner", { preset: "spinner_line" }), now).text)).toEqual(["-", "\\"])
  // The soonest of a view, and not one that stands.
  expect(at(n("Row", {}, [n("Spinner", { preset: "spinner_line" }), n("Spinner")]), 10).next).toBe(80)
  expect(at(n("Spinner", { spinning: false }), 85)).toMatchObject({ children: [{ text: "⠋" }] })
  expect(at(n("Spinner", { spinning: false }), 85).next).toBeUndefined()
})

test("without `moves` everything stands still", () => {
  const tree = n("Column", {}, [n("Spinner"), txt("a", { anim: "pulse" }), txt("✓", { anim: "twinkle" }), txt("c", { anim: "fade_out" }), txt("d", { anim: "ember_sweep" })])
  const still = draw(tree, { now: 85 })
  expect(still.next).toBeUndefined()
  expect(still.children[0]!.children.map((d) => [d.class, d.text])).toEqual([["view-spinner", "⠋"], ["view-text", "a"], ["view-text", "✓"], ["view-text", "c"], ["view-text", "d"]])
  for (const d of still.children[0]!.children) expect(Object.keys(d.style!).filter((key) => key.startsWith("--"))).toEqual([])
})

test("a text that spins shows the frames in its own room", () => {
  expect(first(txt("✓", { anim: "twinkle" }), 120).text).toBe("+")
  expect(first(txt("ab", { anim: { kind: "spin", frames: ["x", "yyy"], ms: 100 } }), 100).text).toBe("yy")
  expect([fitFrame("x", "abc"), fitFrame("漢", "a"), fitFrame("xy", "")]).toEqual(["x  ", " ", "xy"])
  // Frames alone spin too.
  expect(spins({ frames: ["a", "b"] })).toBe(true)
})

test("a pulse goes from the text's own colour to its light and back", () => {
  const drawn = first(txt("◆", { color: "accent", anim: "pulse" }))
  expect(drawn).toMatchObject({ class: "view-text anim-pulse", text: "◆" })
  expect(drawn.style).toMatchObject({ color: colorVar("accent")!, "--anim-ms": "1200ms", "--anim-count": "infinite", "--anim-to": `color-mix(in srgb, ${colorVar("gold")} 70%, ${colorVar("accent")})` })
  // The light of one without a colour is over that of what is around it.
  expect(movesBy("pulse", "x")!.style["--anim-to"]).toEndWith("70%, var(--h7-fg, #cccccc))")
})

test("a fade comes from the background, or goes to it", () => {
  expect(first(txt("about it", { anim: "fade_in" }))).toMatchObject({ class: "view-text anim-fade-in", style: { "--anim-from": colorVar("bg")!, "--anim-ms": "240ms" } })
  const out = movesBy("fade_out", "x", "red")!
  expect([out.class, out.style["--anim-from"], out.style["--anim-to"]]).toEqual(["anim-fade-out", undefined, colorVar("bg")])
  expect(movesBy({ kind: "tween", from: "t3", to: "ok", delay_ms: 50 }, "x")).toMatchObject({ class: "anim-fade", style: { "--anim-from": colorVar("t3")!, "--anim-to": colorVar("ok")!, "--anim-delay": "50ms" } })
  // From its colour to the same one is no motion.
  expect(movesBy("tween", "x")).toBeUndefined()
})

test("a sweep crosses the text, then rests out of sight as long as it is told", () => {
  // Ten cells and the light's own eight in 2.2 s, and on at that speed for 3.8 s.
  expect(movesBy("ember_sweep", "0123456789")).toMatchObject({ class: "anim-sweep", style: { "--anim-ms": "6000ms", "--anim-width": "8ch", "--anim-end": `${Math.round((18 * 6000) / 22) / 100 - 8}ch` } })
  // It shines through the letters: not where there is a background.
  expect(first(txt("x", { anim: "ember_sweep", bg: "head_bg" })).class).toBe("view-text")
  expect(first(txt("x", { anim: "ember_sweep" })).class).toBe("view-text anim-sweep")
})

test("a plugin's own anim is read field by field; what is none does not move", () => {
  for (const anim of ["", "puls", "constructor", 3, null, [], {}, { kind: "explode" }, { kind: "constructor" }, { ms: 3 }, { frames: [1] }]) expect(first(txt("x", { anim })).class).toBe("view-text")
  const own = movesBy({ preset: "pulse", ms: "fast", to: "url(x)", ease: "}", strength: 9, loop: false }, "x")!
  expect(own.style).toEqual({ "--anim-ms": "1200ms", "--anim-ease": "cubic-bezier(0.37, 0, 0.63, 1)", "--anim-count": "1", "--anim-to": `color-mix(in srgb, ${colorVar("gold")} 100%, var(--h7-fg, #cccccc))` })
})

test("nothing flashes too fast, nor draws the page all the time", () => {
  expect(movesBy({ kind: "pulse", ms: 1 }, "x")!.style["--anim-ms"]).toBe("400ms")
  expect(spinAt(0, { frames: ["a", "b"], ms: 0.001 }).next).toBe(50)
  for (const ms of [Number.NaN, Infinity, -1, 1e300]) expect(Number.isFinite(spinAt(1e12, { frames: ["a", "b"], ms }).next)).toBe(true)
})

test("the sheet has each class, its keyframes and every variable", () => {
  const css = readFileSync(join(import.meta.dir, "../src/ui/plugins.css"), "utf8")
  for (const name of Object.keys(PRESETS)) {
    const moves = movesBy(name, "x")
    if (!moves) continue
    expect(css).toContain(`.${moves.class} {`)
    for (const key of Object.keys(moves.style)) expect(css).toContain(`${key}:`)
  }
  for (const [, frames] of css.matchAll(/animation: (view-\w+)/g)) expect(css).toContain(`@keyframes ${frames} {`)
})

test("the subagent card that waits, as plugins/agents makes it: it pulses and its clock runs", () => {
  const card = n("Box", { title: "Task", border_color: "accent" }, [n("Row", { gap: 1 }, [txt("◆", { color: "accent", bold: true, anim: "pulse" }), txt("waiting for you"), n("Time", { at_ms: 1000, format: "elapsed" })])])
  const drawn = at(card, 5500)
  expect(drawn.next).toBe(6000)
  expect(JSON.stringify(drawn)).toContain("anim-pulse")
})
