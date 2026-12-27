// The threads the keys go to: by their place in the sidebar, the one after
// or before, and the next that waits for the user.

import type { SessionInfo } from "../protocol"
import type { App } from "./app"
import type { Target } from "./session"
import type { Group, ThreadRow } from "./threads"

/** The sidebar's rows from top to bottom, the recent chats too: what the user counts. */
const rowsOf = (groups: readonly Group[]) => groups.flatMap((group) => group.rows)

/** The row of `target`: by its thread, or by its chat, which another thread may have by now. */
const isOf = (target: Target) => (row: ThreadRow) =>
  row.key === target.session_id || (target.chat_id !== undefined && row.target.chat_id === target.chat_id)

/**
 * The thread `step` rows from `current`'s, round at the ends. Only threads
 * the server holds: stepping through stored chats would open each of them.
 */
export function besideThread(groups: readonly Group[], current: Target | undefined, step: 1 | -1): ThreadRow | undefined {
  const rows = rowsOf(groups.filter((group) => group.key !== "recent"))
  const at = current ? rows.findIndex(isOf(current)) : -1
  if (at < 0) return rows.at(step > 0 ? 0 : -1)
  const other = rows[(at + step + rows.length) % rows.length]
  return other === rows[at] ? undefined : other
}

/**
 * The thread that waited longest for an answer (the TUI's `needingYou`): not
 * the one shown, and none another window shows, which is that window's to answer.
 */
export function longestWaiting(sessions: readonly SessionInfo[], shown: string | undefined): SessionInfo | undefined {
  return sessions
    .filter((info) => info.waiting && !info.dormant && info.session_id !== shown && (info.attached_clients ?? 0) === 0)
    .sort((a, b) => (a.since_ms ?? 0) - (b.since_ms ?? 0))[0]
}

/** What the window shows, or will once it is open: a second press goes on from there. */
function currentOf({ session }: App): Target | undefined {
  const { info, switching } = session
  if (switching) return switching
  return info && { session_id: info.session_id, ...(info.chat_id ? { chat_id: info.chat_id } : {}), cwd: info.cwd, title: info.title }
}

/** Opens the thread at `place` in the sidebar, from 1; past the end, nothing. */
export function pickThread(app: App, place: number) {
  const row = rowsOf(app.threads.groups())[place - 1]
  if (row) void app.session.open(row.target)
}

/** Opens the thread after (1) or before (-1) the one shown. */
export function stepThread(app: App, step: 1 | -1) {
  const row = besideThread(app.threads.groups(), currentOf(app), step)
  if (row) void app.session.open(row.target)
}

/** Opens the thread that has waited longest for you (ctrl+n), or says that none does. */
export function nextWaiting(app: App) {
  const next = longestWaiting(app.sessions, currentOf(app)?.session_id)
  const row = next && rowsOf(app.threads.groups()).find((one) => one.key === next.session_id)
  if (row) void app.session.open(row.target)
  else app.tells.tell("No other thread is waiting for you")
}
