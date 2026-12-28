// Which plugins are H7's own. Of those the Rust core knows what each command
// and view does, and lets through what it lists; the user's own plugins and
// scripts it lets the page use once the user said yes to them in the
// system's dialog (src-tauri/src/gate/plugins.rs, which has the same names).

import type { Command } from "../protocol"

// choice-lint: allow names of plugins, not commands
const H7S: ReadonlySet<string> = new Set([
  "agents",
  "approvals",
  "autotitle",
  "backend",
  "chats",
  "discord",
  "dispatch",
  "fork",
  "git",
  "groups",
  "manager",
  "models",
  "motion",
  "notifications",
  "saver",
  "status",
  "telemetry",
  "themes",
  "thinking",
  "usage",
  "working",
  "worktrees",
])

/** The plugin or script of the user's own that `command` is of: `notes`, or `notes.luau` of a script alone. */
export function ownOf({ source, detail }: Command): string | undefined {
  const name = source === "script" ? detail?.split(/[\\/]/, 1)[0] : undefined
  return name && !H7S.has(name) ? name : undefined
}

/** The plugin of the user's own that view `id` is of. */
export function ownView(id: string): string | undefined {
  const [name, rest] = id.split("/", 2)
  return name && rest && !H7S.has(name) ? name : undefined
}

/** Why `/plugin args` does not run here, if so. The core's rule is stricter about the names. */
export function notHere(args: string): string | undefined {
  const [verb = "", ...rest] = args.split(/\s+/)
  if ((verb === "" || verb === "help" || verb === "list") && rest.length === 0) return undefined
  if (verb === "search" || (verb === "info" && rest.length === 1)) return undefined
  if (verb === "info") return "/plugin info takes the name of one plugin"
  if (verb === "settings") return "A plugin's settings are changed in the terminal window only"
  return `/plugin ${verb} is for the terminal window only: it changes which plugins H7 runs. Here /plugins shows them`
}
