// The TUI's layers: `view` turns data into lines, `state` holds what the
// window shows and what keys do, `ui` draws. Drawing may read the state;
// the state never runs drawing code, so it can be tested and reused
// without a terminal. Type-only imports are fine: they vanish at runtime.

import { expect, test } from "bun:test"
import { readdirSync, readFileSync } from "node:fs"
import { join } from "node:path"

const src = join(import.meta.dir, "..", "src")

/** The modules `dir` imports at runtime, as written: `../ui/list`. */
function runtimeImports(dir: string): { file: string; from: string }[] {
  const found: { file: string; from: string }[] = []
  for (const file of readdirSync(join(src, dir))) {
    if (!/\.tsx?$/.test(file)) continue
    const text = readFileSync(join(src, dir, file), "utf8")
    for (const match of text.matchAll(/^import\s+(type\s+)?[^;]*?from\s+"([^"]+)"/gms)) {
      if (match[1] === undefined) found.push({ file: `${dir}/${file}`, from: match[2]! })
    }
  }
  return found
}

test("state runs no drawing code", () => {
  const bad = runtimeImports("state").filter((i) => i.from.startsWith("../ui/"))
  expect(bad).toEqual([])
})

test("view runs neither state nor drawing code", () => {
  const bad = runtimeImports("view").filter((i) => i.from.startsWith("../ui/") || i.from.startsWith("../state/"))
  expect(bad).toEqual([])
})
