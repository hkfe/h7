import { expect, test } from "bun:test"
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { palette, pickTheme } from "../src/ui/theme"

const temp = () => mkdtempSync(join(tmpdir(), "h7-theme-"))

test("the theme: H7_THEME, then config.toml, then what the terminal says, then dark", () => {
  const home = temp()
  expect(pickTheme({ home })).toBe("dark")
  expect(pickTheme({ home, detected: "light" })).toBe("light")
  writeFileSync(join(home, "config.toml"), `claude = 'x'\ntheme = "dark"\n`)
  expect(pickTheme({ home, detected: "light" })).toBe("dark")
  writeFileSync(join(home, "config.toml"), `theme = 'light'\n`)
  expect(pickTheme({ home, detected: "dark" })).toBe("light")
  expect(pickTheme({ home, env: "dark" })).toBe("dark")
  expect(pickTheme({ home: temp(), env: "purple", detected: null })).toBe("dark")
})

test("the dark theme is Tokyo Night, the light one Tokyo Night Day; every colour is set", () => {
  const dark = palette("dark")
  expect(dark).toMatchObject({
    bg: "#1a1b26",
    fg: "#c0caf5",
    dim: "#565f89",
    blue: "#7aa2f7",
    magenta: "#bb9af7",
    cyan: "#7dcfff",
    green: "#9ece6a",
    red: "#f7768e",
    orange: "#ff9e64",
    yellow: "#e0af68",
    selection: "#283457",
  })
  expect(palette("light").bg).toBe("#e1e2e7")
  for (const theme of ["dark", "light"] as const) {
    for (const value of Object.values(palette(theme))) expect(value).toMatch(/^#[0-9a-f]{6}$/)
    expect(Object.keys(palette(theme)).sort()).toEqual(Object.keys(dark).sort())
  }
})

test("no colour is named outside the theme module", () => {
  const glob = new Bun.Glob("src/**/*.{ts,tsx}")
  for (const file of glob.scanSync({ cwd: join(import.meta.dir, "..") })) {
    if (file.replace(/\\/g, "/") === "src/ui/theme.ts") continue
    const text = readFileSync(join(import.meta.dir, "..", file), "utf8")
    expect({ file, hex: text.match(/#[0-9a-fA-F]{6}\b/g) }).toEqual({ file, hex: null })
    expect({ file, rgba: /RGBA\.(fromHex|fromInts|fromValues|default)/.test(text) }).toEqual({ file, rgba: false })
  }
})
