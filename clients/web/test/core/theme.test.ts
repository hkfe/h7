import { readFileSync } from "node:fs"
import { join } from "node:path"

import { describe, expect, it } from "vitest"

import { ALIASES, applyPalette, color, cssVar, cssVars, FALLBACK, hex, mix, themeColors } from "../../src/core/theme"

const TUI_THEME = join(import.meta.dirname, "..", "..", "..", "tui", "src", "ui", "theme.ts")

/** The `name: "#rrggbb"` (or `name: "other"`) entries of an object literal `export const NAME ... = { ... }` in `source`. */
function literal(source: string, name: string): Record<string, string> {
  const start = source.indexOf(`const ${name}`)
  expect(start, `${name} in the TUI's theme.ts`).toBeGreaterThanOrEqual(0)
  const body = source.slice(source.indexOf("{", start) + 1, source.indexOf("\n}", start))
  const out: Record<string, string> = {}
  for (const match of body.matchAll(/^\s*([a-z_0-9]+):\s*"([^"]*)",?\s*$/gm)) out[match[1]!] = match[2]!
  return out
}

describe("theme", () => {
  const tui = readFileSync(TUI_THEME, "utf8")

  it("has the TUI's ember fallback, entry for entry", () => {
    expect(FALLBACK).toEqual(literal(tui, "FALLBACK"))
  })

  it("has the TUI's aliases", () => {
    expect(ALIASES).toEqual(literal(tui, "ALIASES"))
  })

  it("names custom properties after palette names", () => {
    expect(cssVar("accent_dim")).toBe("--h7-accent-dim")
    expect(color("accent")).toBe("var(--h7-accent)")
    expect(color("green")).toBe("var(--h7-ok)")
  })

  it("takes a theme's colours as the TUI does", () => {
    const { palette, bad } = themeColors({ accent: "#0af", user_mark: "accent", t1: "nope", x: 3 })
    expect(palette.accent).toBe("#00aaff")
    expect(palette.user_mark).toBe("#00aaff")
    expect(palette.t1).toBe(FALLBACK.t1)
    expect(bad).toEqual(["x", "t1 = nope"])
  })

  it("sets every palette name and the web-only ones", () => {
    const vars = cssVars({ ...FALLBACK, accent: "#123456" })
    expect(vars["--h7-accent"]).toBe("#123456")
    expect(vars["--h7-surface"]).toBe(FALLBACK.faint)
    expect(vars["--h7-line"]).toBe(FALLBACK.hair)
    expect(Object.keys(vars).length).toBe(Object.keys(FALLBACK).length + 4)
    const set = new Map<string, string>()
    applyPalette({ surface: "#010203" }, { style: { setProperty: (k, v) => void set.set(k, v) } })
    expect(set.get("--h7-surface")).toBe("#010203")
    expect(set.get("--h7-bg")).toBe(FALLBACK.bg)
  })

  it("mixes and resolves colours", () => {
    expect(hex("red")).toBe(FALLBACK.err)
    expect(mix("#000000", "#ffffff", 0.5)).toBe("#808080")
  })
})
