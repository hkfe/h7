// The world snapshot scenes play in: a made-up project, `acme-api`, with
// earlier chats and a recorded Claude session (fake-claude replays it). The
// same world every time: fixed names, fixed times from BASE, and the temp
// folder shown as `~`.

import { mkdirSync, utimesSync, writeFileSync } from "node:fs"
import { dirname, join } from "node:path"

import { canonicalHome } from "../src/connection/address"

/** The clock every scene starts at: 2026-01-01T00:00:00Z. */
export const BASE = Date.UTC(2026, 0, 1)

export interface World {
  /** The user's home folder (shown as `~`). */
  user: string
  /** The H7 home. */
  home: string
  claudeDir: string
  /** The project folder. */
  cwd: string
  /** More of the server's environment (a golden scenario's `[env]`). */
  env?: Record<string, string>
}

const TOKEN_TS = `import { decode } from "./jwt"
import { TokenExpired, TokenInvalid } from "./errors"

export interface Payload {
  sub: string
  exp: number
}

export function verify(token: string, now = Math.floor(Date.now() / 1000)): Payload {
  const payload = decode(token)
  if (!payload) throw new TokenInvalid()
  if (now > payload.exp) throw new TokenExpired()
  return payload
}
`

const SID = "00000000-0000-4000-8000-0000000000d1"
const MODEL = "claude-opus-5-5"

/** Makes the world under `temp`, with `fakeClaude` as its claude. */
export function acme(temp: string, fakeClaude: string): World {
  const user = join(temp, "home")
  const home = canonicalHome(join(user, ".h7"))
  const claudeDir = join(user, ".claude")
  const cwd = join(user, "work", "acme-api")
  const at = (...parts: string[]) => join(cwd, ...parts)
  // A repository with no commits, as h7-qa's make_repo writes it: git
  // itself (which the git plugin runs) takes nothing less for one.
  for (const sub of ["objects", join("refs", "heads")]) mkdirSync(join(cwd, ".git", sub), { recursive: true })
  writeFileSync(join(cwd, ".git", "HEAD"), "ref: refs/heads/fix/token-expiry\n")
  writeFileSync(join(cwd, ".git", "config"), "[core]\n\trepositoryformatversion = 0\n\tbare = false\n")
  // What fake-claude writes next to its recording (and a scene's chaos
  // file) is not a change: the branch's ● counts only src/, the same in
  // every frame.
  mkdirSync(join(cwd, ".git", "info"))
  writeFileSync(join(cwd, ".git", "info", "exclude"), "fake-claude.*\n")
  writeFileSync(
    join(home, "config.toml"),
    // A basic string (JSON's escapes are TOML's): any path, quotes too.
    `claude = ${JSON.stringify(fakeClaude)}\npermission_mode = "acceptEdits"\n\n[motion]\nreduced = true\n`,
  )
  for (const [path, text] of [
    [at("src", "auth", "token.ts"), TOKEN_TS],
    [at("src", "sessions", "store.ts"), "export const TTL = 3600\n"],
  ] as const) {
    mkdirSync(dirname(path), { recursive: true })
    writeFileSync(path, text)
  }

  // Earlier chats in this folder, as Claude Code keeps them.
  const dir = join(claudeDir, "projects", cwd.replace(/[^A-Za-z0-9]/g, "-"))
  mkdirSync(dir, { recursive: true })
  const chats: [string, number][] = [
    ["Add rate limiting to the login route", 2],
    ["Why do billing webhooks retry?", 26],
    ["Move the session store to Redis", 72],
    ["Write the v2.3 release notes", 150],
  ]
  chats.forEach(([title, hours], i) => {
    const id = `00000000-0000-4000-8000-00000000000${i + 1}`
    const line = { type: "user", cwd, sessionId: id, message: { role: "user", content: title } }
    const file = join(dir, `${id}.jsonl`)
    writeFileSync(file, `${JSON.stringify(line)}\n`)
    const t = (BASE - hours * 3_600_000) / 1000
    utimesSync(file, t, t)
  })

  // What Claude says: one turn that finds and fixes a bug.
  type Block = Record<string, unknown>
  const lines: unknown[] = []
  let msg = 0
  const say = (blocks: Block[], out = 60) =>
    lines.push({
      type: "assistant",
      message: {
        model: MODEL,
        id: `msg_${++msg}`,
        type: "message",
        role: "assistant",
        content: blocks,
        usage: { input_tokens: 4, cache_creation_input_tokens: 2_100, cache_read_input_tokens: 38_000 + msg * 1_500, output_tokens: out },
      },
      parent_tool_use_id: null,
      session_id: SID,
    })
  const result = (id: string, content: string) =>
    lines.push({
      type: "user",
      message: { role: "user", content: [{ tool_use_id: id, type: "tool_result", content, is_error: false }] },
      parent_tool_use_id: null,
      session_id: SID,
    })
  const tool = (id: string, name: string, input: Block): Block => ({ type: "tool_use", id, name, input })
  const text = (t: string): Block => ({ type: "text", text: t })
  lines.push({
    type: "system",
    subtype: "init",
    cwd,
    session_id: SID,
    tools: ["Bash", "Read", "Edit", "Grep", "Task", "TodoWrite"],
    mcp_servers: [],
    model: MODEL,
    permissionMode: "acceptEdits",
    slash_commands: [],
  })
  say([text("Let me find where the expiry is checked."), tool("t1", "Grep", { pattern: "payload.exp", path: at("src") })])
  result("t1", `${at("src", "auth", "token.ts")}:12:  if (now > payload.exp) throw new TokenExpired()`)
  say([
    text("The check uses `>`, so a token still passes during the second it expires."),
    tool("t2", "Edit", {
      file_path: at("src", "auth", "token.ts"),
      old_string: "  if (now > payload.exp) throw new TokenExpired()",
      new_string: "  if (now >= payload.exp) throw new TokenExpired()",
    }),
  ])
  result("t2", `The file ${at("src", "auth", "token.ts")} has been updated.`)
  say([tool("t3", "Bash", { command: "bun test test/auth", description: "Run the auth tests" })])
  result("t3", " 14 pass\n 0 fail\nRan 14 tests across 3 files. [88.00ms]")
  say([text("Fixed. `verify` compared with `>`; it now refuses a token at its `exp` second. All 14 auth tests pass.")], 180)
  lines.push({
    type: "result",
    subtype: "success",
    is_error: false,
    duration_ms: 41_000,
    session_id: SID,
    total_cost_usd: 0.38,
    usage: { input_tokens: 40, output_tokens: 900 },
    modelUsage: { [MODEL]: { contextWindow: 200_000 } },
  })
  writeFileSync(join(cwd, "fake-claude.jsonl"), `${lines.map((l) => JSON.stringify(l)).join("\n")}\n`)
  return { user, home, claudeDir, cwd }
}
