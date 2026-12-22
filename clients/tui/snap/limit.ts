// What the scenes of a usage limit share: a Claude that is near its limit
// or at it, and a Codex to offer in its place. Both are the fake ones, and
// the limit is made up: no real one was recorded.

import { realpathSync, readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"

import type { Stage } from "./scene"

/** When the limit resets: far away, so the offer always says the same. */
const RESETS = Date.UTC(2100, 0, 29, 13) / 1000

/** Turns Codex on in the scene's world and gives Claude's next turn a limit. */
export function limited(s: Stage, how: "near" | "reached") {
  const home = join(s.app.home, ".h7")
  const config = join(home, "config.toml")
  const text = readFileSync(config, "utf8")
  const claude = text.split("\n").find((l) => l.startsWith("claude = "))!
  writeFileSync(config, `${text}\n[backends.codex]\nenabled = true\nprogram = ${claude.slice("claude = ".length)}\n`)
  // As the server names a folder (h7-core, `folder_key`).
  const real = realpathSync.native(s.app.cwd)
  const folder = process.platform === "win32" ? real.toLowerCase() : real
  writeFileSync(join(home, "trusted.json"), JSON.stringify({ version: 1, folders: [folder] }))
  const control =
    how === "near"
      ? { rate_limit: { status: "allowed_warning", utilization: 0.91, rateLimitType: "five_hour", resetsAt: RESETS } }
      : { limit_turns: 1, limit_info: { resetsAt: RESETS } }
  writeFileSync(join(s.app.cwd, "fake-claude.control.json"), JSON.stringify(control))
}

/** Runs a turn and waits for the offer that follows it. */
export async function offered(s: Stage, how: "near" | "reached") {
  await s.until(() => s.app.recent.length === 4, "the recent chats")
  limited(s, how)
  await s.send("Tokens that expire at exactly `exp` are still accepted. Fix it.")
  await s.until(() => s.app.picker?.kind === "pick", "the offer")
  // The title comes from a call of its own, after the turn.
  await s.until(() => s.app.title() === "Fake answer", "the chat's title")
}
