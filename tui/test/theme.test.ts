import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import type { Script } from "../mock/server"
import { chunk, color, FALLBACK, hex, mix } from "../src/ui/theme"
import { demo, world } from "./helpers"

test("without a theme from the server, the built-in ember palette", () => {
  for (const value of Object.values(FALLBACK)) expect(value).toMatch(/^#[0-9a-f]{6}$/)
  expect(hex("accent")).toBe("#ff8f40")
  expect(hex("user_bg")).toBe("#2a1d13")
  // Older names map onto the palette; a #hex is itself; `fg` is the terminal's.
  expect(hex("green")).toBe(FALLBACK.ok)
  expect(hex("dim")).toBe(FALLBACK.t3)
  expect(hex("#123456")).toBe("#123456")
  expect(color("fg").intent).toBe("default")
  expect(mix("#000000", "#ffffff", 0.5)).toBe("#808080")
})

test("spans paint no background unless they ask for one", () => {
  const plain = chunk("x", undefined)
  expect(plain.fg!.intent).toBe("default")
  expect(plain.bg!.intent).toBe("default")
  expect(chunk("x", { fg: "t3" }).bg!.intent).toBe("default")
  expect(chunk("x", { bg: "user_bg" }).bg!.intent).toBe("rgb")
})

test("the server's theme piece sets the palette", async () => {
  const script: Script = { ...demo, ui: [{ kind: "theme", name: "test", colors: { accent: "#00ff00" } }] }
  const w = await world(script)
  try {
    expect(w.app.palette.accent).toBe("#00ff00")
    // Names the theme leaves out keep the built-in colour.
    expect(w.app.palette.user_bg).toBe(FALLBACK.user_bg)
    expect(hex("accent", w.app.palette)).toBe("#00ff00")
  } finally {
    await w.close()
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
