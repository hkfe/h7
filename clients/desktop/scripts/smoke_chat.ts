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

/** Gives fake-claude its models, which the server asks for as it starts, in `home`. The smoke run wants Opus. */
export function fakeModels(home: string): void {
  const models = [
    { value: "opus", displayName: "Opus", description: "For complex work", supportsEffort: true, supportedEffortLevels: ["low", "high"] },
    { value: "sonnet", displayName: "Sonnet", description: "For everyday tasks", supportsEffort: true, supportedEffortLevels: ["low", "high"] },
    { value: "haiku", displayName: "Haiku", description: "For quick answers", supportsEffort: false },
  ]
  const commands = [{ name: "review", description: "Review a pull request", argumentHint: "[pr]" }]
  writeFileSync(join(home, "fake-claude.control.json"), JSON.stringify({ initialize: { models, commands } }))
}

if (import.meta.main) {
  const { CLAUDE_CONFIG_DIR: dir, H7_HOME: home } = process.env
  // Never in the user's own `~/.claude` or `~/.h7`.
  if (!dir || !home) throw new Error("set CLAUDE_CONFIG_DIR and H7_HOME to temporary folders first (see README.md)")
  fakeModels(home)
  console.log(smokeChat(dir))
}
