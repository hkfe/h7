// `/rename <title>`, `/pin`, `/unpin` and `/fork [title]` on H7 0.6, as the
// TUI's `threadCommand` (clients/tui/src/connection/sdk/server.ts): calls to
// the thread itself, not server commands. The title in the top bar and the
// sidebar's menu send them too. The server checks and words any refusal.

import type { CommandRunResult } from "../../protocol"
import { ServerError } from "../client"
import { READ_ONLY } from "../read_only"
import type { Host } from "./host"

const NAMES: ReadonlySet<string> = new Set(["rename", "pin", "unpin", "fork"])

/** Whether `name` is one of them. */
export const isThreadCommand = (name: string) => NAMES.has(name)

let forks = 0

/** Runs one for `thread`; `shown`: the thread the window shows. A fork is shown once the server lists it, unless the user left the thread it was asked in. */
export async function runThreadCommand({ ports, ui }: Host, name: string, args: string, thread: string | undefined, shown: string | undefined): Promise<CommandRunResult> {
  if (!thread) throw new ServerError("not_found", `/${name} needs an open thread`)
  if (ports.stored?.has(thread)) throw new ServerError("unavailable", READ_ONLY)
  // A refusal names the chat by its address.
  const said = (error: unknown): never => {
    if (error instanceof Error) error.message = error.message.replaceAll(thread, "this chat")
    throw error
  }
  if (name === "rename") await ports.rename(thread, args).catch(said)
  else if (name === "fork") {
    const fork = await ports.fork(thread, args.trim() || undefined).catch(said)
    ui({ type: "ui", ui_id: `fork:${thread}:${++forks}`, ...(thread === shown ? { session_id: thread } : {}), piece: { kind: "action", name: "open_session", arg: fork } })
  } else await ports.pin(thread, name === "pin").catch(said)
  return { handled: true }
}
