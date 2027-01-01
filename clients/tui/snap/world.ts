// The world snapshot scenes play in: a made-up project, `acme-api`, with
// earlier chats and one recorded turn that finds and fixes a bug. The same
// world every time: fixed names, fixed times from BASE, POSIX paths under
// a home shown as `~`. Nothing is read from or written to disk.

import type { Chat, Event } from "../src/model"
import { account } from "../test/sdk_fakes"
import type { Stage } from "./scene"

/** The clock every scene starts at: 2026-01-01T00:00:00Z. */
export const BASE = Date.UTC(2026, 0, 1)

/** The node the fake gateway serves, and the thread the window opens. */
export const NODE = "h7://you/laptop"
export const THREAD = `${NODE}/thread/1`

/** The user's home folder (shown as `~`) and the project folder. */
export const HOME = "/home/you"
export const CWD = `${HOME}/work/acme-api`

const at = (...parts: string[]) => [CWD, ...parts].join("/")

/** Earlier chats in this folder, newest first. */
export const CHATS: Chat[] = (
  [
    ["Add rate limiting to the login route", 2],
    ["Why do billing webhooks retry?", 26],
    ["Move the session store to Redis", 72],
    ["Write the v2.3 release notes", 150],
  ] as const
).map(([title, hours], i) => ({
  id: `${NODE}/thread/${i + 2}`,
  title,
  cwd: CWD,
  updated_at: BASE - hours * 3_600_000,
  pinned: false,
}))

export const ASK = "Tokens that expire at exactly `exp` are still accepted. Fix it."

const TOKEN = at("src", "auth", "token.ts")

/** Claude's first step of the turn: it looks for the check. */
export const FIRST_STEP: Event[] = [
  { kind: "user", text: ASK },
  { kind: "text", text: "Let me find where the expiry is checked." },
  { kind: "tool_call", id: "t1", name: "Grep", input: { pattern: "payload.exp", path: at("src") } },
  { kind: "tool_result", id: "t1", output: `${TOKEN}:12:  if (now > payload.exp) throw new TokenExpired()`, is_error: false },
]

/**
 * The Thread node after the turn, as the server derives it: the model,
 * how full the context is (the turn's end below) and what it cost.
 */
export const AFTER_TURN: [prop: string, value: string | bigint][] = [
  ["model", "opus"],
  ["context_tokens", 46_000n],
  ["context_window", 200_000n],
  ["cost_micro_usd", 380_000n],
]

/** The rest of the turn: the edit, the tests and the answer. */
export const REST: Event[] = [
  { kind: "text", text: "The check uses `>`, so a token still passes during the second it expires." },
  {
    kind: "tool_call",
    id: "t2",
    name: "Edit",
    input: { file_path: TOKEN, old_string: "  if (now > payload.exp) throw new TokenExpired()", new_string: "  if (now >= payload.exp) throw new TokenExpired()" },
  },
  { kind: "tool_result", id: "t2", output: `The file ${TOKEN} has been updated.`, is_error: false },
  { kind: "tool_call", id: "t3", name: "Bash", input: { command: "bun test test/auth", description: "Run the auth tests" } },
  { kind: "tool_result", id: "t3", output: " 14 pass\n 0 fail\nRan 14 tests across 3 files. [88.00ms]", is_error: false },
  { kind: "text", text: "Fixed. `verify` compared with `>`; it now refuses a token at its `exp` second. All 14 auth tests pass." },
  { kind: "turn_ended", usage: { input_tokens: 40, output_tokens: 900 }, cost_usd: 0.38, duration_ms: 41_000, context_used: 46_000, context_window: 200_000 },
]

/** An added account, and one with the longest name there can be. */
export const WORK = "claude.k7fm2q9x"
export const LONG = "claude.q2w3e4r5"
export const LONG_NAME = "Upkeep of all older client sites"
/** The accounts of Claude Code, each in another state. */
export const ACCOUNTS = [
  account("claude", "Main"),
  account(WORK, "Work", { isDefault: true }),
  account("claude.b4n5m6k7", "Lab", { billing: "per_token" }),
  account(LONG, LONG_NAME),
  account("claude.z9x8c7v6", "Uni", { state: "signed_out" }),
  account("claude.h3j4k5l6", "Old laptop", { state: "missing" }),
  account("claude.p1o2i3u4", "Side project", { state: "not_ready" }),
]

/** The thread on `login`, with the turn said, and `accounts` as the server lists them. */
export async function onAccount(s: Stage, accounts: typeof ACCOUNTS, login = "claude"): Promise<void> {
  const at = `${NODE}/catalog/main/provider/claude`
  s.set(at, "Provider", "label", "Claude Code")
  s.set(at, "Provider", "enabled", true)
  s.set(THREAD, "Thread", "title", "Fix the token expiry check")
  s.set(THREAD, "Thread", "backend", login)
  s.say(...FIRST_STEP, ...REST, { kind: "limits", session: 0.42, weekly: 0.18, limited: false })
  s.book.list = accounts
  s.book.changed()
  await s.until(() => s.app.server.accounts?.length === accounts.length, "the accounts")
  await s.until(() => s.app.login() === login && s.app.providerName("claude") === "Claude Code", "the login")
  await s.until(() => s.app.usageLimits?.session === 0.42, "the limits")
}

/** `/account`, and the picker it opens. */
export async function openPicker(s: Stage): Promise<void> {
  s.type("/account")
  s.advance(1000)
  s.press({ name: "enter" })
  await s.until(() => s.app.picker?.kind === "accounts", "the picker")
}

/** Chooses the highlighted account of a server that asks `needsOk` first. */
export async function askFirst(s: Stage, needsOk: string[]): Promise<void> {
  s.book.move = () => ({ moved: false, needsOk })
  s.press({ name: "enter" })
  await s.until(() => s.app.picker?.kind === "account_ask", "the question")
  // Its buttons take keys once the guard is over.
  s.advance(1000)
}
