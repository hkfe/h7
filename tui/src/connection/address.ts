// Where the server listens: one per H7 home.

import { createHash, randomBytes } from "node:crypto"
import { existsSync, linkSync, mkdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs"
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

/** The file in the home that holds the server key, as h7-protocol names it. */
export const KEY_FILE = "server-key"

/**
 * The home's server key (64 hex characters), made the first time by
 * whichever of the server and a window comes first, as h7-protocol does.
 * The pipe's name can be guessed and taken by another user first: only a
 * server that knows this key is ours.
 */
export function serverKey(home: string): string {
  const canonical = canonicalHome(home)
  const path = join(canonical, KEY_FILE)
  if (!existsSync(path)) {
    const tmp = join(canonical, `${KEY_FILE}.${process.pid}.tmp`)
    writeFileSync(tmp, randomBytes(32).toString("hex"), { mode: 0o600 })
    // A link appears whole and fails if another made the key first.
    try {
      linkSync(tmp, path)
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error
    } finally {
      rmSync(tmp, { force: true })
    }
  }
  const key = readFileSync(path, "utf8").trim()
  if (!/^[0-9a-f]{64}$/i.test(key)) throw new Error(`${path} is not a server key; delete it`)
  return key
}

/** What our server answers to `nonce`, as h7-protocol's `transport::proof`. */
export function serverProof(key: string, nonce: string): string {
  return createHash("sha256").update(`h7-server-proof\n${key}\n${nonce}\n`, "utf8").digest("hex")
}
