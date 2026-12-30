// The reserved keys: the TUI derives its own from its default key map
// (src/input/actions.ts), while the server keeps a copy in the plugin host
// (server/plugins/host/src/manifest/keys.rs, used by `h7 plugin check`). The server and the TUI must agree on which keys no
// plugin binding takes, or a binding the server accepts never fires in the
// TUI. A TUI default key added without the same change in keys.rs fails here.

import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import { CORE_KEYS, INPUT_KEYS } from "../src/input/keymap"

const rust = readFileSync(join(import.meta.dir, "../../../server/plugins/host/src/manifest/keys.rs"), "utf8")

/** The strings in the Rust `pub const <name>: &[&str] = &[...];`. */
function rustList(name: string): string[] {
  const body = rust.match(new RegExp(`pub const ${name}: &\\[&str\\] = &\\[([^\\]]*)\\];`))
  expect(body, `${name} in keys.rs`).not.toBeNull()
  return [...body![1]!.matchAll(/"([^"]*)"/g)].map((m) => m[1]!)
}

test("the server and the TUI reserve the same keys", () => {
  for (const [name, tui] of [["CORE_KEYS", CORE_KEYS], ["INPUT_KEYS", INPUT_KEYS]] as const) {
    const server = rustList(name)
    expect(server.length).toBeGreaterThan(0)
    expect([name, [...tui].sort()]).toEqual([name, server.sort()])
  }
})
