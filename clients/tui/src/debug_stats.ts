// `h7 debug stats FILE`: what a recording says about the server, at a glance.
// Each call or stream a client opened is paired with its first answer (the
// envelope whose cause is its id), so it shows how long each kind took,
// which failed and how, which never got an answer, and whether the
// recording itself lost records. State-tree batches are counted by what
// they changed, whether or not their stream's open is in the recording. A
// `--redact`ed recording works as well: kinds, ids and causes are all it
// needs (error codes are then unknown).

import { type DebugRecord, type Filter, isBackend, matches, propsOf, treeOf } from "./debug"

/** An envelope's dump, as far as stats and chrome read it. */
export interface Dumped {
  kind?: string
  id?: string
  cause?: string | null
  payload?: { frame?: string; body?: unknown } | null
}

/** The envelope a record holds, if it holds one still in JSON. */
export function dumped(r: DebugRecord): Dumped | undefined {
  if (r.kind !== "in" && r.kind !== "out") return undefined
  return r.body && typeof r.body === "object" ? (r.body as Dumped) : undefined
}

/** A call or a stream opened: what the other side answers. */
export const isRequest = (d: Dumped) => d.kind === "call" || d.kind === "stream_open"
/** What answers a request: a reply, a stream's chunk or its close. */
export const isAnswer = (d: Dumped) => d.kind === "reply" || d.kind === "stream_chunk" || d.kind === "stream_close"

/** The error code an answer carries (a ServiceError has a code and a message). */
export function errorCode(d: Dumped): string | undefined {
  const body = d.payload?.body as { code?: unknown; message?: unknown } | null | undefined
  if (body && typeof body.code === "string" && typeof body.message === "string") return body.code
  return undefined
}

/** A plugin entry's body. */
export interface Entry {
  us?: number
  outcome?: string
}

/** The `p`th percentile of sorted values (nearest rank). */
export function percentile(sorted: number[], p: number): number | undefined {
  if (sorted.length === 0) return undefined
  const rank = Math.max(1, Math.ceil((p * sorted.length) / 100))
  return sorted[rank - 1]
}

const round1 = (ms: number) => Math.round(ms * 10) / 10

interface Kind {
  count: number
  errors: Map<string, number>
  /** Milliseconds from the request to its first answer. */
  latencies: number[]
}

interface Plugin {
  /** Microseconds each entry took. */
  times: number[]
  errors: number
  overruns: number
}

/** What the state-tree batches in a recording changed. */
interface Tree {
  batches: number
  full: number
  set: number
  removed: number
  /** Changes the server cut from a batch to fit its body. */
  cut: number
  /** Changes by node type. */
  types: Map<string, number>
}

interface Open {
  name: string
  at: number
  link?: number
  kept: boolean
}

export class Stats {
  private records = 0
  private readonly kinds = new Map<string, number>()
  private first?: number
  private last?: number
  private links = 0
  private lost = 0
  private readonly requests = new Map<string, Kind>()
  /** Requests not answered yet, by id. */
  private readonly open = new Map<string, Open>()
  private readonly plugins = new Map<string, Plugin>()
  /** Backend lines by program, by kind. */
  private readonly backends = new Map<string, Map<string, number>>()
  private readonly tree: Tree = { batches: 0, full: 0, set: 0, removed: 0, cut: 0, types: new Map() }

  /**
   * Counts `r`. One the filter left out (`kept` false) still answers a
   * request that was counted, so `--type 'call commands.*'` still sees
   * those calls answered.
   */
  add(r: DebugRecord, kept: boolean): void {
    const d = dumped(r)
    if (!kept) {
      if (d && isAnswer(d)) this.answer(r, d)
      return
    }
    this.records++
    this.kinds.set(r.kind, (this.kinds.get(r.kind) ?? 0) + 1)
    this.first = Math.min(this.first ?? r.at, r.at)
    this.last = Math.max(this.last ?? r.at, r.at)
    if (r.kind === "lost") this.lost += Number(r.body) || 0
    else if (r.kind === "link") this.links++
    else if (r.kind === "plugin") this.plugin(r)
    else if (isBackend(r.kind)) {
      const program = r.name.split(" ")[0] || "?"
      const row = this.backends.get(program) ?? new Map<string, number>()
      row.set(r.kind, (row.get(r.kind) ?? 0) + 1)
      this.backends.set(program, row)
    } else if (d && isRequest(d) && d.id) {
      const kind = this.kind(r.name)
      kind.count++
      const open: Open = { name: r.name, at: r.at, kept: true }
      if (r.link !== undefined) open.link = r.link
      this.open.set(d.id, open)
    } else if (d && isAnswer(d)) {
      this.answer(r, d)
      this.batch(r)
    }
  }

  private batch(r: DebugRecord): void {
    const t = treeOf(r)
    if (!t) return
    this.tree.batches++
    if (t.full) this.tree.full++
    this.tree.cut += Number(t.more) || 0
    for (const c of t.changes ?? []) {
      if (c.removed) this.tree.removed++
      else this.tree.set += propsOf(c).length
      const type = c.type || "?"
      this.tree.types.set(type, (this.tree.types.get(type) ?? 0) + 1)
    }
  }

  private kind(name: string): Kind {
    let kind = this.requests.get(name)
    if (!kind) {
      kind = { count: 0, errors: new Map(), latencies: [] }
      this.requests.set(name, kind)
    }
    return kind
  }

  private answer(r: DebugRecord, d: Dumped): void {
    const open = d.cause ? this.open.get(d.cause) : undefined
    if (!open) return
    this.open.delete(d.cause!)
    const kind = this.kind(open.name)
    kind.latencies.push(Math.max(0, r.at - open.at))
    const code = errorCode(d)
    if (code !== undefined) kind.errors.set(code, (kind.errors.get(code) ?? 0) + 1)
  }

  private plugin(r: DebugRecord): void {
    const e = (r.body && typeof r.body === "object" ? r.body : {}) as Entry & { plugin?: string }
    const name = e.plugin ?? r.name.split(" ")[0] ?? "?"
    const p = this.plugins.get(name) ?? { times: [], errors: 0, overruns: 0 }
    if (typeof e.us === "number" && Number.isFinite(e.us)) p.times.push(Math.max(0, e.us))
    if (e.outcome === "error" || e.outcome === "dead") p.errors++
    if (e.outcome === "overrun") p.overruns++
    this.plugins.set(name, p)
  }

  /** The report as JSON, for tools. */
  toJSON() {
    const requests: Record<string, unknown> = {}
    for (const [name, k] of [...this.requests].sort(([a], [b]) => a.localeCompare(b))) {
      const sorted = [...k.latencies].sort((a, b) => a - b)
      requests[name] = {
        count: k.count,
        answered: sorted.length,
        errors: Object.fromEntries([...k.errors].sort(([a], [b]) => a.localeCompare(b))),
        p50_ms: percentile(sorted, 50) ?? null,
        p95_ms: percentile(sorted, 95) ?? null,
        max_ms: sorted.at(-1) ?? null,
      }
    }
    const plugins: Record<string, unknown> = {}
    for (const [name, p] of this.plugins) {
      const sorted = [...p.times].sort((a, b) => a - b)
      const ms = (us: number | undefined) => (us === undefined ? null : round1(us / 1000))
      plugins[name] = {
        entries: sorted.length,
        p50_ms: ms(percentile(sorted, 50)),
        p95_ms: ms(percentile(sorted, 95)),
        max_ms: ms(sorted.at(-1)),
        total_ms: round1(sorted.reduce((a, b) => a + b, 0) / 1000),
        errors: p.errors,
        overruns: p.overruns,
      }
    }
    const backends: Record<string, unknown> = {}
    for (const [program, row] of [...this.backends].sort(([a], [b]) => a.localeCompare(b))) {
      backends[program] = { in: row.get("backend_in") ?? 0, out: row.get("backend_out") ?? 0, err: row.get("backend_err") ?? 0 }
    }
    const unanswered = [...this.open]
      .filter(([, o]) => o.kept)
      .sort(([, a], [, b]) => a.at - b.at)
      .map(([id, o]) => ({ link: o.link ?? null, id, name: o.name, at: o.at }))
    return {
      records: this.records,
      kinds: Object.fromEntries([...this.kinds].sort(([a], [b]) => a.localeCompare(b))),
      span_ms: this.first !== undefined && this.last !== undefined ? this.last - this.first : null,
      links: this.links,
      lost: this.lost,
      requests,
      unanswered,
      plugins,
      backends,
      tree: {
        batches: this.tree.batches,
        full: this.tree.full,
        set: this.tree.set,
        removed: this.tree.removed,
        cut: this.tree.cut,
        types: Object.fromEntries([...this.tree.types].sort(([a], [b]) => a.localeCompare(b))),
      },
    }
  }

  /** The report for a person. */
  toText(): string[] {
    const report = this.toJSON()
    const out: string[] = []
    let head = `${report.records} records over ${((report.span_ms ?? 0) / 1000).toFixed(1)} s, ${report.links} link(s) came up`
    if (report.lost > 0) head += `; the recording LOST ${report.lost} records, so the numbers below are partial`
    out.push(head)
    const cell = (v: unknown) => (typeof v === "number" ? v.toFixed(1) : "-")
    const requests = Object.entries(report.requests) as [string, { count: number; answered: number; errors: Record<string, number>; p50_ms: number | null; p95_ms: number | null; max_ms: number | null }][]
    if (requests.length === 0) out.push("no calls or streams in it")
    else {
      const width = Math.max(24, ...requests.map(([n]) => n.length))
      out.push("", `${"request".padEnd(width)} ${"count".padStart(6)} ${"answered".padStart(8)} ${"p50 ms".padStart(9)} ${"p95 ms".padStart(9)} ${"max ms".padStart(9)}  errors`)
      for (const [name, row] of requests) {
        const errors = Object.entries(row.errors).map(([code, n]) => `${code} ${n}`)
        out.push(
          `${name.padEnd(width)} ${String(row.count).padStart(6)} ${String(row.answered).padStart(8)} ${cell(row.p50_ms).padStart(9)} ${cell(row.p95_ms).padStart(9)} ${cell(row.max_ms).padStart(9)}  ${errors.length > 0 ? errors.join(", ") : "-"}`,
        )
      }
    }
    const plugins = Object.entries(report.plugins) as [string, { entries: number; p50_ms: number | null; p95_ms: number | null; max_ms: number | null; total_ms: number; errors: number; overruns: number }][]
    if (plugins.length > 0) {
      out.push("", `${"plugin".padEnd(22)} ${"entries".padStart(7)} ${"p50 ms".padStart(9)} ${"p95 ms".padStart(9)} ${"max ms".padStart(9)} ${"total ms".padStart(10)} ${"errors".padStart(6)} ${"overruns".padStart(8)}`)
      // The busiest first: where H7's time went.
      plugins.sort(([an, a], [bn, b]) => b.total_ms - a.total_ms || an.localeCompare(bn))
      for (const [name, row] of plugins) {
        out.push(
          `${name.padEnd(22)} ${String(row.entries).padStart(7)} ${cell(row.p50_ms).padStart(9)} ${cell(row.p95_ms).padStart(9)} ${cell(row.max_ms).padStart(9)} ${cell(row.total_ms).padStart(10)} ${String(row.errors).padStart(6)} ${String(row.overruns).padStart(8)}`,
        )
      }
    }
    const tree = report.tree
    if (tree.batches > 0) {
      let head = `tree: ${tree.batches} batch(es), ${tree.full} full; ${tree.set} prop(s) set, ${tree.removed} node(s) removed`
      if (tree.cut > 0) head += `; ${tree.cut} change(s) cut by the server`
      const types = Object.entries(tree.types).sort(([an, a], [bn, b]) => b - a || an.localeCompare(bn))
      out.push("", head, `  changes by node type: ${types.map(([t, n]) => `${t} ${n}`).join(", ")}`)
    }
    const backends = Object.entries(report.backends) as [string, { in: number; out: number; err: number }][]
    if (backends.length > 0) {
      out.push("", `${"backend".padEnd(22)} ${"lines in".padStart(9)} ${"lines out".padStart(9)} ${"stderr".padStart(9)}`)
      for (const [program, row] of backends) {
        out.push(`${program.padEnd(22)} ${String(row.in).padStart(9)} ${String(row.out).padStart(9)} ${String(row.err).padStart(9)}`)
      }
    }
    if (report.unanswered.length > 0) {
      out.push("", `${report.unanswered.length} request(s) with no answer in the recording:`)
      for (const u of report.unanswered.slice(0, 20)) out.push(`  link ${u.link ?? "-"} id ${u.id} ${u.name}`)
      if (report.unanswered.length > 20) out.push(`  ... and ${report.unanswered.length - 20} more`)
    }
    return out
  }
}

/** The stats of `records`, each read through `filter`. */
export function statsOf(records: Iterable<DebugRecord>, filter: Filter): Stats {
  const stats = new Stats()
  for (const r of records) stats.add(r, matches(filter, r))
  return stats
}
