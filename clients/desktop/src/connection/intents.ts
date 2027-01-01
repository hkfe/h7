// What the server and the plugins ask of this window (intents, contract
// spec 5): to open or close a view, or to show a short note. ./sdk/intents.ts
// reads them; src/state/intents.ts does them. An ask and a reply come as
// pieces of the `ui` channel, like the server's other questions and words.

import type { Level } from "../model"

/** A view of this window. */
export type WindowView =
  | { kind: "mount"; address: string }
  | { kind: "thread"; thread: string }
  /** The list of a catalog option: the model, the agent, the mode, or a setting. */
  | { kind: "picker"; option: string }
  | { kind: "log"; plugin: string }
  | { kind: "settings" | "plugins" | "help" | "pack" }

/** The one key a view has in this window. */
export function viewKey(view: WindowView): string {
  if (view.kind === "mount") return `mount:${view.address}`
  if (view.kind === "thread") return `thread:${view.thread}`
  if (view.kind === "log") return `log:${view.plugin}`
  return view.kind === "picker" ? `picker:${view.option}` : view.kind
}

/** A note that goes away by itself. */
export interface WindowNote {
  id: number
  text: string
  level: Level
}

export interface IntentLink {
  /** A view is to open, or come to the front if it is open; or to close. */
  onView(handler: (does: "open" | "close", view: WindowView) => void): void
  /** The user closed a view that an intent opened: its plugin is told. */
  closed(view: WindowView): void
  /** What a plugin's log says. */
  readLog(plugin: string): Promise<string>
  /** The notes to show now, oldest first. */
  notes(): readonly WindowNote[]
  onNotes(handler: () => void): void
  dismiss(id: number): void
}
