// The `/` menu: the commands the server lists, in the order a name is
// resolved in. Every entry says where it comes from; when two share a
// name, both are listed and the one that runs is marked. A Claude command
// whose name one of H7's takes is listed by the server as `/claude:name`
// (with `sends`): picked or typed, the server sends `/name` to Claude, so
// the row picked is the one that runs. A row that does not run is not
// picked, but for Claude's when its `claude:` name is a real command's:
// the server marks it (`sends` its own name), and picked, it goes to
// Claude as typed. An older server (without `commands.claude`) gives no such
// names: there a Claude command a plugin's shadows is picked in the menu
// and goes to Claude as typed, as before.

import type { Command } from "../protocol"

/** The groups `/help` lists, in order. */
export const GROUPS: Command["source"][] = ["h7", "script", "skill", "user", "project", "plugin", "claude"]

/** Where it comes from, `source · detail`. */
export function origin(command: Command): string {
  return command.detail ? `${command.source} · ${command.detail}` : command.source
}

/** Sources H7 runs itself; the others are Claude Code's. */
const H7_SIDE: Command["source"][] = ["h7", "script"]

/**
 * True for a Claude command a plugin's takes the name of, reached by
 * picking its row: typed, the name runs the plugin's; picked in the menu,
 * it is sent to Claude as typed, where it runs. From a server with
 * `commands.claude`, the row the server marks so (its `claude:` name is a
 * real command's: `sends` is its own name). From an older server
 * (`picks`), any such Claude row. H7's own commands are not counted: they
 * stand in for Claude's on purpose.
 */
export function toClaude(command: Command, all: Command[], picks: boolean): boolean {
  if (command.runs || H7_SIDE.includes(command.source)) return false
  if (command.sends !== undefined) return command.sends === command.name
  return picks && all.some((c) => c.runs && c.name === command.name && c.source === "script")
}

/** True for a row whose `claude:` name the server sends Claude as `sends`. */
export function renamed(command: Command): boolean {
  return command.sends !== undefined && command.sends !== command.name
}

/** The tag at the right of a menu row: the origin, and for a shared name whether this one runs. */
export function tag(command: Command, all: Command[], picks = false): string {
  if (toClaude(command, all, picks)) return `${origin(command)} · pick to run`
  if (renamed(command)) return `${origin(command)} · sends /${command.sends}`
  if (!command.runs) return `${origin(command)} · shadowed`
  const shared = all.filter((c) => c.name === command.name).length > 1
  return shared ? `${origin(command)} · runs` : origin(command)
}

/** The word being typed when the input is a bare `/word`, else `undefined`. */
export function query(input: string): string | undefined {
  if (!input.startsWith("/")) return undefined
  const word = input.slice(1)
  return /\s/.test(word) ? undefined : word
}

/** Commands whose name starts with the query, then those containing it. */
export function filter(commands: Command[], query: string): Command[] {
  const q = query.toLowerCase()
  const starts: Command[] = []
  const contains: Command[] = []
  for (const command of commands) {
    const name = command.name.toLowerCase()
    if (name.startsWith(q)) starts.push(command)
    else if (name.includes(q)) contains.push(command)
  }
  return [...starts, ...contains]
}

/** `/name args` split; `undefined` when the text is not a command. */
export function parseCommand(text: string): { name: string; args: string } | undefined {
  if (!text.startsWith("/")) return undefined
  const match = /^\/(\S+)(?:\s+([\s\S]*))?$/.exec(text)
  if (!match) return undefined
  return { name: match[1]!, args: (match[2] ?? "").trim() }
}
