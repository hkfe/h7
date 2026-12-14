import { expect, test } from "bun:test"
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { BACKGROUNDS, chunk, color, palette, pickTheme } from "../src/ui/theme"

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

test("one terminal theme: the terminal's own foreground and background, H7's teal accent", () => {
  for (const theme of ["dark", "light"] as const) {
    const p = palette(theme)
    for (const value of Object.values(p)) expect(value).toMatch(/^#[0-9a-f]{6}$/)
    expect(Object.keys(p).sort()).toEqual(Object.keys(palette("dark")).sort())
    expect(p.accent).toBe(theme === "dark" ? "#2ac3de" : "#007f91")
    // Text without a colour, and every background but a diff line's, is the terminal's own.
    expect(color("fg", theme).intent).toBe("default")
    const plain = chunk("x", undefined, theme)
    expect(plain.fg!.intent).toBe("default")
    expect(plain.bg!.intent).toBe("default")
    expect(chunk("x", { fg: "dim" }, theme).bg!.intent).toBe("default")
    expect(chunk("x", { bg: "added" }, theme).bg!.intent).toBe("rgb")
  }
  expect(BACKGROUNDS).toEqual(["added", "removed"])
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
