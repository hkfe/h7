// Who this window is on H7 0.6.0 (Decision 11), and the first-run flow
// that keeps 0.5's "open a window and it works": the endpoint from the home
// alone, the client key made when missing and paired on the local node, and
// node.toml read only once a server is up. Plan 11 owns pairing and the
// server's files; if it picks others, this is the one file to change.

import { type ChildProcess, spawn } from "node:child_process"
import { readFile } from "node:fs/promises"
import { join } from "node:path"

import { Address, DEFAULT_WIRE, type DialFn, type ExpectedServer, H7Client, H7Error, type Signer } from "@h7/client"
import { defaultEndpoint, dialEndpoint, ensureClientKey, expectedServer, knownKeysPath, loadClientSigner } from "@h7/client/node"

import { CLIENT_VERSION } from "../../version"
import { refusalText } from "../refused"
import { connectOrStart, nothingListens, serverPath06, type Started, startDetached } from "../start"
import { logDecoders } from "./decode"
import { servicePorts, tuiAddressOf } from "./ports"
import { SdkServer } from "./server"
import type { Decoders, Ports } from "./types"

export { UNBOUND } from "./ports"
/** About 10 minutes of redials at the 10 s backoff cap. */
export const REDIALS = 60

/**
 * The refusals a running server gives a key it has not read: the wire's
 * admission refusal (the handshake keeps h7/wire_* codes as they are), the
 * SDK's generic refusal, and the gateway's attach refusal.
 */
const NOT_PAIRED: ReadonlySet<string> = new Set(["h7/wire_not_admitted", "h7/sdk_refused", "h7/client_unpaired"])

/** Whether `error` (or its cause) is a server's refusal of a key it has not paired. */
export function refusedUnpaired(error: unknown): boolean {
  let e = error
  // A few causes deep: openSdk keeps the refusal as its error's cause.
  for (let depth = 0; e && depth < 4; depth++) {
    const code = (e as { code?: unknown }).code
    if (typeof code === "string" && NOT_PAIRED.has(code)) return true
    e = (e as { cause?: unknown }).cause
  }
  return false
}

export interface Identity {
  home: string
  node: Address
  client: Address
  name: string
  endpoint: string
  signer: Signer
  /** The home's node and its key from identity/known.toml: the only server this window signs for. */
  server: ExpectedServer
}

type Pair = (name: string, keyHex: string) => Promise<void>

const hex = (b: Uint8Array) => Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("")

export function nodeFile(home: string): string {
  return join(home, "node.toml")
}

export function clientsFile(home: string): string {
  return join(home, "clients.toml")
}

export function clientName(env: NodeJS.ProcessEnv = process.env): string {
  return env.H7_CLIENT_NAME || "tui-1"
}

/**
 * The client the command line (`h7 stop`, `h7 plugin`) links as:
 * `tui-1-cli` for the window `tui-1`. The wire keeps one link per client,
 * so a command that linked as the window would push the window's link off
 * (and the window's redial would push the command's off).
 */
export function cliName(window: string): string {
  return `${window}-cli`
}

/** `env` with the command line's client name in H7_CLIENT_NAME. */
export function cliEnv(env: NodeJS.ProcessEnv = process.env): NodeJS.ProcessEnv {
  return { ...env, H7_CLIENT_NAME: cliName(clientName(env)) }
}

export function endpointFor(home: string, env: NodeJS.ProcessEnv = process.env): string {
  return env.H7_ENDPOINT || defaultEndpoint(home)
}

/** A `key = "value"` line's value (the server writes node.toml and clients.toml so). */
const field = (text: string, key: string) => new RegExp(`^\\s*${key}\\s*=\\s*"([^"]*)"`, "m").exec(text)?.[1]

/**
 * The node's address from node.toml; an ENOENT error while no server has
 * written it. Any other read failure (EACCES, EISDIR) carries no code, so
 * it is not taken for "nothing listens" or for a pipe an administrator holds.
 */
export async function readNode(home: string): Promise<Address> {
  const path = nodeFile(home)
  let text: string
  try {
    text = await readFile(path, "utf8")
  } catch (e) {
    if ((e as NodeJS.ErrnoException).code === "ENOENT") {
      throw Object.assign(new Error(`${path} is not there yet: no H7 0.6 server has started on this home`), { code: "ENOENT" })
    }
    throw new Error(`cannot read ${path}: ${(e as Error).message}`, { cause: e })
  }
  const owner = field(text, "owner")
  const name = field(text, "node")
  const node = owner && name ? Address.tryParse(`h7://${owner}/${name}`) : undefined
  if (!node?.isNode()) throw new Error(`${path} does not name an owner and a node`)
  return node
}

/**
 * The node's key from identity/known.toml. The server writes it just after
 * node.toml, so a missing file is ENOENT ("nothing listens" yet) and the
 * start waits for it; anything else (no entry, a bad key) is the SDK's
 * h7/sdk_node_key error.
 */
export async function readServer(home: string, node: Address): Promise<ExpectedServer> {
  try {
    return await expectedServer(home, node)
  } catch (e) {
    if (e instanceof H7Error && e.causeText === "ENOENT") {
      throw Object.assign(new Error(`${knownKeysPath(home)} is not there yet: no H7 0.6 server has started on this home`), { code: "ENOENT" })
    }
    throw e
  }
}

/** node.toml first, so a home no server has used fails as "nothing listens" before the key is read. */
export async function loadIdentity(home: string, env: NodeJS.ProcessEnv = process.env): Promise<Identity> {
  const node = await readNode(home)
  const server = await readServer(home, node)
  const name = clientName(env)
  const signer = await loadClientSigner(home, name)
  return { home, node, client: node.child("client", name), name, endpoint: endpointFor(home, env), signer, server }
}

/** A `tools = [...]` line's names (`tools = "*"` is the one name `*`); none when there is no such line. */
function toolsOf(block: string): string[] {
  const one = field(block, "tools")
  if (one !== undefined) return [one]
  const list = /^\s*tools\s*=\s*\[([^\]]*)\]/m.exec(block)?.[1] ?? ""
  return Array.from(list.matchAll(/"([^"]*)"/g), (m) => m[1] as string)
}

/**
 * The tools of the `[[client]]` with this name and this key, or undefined
 * when there is none: the server admits a key at its name's address only,
 * so the key alone (or in a comment) is not enough. A missing file pairs
 * nothing.
 */
export async function pairedTools(home: string, name: string, keyHex: string): Promise<string[] | undefined> {
  const block = await pairedBlock(home, name, keyHex)
  return block === undefined ? undefined : toolsOf(block)
}

/** The isolation level of that `[[client]]` (the server's default, I1, when it names none), or undefined when there is none. */
export async function pairedIsolation(home: string, name: string, keyHex: string): Promise<string | undefined> {
  const block = await pairedBlock(home, name, keyHex)
  return block === undefined ? undefined : (field(block, "isolation") ?? "I1").toUpperCase()
}

async function pairedBlock(home: string, name: string, keyHex: string): Promise<string | undefined> {
  const text = await readFile(clientsFile(home), "utf8").catch(() => "")
  const key = keyHex.toLowerCase()
  return text
    .split(/^\s*\[\[client\]\]\s*$/m)
    .slice(1)
    .find((b) => field(b, "name") === name && field(b, "key")?.toLowerCase() === key)
}

/** Whether clients.toml has a `[[client]]` with this name and this key. */
export async function isPaired(home: string, name: string, keyHex: string): Promise<boolean> {
  return (await pairedTools(home, name, keyHex)) !== undefined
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

/**
 * Makes the client's key when missing, and pairs it when clients.toml does
 * not list it. A pairing with `*` that lacks one of `tools`' named-only
 * tools (a window paired before `accounts:use` existed), or that is not at
 * `isolation` (a window paired before it ran at LOCAL_ISOLATION), is
 * paired again: the server reads clients.toml again at the next link.
 */
export async function prepareClient(
  home: string,
  name: string,
  pair: Pair,
  tools: string = LOCAL_TOOLS,
  isolation: string | undefined = tools === LOCAL_TOOLS ? LOCAL_ISOLATION : undefined,
): Promise<{ signer: Signer; created: boolean; paired: boolean }> {
  const { signer, created } = await ensureClientKey(home, name)
  const key = hex(signer.publicKey)
  const has = await pairedTools(home, name, key)
  const stale = has !== undefined && has.includes("*") && isolation !== undefined && (await pairedIsolation(home, name, key)) !== isolation
  if (has !== undefined && !lacksNamed(has, tools) && !stale) return { signer, created, paired: false }
  await pair(name, key)
  return { signer, created, paired: true }
}

/** How long `pair` may take before the window gives up on it. */
export const PAIR_TIMEOUT_MS = 30_000
/** The most of `pair`'s stderr kept for the error (its tail). */
export const PAIR_STDERR_MAX = 4096

export interface PairOptions {
  timeoutMs?: number
  /** `--tools` (default LOCAL_TOOLS, the window's). */
  tools?: string
  /** `--isolation` (default LOCAL_ISOLATION when `tools` is the window's default, else the server's). */
  isolation?: string
  /** node:child_process spawn; tests inject a fake child. */
  spawn?: (cmd: string, args: string[], opts: { env: NodeJS.ProcessEnv; stdio: ["ignore", "ignore", "pipe"]; windowsHide: boolean }) => ChildProcess
}

/**
 * The local owner's window gets every tool, `logs:read` (`/log`),
 * `server:stop` (`h7 stop`) and `accounts:use` (`/account`), which `*` alone
 * leaves out: a device paired by hand with the default `*` cannot read the
 * whole server.log, stop the server or move threads to another account.
 */
export const LOCAL_TOOLS = "*,logs:read,server:stop,accounts:use"

/**
 * The local owner's window pairs at I0, as 0.5 ran: its threads may work
 * in any folder it opens (threads.create in a folder no workspace holds).
 * A device paired by hand keeps the server's default, I1.
 */
export const LOCAL_ISOLATION = "I0"

/**
 * `h7 debug` links as its own client beside the window (two links as one
 * client would push each other off), paired with only these tools: it can
 * attach and read the server's debug tap, which `*` does not cover.
 */
export const DEBUG_TOOLS = "gateway:attach,debug:tap"

/** The client `h7 debug` links as: `tui-1-debug` for the window `tui-1`. */
export function debugName(window: string): string {
  return `${window}-debug`
}

/**
 * `h7-server pair <name> <key hex> --tools *,logs:read,server:stop,accounts:use --isolation I0` on this home,
 * hidden, waited for at most `timeoutMs` (a pair stuck on the home's lock
 * is killed and named).
 */
export function pairLocal(
  home: string,
  name: string,
  keyHex: string,
  server: string = serverPath06(),
  env: NodeJS.ProcessEnv = process.env,
  opts: PairOptions = {},
): Promise<void> {
  return new Promise((resolve, reject) => {
    const isolation = opts.isolation ?? (opts.tools === undefined ? LOCAL_ISOLATION : undefined)
    const args = ["pair", name, keyHex, "--tools", opts.tools ?? LOCAL_TOOLS, ...(isolation ? ["--isolation", isolation] : [])]
    const child = (opts.spawn ?? spawn)(server, args, {
      env: { ...env, H7_HOME: home },
      stdio: ["ignore", "ignore", "pipe"],
      windowsHide: true,
    })
    const timeoutMs = opts.timeoutMs ?? PAIR_TIMEOUT_MS
    let said = ""
    let done = false
    const finish = (error?: Error) => {
      if (done) return
      done = true
      clearTimeout(timer)
      if (error) reject(error)
      else resolve()
    }
    const timer = setTimeout(() => {
      child.kill()
      finish(new Error(`${server} pair ${name} did not finish in ${Math.round(timeoutMs / 1000)} s (is another h7-server holding ${home}?)`))
    }, timeoutMs)
    child.stderr?.on("data", (b: Buffer) => {
      said += b.toString()
      if (said.length > PAIR_STDERR_MAX) said = said.slice(-PAIR_STDERR_MAX)
    })
    child.on("error", (e) => finish(new Error(`cannot run ${server} pair: ${e.message}`)))
    child.on("exit", (code) => finish(code === 0 ? undefined : new Error(`${server} pair ${name} failed (${code}): ${said.trim()}`)))
  })
}

/** Whether anything listens at a 0.6 endpoint (a dial, closed at once; no handshake). */
export async function endpointListens(endpoint: string): Promise<boolean> {
  try {
    const conn = await dialEndpoint(endpoint, DEFAULT_WIRE)
    await conn.close().catch(() => {})
    return true
  } catch (e) {
    return !nothingListens(e)
  }
}

export async function connectSdk(
  id: Identity,
  opts: { dial?: DialFn; maxRedials?: number; ports?: (c: H7Client) => Ports; decoders?: Decoders } = {},
): Promise<SdkServer> {
  const client = await H7Client.connect({
    endpoint: id.endpoint,
    client: id.client,
    signer: id.signer,
    // The window signs for this home's node only: another program on the endpoint fails h7/sdk_wrong_server.
    server: id.server,
    name: id.name,
    clientVersion: CLIENT_VERSION,
    // The SDK dials ws: by default; the local server listens on a pipe.
    dial: opts.dial ?? dialEndpoint,
    maxRedials: opts.maxRedials ?? REDIALS,
    // Thread calls go to the thread's own address, not svc/thread.
    addressOf: tuiAddressOf(id.node),
  })
  let ports: Ports
  try {
    ports = (opts.ports ?? servicePorts)(client)
  } catch (e) {
    // The link and its redials must not outlive a failed connect.
    void client.close()
    throw e
  }
  return new SdkServer(client, ports, opts.decoders ?? logDecoders())
}

/** The window's whole first-run-safe connect: key, pairing, start, identity. */
export async function openSdk(
  home: string,
  opts: { env?: NodeJS.ProcessEnv; log?: string; start?: (path: string) => Started | void; pair?: Pair; pairDebug?: Pair; dial?: DialFn; maxRedials?: number } = {},
): Promise<SdkServer> {
  const env = opts.env ?? process.env
  const name = clientName(env)
  const server = serverPath06(env)
  const fresh = await prepareClient(home, name, opts.pair ?? ((n, k) => pairLocal(home, n, k, server, env)))
  // `h7 debug` links as its own read-only client: paired now, before a
  // server starts, so the server reads it. Best effort: the window does
  // not need it. Tests that pass their own `pair` pair only the window.
  const pairDebug = opts.pairDebug ?? (opts.pair ? undefined : (n: string, k: string) => pairLocal(home, n, k, server, env, { tools: DEBUG_TOOLS }))
  if (pairDebug) await prepareClient(home, debugName(name), pairDebug).catch(() => {})
  const dial = opts.dial
  try {
    return await connectOrStart<SdkServer>({
      address: endpointFor(home, env),
      server,
      start: opts.start ?? ((path) => startDetached(path, ["serve"])),
      ...(opts.log ? { log: opts.log } : {}),
      connect: async () =>
        connectSdk(await loadIdentity(home, env), { ...(dial ? { dial } : {}), ...(opts.maxRedials === undefined ? {} : { maxRedials: opts.maxRedials }) }),
    })
  } catch (e) {
    // A refusal on a retry after the start comes as the cause of "could not reach".
    const root = (e as Error).cause ?? e
    const code = (root as { code?: unknown }).code
    if (fresh.paired && typeof code === "string" && NOT_PAIRED.has(code)) {
      throw new Error(
        "this window's key was just paired, but the running h7-server reads its clients.toml only at start (a server from before 0.6.0): run h7 stop, then open the window again",
        { cause: root },
      )
    }
    // A refusal is shown as the SDK words it (client parity): no 0.5 advice, no fallback.
    const text = root instanceof H7Error ? refusalText(root) : undefined
    if (text !== undefined) throw new Error(text, { cause: root })
    throw e
  }
}
