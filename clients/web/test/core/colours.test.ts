// No colour value outside src/core/theme.ts: everything else uses the
// palette's custom properties, so the page follows the user's theme.

import { readdirSync, readFileSync, statSync } from "node:fs"
import { join, relative } from "node:path"

import { expect, it } from "vitest"

const SRC = join(import.meta.dirname, "..", "..", "src")
const ALLOWED = new Set(["core/theme.ts", "protocol.ts"])
const COLOUR = /#[0-9a-fA-F]{3,8}\b|\b(?:rgba?|hsla?|oklch|oklab|lab|lch|color-mix)\(|\b(?:white|black)\b(?![-\w])/

function files(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name)
    return statSync(path).isDirectory() ? files(path) : [path]
  })
}

it("names no colour outside the theme module", () => {
  const found: string[] = []
  for (const file of files(SRC)) {
    const rel = relative(SRC, file).replaceAll("\\", "/")
    if (ALLOWED.has(rel) || !/\.(ts|tsx|css|html)$/.test(rel)) continue
    readFileSync(file, "utf8")
      .split("\n")
      .forEach((line, i) => {
        // Comments may talk about colours.
        const code = line.replace(/\/\*.*?\*\/|\/\/.*$/g, "")
        if (COLOUR.test(code)) found.push(`${rel}:${i + 1}: ${line.trim()}`)
      })
  }
  expect(found).toEqual([])
})
