// The client's key file (Plan 4 decision 10): <H7_HOME>/identity/client/<name>.key,
// 32 raw seed bytes. Node and Bun only.

import { link, mkdir, open, readFile, unlink } from "node:fs/promises"
import { dirname, join } from "node:path"

import { H7Error, sdkMessage } from "../errors.js"
import { randomBytes } from "../msgid.js"
import { newSeed, type Signer, signerFromSeed, toHex } from "../wire/keys.js"
import { Codes } from "../gen/errors.js"

/** Plan 4's name rule: 1 to 64 of a-z, 0-9, '-' and '_' (a path segment and an address id). */
const NAME = /^[a-z0-9_-]{1,64}$/

/**
 * Names Windows maps to devices whatever the extension (`nul.key` is the
 * null device). Refused everywhere, as in Plan 4's `check_name`.
 */
const WINDOWS_DEVICE_NAMES: ReadonlySet<string> = new Set([
  "con", "prn", "aux", "nul",
  ...Array.from({ length: 10 }, (_, i) => `com${i}`),
  ...Array.from({ length: 10 }, (_, i) => `lpt${i}`),
])

export function clientKeyPath(home: string, name: string): string {
  if (!NAME.test(name)) throw H7Error.sdk(Codes.SDK_KEY, `${JSON.stringify(name)} is not a client name (1 to 64 of a-z, 0-9, - and _)`)
  if (WINDOWS_DEVICE_NAMES.has(name)) throw H7Error.sdk(Codes.SDK_KEY, `${JSON.stringify(name)} is a Windows device name, not a client name`)
  return join(home, "identity", "client", `${name}.key`)
}

/** An sdk_key error's detail without the code's own message in front (signerFromSeed already adds it). */
function keyDetail(e: H7Error): string {
  const prefix = `${sdkMessage(Codes.SDK_KEY)}: `
  return e.code === Codes.SDK_KEY && e.message.startsWith(prefix) ? e.message.slice(prefix.length) : e.message
}

export async function loadClientSigner(home: string, name: string): Promise<Signer> {
  const path = clientKeyPath(home, name)
  let bytes: Uint8Array
  try {
    bytes = new Uint8Array(await readFile(path))
  } catch (e) {
    throw H7Error.sdk(Codes.SDK_KEY, `${path}: ${(e as Error).message}`)
  }
  try {
    return await signerFromSeed(bytes)
  } catch (e) {
    throw e instanceof H7Error ? H7Error.sdk(Codes.SDK_KEY, `${path}: ${keyDetail(e)}`) : e
  } finally {
    bytes.fill(0)
  }
}

function errCode(e: unknown): unknown {
  return (e as { code?: unknown } | null)?.code
}

/** Writes `bytes` to a new owner-only file and syncs it, so a power cut cannot leave it empty. */
async function writeSynced(path: string, bytes: Uint8Array): Promise<void> {
  const fh = await open(path, "wx", 0o600)
  try {
    await fh.writeFile(bytes)
    await fh.sync()
  } finally {
    await fh.close()
  }
}

/** Best effort: syncs a folder so a new link in it survives a power cut. Windows cannot open folders. */
async function syncDir(dir: string): Promise<void> {
  if (process.platform === "win32") return
  try {
    const fh = await open(dir, "r")
    try {
      await fh.sync()
    } finally {
      await fh.close()
    }
  } catch {
    // Some file systems refuse fsync on a folder; the key file itself is synced.
  }
}

/**
 * First run (Decision 11): loads the key, or writes a new random seed (mode
 * 0600) and loads that. Never replaces a key file. The seed goes to a
 * private temporary file, synced, then hard-linked into place, so a second
 * window starting at the same moment sees either no file or a whole one.
 */
export async function ensureClientKey(home: string, name: string): Promise<{ signer: Signer; created: boolean }> {
  const path = clientKeyPath(home, name)
  let created = false
  const tmp = `${path}.tmp-${process.pid}-${toHex(randomBytes(8))}`
  try {
    await mkdir(dirname(path), { recursive: true, mode: 0o700 })
    const seed = newSeed()
    try {
      await writeSynced(tmp, seed)
    } finally {
      seed.fill(0)
    }
    try {
      await link(tmp, path)
      created = true
    } catch (e) {
      if (errCode(e) !== "EEXIST") throw e
    }
  } catch (e) {
    throw H7Error.sdk(Codes.SDK_KEY, `${path}: ${(e as Error).message}`)
  } finally {
    await unlink(tmp).catch(() => {})
  }
  if (created) await syncDir(dirname(path))
  return { signer: await loadClientSigner(home, name), created }
}
