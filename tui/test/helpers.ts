// Test helpers: the demo script, a fresh server address, waiting.

import { mkdtempSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import type { Script } from "../mock/server"
import { serverAddress } from "../src/connection/address"

export const demo = (await Bun.file(join(import.meta.dir, "..", "mock", "sessions", "demo.json")).json()) as Script

export function freshAddress(): string {
  return serverAddress(mkdtempSync(join(tmpdir(), "h7-test-")))
}

/** Waits until `done` holds, for up to 3 s. */
export async function waitFor(done: () => boolean, what = "the condition"): Promise<void> {
  const deadline = Date.now() + 3000
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(5)
  }
}
