// The `/` menu: the commands the server lists, in the order a name is
// resolved in. Every entry says where it comes from; when two share a
// name, both are listed and the one that runs is marked. A Claude command
// whose name a plugin's command takes is still reached by picking it in
// the menu: it goes to Claude as typed.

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
 * True for a Claude command whose name a plugin's command takes: typed,
 * the name runs the plugin's; picked in the menu, it is sent to Claude as
 * typed, where it runs. H7's own commands are not counted: they stand in
 * for Claude's on purpose, whose own do not work in a chat H7 drives.
 */
export function toClaude(command: Command, all: Command[]): boolean {
  if (command.runs || H7_SIDE.includes(command.source)) return false
  return all.some((c) => c.runs && c.name === command.name && c.source === "script")
}

/** The tag at the right of a menu row: the origin, and for a shared name whether this one runs. */
export function tag(command: Command, all: Command[]): string {
  if (toClaude(command, all)) return `${origin(command)} · pick to run`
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
