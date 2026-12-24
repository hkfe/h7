// The TUI's reserved keys are copied from the server's key map, which
// takes them from h7-manifest (server/h7-manifest/src/keys.rs, shared with
// `h7 plugin check`). This keeps the two lists the same.

import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import { CORE_KEYS, INPUT_KEYS } from "../src/input/keymap"

const rust = readFileSync(join(import.meta.dir, "../../../server/h7-manifest/src/keys.rs"), "utf8")

/** The strings in the Rust `pub const <name>: &[&str] = &[...];`. */
function rustList(name: string): string[] {
  const body = rust.match(new RegExp(`pub const ${name}: &\\[&str\\] = &\\[([^\\]]*)\\];`))
  expect(body, `${name} in keys.rs`).not.toBeNull()
  return [...body![1]!.matchAll(/"([^"]*)"/g)].map((m) => m[1]!)
}

test("CORE_KEYS matches keys.rs", () => {
  const keys = rustList("CORE_KEYS")
  expect(keys.length).toBeGreaterThan(0)
  expect([...CORE_KEYS].sort()).toEqual(keys.sort())
})

test("INPUT_KEYS matches keys.rs", () => {
  const keys = rustList("INPUT_KEYS")
  expect(keys.length).toBeGreaterThan(0)
  expect([...INPUT_KEYS].sort()).toEqual(keys.sort())
})
