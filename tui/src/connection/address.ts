// Where the server listens: one per H7 home.

import { createHash } from "node:crypto"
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

/** `\\.\pipe\h7-<first 12 hex of the SHA-256 of the lowercased canonical home>`. */
export function pipeName(canonical: string): string {
  const hash = createHash("sha256").update(canonical.toLowerCase(), "utf8").digest("hex")
  return `\\\\.\\pipe\\h7-${hash.slice(0, 12)}`
}

/** Where the server for `home` listens: a named pipe on Windows, `<canonical home>/h7.sock` elsewhere. */
export function serverAddress(home: string, platform: NodeJS.Platform = process.platform): string {
  const canonical = canonicalHome(home)
  return platform === "win32" ? pipeName(canonical) : join(canonical, "h7.sock")
}
