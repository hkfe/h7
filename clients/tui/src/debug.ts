// `h7 debug`: a live, read-only view of what the home's H7 server does, over
// the server's `debug` service. It links as its own client (`<window>-debug`,
// paired with `gateway:attach,debug:tap` only), so the window keeps its link,
// and it never starts a server.

import { appendFileSync, existsSync, readFileSync, writeFileSync } from "node:fs"

import { h7Home } from "./connection/address"
import { clientName, DEBUG_TOOLS, debugName, type Identity, loadIdentity, nodeFile, pairLocal, prepareClient } from "./connection/sdk/identity"
import { nothingListens, serverPath06 } from "./connection/start"

export const DEBUG_USAGE = `usage: h7 debug [filters] [--out FILE] [--json] [--redact] [--count N]
       h7 debug clients [--json]
       h7 debug view FILE [filters] [--json] [--redact] [--count N]

Watches what this home's H7 server does, live: every envelope each client
sends and gets, clients linking and leaving, and server.log lines. The
server hides grant tokens and vault arguments and cuts bodies to 32 KiB.
It never starts a server. view reads what --out wrote.

filters (each but --grep may repeat, or take a comma-separated list):
  --kind K       in, out, wire (both), life (link and unlink), log, lost
  --type GLOB    what it was: call commands.*, *threads.*, reply
  --client NAME  a client's name (tui-1) or address
  --grep TEXT    records whose body contains TEXT (any case)

  --out FILE     also write each record to FILE, one JSON line each
  --json         print records as JSON lines instead of one line each
  --redact       keep only the kind, ids, addresses and target of envelopes
  --count N      stop after N records`

const KINDS = ["in", "out", "link", "unlink", "log", "lost"] as const
const GROUPS: Record<string, readonly string[]> = { wire: ["in", "out"], life: ["link", "unlink"] }

/** One record as `--json` and `--out` write it. */
export interface DebugRecord {
  at: number
  kind: string
  client: string
  name: string
  /** An envelope's dump as JSON; the line or count of `log` and `lost`; null for `link` and `unlink`. */
  body: unknown
}

export interface Filter {
  kinds: Set<string>
  types: RegExp[]
  clients: string[]
  grep?: string
}

export interface Options {
  filter: Filter
  out?: string
  json: boolean
  redact: boolean
  count?: number
}

export type Action =
  | { kind: "help" }
  | { kind: "tap"; options: Options }
  | { kind: "clients"; json: boolean }
  | { kind: "view"; file: string; options: Options }

/** A glob (`*`, `?`), any case, matching the whole name. */
export function globRe(glob: string): RegExp {
  const body = glob.replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*").replace(/\?/g, ".")
  return new RegExp(`^${body}$`, "i")
}

const list = (value: string) =>
  value
    .split(",")
    .map((s) => s.trim())
    .filter((s) => s.length > 0)

export function parseDebug(argv: string[]): Action {
  let rest = argv
  let sub: "tap" | "clients" | "view" = "tap"
  let file: string | undefined
  if (rest[0] === "clients") {
    sub = "clients"
    rest = rest.slice(1)
  } else if (rest[0] === "view") {
    sub = "view"
    file = rest[1]
    if (file === undefined || file.startsWith("-")) throw new Error("view takes a FILE")
    rest = rest.slice(2)
  }
  const filter: Filter = { kinds: new Set(), types: [], clients: [] }
  const options: Options = { filter, json: false, redact: false }
  for (let i = 0; i < rest.length; i++) {
    const arg = rest[i]!
    const value = () => {
      const v = rest[++i]
      if (v === undefined || v.startsWith("--")) throw new Error(`${arg} takes a value`)
      return v
    }
    switch (arg) {
      case "-h":
      case "--help":
        return { kind: "help" }
      case "--json":
        options.json = true
        break
      case "--redact":
        options.redact = true
        break
      case "--kind":
        for (const k of list(value())) {
          const kinds = GROUPS[k] ?? ((KINDS as readonly string[]).includes(k) ? [k] : undefined)
          if (!kinds) throw new Error(`--kind ${k}: use ${[...KINDS, ...Object.keys(GROUPS)].join(", ")}`)
          for (const x of kinds) filter.kinds.add(x)
        }
        break
      case "--type":
        for (const g of list(value())) filter.types.push(globRe(g))
        break
      case "--client":
        filter.clients.push(...list(value()))
        break
      case "--grep":
        filter.grep = value().toLowerCase()
        break
      case "--out":
        options.out = value()
        break
      case "--count": {
        const n = Number(value())
        if (!Number.isInteger(n) || n < 1) throw new Error("--count takes a whole number above 0")
        options.count = n
        break
      }
      default:
        throw new Error(`unknown argument: ${arg}`)
    }
  }
  if (sub === "clients") {
    const extra = rest.filter((a) => a !== "--json")
    if (extra.length > 0) throw new Error(`clients takes only --json, not ${extra[0]}`)
    return { kind: "clients", json: options.json }
  }
  if (sub === "view") {
    if (options.out !== undefined) throw new Error("view does not write: drop --out")
    return { kind: "view", file: file!, options }
  }
  return { kind: "tap", options }
}

/** `tui-1` for `h7://you/laptop/client/tui-1`. */
export function shortClient(address: string): string {
  const at = address.lastIndexOf("/")
  return at < 0 ? address : address.slice(at + 1)
}

export function matches(f: Filter, r: DebugRecord): boolean {
  if (f.kinds.size > 0 && !f.kinds.has(r.kind)) return false
  if (f.types.length > 0 && !f.types.some((re) => re.test(r.name))) return false
  if (f.clients.length > 0 && !f.clients.some((c) => c === r.client || c === shortClient(r.client))) return false
  if (f.grep !== undefined) {
    const body = typeof r.body === "string" ? r.body : JSON.stringify(r.body ?? "")
    if (!body.toLowerCase().includes(f.grep)) return false
  }
  return true
}

/** A record from the server: an envelope's body parsed back to JSON. */
export function fromWire(r: { at: bigint | number; kind: string; client: string; name: string; body: string }): DebugRecord {
  let body: unknown = r.body
  if (r.kind === "in" || r.kind === "out") {
    try {
      body = JSON.parse(r.body)
    } catch {
      // A body the server cut to its limit stays text.
    }
  } else if (r.kind === "link" || r.kind === "unlink") body = null
  return { at: Number(r.at), kind: r.kind, client: r.client, name: r.name, body }
}

/** Only the envelope's kind, ids, addresses and payload frame and target: what a person typed or a model said is gone. */
export function redact(r: DebugRecord): DebugRecord {
  if ((r.kind !== "in" && r.kind !== "out") || typeof r.body !== "object" || r.body === null) {
    return r.kind === "in" || r.kind === "out" ? { ...r, body: { redacted: true } } : r
  }
  const src = r.body as Record<string, unknown>
  const kept: Record<string, unknown> = {}
  for (const key of ["kind", "id", "cause", "from", "to"]) if (key in src) kept[key] = src[key]
  const payload = src.payload as { frame?: unknown; target?: unknown } | null | undefined
  if (payload && typeof payload === "object") kept.payload = { frame: payload.frame ?? null, target: payload.target ?? null }
  kept.redacted = true
  return { ...r, body: kept }
}

/** `20:48:45.123`, UTC. */
export function clock(ms: number): string {
  return new Date(ms).toISOString().slice(11, 23)
}

const TEXT_BODY = 400

/** One record as one line: time, kind, client, what it was, and the body cut short. */
export function line(r: DebugRecord): string {
  const who = r.client ? shortClient(r.client) : ""
  let body = ""
  if (r.kind === "in" || r.kind === "out") {
    const b = r.body as { payload?: { body?: unknown } } | string | null
    const shown = typeof b === "string" ? b : b && typeof b === "object" && b.payload?.body != null ? JSON.stringify(b.payload.body) : ""
    body = shown.length > TEXT_BODY ? `${shown.slice(0, TEXT_BODY)}...` : shown
  } else if (r.kind === "log") body = String(r.body)
  else if (r.kind === "lost") body = `${String(r.body)} records lost: this reader fell behind`
  return [clock(r.at), r.kind.padEnd(6), who, r.name, body].filter((s) => s.length > 0).join("  ")
}

/** Prints and saves the records that pass the filter; false once `count` is reached. */
export class Sink {
  private shown = 0

  constructor(
    private readonly opts: Options,
    private readonly print: (text: string) => void,
    private readonly save: (text: string) => void = (text) => appendFileSync(opts.out!, text),
  ) {}

  /** Takes one record; false when no more are wanted. */
  take(record: DebugRecord): boolean {
    if (!matches(this.opts.filter, record)) return true
    const r = this.opts.redact ? redact(record) : record
    const json = JSON.stringify(r)
    if (this.opts.out !== undefined) this.save(`${json}\n`)
    this.print(this.opts.json ? json : line(r))
    this.shown++
    return this.opts.count === undefined || this.shown < this.opts.count
  }
}

/** The refusals a running server gives a key it has not read (as the window's connect knows them). */
const NOT_PAIRED: ReadonlySet<string> = new Set(["h7/wire_not_admitted", "h7/sdk_refused", "h7/client_unpaired"])

const NOT_RUNNING = "h7 debug: h7-server is not running (h7 debug never starts it)"

/** The link `h7 debug` needs: the debug service's calls and a way to close. */
export interface DebugLink {
  clients(): Promise<{ address: string; kind: string; version: number; features: string[] }[]>
  tap(logs: boolean): AsyncIterable<DebugRecord>
  close(): Promise<void> | void
}

export interface DebugDeps {
  env?: NodeJS.ProcessEnv
  /** Pairs `h7 debug`'s client key (default: `h7-server pair ... --tools gateway:attach,debug:tap`). */
  pair?: (name: string, keyHex: string) => Promise<void>
  connect?: (id: Identity) => Promise<DebugLink>
  print?: (text: string) => void
  /** Ctrl-C: ends a live tap. */
  onInterrupt?: (stop: () => void) => void
}

/** Links over the SDK as `h7 debug`'s own client; no redials, so a stopped server ends the tap. */
async function connectDebug(id: Identity): Promise<DebugLink> {
  const [{ H7Client }, { dialEndpoint }, { debug }, { CLIENT_VERSION }] = await Promise.all([
    import("@h7/client"),
    import("@h7/client/node"),
    import("@h7/client/gen"),
    import("./version"),
  ])
  const client = await H7Client.connect({
    endpoint: id.endpoint,
    client: id.client,
    signer: id.signer,
    // Like the window, h7 debug signs for this home's node only.
    server: id.server,
    name: id.name,
    clientVersion: CLIENT_VERSION,
    dial: dialEndpoint,
    maxRedials: 0,
  })
  const svc = new debug.DebugClient(client.transport)
  return {
    clients: async () => (await svc.clients({})).clients.map((c) => ({ address: c.address, kind: c.kind, version: c.version, features: c.features })),
    tap: async function* (logs: boolean) {
      for await (const reply of svc.tap({ logs })) if (reply.record) yield fromWire(reply.record)
    },
    close: () => client.close(),
  }
}

/** Pairs `h7 debug`'s client if needed and links as it; or what to print and the exit code. */
export async function linkDebug(home: string, deps: DebugDeps = {}): Promise<{ link: DebugLink } | { link?: undefined; code: number; text: string }> {
  const env = deps.env ?? process.env
  // No node.toml: no 0.6 server ever ran on this home.
  if (!existsSync(nodeFile(home))) return { code: 1, text: NOT_RUNNING }
  const name = debugName(clientName(env))
  const server = serverPath06(env)
  let fresh: { paired: boolean }
  try {
    fresh = await prepareClient(home, name, deps.pair ?? ((n, k) => pairLocal(home, n, k, server, env, { tools: DEBUG_TOOLS })))
  } catch (error) {
    return { code: 1, text: `h7 debug: cannot pair its client ${name}: ${(error as Error).message}` }
  }
  try {
    const id = await loadIdentity(home, { ...env, H7_CLIENT_NAME: name })
    return { link: await (deps.connect ?? connectDebug)(id) }
  } catch (error) {
    if (nothingListens(error)) return { code: 1, text: NOT_RUNNING }
    const root = ((error as Error).cause ?? error) as { code?: unknown; message?: string }
    if (typeof root.code === "string" && NOT_PAIRED.has(root.code)) {
      const when = fresh.paired ? "was just paired" : "was paired after it started"
      return {
        code: 1,
        text: `h7 debug: its client ${name} ${when}, and h7-server reads clients.toml only when it starts: run h7 stop, open h7 again, then run h7 debug`,
      }
    }
    return { code: 1, text: `h7 debug: cannot reach h7-server: ${(error as Error).message}` }
  }
}

/** Reads what `--out` wrote, through the same filter and printing. */
export function view(file: string, options: Options, print: (text: string) => void): number {
  let text: string
  try {
    text = readFileSync(file, "utf8")
  } catch (error) {
    process.stderr.write(`h7 debug: cannot read ${file}: ${(error as Error).message}\n`)
    return 1
  }
  const sink = new Sink(options, print)
  for (const [n, raw] of text.split("\n").entries()) {
    if (raw.trim().length === 0) continue
    let record: DebugRecord
    try {
      record = JSON.parse(raw) as DebugRecord
    } catch {
      process.stderr.write(`h7 debug: ${file}:${n + 1} is not a JSON line; skipped\n`)
      continue
    }
    if (!sink.take(record)) break
  }
  return 0
}

/** `h7 debug ...`: its exit code. */
export async function runDebug(argv: string[], deps: DebugDeps = {}): Promise<number> {
  const print = deps.print ?? ((text: string) => void process.stdout.write(`${text}\n`))
  let action: Action
  try {
    action = parseDebug(argv)
  } catch (error) {
    process.stderr.write(`h7 debug: ${(error as Error).message}\n\n${DEBUG_USAGE}\n`)
    return 2
  }
  if (action.kind === "help") {
    print(DEBUG_USAGE)
    return 0
  }
  if (action.kind === "view") return view(action.file, action.options, print)
  const linked = await linkDebug(h7Home(deps.env ?? process.env), deps)
  if (!linked.link) {
    process.stderr.write(`${linked.text}\n`)
    return linked.code
  }
  const link = linked.link
  try {
    if (action.kind === "clients") {
      const clients = await link.clients()
      for (const c of clients) print(action.json ? JSON.stringify(c) : `${shortClient(c.address).padEnd(20)}  ${c.kind.padEnd(6)}  v${c.version}  ${c.address}`)
      if (!action.json && clients.length === 0) print("no client is linked")
      return 0
    }
    const { options } = action
    if (options.out !== undefined) writeFileSync(options.out, "", { flag: "a" })
    const sink = new Sink(options, print)
    const logs = options.filter.kinds.size === 0 || options.filter.kinds.has("log")
    const records = link.tap(logs)[Symbol.asyncIterator]()
    let interrupted = false
    deps.onInterrupt?.(() => {
      interrupted = true
      void link.close()
    })
    try {
      for (;;) {
        const next = await records.next()
        if (next.done || !sink.take(next.value)) break
      }
    } catch (error) {
      if (interrupted) return 0
      process.stderr.write(`h7 debug: the tap ended: ${(error as Error).message}\n`)
      return 1
    } finally {
      await records.return?.()
    }
    return 0
  } finally {
    await link.close()
  }
}
