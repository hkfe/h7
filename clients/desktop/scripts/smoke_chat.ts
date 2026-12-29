// Makes the folder the smoke run writes its one message in, and the stored
// chat that names it (src/smoke.ts): `bun scripts/smoke_chat.ts`, with the
// temporary home of the README set. In that folder fake-claude has a reply.

import { copyFileSync, mkdirSync, realpathSync, writeFileSync } from "node:fs"
import { join } from "node:path"

import { SMOKE_CHAT } from "../src/smoke"

const REPLY = join(import.meta.dir, "..", "..", "..", "server", "backends", "claude", "tests", "fixtures", "resume.jsonl")
/** Not the id fake-claude gives its own chat. */
const ID = "00000000-0000-4000-8000-0000000005e7"

/** Makes both in `claudeDir`, a `CLAUDE_CONFIG_DIR`; the folder. */
export function smokeChat(claudeDir: string): string {
  mkdirSync(join(claudeDir, "smoke"), { recursive: true })
  const folder = realpathSync.native(join(claudeDir, "smoke"))
  copyFileSync(REPLY, join(folder, "fake-claude.jsonl"))
  // Where Claude stores the chats of a folder.
  const project = join(claudeDir, "projects", folder.replace(/[^A-Za-z0-9]/g, "-"))
  mkdirSync(project, { recursive: true })
  const lines = [
    { type: "user", message: { role: "user", content: SMOKE_CHAT }, cwd: folder, sessionId: ID },
    { type: "assistant", message: { role: "assistant", content: [{ type: "text", text: "Write in this folder." }] } },
  ]
  writeFileSync(join(project, `${ID}.jsonl`), lines.map((line) => `${JSON.stringify(line)}\n`).join(""))
  return folder
}

if (import.meta.main) {
  const dir = process.env.CLAUDE_CONFIG_DIR
  // Never in the user's own `~/.claude`.
  if (!dir) throw new Error("set CLAUDE_CONFIG_DIR to a temporary folder first (see README.md)")
  console.log(smokeChat(dir))
}
