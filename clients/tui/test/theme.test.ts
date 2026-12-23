import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import type { Script } from "../mock/server"
import { viewOf } from "../mock/view"
import { FALLBACK, hex, mix, themeColors } from "../src/view/palette"
import { chunk, color, styledText } from "../src/ui/theme"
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

test("a theme's #rgb grows to #rrggbb, a palette name is that colour, and anything else is left out", () => {
  const { palette, bad } = themeColors({ accent: "#fff", user_mark: "accent", ok: "green", err: "orange", t3: "#12345" })
  expect(palette.accent).toBe("#ffffff")
  expect(palette.user_mark).toBe("#ffffff")
  expect(palette.ok).toBe(FALLBACK.ok)
  expect(palette.err).toBe(FALLBACK.err)
  expect(palette.t3).toBe(FALLBACK.t3)
  expect(bad).toEqual(["err = orange", "t3 = #12345"])
  // Every blend of it is a colour.
  expect(mix("accent", "#000000", 0.5, palette)).toBe("#808080")
})

test("a theme value names only a colour, never an Object member", () => {
  const { palette, bad } = themeColors({ accent: "constructor", ok: "toString" })
  expect(palette.accent).toBe(FALLBACK.accent)
  expect(palette.ok).toBe(FALLBACK.ok)
  expect(bad).toEqual(["accent = constructor", "ok = toString"])
})

test("a row's spans reach the terminal with no line breaks or control characters", () => {
  const text = styledText([[{ text: "a\nb\x1b(B", style: { link: "https://x.dev/\x1b]8;;" } }], [{ text: "c" }]])
  expect(text.chunks.map((c) => c.text).join("")).toBe("ab(B\nc")
  expect(text.chunks[0]!.link?.url).toBe("https://x.dev/]8;;")
})

test("no colour is named outside the theme modules", () => {
  const glob = new Bun.Glob("src/**/*.{ts,tsx}")
  for (const file of glob.scanSync({ cwd: join(import.meta.dir, "..") })) {
    const path = file.replace(/\\/g, "/")
    if (path === "src/ui/theme.ts") continue
    const text = readFileSync(join(import.meta.dir, "..", file), "utf8")
    // The palette names colours as data; only the drawing side makes terminal colours of them.
    if (path !== "src/view/palette.ts") expect({ file, hex: text.match(/#[0-9a-fA-F]{6}\b/g) }).toEqual({ file, hex: null })
    expect({ file, rgba: /RGBA\.(fromHex|fromInts|fromValues|default)/.test(text) }).toEqual({ file, rgba: false })
  }
})

test("tool lines are a step dimmer than the answer's text", async () => {
  const { toolRows } = await import("../src/view/tools")
  const input = { command: "curl -s example.com" }
  const tool = { id: "t1", name: "Bash", input, view: viewOf("Bash", input), result: { output: "ok", isError: false }, ended: false }
  const [line] = toolRows(tool, "/tmp", 80)
  const run = line!.find((s) => s.text === "Run")
  const target = line!.find((s) => s.text.startsWith("curl"))
  expect(run?.style?.fg).toBe("tool_text")
  expect(target?.style?.fg).toBe("tool_text")
  // Dimmer than the answer, brighter than the hints.
  const lum = (h: string) => parseInt(h.slice(1, 3), 16) + parseInt(h.slice(3, 5), 16) + parseInt(h.slice(5, 7), 16)
  expect(lum(FALLBACK.tool_text!)).toBeLessThan(lum(FALLBACK.assistant!))
  expect(lum(FALLBACK.tool_text!)).toBeGreaterThan(lum(FALLBACK.t2!))
})
