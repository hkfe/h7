// Pairing a client with its node (contract spec 6.4), for every platform.
// The SDK owns the steps: load or make the client's key, read what the
// server has paired, pair again when that is stale. Each platform supplies
// storage: the TUI keeps its key under the home and reads clients.toml, a
// browser could keep it in IndexedDB. Nothing here touches a file.

import { NOT_PAIRED } from "../client/problems.js"
import { newSeed, type Signer, signerFromSeed, toHex } from "../wire/keys.js"

export type { Signer }

/**
 * Where a client keeps its key. A store never replaces a key it holds:
 * two windows starting at once must end up with the same key.
 */
export interface KeyStore {
  /** The signer of the key stored for `name`, or undefined when there is none. */
  load(name: string): Promise<Signer | undefined>
  /** Makes and stores a key for `name` unless one is there; `created` is false when one was. */
  create(name: string): Promise<{ signer: Signer; created: boolean }>
}

/** What the server holds for a client name and key. */
export interface Pairing {
  /** The tools granted; `*` is every tool but the named-only ones. */
  tools: readonly string[]
  /** The isolation level, such as I0 or I1. */
  isolation: string
}

/** Reads the server's pairing of `name` with `keyHex`, or undefined when it has none. */
export type PairingLookup = (name: string, keyHex: string) => Promise<Pairing | undefined>

/** Pairs `name` with `keyHex` on the server, with these tools and this isolation. */
export type PairFn = (name: string, keyHex: string, want: { tools: string; isolation?: string }) => Promise<void>

/**
 * The local owner's window gets every tool, `logs:read` (`/log`),
 * `server:stop` (`h7 stop`) and `thread:account` (moving a thread to
 * another account), which `*` alone leaves out: a device paired by hand
 * with the default `*` cannot read the whole server.log, stop the server or
 * change a thread's account. The first two names never change (spec 7.1):
 * older pairings and the desktop store them. A window paired before
 * `thread:account` existed lacks it, so it pairs again (`lacksNamed`).
 */
export const LOCAL_TOOLS = "*,logs:read,server:stop,thread:account"

/**
 * The command line of the owner's own computer (`h7 plugin dev`) gets the
 * window's tools and `plugins:dev`, which loads a plugin from any folder
 * for the life of the server (plugin API v3 16.1). No window, device or
 * plugin holds it.
 */
export const CLI_TOOLS = `${LOCAL_TOOLS},plugins:dev`

/**
 * The local owner's window pairs at I0, as 0.5 ran: its threads may work
 * in any folder it opens. A device paired by hand keeps the server's
 * default, I1.
 */
export const LOCAL_ISOLATION = "I0"

/**
 * `h7 debug` links as its own client beside the window, paired with only
 * these tools: it can attach and read the server's debug tap, which `*`
 * does not cover.
 */
export const DEBUG_TOOLS = "gateway:attach,debug:tap"

/**
 * The refusals a running server gives a key it has not read: the codes
 * whose link key is unpaired (error codes spec 6.5).
 */
export { NOT_PAIRED }

/** Whether `error` (or its cause) is a server's refusal of a key it has not paired. */
export function refusedUnpaired(error: unknown): boolean {
  let e = error
  // A few causes deep: a connect keeps the refusal as its error's cause.
  for (let depth = 0; e && depth < 4; depth++) {
    const code = (e as { code?: unknown }).code
    if (typeof code === "string" && NOT_PAIRED.has(code)) return true
    e = (e as { cause?: unknown }).cause
  }
  return false
}

/**
 * Whether a pairing with `has` lacks a tool of `wanted` (a comma list such
 * as LOCAL_TOOLS) that `*` does not cover. Only a pairing that has `*`
 * counts: one narrowed by hand is the owner's choice and stays.
 */
export function lacksNamed(has: readonly string[], wanted: string): boolean {
  if (!has.includes("*")) return false
  return wanted
    .split(",")
    .map((t) => t.trim())
    .some((t) => t !== "" && t !== "*" && !has.includes(t))
}

/** Why a client pairs (again): no pairing, a `*` pairing without a wanted named tool, or a `*` pairing at another isolation. */
export type PairReason = "unpaired" | "lacks_tools" | "isolation"

/**
 * Why the client must pair, or undefined when `has` already serves it. A
 * pairing narrowed by hand (no `*`) is the owner's choice and never paired
 * again.
 */
export function pairReason(has: Pairing | undefined, tools: string, isolation?: string): PairReason | undefined {
  if (has === undefined) return "unpaired"
  if (lacksNamed(has.tools, tools)) return "lacks_tools"
  if (has.tools.includes("*") && isolation !== undefined && has.isolation.toUpperCase() !== isolation.toUpperCase()) return "isolation"
  return undefined
}

/** The steps a pairing goes through, in order. */
export type PairingStep =
  | { step: "key"; created: boolean }
  | { step: "pairing"; reason: PairReason }
  | { step: "ready"; paired: boolean }
  | { step: "failed"; error: unknown }

export interface PairingOptions {
  store: KeyStore
  name: string
  lookup: PairingLookup
  pair: PairFn
  /** The tools wanted (default LOCAL_TOOLS, the local window's). */
  tools?: string
  /** The isolation wanted (default LOCAL_ISOLATION when `tools` is LOCAL_TOOLS, else whatever the server has). */
  isolation?: string
  /** Called at each step, for a client that shows progress. */
  onStep?: (step: PairingStep) => void
}

export interface PairingResult {
  signer: Signer
  /** Whether the key was made now. */
  created: boolean
  /** Whether the client was paired now. */
  paired: boolean
}

/**
 * Loads the client's key or makes one, then pairs it when the server has
 * no pairing for it or a stale one. A failure is reported as the `failed`
 * step and thrown.
 */
export async function preparePairing(opts: PairingOptions): Promise<PairingResult> {
  const tools = opts.tools ?? LOCAL_TOOLS
  const isolation = opts.isolation ?? (tools === LOCAL_TOOLS ? LOCAL_ISOLATION : undefined)
  const on = opts.onStep ?? (() => {})
  try {
    const { signer, created } = await ensureKey(opts.store, opts.name)
    on({ step: "key", created })
    const key = toHex(signer.publicKey)
    const reason = pairReason(await opts.lookup(opts.name, key), tools, isolation)
    if (reason === undefined) {
      on({ step: "ready", paired: false })
      return { signer, created, paired: false }
    }
    on({ step: "pairing", reason })
    await opts.pair(opts.name, key, { tools, ...(isolation === undefined ? {} : { isolation }) })
    on({ step: "ready", paired: true })
    return { signer, created, paired: true }
  } catch (error) {
    on({ step: "failed", error })
    throw error
  }
}

/** The stored key for `name`, made first when there is none. */
export async function ensureKey(store: KeyStore, name: string): Promise<{ signer: Signer; created: boolean }> {
  const signer = await store.load(name)
  if (signer !== undefined) return { signer, created: false }
  return store.create(name)
}

/** A key store in memory: for tests, and for a client that keeps no key between runs. */
export class MemoryKeyStore implements KeyStore {
  private readonly seeds = new Map<string, Uint8Array>()

  async load(name: string): Promise<Signer | undefined> {
    const seed = this.seeds.get(name)
    return seed === undefined ? undefined : signerFromSeed(seed)
  }

  async create(name: string): Promise<{ signer: Signer; created: boolean }> {
    const had = this.seeds.get(name)
    if (had !== undefined) return { signer: await signerFromSeed(had), created: false }
    const seed = newSeed()
    this.seeds.set(name, seed)
    return { signer: await signerFromSeed(seed), created: true }
  }

  /** The names that have a key. */
  names(): string[] {
    return [...this.seeds.keys()]
  }
}
