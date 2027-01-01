// The reserved keys: one list, `[reserved]` in the schema's actions.toml
// (plugin API v3 spec 10.2), generated for the plugin host (`h7 plugin
// check`), the catalog and `@h7/client`'s keymap. The TUI answers every one
// of them itself, so its own default keys (src/input/actions.ts) must be
// exactly that list: a TUI default key added without the same change in
// actions.toml fails here.

import { expect, test } from "bun:test"
import { readdirSync, readFileSync } from "node:fs"
import { join } from "node:path"

import { RESERVED_KEYS } from "@h7/client"

import { BINDINGS, LIST_KEYS, UNBOUND_KEYS } from "../src/input/actions"

/** A key with ctrl or alt held. */
const modified = (key: string) => key.startsWith("ctrl+") || key.startsWith("alt+")

test("the TUI's own keys are the schema's reserved list", () => {
  const own = new Set(
    [...Object.values(BINDINGS).flatMap((b) => [...b.byKey.keys()]), ...LIST_KEYS, ...UNBOUND_KEYS].filter((key) => [...key].length > 1),
  )
  // Its keys with ctrl or alt held, but for the enter keys, act in every mode.
  const core = [...own].filter((key) => modified(key) && !key.endsWith("+enter"))
  const input = [...own].filter((key) => !core.includes(key))
  expect(core.sort()).toEqual([...RESERVED_KEYS.core].sort())
  expect(input.sort()).toEqual([...RESERVED_KEYS.input].sort())
})

test("the guide's reserved key list is the generated one", () => {
  const guide = readFileSync(join(import.meta.dir, "..", "..", "..", "docs", "guide", "config.md"), "utf8").replaceAll("\r\n", "\n")
  const block = guide.match(/<!-- reserved-keys:[^\n]*-->\n([\s\S]*?)<!-- \/reserved-keys -->/)
  expect(block, "the reserved-keys block in docs/guide/config.md").not.toBeNull()
  const keys = (list: readonly string[]) => list.map((k) => `\`${k}\``).join(", ")
  const want = `- In every mode: ${keys(RESERVED_KEYS.core)}.\n- Outside a plugin's own screen, also: ${keys(RESERVED_KEYS.input)}, and every plain character.\n`
  expect(block![1]).toBe(want)
})

/** Every .rs file under `dir`. */
function rustFiles(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const path = join(dir, e.name)
    if (e.isDirectory()) return e.name === "target" ? [] : rustFiles(path)
    return e.name.endsWith(".rs") ? [path] : []
  })
}

test("no copy of the list is left in the server", () => {
  // keys.rs kept CORE_KEYS and INPUT_KEYS until the list moved to actions.toml.
  const server = join(import.meta.dir, "..", "..", "..", "server")
  const copies = rustFiles(server).filter((f) => /\b(pub )?const (CORE|INPUT)_KEYS\b/.test(readFileSync(f, "utf8")))
  expect(copies).toEqual([])
}, 30_000)
