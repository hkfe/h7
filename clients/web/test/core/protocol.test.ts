// src/protocol.ts is the TUI's generated clients/tui/src/protocol.ts,
// copied: a client imports only its own files (scripts/check-deps.py T1).

import { readFileSync } from "node:fs"
import { join } from "node:path"

import { expect, it } from "vitest"

it("is the TUI's generated protocol.ts, byte for byte", () => {
  const ours = readFileSync(join(import.meta.dirname, "..", "..", "src", "protocol.ts"), "utf8")
  const tui = readFileSync(join(import.meta.dirname, "..", "..", "..", "tui", "src", "protocol.ts"), "utf8")
  expect(ours === tui, "copy clients/tui/src/protocol.ts to clients/web/src/protocol.ts").toBe(true)
})
