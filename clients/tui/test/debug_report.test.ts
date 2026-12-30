import { expect, test } from "bun:test"
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { type DebugRecord, parseDebug, runDebug } from "../src/debug"
import { chromeOf, nameLike } from "../src/debug_chrome"
import { percentile, statsOf } from "../src/debug_stats"

const WINDOW = "h7://you/laptop/client/tui-1"
const THREAD = "h7://you/laptop/thread/3"

function filterOf(argv: string[]) {
  const a = parseDebug(["stats", "f", ...argv])
  if (a.kind !== "stats") throw new Error(a.kind)
  return a.options.filter
}

/** An envelope record as the tap writes it. */
function env(at: number, dir: "in" | "out", name: string, kind: string, id: string, cause: string | null, body: unknown = null, link = 1): DebugRecord {
  return { at, kind: dir, client: WINDOW, name, link, thread: THREAD, body: { kind, id, cause, from: WINDOW, to: THREAD, payload: { frame: "h7.svc.common.Reply", target: null, body } } }
}

/** A short recording: two sends (one failed), a list, a stream, one call with no answer. */
const RECORDING: DebugRecord[] = [
  { at: 1000, kind: "link", client: WINDOW, name: "", body: null, link: 1 },
  env(1000, "in", "call threads.send", "call", "a", null, { text: "my secret plan" }),
  env(1010, "out", "reply", "reply", "r1", "a"),
  env(1020, "in", "call threads.send", "call", "b", null),
  env(1050, "out", "reply", "reply", "r2", "b", { code: "h7/not_found", message: "no such thread" }),
  env(1060, "in", "call commands.list", "call", "c", null),
  env(1062, "out", "reply", "reply", "r3", "c"),
  env(1100, "in", "stream_open threads.transcript", "stream_open", "d", null),
  env(1130, "out", "stream_chunk", "stream_chunk", "r4", "d"),
  env(1140, "out", "stream_chunk", "stream_chunk", "r5", "d"),
  env(1200, "in", "call threads.stop", "call", "e", null),
  { at: 1300, kind: "plugin", client: "h7://you/laptop/plugin/git", name: "git event", body: { plugin: "git", entry: "event", name: "event", us: 2000, outcome: "ok" } },
  { at: 1310, kind: "plugin", client: "h7://you/laptop/plugin/git", name: "git event", body: { plugin: "git", entry: "event", name: "event", us: 4000, outcome: "overrun" } },
  { at: 1320, kind: "backend_out", client: "", name: "claude 42", body: '{"type":"assistant","text":"my secret answer"}' },
  { at: 1330, kind: "log", client: "", name: "WARN", body: "2026-12-28 WARN the disk is my secret" },
  { at: 1400, kind: "lost", client: "", name: "", body: "3" },
]

test("percentiles are by nearest rank", () => {
  expect(percentile([], 50)).toBeUndefined()
  expect(percentile([1, 2, 3, 4], 50)).toBe(2)
  expect(percentile([1, 2, 3, 4], 95)).toBe(4)
})

test("stats pair each request with its first answer, count errors, plugins, and what was never answered", () => {
  const report = statsOf(RECORDING, filterOf([])).toJSON()
  expect(report.requests["call threads.send"]).toEqual({ count: 2, answered: 2, errors: { "h7/not_found": 1 }, p50_ms: 10, p95_ms: 30, max_ms: 30 })
  expect(report.requests["stream_open threads.transcript"]).toEqual({ count: 1, answered: 1, errors: {}, p50_ms: 30, p95_ms: 30, max_ms: 30 })
  expect(report.unanswered).toEqual([{ link: 1, id: "e", name: "call threads.stop", at: 1200 }])
  expect(report.plugins).toEqual({ git: { entries: 2, p50_ms: 2, p95_ms: 4, max_ms: 4, total_ms: 6, errors: 0, overruns: 1 } })
  // Backend lines come only when named, as live.
  expect(report.backends).toEqual({})
  expect(statsOf(RECORDING, filterOf(["--kind", "backend"])).toJSON().backends).toEqual({ claude: { in: 0, out: 1, err: 0 } })
  expect([report.links, report.lost, report.span_ms]).toEqual([1, 3, 400])
})

test("stats count what tree batches changed, by node type, even when their stream opened before the recording", () => {
  const batch = (at: number, tree: unknown): DebugRecord => ({
    at,
    kind: "out",
    client: WINDOW,
    name: "stream_chunk gateway.tree",
    link: 1,
    body: { kind: "stream_chunk", id: `t${at}`, cause: "missed", payload: { frame: "h7.svc.common.Reply", target: null, body: null }, tree },
  })
  const records = [
    batch(1, { full: true, live: false, changes: [{ node: THREAD, type: "Thread", set: { status: "idle", title: "x" } }, { node: "h7://you/laptop/catalog/main", type: "Catalog", set: ["providers"] }] }),
    batch(2, { full: false, live: true, changes: [{ node: THREAD, type: "Thread", removed: true }], more: 5 }),
  ]
  const report = statsOf(records, filterOf(["--type", "*gateway.tree"])).toJSON()
  expect(report.tree).toEqual({ batches: 2, full: 1, set: 3, removed: 1, cut: 5, types: { Catalog: 1, Thread: 2 } })
  const text = statsOf(records, filterOf([])).toText()
  expect(text).toContain("tree: 2 batch(es), 1 full; 3 prop(s) set, 1 node(s) removed; 5 change(s) cut by the server")
  expect(text).toContain("  changes by node type: Thread 2, Catalog 1")
})

test("a filter still lets answers pair with the requests it kept", () => {
  const report = statsOf(RECORDING, filterOf(["--type", "call threads.*"])).toJSON()
  expect(Object.keys(report.requests).sort()).toEqual(["call threads.send", "call threads.stop"])
  expect((report.requests["call threads.send"] as { answered: number }).answered).toBe(2)
})

test("the stats text names the lost records and the calls with no answer", () => {
  const text = statsOf(RECORDING, filterOf([])).toText()
  expect(text[0]).toContain("the recording LOST 3 records")
  expect(text.some((l) => /^call threads\.send +2 +2 +10\.0 +30\.0 +30\.0  h7\/not_found 1$/.test(l))).toBe(true)
  expect(text).toContain("  link 1 id e call threads.stop")
})

test("a trace holds spans, marks and slices with names only, never what was said", () => {
  const trace = chromeOf(RECORDING, filterOf(["--kind", "wire,life,log,lost,plugin,backend"]))
  const text = JSON.stringify(trace)
  expect(text).not.toContain("secret")
  const spans = trace.traceEvents.filter((e) => e.ph === "b")
  expect(spans.map((e) => e.name)).toEqual(["call threads.send", "call threads.send", "call commands.list", "stream_open threads.transcript"])
  expect(spans[1]!.args).toEqual({ id: "b", thread: "3", error: "h7/not_found" })
  const ends = trace.traceEvents.filter((e) => e.ph === "e")
  expect(ends.map((e) => e.ts)).toEqual([10_000, 50_000, 62_000, 130_000])
  const marks = trace.traceEvents.filter((e) => e.ph === "i").map((e) => e.name)
  expect(marks).toEqual(["link", "<- stream_chunk", "out assistant", "log WARN", "lost 3 records", "call threads.stop (no answer)"])
  const slices = trace.traceEvents.filter((e) => e.ph === "X")
  expect(slices.map((e) => [e.name, e.ts, e.dur])).toEqual([
    ["event", 298_000, 2000],
    ["event", 306_000, 4000],
  ])
  const tracks = trace.traceEvents.filter((e) => e.name === "thread_name").map((e) => (e.args as { name: string }).name)
  expect(tracks).toEqual(["server", "link 1 tui-1", "claude 42", "git"])
})

test("only text that looks like a name goes in a trace", () => {
  expect(nameLike("call threads.send")).toBe("call threads.send")
  expect(nameLike("h7/not_found")).toBe("h7/not_found")
  expect(nameLike("hello, world!")).toBeUndefined()
  expect(nameLike("x".repeat(65))).toBeUndefined()
})

test("stats and chrome read a recording from the command line", async () => {
  const dir = mkdtempSync(join(tmpdir(), "h7-tui-debug-report-"))
  const file = join(dir, "t.jsonl")
  writeFileSync(file, RECORDING.map((r) => JSON.stringify(r)).join("\n"))
  const printed: string[] = []
  expect(await runDebug(["stats", file, "--json"], { env: { H7_HOME: dir }, print: (t) => printed.push(t) })).toBe(0)
  expect(JSON.parse(printed[0]!).requests["call commands.list"].count).toBe(1)
  const out = join(dir, "trace.json")
  expect(await runDebug(["chrome", file, "--out", out], { env: { H7_HOME: dir }, print: () => {} })).toBe(0)
  expect((JSON.parse(readFileSync(out, "utf8")) as { displayTimeUnit: string }).displayTimeUnit).toBe("ms")
  expect(await runDebug(["chrome", file, "--out", file], { env: { H7_HOME: dir }, print: () => {} })).toBe(1)
  expect(readFileSync(file, "utf8")).toContain("threads.send")
})

test("stats and chrome refuse what they cannot use", () => {
  for (const argv of [["stats"], ["stats", "f", "--grep", "x"], ["stats", "f", "--out", "o"], ["chrome", "f", "--json"], ["chrome", "f", "--grep", "x"], ["stats", "f", "--self"]]) {
    expect(() => parseDebug(argv)).toThrow()
  }
})
