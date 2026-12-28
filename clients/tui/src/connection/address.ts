// The H7 home: one server per home.

import { mkdirSync, realpathSync } from "node:fs"
import { homedir } from "node:os"
import { join } from "node:path"

/** `H7_HOME` if set, otherwise `~/.h7`. */
export function h7Home(env: NodeJS.ProcessEnv = process.env): string {
  const set = env.H7_HOME
  return set && set.length > 0 ? set : join(homedir(), ".h7")
}

/** The home's canonical path (created if missing), without a `\\?\` prefix, as h7-protocol has it. */
export function canonicalHome(home: string): string {
  mkdirSync(home, { recursive: true })
  const path = realpathSync.native(home)
  if (path.startsWith("\\\\?\\UNC\\")) return `\\\\${path.slice(8)}`
  if (path.startsWith("\\\\?\\")) return path.slice(4)
  return path
}
