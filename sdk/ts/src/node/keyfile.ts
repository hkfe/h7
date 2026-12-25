// The client's key file (Plan 4 decision 10): <H7_HOME>/identity/client/<name>.key,
// 32 raw seed bytes. Node and Bun only.

import { link, mkdir, readFile, unlink, writeFile } from "node:fs/promises"
import { dirname, join } from "node:path"

import { H7Error } from "../errors.js"
import { randomBytes } from "../msgid.js"
import { newSeed, type Signer, signerFromSeed, toHex } from "../wire/keys.js"

/** Plan 4's name rule: 1 to 64 of a-z, 0-9, '-' and '_' (a path segment and an address id). */
const NAME = /^[a-z0-9_-]{1,64}$/

export function clientKeyPath(home: string, name: string): string {
  if (!NAME.test(name)) throw H7Error.sdk("h7/sdk_key", `${JSON.stringify(name)} is not a client name (1 to 64 of a-z, 0-9, - and _)`)
  return join(home, "identity", "client", `${name}.key`)
}

export async function loadClientSigner(home: string, name: string): Promise<Signer> {
  const path = clientKeyPath(home, name)
  let bytes: Uint8Array
  try {
    bytes = new Uint8Array(await readFile(path))
  } catch (e) {
    throw H7Error.sdk("h7/sdk_key", `${path}: ${(e as Error).message}`)
  }
  try {
    return await signerFromSeed(bytes)
  } catch (e) {
    throw e instanceof H7Error ? H7Error.sdk("h7/sdk_key", `${path}: ${e.message}`) : e
  } finally {
    bytes.fill(0)
  }
}

function errCode(e: unknown): unknown {
  return (e as { code?: unknown } | null)?.code
}

/**
 * First run (Decision 11): loads the key, or writes a new random seed (mode
 * 0600) and loads that. Never replaces a key file. The seed goes to a
 * private temporary file that is then hard-linked into place, so a second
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
      await writeFile(tmp, seed, { mode: 0o600, flag: "wx" })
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
    throw H7Error.sdk("h7/sdk_key", `${path}: ${(e as Error).message}`)
  } finally {
    await unlink(tmp).catch(() => {})
  }
  return { signer: await loadClientSigner(home, name), created }
}
