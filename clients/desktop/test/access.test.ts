// What the sheets promise to whoever sees less: text that can be read on
// every ground it is drawn on, and nothing that moves when it must not.

import { expect, test } from "bun:test"
import { readdirSync, readFileSync } from "node:fs"
import { join } from "node:path"

const ui = join(import.meta.dir, "..", "src/ui")
const read = (name: string) => readFileSync(join(ui, name), "utf8").replace(/\/\*[\s\S]*?\*\//g, "")
const sheets = readdirSync(ui).filter((name) => name.endsWith(".css") && name !== "tokens.css")
const tokens = new Map([...read("tokens.css").matchAll(/(--[\w-]+):\s*([^;]+);/g)].map((m) => [m[1]!, m[2]!]))

/** The `#rrggbb` a token, or a colour itself, is in the end. */
function hex(name: string): string {
  if (name.startsWith("#")) return name
  const value = tokens.get(name)!
  const other = /^var\((--[\w-]+)\)$/.exec(value)
  return other ? hex(other[1]!) : value
}

function light(name: string): number {
  const [r, g, b] = [1, 3, 5].map((at) => {
    const v = Number.parseInt(hex(name).slice(at, at + 2), 16) / 255
    return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4
  })
  return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!
}

/** WCAG's contrast of two tokens. */
function contrast(a: string, b: string): number {
  const [more, less] = [light(a), light(b)].sort((x, y) => y - x)
  return (more! + 0.05) / (less! + 0.05)
}

/** What text is drawn on, but for the bands of a message and of a diff. */
const GROUNDS = ["--color-bg", "--color-panel", "--color-raised", "--color-faint", "--color-selected"]

/** Colours that are no text to read: a slash between two names, a key that does nothing now. */
const SIGNS = new Set([".slash", "button.key:disabled", ".queue-acts button:disabled"])

/** What the sheets set `name` to. */
function values(name: string): string[] {
  const set = sheets.flatMap((sheet) => [...read(sheet).matchAll(new RegExp(`${name}:\\s*([^;]+);`, "g"))].map((m) => m[1]!))
  if (set.length === 0) throw new Error(`no sheet sets ${name}`)
  return set
}

/** Every `color` a sheet sets with a token, by its selector; a later sheet's word is the last. */
function colours(): Map<string, string> {
  const found = new Map<string, string>()
  const order = [...read("style.css").matchAll(/@import "\.\/([\w-]+\.css)"/g)].map((m) => m[1]!)
  for (const name of order.filter((one) => sheets.includes(one))) {
    for (const [, selector, body] of read(name).matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
      const colour = /(?:^|[;\s])color:\s*var\((--[\w-]+)\)/.exec(body!)
      if (!colour) continue
      if (tokens.has(colour[1]!)) found.set(selector!.trim(), colour[1]!)
      // A sheet's own, which may be another in each place it is set.
      else for (const own of values(colour[1]!)) found.set(`${selector!.trim()} as ${own}`, own)
    }
  }
  return found
}

test("every text can be read: 4.5 to 1 on each ground, also in the bands", () => {
  const found = colours()
  expect(found.size).toBeGreaterThan(50)
  const low: string[] = []
  for (const [selector, colour] of found) {
    if (SIGNS.has(selector)) continue
    // A button's own colour on its own fill.
    if (colour === "--color-on-accent") continue
    for (const ground of GROUNDS) {
      const ratio = contrast(colour, ground)
      if (ratio < 4.5) low.push(`${selector} ${colour} on ${ground}: ${ratio.toFixed(2)}`)
    }
  }
  expect(low).toEqual([])
  const bands: [string, string][] = [
    ["--color-band-text", "--color-band"],
    ["--color-on-accent", "--color-accent"],
    ["--color-t0", "--color-t4"],
    ...["--color-t1", "--color-t2", "--h7-add_fg", "--h7-del_fg"].flatMap((text): [string, string][] => [
      [text, "--color-add-bg"],
      [text, "--color-del-bg"],
    ]),
  ]
  for (const [text, ground] of bands) expect({ text, ground, reads: contrast(text, ground) >= 4.5 }).toEqual({ text, ground, reads: true })
})

test("the dim grey of the plugins' palette is lifted where their words are drawn", () => {
  expect(contrast("--h7-t3", "--color-bg")).toBeLessThan(4.5)
  for (const where of ["segment", "float"]) expect(read("daily.css")).toMatch(new RegExp(`\\.${where} \\{\\s*--h7-t3: var\\(--(?:h7|color)-t2\\);`))
})

test("where the keys are can be seen: 3 to 1", () => {
  for (const line of ["--color-accent", "--color-accent-dim"]) for (const ground of GROUNDS) expect(contrast(line, ground)).toBeGreaterThanOrEqual(3)
})

test("nothing moves for whoever asked for less motion", () => {
  expect(read("base.css")).toMatch(/@media \(prefers-reduced-motion: reduce\) \{[^@]*animation: none !important;\s*transition: none !important;/)
  // It holds against every other rule, unless one is as strong.
  for (const name of sheets) {
    expect({ name, strong: [...read(name).matchAll(/(?:animation|transition|scroll-behavior)[\w-]*:[^;]*!important/g)].length }).toEqual({ name, strong: name === "base.css" ? 2 : 0 })
    expect(read(name)).not.toContain("scroll-behavior")
  }
  for (const name of readdirSync(ui).filter((one) => /\.tsx?$/.test(one))) expect(readFileSync(join(ui, name), "utf8")).not.toMatch(/behavior:\s*"smooth"|\.animate\(/)
})
