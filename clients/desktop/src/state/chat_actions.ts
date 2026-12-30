// What the menu of a chat's row in the sidebar does: rename, pin, fork and
// close, on H7 0.6. Rename, pin and fork are the commands of the same names
// (../connection/sdk/thread_commands.ts), for any chat of H7's. Only the chat
// shown is closed: the Rust core closes no thread the window does not follow.

import { oneLine } from "../view/unseen"
import type { App } from "./app"
import { same } from "./session"
import type { ThreadRow } from "./threads"

export type ChatAction = "rename" | "pin" | "unpin" | "fork" | "close"

/** One line of the menu. */
export interface ActionItem {
  id: ChatAction
  label: string
  note?: string
}

/** The thread of a row: a thread of H7 0.6 is its own chat. None for a chat made outside H7, which can only be read. */
const threadOf = ({ target }: ThreadRow) => [target.session_id, target.chat_id].find((id) => id?.startsWith("h7://"))

/** What can be done with the chat of `row`; nothing where none of it can. */
export function actionsOf(app: App, row: ThreadRow): ActionItem[] {
  const thread = threadOf(row)
  if (app.link.catalog === undefined || thread === undefined) return []
  const works = row.mark === "working" || row.mark === "needs"
  return [
    { id: "rename", label: "Rename" },
    row.pinned ? { id: "unpin", label: "Unpin" } : { id: "pin", label: "Pin" },
    { id: "fork", label: "Fork", note: "A new chat with the conversation so far" },
    ...(app.session.info?.session_id === thread ? [{ id: "close" as const, label: "Close", note: works ? "Stops what it is doing. It stays under Archived" : "It stays under Archived" }] : []),
  ]
}

/** Does `action`. It never rejects: a failure is told. */
export async function actOn(app: App, row: ThreadRow, action: ChatAction): Promise<void> {
  const { composer, link, session, tells, threads } = app
  const { target, title } = row
  const session_id = threadOf(row)
  if (session_id === undefined) return
  try {
    if (action === "rename") {
      // Its field is the title over the chat.
      await session.open(target)
      if (session.info && same(target, { ...target, session_id: session.info.session_id })) app.renameAsked.changed()
    } else if (action === "close") {
      await link.request({ type: "session.close", session_id })
      const info = threads.get(session_id)
      if (info) threads.close(info)
      if (session.info?.session_id === session_id && !session.switching) {
        session.home()
        composer.focus()
      }
      tells.tell(`Closed “${oneLine(title)}”: it is under Archived`)
    } else {
      await link.request({ type: "command.run", session_id, cwd: target.cwd, name: action, args: "" })
      if (action === "fork") composer.focus()
    }
  } catch (error) {
    tells.tell(`Could not ${action} “${oneLine(title)}”: ${(error as Error).message}`, "warn")
  }
}
