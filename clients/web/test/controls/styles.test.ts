// The approval card's tool input may not be styled away: no rule for it
// (or for anything inside it) clips, clamps, fades, hides or shrinks it,
// and its box scrolls when the input is long. Read from the stylesheets,
// so a later style change that would hide part of the input fails here.

import { readdirSync, readFileSync } from "node:fs"
import { join } from "node:path"

import { expect, it } from "vitest"

const SRC = join(import.meta.dirname, "..", "..", "src")

/** Every rule of every stylesheet under src/: its selector and its declarations. */
function rules(): { file: string; selector: string; body: string }[] {
  const out: { file: string; selector: string; body: string }[] = []
  const walk = (dir: string) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name)
      if (entry.isDirectory()) walk(path)
      else if (entry.name.endsWith(".css")) {
        const css = readFileSync(path, "utf8").replace(/\/\*[\s\S]*?\*\//g, "")
        for (const m of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) out.push({ file: entry.name, selector: m[1]!.trim(), body: m[2]! })
      }
    }
  }
  walk(SRC)
  return out
}

/** The classes the tool input is drawn with (src/controls/cards.tsx InputView). */
const INPUT = /\.ctl-(input|fields|esc)\b|\[data-testid=.?tool-input/

const HIDES: [string, RegExp][] = [
  ["display: none", /display\s*:\s*none/],
  ["visibility", /visibility\s*:\s*(hidden|collapse)/],
  ["overflow hidden or clip", /overflow(-[xy])?\s*:\s*(hidden|clip)/],
  ["text-overflow", /text-overflow/],
  ["line-clamp", /line-clamp/],
  ["opacity", /opacity/],
  ["no wrapping", /white-space\s*:\s*(nowrap|pre)\s*;/],
  ["a tiny or zero font", /font-size\s*:\s*(0|[0-9](\.\d+)?px)\b/],
  ["a mask", /mask/],
  ["content replaced", /(^|[;\s])content\s*:/],
  ["a fixed height", /(^|[^-])height\s*:/],
  ["colour the same as its background", /color\s*:\s*var\(--h7-bg\)/],
]

it("styles nothing of the tool input away", () => {
  const found: string[] = []
  for (const rule of rules()) {
    if (!INPUT.test(rule.selector)) continue
    for (const [what, re] of HIDES) if (re.test(rule.body)) found.push(`${rule.file}: ${rule.selector}: ${what}`)
  }
  expect(found).toEqual([])
})

it("scrolls a long input with the card's body only, and wraps its lines", () => {
  // No scroll box inside the card's body: one box, one scrollbar.
  const body = rules().find((r) => r.selector === ".ctl-input-body")!
  expect(body.body).not.toMatch(/overflow|max-height/)
  const text = rules().find((r) => r.selector === ".ctl-input-text")!
  expect(text.body).toMatch(/white-space\s*:\s*pre-wrap/)
  expect(text.body).toMatch(/overflow-wrap\s*:\s*anywhere/)
})

it("caps the dock and scrolls a long card's body, its title and buttons kept in view", () => {
  const find = (selector: string) => rules().filter((r) => r.selector.split(/\s*,\s*/).includes(selector)).map((r) => r.body).join("\n")
  expect(find(".ctl-dock")).toMatch(/max-height\s*:/)
  expect(find(".ctl-dock")).toMatch(/min-height\s*:\s*0/)
  expect(find(".ctl-card")).toMatch(/min-height\s*:\s*0/)
  expect(find(".ctl-card-body")).toMatch(/overflow\s*:\s*auto/)
  // A floor, not 0: tall buttons (long always rules) once squeezed the body
  // to its border and the tool input out of sight; the dock scrolls instead.
  expect(find(".ctl-card-body")).not.toMatch(/min-height\s*:\s*0\s*;/)
  expect(find(".ctl-card-body")).toMatch(/min-height\s*:\s*min\(\s*\d+(\.\d+)?rem/)
  expect(find(".ctl-card-body")).toMatch(/flex\s*:\s*1 1 auto/)
  expect(find(".ctl-dock")).toMatch(/overflow-y\s*:\s*auto/)
  for (const fixed of [".ctl-card-head", ".ctl-card > .ctl-actions"]) expect(find(fixed)).toMatch(/flex\s*:\s*none/)
})

it("wraps a long always rule inside its button, so the scope and key stay in view", () => {
  const find = (selector: string) => rules().filter((r) => r.selector.split(/\s*,\s*/).includes(selector)).map((r) => r.body).join("\n")
  expect(find(".ctl-btn.ctl-always")).toMatch(/white-space\s*:\s*normal/)
  expect(find(".ctl-btn.ctl-always")).toMatch(/max-width\s*:\s*100%/)
  expect(find(".ctl-btn.ctl-always > span")).toMatch(/min-width\s*:\s*0/)
  expect(find(".ctl-rule")).toMatch(/overflow-wrap\s*:\s*anywhere/)
  expect(find(".ctl-btn kbd")).toMatch(/flex\s*:\s*none/)
})

it("keeps room for an input's values when a key is long", () => {
  const find = (selector: string) => rules().filter((r) => r.selector.split(/\s*,\s*/).includes(selector)).map((r) => r.body).join("\n")
  const columns = find(".ctl-fields").match(/grid-template-columns\s*:\s*([^;]+);/)![1]!
  // The key column is capped, not as wide as the longest key.
  expect(columns).not.toMatch(/max-content|auto\s/)
  expect(columns).toMatch(/^fit-content\(\s*\d+%\s*\)/)
  expect(find(".ctl-fields dt")).toMatch(/overflow-wrap\s*:\s*anywhere/)
  expect(find(".ctl-fields dt")).toMatch(/min-width\s*:\s*0/)
})

it("draws the notices beside a waiting card in the flow, never over it", () => {
  const find = (selector: string) => rules().filter((r) => r.selector.split(/\s*,\s*/).includes(selector)).map((r) => r.body).join("\n")
  const dock = find('.ctl-notices[data-place="dock"]')
  // Static, so they take their own room above the card and cannot cover it.
  expect(dock).toMatch(/position\s*:\s*static/)
  expect(dock).not.toMatch(/z-index|position\s*:\s*(fixed|absolute|sticky)/)
  // A short box that scrolls: many notices cannot push the card out of view.
  expect(dock).toMatch(/max-height\s*:/)
  expect(dock).toMatch(/overflow-y\s*:\s*auto/)
  // No rule moves or layers the placed list again.
  for (const rule of rules()) {
    if (!/data-place=.?dock/.test(rule.selector)) continue
    expect(rule.body).not.toMatch(/position\s*:\s*(fixed|absolute|sticky)|z-index|transform|translate|margin[^:]*:\s*-/)
  }
})
