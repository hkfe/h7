// The `/` menu: the commands the server lists, in the order a name is
// resolved in. Every entry says where it comes from; when two share a
// name, both are listed and the one that runs is marked. A Claude command
// whose name one of H7's takes is listed as `/claude:name`: picked or
// typed, `/name` goes to Claude, so the row picked is the one that runs.

import type { Command } from "../protocol"

/** The groups `/help` lists, in order. */
export const GROUPS: Command["source"][] = ["h7", "script", "skill", "user", "project", "plugin", "claude"]

/** Where it comes from, `source · detail`. */
export function origin(command: Command): string {
  return command.detail ? `${command.source} · ${command.detail}` : command.source
}

/** The prefix the server gives a Claude command that one of H7's shadows. */
const CLAUDE_PREFIX = "claude:"

/**
 * The Claude command `name` reaches when it is a `claude:` name the server
 * gave one H7's side shadows, else `undefined`. A Claude plugin's own
 * `claude:` command is not one: it is sent as typed.
 */
export function claudeName(name: string, all: Command[]): string | undefined {
  if (!name.startsWith(CLAUDE_PREFIX)) return undefined
  const listed = all.some((c) => c.name === name && c.source !== "plugin" && c.source !== "h7" && c.source !== "script")
  return listed ? name.slice(CLAUDE_PREFIX.length) : undefined
}

/** The tag at the right of a menu row: the origin, and for a shared name whether this one runs. */
export function tag(command: Command, all: Command[]): string {
  const claude = claudeName(command.name, all)
  if (claude !== undefined) return `${origin(command)} · sends /${claude}`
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
