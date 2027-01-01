// Test helpers: a home of its own, a thread's record, waiting.

import { mkdtempSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import type { Event, SessionInfo } from "../src/model"

export function freshHome(): string {
  return mkdtempSync(join(tmpdir(), "h7-test-"))
}

/** A session's record, idle and empty but for `change`. */
export function sessionInfo(session_id: string, change: Partial<SessionInfo> = {}): SessionInfo {
  return { session_id, rev: 1, title: "", pinned: false, cwd: "/w", mode: "default", busy: false, waiting: false, attached_clients: 1, ...change }
}

/** The text of a `user` or `text` event. */
export const textOf = (event: Event): string => (event.kind === "user" || event.kind === "text" ? event.text : "")

/** Waits until `done` holds, for up to 3 s. */
export async function waitFor(done: () => boolean, what = "the condition"): Promise<void> {
  const deadline = Date.now() + 3000
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(5)
  }
}
