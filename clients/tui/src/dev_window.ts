// A dev window's thread across restarts: `h7 dev` runs the TUI with
// `bun --watch`, so saving a TUI file starts the window again. It reopens
// the chat it was on, which it notes in `<dev home>/dev-window.json`.
// Only in a dev window (`H7_DEV=1`): a real one never reads or writes it.

import { readFileSync, renameSync, writeFileSync } from "node:fs"
import { join } from "node:path"

const FILE = "dev-window.json"

interface Note {
  cwd: string
  chat_id: string
}

function isDev(env: NodeJS.ProcessEnv): boolean {
  return env.H7_DEV === "1"
}

/** The chat this folder's dev window was on, if it noted one. */
export function rememberedChat(home: string, cwd: string, env: NodeJS.ProcessEnv = process.env): string | undefined {
  if (!isDev(env)) return undefined
  try {
    const note = JSON.parse(readFileSync(join(home, FILE), "utf8")) as Partial<Note>
    if (note.cwd !== cwd || typeof note.chat_id !== "string" || !note.chat_id) return undefined
    return note.chat_id
  } catch {
    return undefined
  }
}

/** Notes the chat a dev window is on; a failed write only loses the reopen. */
export function rememberChat(home: string, cwd: string, chatId: string, env: NodeJS.ProcessEnv = process.env): void {
  if (!isDev(env) || !chatId) return
  const path = join(home, FILE)
  const note: Note = { cwd, chat_id: chatId }
  try {
    // Written whole, then moved: a restart mid-write never reads half.
    writeFileSync(`${path}.tmp`, JSON.stringify(note))
    renameSync(`${path}.tmp`, path)
  } catch {
    // The dev home went away, or is read-only: nothing to reopen next time.
  }
}
