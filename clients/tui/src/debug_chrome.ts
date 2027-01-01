// `h7 debug chrome FILE [--out TRACE.json]`: a recording as a Chrome trace
// (the Trace Event Format), to open in Perfetto (ui.perfetto.dev) or
// chrome://tracing. Each call or stream opened is a span from when it was
// sent to its first answer (an async span, so requests in flight together
// never nest wrongly); everything else is a mark in time on its track:
// what else went over a link, links coming and going, log lines, backend
// lines (a track per process) and plugin entries (a slice per entry, a
// track per plugin).
//
// Only names, ids and error codes go in, and only when they look like
// names (`call threads.send`, `h7/not_found`): no message text and no log
// text, so a trace of a private chat shows its shape, not its words.

import { type DebugRecord, type Filter, isBackend, matches, shortClient } from "./debug"
import { type Dumped, dumped, type Entry, errorCode, isAnswer, isRequest } from "./debug_stats"

/** The Perfetto "process" of each kind of track. */
const SERVER = 1
const BACKENDS = 2
const PLUGINS = 3
/** Perfetto takes track 0 for its process's own: the server's track is 1 and a link's its number past LINKS. */
const SERVER_TRACK = 1
const LINKS = 100
/** The longest name kept. */
const NAME = 64

type TraceEvent = Record<string, unknown>

/** `text` if it looks like a name or id, cut to NAME; else undefined. */
export function nameLike(text: unknown): string | undefined {
  if (typeof text !== "string" || text.length === 0 || text.length > NAME) return undefined
  return /^[A-Za-z0-9._\-/:* ]+$/.test(text) ? text : undefined
}

interface Open {
  name: string
  /** µs. */
  ts: number
  tid: number
  thread?: string
  kept: boolean
}

export class Chrome {
  private readonly events: TraceEvent[] = []
  /** Requests waiting for their first answer, by id. */
  private readonly open = new Map<string, Open>()
  /** "pid tid" to its name. */
  private readonly tracks = new Map<string, string>()
  private readonly plugins = new Map<string, number>()
  private spans = 0

  /** Adds `r`, which the filter kept or not: one left out still answers a request, and nothing else. */
  add(r: DebugRecord, kept: boolean): void {
    const d = dumped(r)
    if (!kept) {
      if (d && isAnswer(d)) this.answer(r, d)
      return
    }
    const ts = r.at * 1000
    const tid = r.link !== undefined ? LINKS + r.link : SERVER_TRACK
    if (r.link !== undefined) this.track(SERVER, tid, `link ${r.link} ${nameLike(shortClient(r.client)) ?? "?"}`)
    const name = nameLike(r.name) ?? r.kind
    if (d && isRequest(d) && d.id) {
      const open: Open = { name, ts, tid, kept: true }
      const thread = nameLike(r.thread ? shortClient(r.thread) : undefined)
      if (thread) open.thread = thread
      this.open.set(d.id, open)
    } else if (d && isAnswer(d) && d.cause && this.open.has(d.cause)) this.answer(r, d)
    else if (r.kind === "in") this.mark(SERVER, tid, ts, `-> ${name}`)
    else if (r.kind === "out") this.mark(SERVER, tid, ts, `<- ${name}`)
    else if (r.kind === "link" || r.kind === "unlink") this.mark(SERVER, tid, ts, r.kind)
    // A log line's text can hold anything: only its level.
    else if (r.kind === "log") this.serverMark(ts, `log ${nameLike(r.name) ?? ""}`.trim())
    else if (r.kind === "lost") this.serverMark(ts, `lost ${Number(r.body) || 0} records`)
    else if (isBackend(r.kind)) this.backend(r, ts)
    else if (r.kind === "plugin") this.plugin(r, ts)
    else this.serverMark(ts, `${r.kind} ${name}`)
  }

  private track(pid: number, tid: number, name: string): void {
    this.tracks.set(`${pid} ${tid}`, name)
  }

  private answer(r: DebugRecord, d: Dumped): void {
    const open = this.open.get(d.cause!)
    if (!open) return
    this.open.delete(d.cause!)
    if (!open.kept) return
    const args: Record<string, unknown> = { id: d.cause }
    if (open.thread) args.thread = open.thread
    const code = nameLike(errorCode(d))
    if (code) args.error = code
    const span = `${open.tid}-${++this.spans}`
    this.events.push({ name: open.name, cat: "request", ph: "b", id: span, ts: open.ts, pid: SERVER, tid: open.tid, args })
    this.events.push({ name: open.name, cat: "request", ph: "e", id: span, ts: Math.max(r.at * 1000, open.ts), pid: SERVER, tid: open.tid })
  }

  /** A backend line: its stream, and its JSON `type` when it has one; never its text. */
  private backend(r: DebugRecord, ts: number): void {
    const pid = Number(r.name.split(" ")[1]) || 1
    this.track(BACKENDS, pid, nameLike(r.name) ?? `backend ${pid}`)
    let type: string | undefined
    if (typeof r.body === "string") {
      try {
        type = nameLike((JSON.parse(r.body) as { type?: unknown }).type)
      } catch {
        // Not JSON: only that there was a line.
      }
    }
    const stream = r.kind.slice("backend_".length)
    this.mark(BACKENDS, pid, ts, type && stream !== "err" ? `${stream} ${type}` : stream)
  }

  private plugin(r: DebugRecord, ts: number): void {
    const e = (r.body && typeof r.body === "object" ? r.body : {}) as Entry & { plugin?: string; name?: string }
    const plugin = nameLike(e.plugin) ?? "?"
    let tid = this.plugins.get(plugin)
    if (tid === undefined) {
      tid = this.plugins.size + 1
      this.plugins.set(plugin, tid)
    }
    this.track(PLUGINS, tid, plugin)
    const what = nameLike(e.name) ?? "entry"
    const args = e.outcome && e.outcome !== "ok" ? { outcome: nameLike(e.outcome) } : undefined
    if (typeof e.us === "number" && Number.isFinite(e.us)) {
      // The record comes when the entry ended; at most a minute, so a bad value never starts before the recording.
      const dur = Math.min(Math.max(0, e.us), 60_000_000)
      const slice: TraceEvent = { name: what, cat: "plugin", ph: "X", ts: Math.max(0, ts - dur), dur, pid: PLUGINS, tid }
      if (args) slice.args = args
      this.events.push(slice)
    } else this.mark(PLUGINS, tid, ts, what, args)
  }

  private serverMark(ts: number, name: string): void {
    this.track(SERVER, SERVER_TRACK, "server")
    this.mark(SERVER, SERVER_TRACK, ts, name)
  }

  private mark(pid: number, tid: number, ts: number, name: string, args?: Record<string, unknown>): void {
    const event: TraceEvent = { name, ph: "i", s: "t", ts, pid, tid }
    if (args && Object.values(args).some((v) => v !== undefined && v !== null)) event.args = args
    this.events.push(event)
  }

  /** The trace: requests still open end as marks (`<name> (no answer)`), each process and track is named, and times start at 0. */
  finish(): { traceEvents: TraceEvent[]; displayTimeUnit: "ms" } {
    const open = [...this.open].filter(([, o]) => o.kept).sort(([, a], [, b]) => a.ts - b.ts)
    for (const [id, o] of open) this.mark(SERVER, o.tid, o.ts, `${o.name} (no answer)`, { id, thread: o.thread })
    this.open.clear()
    const times = this.events.map((e) => e.ts).filter((t): t is number => typeof t === "number")
    const start = times.length > 0 ? Math.min(...times) : 0
    for (const e of this.events) if (typeof e.ts === "number") e.ts -= start
    const meta: TraceEvent[] = []
    const used = new Set([...this.tracks.keys()].map((k) => Number(k.split(" ")[0])))
    for (const [pid, name] of [
      [SERVER, "h7-server"],
      [BACKENDS, "backends"],
      [PLUGINS, "plugins"],
    ] as const) {
      if (used.has(pid)) meta.push({ name: "process_name", ph: "M", pid, args: { name } })
    }
    for (const [key, name] of [...this.tracks].sort(([a], [b]) => a.localeCompare(b, undefined, { numeric: true }))) {
      const [pid, tid] = key.split(" ").map(Number)
      meta.push({ name: "thread_name", ph: "M", pid, tid, args: { name } })
    }
    return { traceEvents: [...meta, ...this.events], displayTimeUnit: "ms" }
  }
}

/** The trace of `records`, each read through `filter`. */
export function chromeOf(records: Iterable<DebugRecord>, filter: Filter): ReturnType<Chrome["finish"]> {
  const chrome = new Chrome()
  for (const r of records) chrome.add(r, matches(filter, r))
  return chrome.finish()
}
