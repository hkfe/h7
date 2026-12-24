// The stylesheets against their sources: the palette plugins draw with, the
// design's tokens, and the fonts, which must come with the app.

import { expect, test } from "bun:test"
import { existsSync, readdirSync, readFileSync } from "node:fs"
import { join } from "node:path"

import { FALLBACK } from "../src/view/palette"

const root = join(import.meta.dir, "..")
const ui = join(root, "src/ui")
const sheets = readdirSync(ui).filter((name) => name.endsWith(".css"))
const css = (name: string) => readFileSync(join(ui, name), "utf8").replace(/\/\*[\s\S]*?\*\//g, "")
const tokens = new Map([...css("tokens.css").matchAll(/(--[\w-]+):\s*([^;]+);/g)].map((m) => [m[1]!, m[2]!]))

/** The colours of the canvas "H7 UI V1", as it exports them. */
const DESIGN: Record<string, string> = {
  bg: "#0c0c0c",
  panel: "#111111",
  raised: "#141414",
  faint: "#1f1f1f",
  hair: "#262626",
  t4: "#363636",
  t3: "#5f5f5f",
  t2: "#8c8c8c",
  t1: "#cccccc",
  t0: "#ececec",
  accent: "#ff8f40",
  "accent-dim": "#a8602e",
  "on-accent": "#1a0e06",
  band: "#2a1d13",
  "band-text": "#fff4ea",
  selected: "#2e2016",
  ok: "#a3cf8a",
  err: "#ef7a68",
  look: "#e2bf8a",
  agent: "#e7a87c",
  "add-bg": "#15200f",
  "del-bg": "#2a1512",
}

test("the plugins' palette is the built-in one, whole", () => {
  const palette = Object.fromEntries([...tokens].filter(([name]) => name.startsWith("--h7-")).map(([name, value]) => [name.slice(5), value]))
  expect(palette).toEqual(FALLBACK)
})

test("the design's colours are the canvas's, those of the palette through it", () => {
  const colours = [...tokens].filter(([name]) => name.startsWith("--color-"))
  const values = colours.map(([name, value]) => [name.slice(8), tokens.get(/^var\((--h7-\w+)\)$/.exec(value)?.[1] ?? "") ?? value])
  expect(Object.fromEntries(values)).toEqual(DESIGN)
})

test("every variable a sheet uses is a token, or set by a sheet", () => {
  const known = new Set(sheets.flatMap((name) => [...css(name).matchAll(/(--[\w-]+):/g)].map((m) => m[1]!)))
  for (const name of sheets) {
    const unknown = [...css(name).matchAll(/var\((--[\w-]+)/g)].map((m) => m[1]!).filter((v) => !known.has(v))
    expect({ name, unknown }).toEqual({ name, unknown: [] })
  }
})

test("nothing is loaded from the network, and every font file is there", () => {
  for (const name of sheets) {
    for (const [, url] of css(name).matchAll(/url\("?([^")]+)"?\)/g)) {
      expect(url).toStartWith("@fontsource/")
      expect(existsSync(join(root, "node_modules", url!))).toBe(true)
    }
  }
})

test("every weight the sheets ask for is bundled", () => {
  const faces = [...css("fonts.css").matchAll(/font-family: "([^"]+)";\s*font-weight: (\d+);/g)].map((m) => `${m[1]} ${m[2]}`)
  expect([...new Set(faces)]).toEqual(["Geist 400", "Geist 500", "Geist 600", "JetBrains Mono 400"])
  for (const name of sheets) {
    for (const [, weight] of css(name).matchAll(/font-weight: ([^;]+);/g)) expect(["400", "500", "600", "inherit"]).toContain(weight!)
  }
})

test("the fonts' licences go with the app", () => {
  // A checkout on Windows may write CRLF, and npm never does.
  const read = (...path: string[]) => readFileSync(join(root, ...path), "utf8").replaceAll("\r\n", "\n")
  for (const font of ["geist", "jetbrains-mono"]) {
    const shipped = read("public/licenses", `${font}.txt`)
    expect(shipped).toBe(read("node_modules/@fontsource", font, "LICENSE"))
    expect(shipped).toContain("SIL Open Font License, Version 1.1")
  }
})

test("no sheet makes a container: in WebKit a thread would stop following its end when a card comes", () => {
  for (const name of sheets) expect(css(name)).not.toMatch(/container-type|@container/)
})

test("what says something to a screen reader is there while it is empty", () => {
  // One that comes with its words is often not read.
  const rules = [...css("write.css").matchAll(/([^{}]+)\{([^}]*)\}/g)].map((m) => ({ selector: m[1]!.trim(), does: m[2]! }))
  const hidden = rules.filter(({ selector, does }) => /:empty|\.composer-said|\.folder\b/.test(selector) && /display:\s*none|visibility:\s*hidden/.test(does))
  expect(hidden).toEqual([])
})

test("a line that a screen reader listens to is not hidden while it is empty", () => {
  for (const line of ["answer-said", "mode-said"]) {
    const rules = sheets.flatMap((name) => [...css(name).matchAll(new RegExp(`\\.${line}:empty[^{}]*\\{([^}]*)\\}`, "g"))].map((m) => m[1]!))
    expect(rules).toHaveLength(1)
    expect(rules[0]).not.toMatch(/display|visibility/)
  }
})

test("a row brought into sight is not under the line that there is more", () => {
  const height = /\.answers-body > \.card-more \{[^}]*height: (\d+)px/.exec(css("approve.css"))?.[1]
  const kept = /> \.answers-body \{[^}]*scroll-padding-bottom: (\d+)px/.exec(css("approve.css"))?.[1]
  expect(height).toBeDefined()
  expect(Number(kept)).toBeGreaterThanOrEqual(Number(height))
})
