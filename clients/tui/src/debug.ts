// `h7 debug`: a live, read-only view of what the home's H7 server does, over
// the server's `debug` service. It links as its own client (`<window>-debug`,
// paired with `gateway:attach,debug:tap` only), so the window keeps its link,
// and it never starts a server.

import { appendFileSync, existsSync, readFileSync, realpathSync, writeFileSync } from "node:fs"

import { h7Home } from "./connection/address"
import { clientName, DEBUG_TOOLS, debugName, type Identity, loadIdentity, nodeFile, pairLocal, prepareClient, refusedUnpaired } from "./connection/sdk/identity"
import { nothingListens, serverPath06 } from "./connection/start"

export const DEBUG_USAGE = `usage: h7 debug [filters] [--since DURATION] [--out FILE] [--json] [--redact] [--count N]
       h7 debug state [--json]
       h7 debug clients [--json]
       h7 debug view FILE [filters] [--json] [--redact] [--count N]
       h7 debug stats FILE [filters] [--json]
       h7 debug chrome FILE [filters but --grep] [--out TRACE.json]

Watches what this home's H7 server does, live: every envelope each client
sends and gets, clients linking and leaving, and server.log lines. A
state-tree batch reads by node: its address, type, and each property set
by name, or that it was removed; a plugin's UI tree as its components. A
gateway stream's item names its stream, even one opened before the tap,
and a log page each entry's cause. The server hides grant tokens, vault
arguments and secret fields, and cuts bodies to 32 KiB.
It never starts a server. view reads what --out wrote. state shows the
server and its links; clients only the links.

--since DURATION (30s, 5m, 1h) prints what the server's replay ring holds
from that long ago, then ends. The server keeps the records of the last
10 minutes in memory, at most 64 MiB, redacted as a tap is; plugin
records too, but no log line and no backend line. It says first how far
back the ring holds.

filters (each but --grep may repeat, or take a comma-separated list):
  --kind K         in, out, wire (both), life (link and unlink), log, lost;
                   backend (backend_in, backend_out, backend_err: each line
                   H7 writes to a backend CLI such as claude, and each it
                   prints; claude, claude_in, claude_out and claude_err
                   name the same) and plugin (each plugin entry, its time
                   and fault; each letter a plugin sends or gets, as
                   plugin_out and plugin_in, with its refusal) and hook
                   (each hook chain: its point, time and each plugin's
                   verdict): these three come only when named
  --type GLOB      what it was: call commands.*, *threads.*, reply;
                   a gateway stream's item by what it carries:
                   stream_chunk gateway.tree (a state-tree batch),
                   *gateway.summary, *gateway.log, *gateway.failure,
                   *gateway.intent
  --cause ID       one request: the records that name its id, from the
                   client's call to the log entries it led to
  --client NAME    a client's name (tui-1) or address
  --client-kind K  tui, desktop, cli, debug, ... (a client's name without
                   its number), node, agent, plugin
  --session T      one thread: its number (3) or address
  --conn N         one link (h7 debug clients lists them)
  --grep TEXT      records whose body contains TEXT (any case)
  --self           this command's own link too

  --out FILE       also write each record to FILE, one JSON line each
  --json           print records as JSON lines instead of one line each
  --redact         keep only the kind, ids, addresses and target of
                   envelopes, a tree batch's addresses and property names
                   but not their values, and no backend line
  --count N        stop after N records

Reading a recording (view, stats, chrome) keeps its plugin records unless
--kind names others; its backend lines still show only when named.

stats counts each kind of call and stream in a recording: how many, how
long each took to its first answer, which failed and how, and which were
never answered; state-tree batches, plugin entry times and backend line
counts too.

chrome writes a recording as a Chrome trace for ui.perfetto.dev or
chrome://tracing: each call or stream a span from send to its first answer,
the rest marks in time; names, ids and error codes only, no message or log
text. Without --out it prints the trace.`

const BACKEND_KINDS = ["backend_in", "backend_out", "backend_err"] as const
/** What `--kind plugin` asks for: the entries, and the letters plugins send and get. */
const PLUGIN_KINDS = ["plugin", "plugin_out", "plugin_in"] as const
const KINDS = ["in", "out", "link", "unlink", "log", "lost", "hook", ...BACKEND_KINDS, ...PLUGIN_KINDS] as const
const GROUPS: Record<string, readonly string[]> = {
  wire: ["in", "out"],
  life: ["link", "unlink"],
  backend: BACKEND_KINDS,
  plugin: PLUGIN_KINDS,
  // 0.5's names for the same lines: claude is one of the backends.
  claude: BACKEND_KINDS,
  claude_in: ["backend_in"],
  claude_out: ["backend_out"],
  claude_err: ["backend_err"],
}

/** A backend line: the chat itself, so it shows only when named, live or read back. */
export const isBackend = (kind: string) => (BACKEND_KINDS as readonly string[]).includes(kind)

/** A record whose body is a dumped envelope: a client's, or a plugin's through the router. */
export const isEnvelope = (kind: string) => kind === "in" || kind === "out" || kind === "plugin_in" || kind === "plugin_out"

/** One record as `--json` and `--out` write it. */
export interface DebugRecord {
  at: number
  kind: string
  client: string
  name: string
  /** An envelope's dump as JSON; the line or count of `log` and `lost`; a backend line; a plugin entry as JSON; null for `link` and `unlink`. */
  body: unknown
  /** The link it concerns (h7 debug clients numbers them). */
  link?: number
  /** The thread an envelope goes to or comes from. */
  thread?: string
}

export interface Filter {
  kinds: Set<string>
  types: RegExp[]
  clients: string[]
  clientKinds: string[]
  /** Thread numbers or addresses. */
  sessions: string[]
  links: number[]
  /** Request ids (`--cause`): a record that names one passes. */
  causes: string[]
  grep?: string
  /** This command's own link too (live only). */
  self: boolean
}

export interface Options {
  filter: Filter
  /** `--since`: read the replay ring from this many ms ago instead of tapping. */
  since?: number
  out?: string
  json: boolean
  redact: boolean
  count?: number
}

export type Action =
  | { kind: "help" }
  | { kind: "tap"; options: Options }
  | { kind: "clients"; json: boolean }
  | { kind: "state"; json: boolean }
  | { kind: "view"; file: string; options: Options }
  | { kind: "stats"; file: string; options: Options }
  | { kind: "chrome"; file: string; options: Options }

/** A glob (`*`, `?`), any case, matching the whole name. */
export function globRe(glob: string): RegExp {
  const body = glob.replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*").replace(/\?/g, ".")
  return new RegExp(`^${body}$`, "i")
}

const UNITS: Record<string, number> = { ms: 1, s: 1000, m: 60_000, h: 3_600_000 }

/** `30s`, `5m`, `1h` or `500ms` in ms. */
export function parseDuration(text: string): number {
  const m = /^(\d+)(ms|s|m|h)$/.exec(text.trim())
  const ms = m ? Number(m[1]) * UNITS[m[2]!]! : Number.NaN
  if (!Number.isSafeInteger(ms) || ms < 1) throw new Error(`--since ${text}: a duration such as 30s, 5m or 1h`)
  return ms
}

const list = (value: string) =>
  value
    .split(",")
    .map((s) => s.trim())
    .filter((s) => s.length > 0)

export function parseDebug(argv: string[]): Action {
  let rest = argv
  let sub: "tap" | "clients" | "state" | "view" | "stats" | "chrome" = "tap"
  let file: string | undefined
  if (rest[0] === "clients" || rest[0] === "state") {
    sub = rest[0]
    rest = rest.slice(1)
  } else if (rest[0] === "view" || rest[0] === "stats" || rest[0] === "chrome") {
    sub = rest[0]
    file = rest[1]
    if (file === undefined || file.startsWith("-")) throw new Error(`${sub} takes a FILE`)
    rest = rest.slice(2)
  }
  const filter: Filter = { kinds: new Set(), types: [], clients: [], clientKinds: [], sessions: [], links: [], causes: [], self: false }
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
      case "--client-kind":
        filter.clientKinds.push(...list(value()).map((k) => k.toLowerCase()))
        break
      case "--session":
        filter.sessions.push(...list(value()))
        break
      case "--conn":
        for (const n of list(value())) {
          const link = Number(n)
          if (!Number.isInteger(link) || link < 1) throw new Error(`--conn ${n}: a link number (h7 debug clients lists them)`)
          filter.links.push(link)
        }
        break
      case "--cause":
        for (const id of list(value())) {
          if (!/^[0-9a-f]{32}$/i.test(id)) throw new Error(`--cause ${id}: a request id, 32 hex digits (an envelope's id)`)
          filter.causes.push(id.toLowerCase())
        }
        break
      case "--self":
        filter.self = true
        break
      case "--grep":
        filter.grep = value().toLowerCase()
        break
      case "--out":
        options.out = value()
        break
      case "--since":
        options.since = parseDuration(value())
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
  if (sub === "clients" || sub === "state") {
    const extra = rest.filter((a) => a !== "--json")
    if (extra.length > 0) throw new Error(`${sub} takes only --json, not ${extra[0]}`)
    return { kind: sub, json: options.json }
  }
  if (sub === "view" || sub === "stats" || sub === "chrome") {
    if (filter.self) throw new Error("--self is for a live tap: a recording keeps what it kept")
    if (options.since !== undefined) throw new Error("--since reads the server's replay ring, not a recording")
    if (sub === "view" && options.out !== undefined) throw new Error("view does not write: drop --out")
    if (sub === "stats" && (filter.grep !== undefined || options.out !== undefined || options.redact || options.count !== undefined)) {
      throw new Error("stats takes filters and --json only")
    }
    if (sub === "chrome" && (filter.grep !== undefined || options.json || options.redact || options.count !== undefined)) {
      throw new Error("chrome takes filters but --grep, and --out")
    }
    return { kind: sub, file: file!, options }
  }
  return { kind: "tap", options }
}

/** `tui-1` for `h7://you/laptop/client/tui-1`. */
export function shortClient(address: string): string {
  const at = address.lastIndexOf("/")
  return at < 0 ? address : address.slice(at + 1)
}

/**
 * What kind of client an address is: `tui` for `.../client/tui-1`, `debug`
 * and `cli` for the `-debug` and `-cli` clients beside a window, `plugin`,
 * `agent` or `node` for those; empty for none.
 */
export function clientKind(address: string): string {
  const m = /\/(client|plugin|agent)\/([^/]+)/.exec(address)
  if (!m) return /^h7:\/\/[^/]+\/[^/]+$/.test(address) ? "node" : ""
  if (m[1] !== "client") return m[1]!
  const name = m[2]!
  const role = /-(debug|cli)$/.exec(name)
  if (role) return role[1]!
  return /^[A-Za-z]+/.exec(name)?.[0]?.toLowerCase() ?? name
}

/**
 * Whether a body names request `id`: an envelope's own id or its cause, a
 * log entry's cause, any string that is exactly the id.
 */
function names(body: unknown, id: string): boolean {
  if (body === null || body === undefined) return false
  const text = typeof body === "string" ? body : JSON.stringify(body)
  return text.toLowerCase().includes(`"${id}"`)
}

/** Whether `record` is about thread `want`: its number (`3`) or its address. */
function isThread(want: string, thread: string | undefined): boolean {
  if (!thread) return false
  return want === thread || thread.endsWith(`/thread/${want}`)
}

/**
 * Whether the filter keeps `r`. A `lost` record always passes: the reader
 * must know it missed some. Backend lines pass only a filter that names them.
 */
export function matches(f: Filter, r: DebugRecord): boolean {
  if (r.kind === "lost") return true
  if (f.kinds.size > 0 ? !f.kinds.has(r.kind) : isBackend(r.kind)) return false
  if (f.types.length > 0 && !f.types.some((re) => re.test(r.name))) return false
  if (f.clients.length > 0 && !f.clients.some((c) => c === r.client || c === shortClient(r.client))) return false
  if (f.clientKinds.length > 0 && !f.clientKinds.includes(clientKind(r.client))) return false
  if (f.sessions.length > 0 && !f.sessions.some((s) => isThread(s, r.thread))) return false
  if (f.links.length > 0 && !(r.link !== undefined && f.links.includes(r.link))) return false
  if (f.causes.length > 0 && !f.causes.some((id) => names(r.body, id))) return false
  if (f.grep !== undefined) {
    const body = typeof r.body === "string" ? r.body : JSON.stringify(r.body ?? "")
    if (!body.toLowerCase().includes(f.grep)) return false
  }
  return true
}

/** A record from the server: an envelope's body parsed back to JSON. */
export function fromWire(r: {
  at: bigint | number
  kind: string
  client: string
  name: string
  body: string
  link?: bigint | number
  thread?: string
}): DebugRecord {
  let body: unknown = r.body
  if (isEnvelope(r.kind) || r.kind === "plugin") {
    try {
      body = JSON.parse(r.body)
    } catch {
      // A body the server cut to its limit stays text.
    }
  } else if (r.kind === "link" || r.kind === "unlink") body = null
  const out: DebugRecord = { at: Number(r.at), kind: r.kind, client: r.client, name: r.name, body }
  if (r.link !== undefined) out.link = Number(r.link)
  if (r.thread) out.thread = r.thread
  return out
}

/** One change of a state-tree batch: a node's properties set (by name, `null` cleared) or the node removed. */
export interface TreeChange {
  node: string
  type: string
  /** Each property set and its value; only the names once redacted. */
  set?: Record<string, unknown> | string[]
  removed?: boolean
}

/** A state-tree batch as the server reads it out: `tree` in an envelope's body. */
export interface TreeView {
  full?: boolean
  live?: boolean
  reset_ephemeral?: boolean
  resets?: string[]
  changes?: TreeChange[]
  /** Each thread's log seq the client now has. */
  marks?: Record<string, number>
  /** Changes the server cut to fit the body. */
  more?: number
}

/** The state-tree batch a record holds, if it holds one. */
export function treeOf(r: DebugRecord): TreeView | undefined {
  if (!isEnvelope(r.kind)) return undefined
  const tree = r.body && typeof r.body === "object" ? (r.body as { tree?: unknown }).tree : undefined
  return tree && typeof tree === "object" ? (tree as TreeView) : undefined
}

/** The names of the properties a change set. */
export const propsOf = (c: TreeChange): string[] => (Array.isArray(c.set) ? c.set : Object.keys(c.set ?? {}))

/** A tree batch with its addresses, types and property names, and no value. */
function redactTree(t: TreeView): TreeView {
  const changes = (t.changes ?? []).map((c): TreeChange => (c.removed ? { node: c.node, type: c.type, removed: true } : { node: c.node, type: c.type, set: propsOf(c) }))
  const out: TreeView = { full: t.full ?? false, live: t.live ?? false, changes }
  if (t.more !== undefined) out.more = t.more
  return out
}

/** Only the envelope's kind, ids, addresses, stream and payload frame and target, a refusal's code, and a tree batch's addresses and property names: what a person typed or a model said is gone. */
export function redact(r: DebugRecord): DebugRecord {
  // A backend line is the chat itself: only that there was one.
  if (isBackend(r.kind)) return { ...r, body: { redacted: true } }
  if (!isEnvelope(r.kind) || typeof r.body !== "object" || r.body === null) {
    return isEnvelope(r.kind) ? { ...r, body: { redacted: true } } : r
  }
  const src = r.body as Record<string, unknown>
  const kept: Record<string, unknown> = {}
  for (const key of ["kind", "id", "cause", "from", "to", "stream"]) if (key in src) kept[key] = src[key]
  const refused = src.refused as { code?: unknown } | null | undefined
  if (refused && typeof refused === "object") kept.refused = { code: refused.code ?? null }
  const payload = src.payload as { frame?: unknown; target?: unknown } | null | undefined
  if (payload && typeof payload === "object") kept.payload = { frame: payload.frame ?? null, target: payload.target ?? null }
  const tree = treeOf(r)
  if (tree) kept.tree = redactTree(tree)
  kept.redacted = true
  return { ...r, body: kept }
}

/** `20:48:45.123`, UTC. */
export function clock(ms: number): string {
  return new Date(ms).toISOString().slice(11, 23)
}

const TEXT_BODY = 400

const cutText = (s: string) => (s.length > TEXT_BODY ? `${s.slice(0, TEXT_BODY)}...` : s)

/** A plugin entry: `0.42 ms`, `3.1 ms error: boom`. */
function entry(body: unknown): string {
  const b = (body && typeof body === "object" ? body : {}) as { us?: number; outcome?: string; fault?: string | null }
  const ms = typeof b.us === "number" ? `${Math.round(b.us / 10) / 100} ms` : ""
  const how = b.outcome && b.outcome !== "ok" ? `${b.outcome}${b.fault ? `: ${b.fault}` : ""}` : ""
  return [ms, how].filter((s) => s.length > 0).join(" ")
}

/** `thread/3` for `h7://you/laptop/thread/3`. */
const nodePath = (address: string) => address.replace(/^h7:\/\/[^/]+\/[^/]+\//, "")

/** A tree batch on one line: `thread/3 status="running" title="x"; -thread/4`. */
export function treeText(t: TreeView): string {
  const changes = (t.changes ?? []).map((c) => {
    if (c.removed) return `-${nodePath(c.node)}`
    const props = Array.isArray(c.set) ? c.set : Object.entries(c.set ?? {}).map(([k, v]) => `${k}=${JSON.stringify(v)}`)
    return [nodePath(c.node), ...props].join(" ")
  })
  if (t.more) changes.push(`+${t.more} more`)
  const head = t.full ? "full: " : ""
  return `${head}${changes.length > 0 ? changes.join("; ") : "no change"}`
}

/** One record as one line: time, kind, link, client, thread, what it was, and the body cut short. */
export function line(r: DebugRecord): string {
  const who = r.client ? shortClient(r.client) : ""
  const link = r.link !== undefined ? `#${r.link}` : ""
  const thread = r.thread ? `thread ${shortClient(r.thread)}` : ""
  let body = ""
  const tree = treeOf(r)
  if (tree) body = cutText(treeText(tree))
  else if (isEnvelope(r.kind)) {
    const b = r.body as { payload?: { body?: unknown }; refused?: { code?: string } } | string | null
    body = cutText(typeof b === "string" ? b : b && typeof b === "object" && b.payload?.body != null ? JSON.stringify(b.payload.body) : "")
    const code = b && typeof b === "object" ? b.refused?.code : undefined
    if (code) body = `refused ${code}${body ? `  ${body}` : ""}`
  } else if (r.kind === "log") body = String(r.body)
  else if (r.kind === "lost") body = `${String(r.body)} records lost: this reader fell behind`
  else if (r.kind === "plugin") body = entry(r.body)
  else if (isBackend(r.kind)) body = typeof r.body === "string" ? cutText(r.body) : JSON.stringify(r.body)
  return [clock(r.at), r.kind.padEnd(6), link, who, thread, r.name, body].filter((s) => s.length > 0).join("  ")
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

const NOT_RUNNING = "h7 debug: h7-server is not running (h7 debug never starts it)"

/** A client linked now, as `debug.clients` and `debug.state` list it. */
export interface LinkedClient {
  address: string
  kind: string
  version: number
  features: string[]
  link?: number
  /** Unix ms. */
  since?: number
  /** The version the client named when it attached. */
  clientVersion?: string
}

/** The server, as `debug.state` describes it. */
export interface ServerState {
  server: { version: string; pid: number; started: number; home: string; node: string; tappers: string[] }
  clients: LinkedClient[]
}

/** What a tap asks the server for. */
export interface TapAsk {
  logs: boolean
  includeSelf: boolean
  /** The kinds that come only when named: `backend`, `plugin`, `hook`. */
  kinds: string[]
}

/** What the server's replay ring holds now, as `debug.since` says first. */
export interface RingHeld {
  /** Its oldest record (unix ms); unset when it holds none. */
  from?: number
  records: number
  bytes: number
  keepMs: number
  maxBytes: number
  /** Records it dropped to stay under `maxBytes`. */
  lost: number
}

/** What `debug.since` asks for: how far back, and as a tap asks. */
export interface SinceAsk {
  ms: number
  includeSelf: boolean
  kinds: string[]
}

/** One reply of `debug.since`: what the ring holds, then each record. */
export type SinceItem = { ring: RingHeld } | { record: DebugRecord }

/** The link `h7 debug` needs: the debug service's calls and a way to close. */
export interface DebugLink {
  clients(): Promise<LinkedClient[]>
  state(): Promise<ServerState>
  tap(ask: TapAsk): AsyncIterable<DebugRecord>
  since(ask: SinceAsk): AsyncIterable<SinceItem>
  close(): Promise<void> | void
}

export interface DebugDeps {
  env?: NodeJS.ProcessEnv
  /** Pairs `h7 debug`'s client key (default: `h7-server pair ... --tools gateway:attach,debug:tap`). */
  pair?: (name: string, keyHex: string) => Promise<void>
  connect?: (id: Identity) => Promise<DebugLink>
  print?: (text: string) => void
  /** What is said beside the records (how far back the ring holds); default stderr. */
  note?: (text: string) => void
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
  const linked = (c: { address: string; kind: string; version: number; features: string[]; link?: bigint; since?: bigint; clientVersion?: string }): LinkedClient => {
    const out: LinkedClient = { address: c.address, kind: c.kind, version: c.version, features: c.features }
    if (c.link !== undefined) out.link = Number(c.link)
    if (c.since !== undefined) out.since = Number(c.since)
    if (c.clientVersion) out.clientVersion = c.clientVersion
    return out
  }
  return {
    clients: async () => (await svc.clients({})).clients.map(linked),
    state: async () => {
      const s = await svc.state({})
      const server = s.server
      return {
        server: {
          version: server?.version ?? "",
          pid: server?.pid ?? 0,
          started: Number(server?.started ?? 0),
          home: server?.home ?? "",
          node: server?.node ?? "",
          tappers: server?.tappers ?? [],
        },
        clients: s.clients.map(linked),
      }
    },
    tap: async function* (ask: TapAsk) {
      for await (const reply of svc.tap({ logs: ask.logs, includeSelf: ask.includeSelf, kinds: ask.kinds })) if (reply.record) yield fromWire(reply.record)
    },
    since: async function* (ask: SinceAsk) {
      for await (const reply of svc.since({ ms: BigInt(ask.ms), includeSelf: ask.includeSelf, kinds: ask.kinds })) {
        const r = reply.ring
        if (r) {
          const ring: RingHeld = { records: Number(r.records), bytes: Number(r.bytes), keepMs: Number(r.keepMs), maxBytes: Number(r.maxBytes), lost: Number(r.lost) }
          if (r.from !== undefined) ring.from = Number(r.from)
          yield { ring }
        }
        if (reply.record) yield { record: fromWire(reply.record) }
      }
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
  try {
    await prepareClient(home, name, deps.pair ?? ((n, k) => pairLocal(home, n, k, server, env, { tools: DEBUG_TOOLS })), DEBUG_TOOLS)
  } catch (error) {
    return { code: 1, text: `h7 debug: cannot pair its client ${name}: ${(error as Error).message}` }
  }
  try {
    const id = await loadIdentity(home, { ...env, H7_CLIENT_NAME: name })
    return { link: await (deps.connect ?? connectDebug)(id) }
  } catch (error) {
    if (nothingListens(error)) return { code: 1, text: NOT_RUNNING }
    // The server reads clients.toml again at each link, so a refusal is not
    // a pairing it has yet to read: the row itself is not what it needs.
    if (refusedUnpaired(error)) {
      return {
        code: 1,
        text: `h7 debug: h7-server did not admit its client ${name}: clients.toml in ${home} must pair that name with this home's key for it and the tools ${DEBUG_TOOLS} (${(error as Error).message})`,
      }
    }
    return { code: 1, text: `h7 debug: cannot reach h7-server: ${(error as Error).message}` }
  }
}

/** The records `--out` wrote to `file`; a line that is not JSON is skipped, and said. Undefined when it cannot be read. */
export function readRecording(file: string): DebugRecord[] | undefined {
  let text: string
  try {
    text = readFileSync(file, "utf8")
  } catch (error) {
    process.stderr.write(`h7 debug: cannot read ${file}: ${(error as Error).message}\n`)
    return undefined
  }
  const records: DebugRecord[] = []
  for (const [n, raw] of text.split("\n").entries()) {
    if (raw.trim().length === 0) continue
    try {
      records.push(JSON.parse(raw) as DebugRecord)
    } catch {
      process.stderr.write(`h7 debug: ${file}:${n + 1} is not a JSON line; skipped\n`)
    }
  }
  return records
}

/** Reads what `--out` wrote, through the same filter and printing. */
export function view(file: string, options: Options, print: (text: string) => void): number {
  const records = readRecording(file)
  if (!records) return 1
  const sink = new Sink(options, print)
  for (const record of records) if (!sink.take(record)) break
  return 0
}

/** `h7 debug stats FILE` and `h7 debug chrome FILE`. */
async function report(action: { kind: "stats" | "chrome"; file: string; options: Options }, print: (text: string) => void): Promise<number> {
  const { file, options } = action
  if (action.kind === "chrome" && options.out !== undefined && existsSync(options.out) && realpathSync(options.out) === realpathSync(file)) {
    process.stderr.write(`h7 debug: --out would write over the recording it reads (${file})\n`)
    return 1
  }
  const records = readRecording(file)
  if (!records) return 1
  if (action.kind === "stats") {
    const { statsOf } = await import("./debug_stats")
    const stats = statsOf(records, options.filter)
    if (options.json) print(JSON.stringify(stats.toJSON()))
    else for (const row of stats.toText()) print(row)
    return 0
  }
  const { chromeOf } = await import("./debug_chrome")
  const trace = JSON.stringify(chromeOf(records, options.filter))
  if (options.out === undefined) print(trace)
  else {
    writeFileSync(options.out, trace)
    process.stderr.write(`wrote ${options.out} (open it in ui.perfetto.dev or chrome://tracing)\n`)
  }
  return 0
}

/** What a live tap asks for: the log only when it may show, the opt-in kinds only when named. */
export function tapAsk(f: Filter): TapAsk {
  const kinds: string[] = []
  if ([...f.kinds].some(isBackend)) kinds.push("backend")
  if (PLUGIN_KINDS.some((k) => f.kinds.has(k))) kinds.push("plugin")
  if (f.kinds.has("hook")) kinds.push("hook")
  return { logs: f.kinds.size === 0 || f.kinds.has("log"), includeSelf: f.self, kinds }
}

const MIB = 1024 * 1024

/** Minutes or seconds, as a person says them: `10 minutes`, `45 seconds`. */
function span(ms: number): string {
  if (ms >= 60_000) {
    const m = Math.round(ms / 60_000)
    return `${m} minute${m === 1 ? "" : "s"}`
  }
  const s = Math.max(1, Math.round(ms / 1000))
  return `${s} second${s === 1 ? "" : "s"}`
}

/** How far back the replay ring holds, against how far `--since` asked. */
export function ringText(ring: RingHeld, askedMs: number, now: number): string {
  const keeps = `it keeps the last ${span(ring.keepMs)}, at most ${Math.round(ring.maxBytes / MIB)} MiB`
  if (ring.from === undefined) return `the replay ring holds nothing yet (${keeps})`
  const back = now - ring.from
  const size = `${ring.records} records, ${(ring.bytes / MIB).toFixed(1)} MiB`
  const short = askedMs > back ? `; that is less than the ${span(askedMs)} asked` : ""
  const lost = ring.lost > 0 ? `; ${ring.lost} older records were dropped to stay under its cap` : ""
  return `the replay ring holds ${span(back)} back, from ${clock(ring.from)} (${size}; ${keeps})${short}${lost}`
}

/** `h7 debug clients`: one row a link. */
export function clientsTable(clients: LinkedClient[]): string[] {
  if (clients.length === 0) return ["no client is linked"]
  const rows = clients.map((c) => [c.link !== undefined ? String(c.link) : "-", shortClient(c.address), clientKind(c.address) || c.kind, `v${c.version}`, c.clientVersion ?? "-", c.since !== undefined ? clock(c.since) : "-", c.address])
  return table(["LINK", "NAME", "KIND", "WIRE", "VERSION", "SINCE", "ADDRESS"], rows)
}

/** `h7 debug state`: the server, then its links. */
export function stateText(s: ServerState): string[] {
  const v = s.server
  const taps = v.tappers.length > 0 ? v.tappers.map(shortClient).join(", ") : "none"
  return [
    `h7-server ${v.version}  pid ${v.pid}  up since ${new Date(v.started).toISOString()}`,
    `node ${v.node}`,
    `home ${v.home}`,
    `tapping now: ${taps}`,
    "",
    ...clientsTable(s.clients),
  ]
}

/** Columns padded to their widest cell; the last one is not padded. */
function table(head: string[], rows: string[][]): string[] {
  const all = [head, ...rows]
  const widths = head.map((_, i) => Math.max(...all.map((r) => (r[i] ?? "").length)))
  return all.map((r) => r.map((cell, i) => (i === r.length - 1 ? cell : cell.padEnd(widths[i]!))).join("  "))
}

/** `h7 debug --since`: what the ring holds through the sink, after how far back it holds. */
async function replay(link: DebugLink, options: Options, ms: number, sink: Sink, note: (text: string) => void): Promise<number> {
  const { includeSelf, kinds } = tapAsk(options.filter)
  try {
    for await (const item of link.since({ ms, includeSelf, kinds })) {
      if ("ring" in item) note(ringText(item.ring, ms, Date.now()))
      else if (!sink.take(item.record)) break
    }
  } catch (error) {
    process.stderr.write(`h7 debug: cannot read the replay ring: ${(error as Error).message}\n`)
    return 1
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
  if (action.kind === "stats" || action.kind === "chrome") return report(action, print)
  const linked = await linkDebug(h7Home(deps.env ?? process.env), deps)
  if (!linked.link) {
    process.stderr.write(`${linked.text}\n`)
    return linked.code
  }
  const link = linked.link
  try {
    if (action.kind === "clients") {
      const clients = await link.clients()
      if (action.json) for (const c of clients) print(JSON.stringify(c))
      else for (const row of clientsTable(clients)) print(row)
      return 0
    }
    if (action.kind === "state") {
      const state = await link.state()
      if (action.json) print(JSON.stringify(state))
      else for (const row of stateText(state)) print(row)
      return 0
    }
    const { options } = action
    if (options.out !== undefined) writeFileSync(options.out, "", { flag: "a" })
    const sink = new Sink(options, print)
    if (options.since !== undefined) return await replay(link, options, options.since, sink, deps.note ?? ((text) => void process.stderr.write(`${text}\n`)))
    const records = link.tap(tapAsk(options.filter))[Symbol.asyncIterator]()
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
