import { expect, test } from "bun:test"
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { H7Error } from "@h7/client"

import { DEBUG_TOOLS } from "../src/connection/sdk/identity"
import { writeHome06 } from "./sdk_fakes"
import {
  clientKind,
  clientsTable,
  type DebugLink,
  type DebugRecord,
  fromWire,
  globRe,
  line,
  linkDebug,
  matches,
  parseDebug,
  parseDuration,
  redact,
  type RingHeld,
  ringText,
  runDebug,
  type SinceAsk,
  type SinceItem,
  Sink,
  type ServerState,
  stateText,
  type TapAsk,
  tapAsk,
} from "../src/debug"

const temp = () => mkdtempSync(join(tmpdir(), "h7-tui-debug-"))
const WINDOW = "h7://you/laptop/client/tui-1"

function rec(kind: string, name = "", body: unknown = null, client = WINDOW): DebugRecord {
  return { at: 0, kind, client, name, body }
}

function filterOf(argv: string[]) {
  const a = parseDebug(argv)
  if (a.kind !== "tap") throw new Error(`not a tap: ${a.kind}`)
  return a.options
}

test("the filters read groups, lists and globs", () => {
  const o = filterOf(["--kind", "wire,log", "--type", "call commands.*", "--client", "tui-1", "--count", "3"])
  expect([...o.filter.kinds].sort()).toEqual(["in", "log", "out"])
  expect(o.count).toBe(3)
  expect(matches(o.filter, rec("in", "call commands.run"))).toBe(true)
  expect(matches(o.filter, rec("in", "call threads.list"))).toBe(false)
  expect(matches(o.filter, rec("link"))).toBe(false)
  expect(matches(o.filter, rec("in", "call commands.run", null, "h7://you/laptop/client/phone"))).toBe(false)
  expect(globRe("*threads.*").test("event threads.created")).toBe(true)
})

test("--session, --conn and --client-kind pick a thread, a link and a kind of client", () => {
  const o = filterOf(["--session", "3", "--conn", "2,5", "--client-kind", "TUI"])
  const sent: DebugRecord = { ...rec("in", "call send"), link: 2, thread: "h7://you/laptop/thread/3" }
  expect(matches(o.filter, sent)).toBe(true)
  expect(matches(o.filter, { ...sent, thread: "h7://you/laptop/thread/33" })).toBe(false)
  expect(matches(o.filter, { ...sent, link: 4 })).toBe(false)
  expect(matches(o.filter, { ...sent, client: "h7://you/laptop/client/tui-1-debug" })).toBe(false)
  expect(matches(filterOf(["--session", "h7://you/laptop/thread/3"]).filter, sent)).toBe(true)
  // A record about no link or thread is not one of them.
  expect(matches(o.filter, rec("log", "INFO", "x", ""))).toBe(false)
  // Lost records always pass: the reader must know it missed some.
  expect(matches(o.filter, rec("lost", "", "3", ""))).toBe(true)
  expect(() => parseDebug(["--conn", "x"])).toThrow()
})

test("a client's kind is its name without its number, or what the address is", () => {
  expect(clientKind("h7://you/laptop/client/tui-1")).toBe("tui")
  expect(clientKind("h7://you/laptop/client/tui-1-debug")).toBe("debug")
  expect(clientKind("h7://you/laptop/client/tui-2-cli")).toBe("cli")
  expect(clientKind("h7://you/laptop/client/desktop-1")).toBe("desktop")
  expect(clientKind("h7://you/laptop/plugin/motion")).toBe("plugin")
  expect(clientKind("h7://you/desk")).toBe("node")
  expect(clientKind("")).toBe("")
})

test("backend lines show only when named, and claude names them as in 0.5", () => {
  const out = rec("backend_out", "claude 42", '{"type":"result"}', "")
  expect(matches(filterOf([]).filter, out)).toBe(false)
  expect(matches(filterOf(["--kind", "backend"]).filter, out)).toBe(true)
  expect([...filterOf(["--kind", "claude"]).filter.kinds].sort()).toEqual(["backend_err", "backend_in", "backend_out"])
  expect([...filterOf(["--kind", "claude_out"]).filter.kinds]).toEqual(["backend_out"])
  expect(matches(filterOf([]).filter, rec("plugin", "motion event", { us: 1 }, "h7://you/laptop/plugin/motion"))).toBe(true)
})

test("a live tap asks for the log, its own link and the opt-in kinds only as named", () => {
  const ask = (argv: string[]) => tapAsk(filterOf(argv).filter)
  expect(ask([])).toEqual({ logs: true, includeSelf: false, kinds: [] })
  expect(ask(["--kind", "in", "--self"])).toEqual({ logs: false, includeSelf: true, kinds: [] })
  expect(ask(["--kind", "claude_in,plugin,log"])).toEqual({ logs: true, includeSelf: false, kinds: ["backend", "plugin"] })
  expect(ask(["--kind", "hook"])).toEqual({ logs: false, includeSelf: false, kinds: ["hook"] })
  expect(() => parseDebug(["view", "f", "--self"])).toThrow()
})

test("a plugin entry and a backend line read as one line each; --redact drops the line", () => {
  const plugin: DebugRecord = { at: 0, kind: "plugin", client: "h7://you/laptop/plugin/git", name: "git event", body: { us: 3100, outcome: "error", fault: "boom" } }
  expect(line(plugin)).toBe("00:00:00.000  plugin  git  git event  3.1 ms error: boom")
  const sent: DebugRecord = { ...rec("backend_in", "claude 42", '{"type":"user","text":"my secret plan"}', ""), at: 0 }
  expect(line(sent)).toContain("claude 42  {\"type\":\"user\"")
  expect(JSON.stringify(redact(sent))).not.toContain("secret")
  const linked: DebugRecord = { ...rec("in", "call threads.send", null), link: 7, thread: "h7://you/laptop/thread/3" }
  expect(line(linked)).toBe("00:00:00.000  in      #7  tui-1  thread 3  call threads.send")
})

test("--cause follows one request: its call, the calls it led to and its log entries", () => {
  const id = "0123456789abcdef0123456789abcdef"
  const o = filterOf(["--cause", id.toUpperCase()])
  const call = rec("in", "call commands.run", { kind: "call", id, cause: null })
  const onward = rec("plugin_out", "call thread.send", { kind: "call", id: "f".repeat(32), cause: id }, "h7://you/laptop/plugin/git")
  const logged = rec("out", "stream_chunk gateway.log", { kind: "stream_chunk", log: { entries: [{ seq: 4, cause: id }] } })
  const other = rec("in", "call commands.run", { kind: "call", id: "e".repeat(32), payload_hex: `00${id}00` })
  expect([call, onward, logged, other].map((r) => matches(o.filter, r))).toEqual([true, true, true, false])
  expect(() => parseDebug(["--cause", "nope"])).toThrow()
})

test("--kind plugin asks for the plugins' letters too; a refusal reads on its line", () => {
  const o = filterOf(["--kind", "plugin"])
  expect([...o.filter.kinds].sort()).toEqual(["plugin", "plugin_in", "plugin_out"])
  expect(tapAsk(filterOf(["--kind", "plugin_out"]).filter).kinds).toEqual(["plugin"])
  const body = { kind: "call", id: "a", from: "h7://you/laptop/plugin/git", to: "h7://you/laptop/svc/files", payload: { frame: "h7.svc.common.Call", target: "read", body: { path: "my secret plan" } }, refused: { code: "h7/tool_not_granted", message: "files:read is not granted" } }
  const r = rec("plugin_out", "call files.read", body, "h7://you/laptop/plugin/git")
  expect(line(r)).toBe('00:00:00.000  plugin_out  git  call files.read  refused h7/tool_not_granted  {"path":"my secret plan"}')
  const hidden = redact(r)
  expect(JSON.stringify(hidden)).not.toContain("secret")
  expect((hidden.body as { refused: unknown }).refused).toEqual({ code: "h7/tool_not_granted" })
  expect(fromWire({ at: 1n, kind: "plugin_in", client: "", name: "reply", body: '{"kind":"reply"}' }).body).toEqual({ kind: "reply" })
})

test("--grep matches the body in any case", () => {
  const o = filterOf(["--grep", "Hello"])
  expect(matches(o.filter, rec("in", "call x", { payload: { body: { text: "say hello" } } }))).toBe(true)
  expect(matches(o.filter, rec("log", "INFO", "nothing here"))).toBe(false)
})

test("bad arguments are refused", () => {
  for (const argv of [["--kind", "nope"], ["--count", "0"], ["--bogus"], ["view"], ["clients", "--kind", "in"], ["view", "f", "--out", "g"]]) {
    expect(() => parseDebug(argv)).toThrow()
  }
  expect(parseDebug(["clients", "--json"])).toEqual({ kind: "clients", json: true })
  expect(parseDebug(["state"])).toEqual({ kind: "state", json: false })
  expect(() => parseDebug(["state", "--kind", "in"])).toThrow()
  expect(parseDebug(["--help"])).toEqual({ kind: "help" })
})

test("an envelope body comes back as JSON; a cut one stays text", () => {
  const r = fromWire({ at: 5n, kind: "in", client: WINDOW, name: "call commands.run", body: '{"kind":"call","payload":null}' })
  expect(r).toEqual({ at: 5, kind: "in", client: WINDOW, name: "call commands.run", body: { kind: "call", payload: null } })
  expect(fromWire({ at: 1n, kind: "out", client: WINDOW, name: "reply", body: "{cut" }).body).toBe("{cut")
  expect(fromWire({ at: 1n, kind: "link", client: WINDOW, name: "", body: "", link: 3n })).toEqual({ at: 1, kind: "link", client: WINDOW, name: "", body: null, link: 3 })
  const sent = fromWire({ at: 1n, kind: "in", client: WINDOW, name: "call x", body: "{}", link: 3n, thread: "h7://you/laptop/thread/3" })
  expect([sent.link, sent.thread]).toEqual([3, "h7://you/laptop/thread/3"])
  expect(fromWire({ at: 1n, kind: "plugin", client: "", name: "git event", body: '{"us":5}' }).body).toEqual({ us: 5 })
})

test("--redact keeps ids and the target, never what was said", () => {
  const body = { kind: "call", id: "a", from: WINDOW, to: "h7://you/laptop/svc/threads", payload_hex: "00", payload: { frame: "h7.svc.common.Call", target: "send", body: { text: "my secret plan" } } }
  const out = redact(rec("in", "call threads.send", body))
  expect(JSON.stringify(out)).not.toContain("secret")
  expect(out.body).toEqual({ kind: "call", id: "a", from: WINDOW, to: "h7://you/laptop/svc/threads", payload: { frame: "h7.svc.common.Call", target: "send" }, redacted: true })
  expect(redact(rec("in", "call x", "{cut text")).body).toEqual({ redacted: true })
})

/** A state-tree batch as the tap writes it: the server sends the window its tree stream's item. */
function treeRecord(): DebugRecord {
  const tree = {
    full: false,
    live: true,
    changes: [
      { node: "h7://you/laptop/thread/3", type: "Thread", set: { status: "running", title: "my secret plan", model: null } },
      { node: "h7://you/laptop/thread/4", type: "Thread", removed: true },
    ],
  }
  const body = { kind: "stream_chunk", id: "r1", cause: "s1", from: "h7://you/laptop/gateway/main", to: WINDOW, payload: { frame: "h7.svc.common.Reply", target: null, body: { tree: {} } }, tree }
  return { ...rec("out", "stream_chunk gateway.tree", body), link: 2 }
}

test("a tree batch reads by node: each property by name, and what was removed", () => {
  expect(line(treeRecord())).toBe('00:00:00.000  out     #2  tui-1  stream_chunk gateway.tree  thread/3 status="running" title="my secret plan" model=null; -thread/4')
})

test("--type picks a gateway stream's items by what they carry", () => {
  const o = filterOf(["--type", "*gateway.tree"])
  expect(matches(o.filter, treeRecord())).toBe(true)
  expect(matches(o.filter, rec("out", "stream_chunk gateway.log"))).toBe(false)
  expect(matches(filterOf(["--type", "stream_chunk*"]).filter, treeRecord())).toBe(true)
})

test("--redact keeps a tree batch's addresses and property names, never their values", () => {
  const out = redact(treeRecord())
  expect(JSON.stringify(out)).not.toContain("secret")
  expect(JSON.stringify(out)).not.toContain("running")
  expect((out.body as { tree: unknown }).tree).toEqual({
    full: false,
    live: true,
    changes: [
      { node: "h7://you/laptop/thread/3", type: "Thread", set: ["status", "title", "model"] },
      { node: "h7://you/laptop/thread/4", type: "Thread", removed: true },
    ],
  })
  expect(line(out)).toContain("thread/3 status title model; -thread/4")
})

test("view reads a recorded tree batch back the same", async () => {
  const home = temp()
  const file = join(home, "t.jsonl")
  writeFileSync(file, [rec("in", "call a"), treeRecord()].map((r) => JSON.stringify(r)).join("\n"))
  const printed: string[] = []
  expect(await runDebug(["view", file, "--type", "*gateway.tree", "--redact"], { env: { H7_HOME: home }, print: (t) => printed.push(t) })).toBe(0)
  expect(printed).toEqual(["00:00:00.000  out     #2  tui-1  stream_chunk gateway.tree  thread/3 status title model; -thread/4"])
})

test("the sink writes JSON lines to --out and stops at --count", () => {
  const printed: string[] = []
  const saved: string[] = []
  const sink = new Sink({ ...filterOf(["--kind", "in", "--count", "2"]), out: "f", json: true }, (t) => printed.push(t), (t) => saved.push(t))
  expect(sink.take(rec("in", "a"))).toBe(true)
  expect(sink.take(rec("log", "INFO", "skipped"))).toBe(true)
  expect(sink.take(rec("in", "b"))).toBe(false)
  expect(printed.map((p) => (JSON.parse(p) as DebugRecord).name)).toEqual(["a", "b"])
  expect(saved.join("")).toBe(`${printed[0]}\n${printed[1]}\n`)
})

test("view reads what --out wrote through the same filters", async () => {
  const home = temp()
  const file = join(home, "t.jsonl")
  writeFileSync(file, [rec("in", "call a"), rec("log", "WARN", "disk", ""), rec("out", "reply")].map((r) => JSON.stringify(r)).join("\n"))
  const printed: string[] = []
  expect(await runDebug(["view", file, "--kind", "log"], { env: { H7_HOME: home }, print: (t) => printed.push(t) })).toBe(0)
  expect(printed).toEqual(["00:00:00.000  log     WARN  disk"])
})

test("with no server ever run on the home it says so and starts nothing", async () => {
  const linked = await linkDebug(temp(), {
    env: {},
    pair: async () => {
      throw new Error("must not pair")
    },
  })
  expect(linked.link).toBeUndefined()
  expect(linked.link ? "" : linked.text).toContain("not running")
})

function homeWithNode(): string {
  const h = temp()
  writeHome06(h)
  return h
}

test("it pairs its own client beside the window's and links as it", async () => {
  const h = homeWithNode()
  const paired: string[] = []
  let as = ""
  const linked = await linkDebug(h, {
    env: {},
    pair: async (name) => void paired.push(name),
    connect: async (id) => {
      as = id.client.toString()
      return fakeLink([])
    },
  })
  expect(linked.link).toBeDefined()
  expect(paired).toEqual(["tui-1-debug"])
  expect(as).toBe("h7://you/laptop/client/tui-1-debug")
  expect(DEBUG_TOOLS).toBe("gateway:attach,debug:tap")
})

test("a server that does not admit its client says what clients.toml must hold, not to restart", async () => {
  const linked = await linkDebug(homeWithNode(), {
    env: {},
    pair: async () => {},
    connect: async () => {
      throw new H7Error("h7/wire_not_admitted", "not admitted")
    },
  })
  const text = linked.link ? "" : linked.text
  expect(text).toContain("did not admit its client tui-1-debug")
  expect(text).toContain(DEBUG_TOOLS)
  expect(text).not.toContain("h7 stop")
})

const STATE: ServerState = {
  server: { version: "0.6.0", pid: 42, started: 0, home: "/h", node: "h7://you/laptop", tappers: ["h7://you/laptop/client/tui-1-debug"] },
  clients: [{ address: WINDOW, kind: "client", version: 1, features: [], link: 3, since: 0, clientVersion: "0.6.0-dev" }],
}

const RING: RingHeld = { from: 0, records: 2, bytes: 2 * 1024 * 1024, keepMs: 600_000, maxBytes: 64 * 1024 * 1024, lost: 0 }

function fakeLink(records: DebugRecord[], closed = { n: 0 }, asked: TapAsk[] = [], since: SinceAsk[] = []): DebugLink {
  return {
    clients: async () => STATE.clients,
    state: async () => STATE,
    tap: async function* (ask: TapAsk) {
      asked.push(ask)
      yield* records
    },
    since: async function* (ask: SinceAsk): AsyncIterable<SinceItem> {
      since.push(ask)
      yield { ring: RING }
      for (const record of records) yield { record }
    },
    close: () => void closed.n++,
  }
}

test("--since takes a duration and is for the live server only", () => {
  expect(parseDuration("30s")).toBe(30_000)
  expect(parseDuration("5m")).toBe(300_000)
  expect(parseDuration("1h")).toBe(3_600_000)
  expect(parseDuration("250ms")).toBe(250)
  for (const bad of ["0s", "5", "m", "-1m", "1.5m"]) expect(() => parseDuration(bad)).toThrow("a duration")
  expect(filterOf(["--since", "5m"]).since).toBe(300_000)
  expect(() => parseDebug(["view", "f", "--since", "5m"])).toThrow("replay ring")
  expect(() => parseDebug(["state", "--since", "5m"])).toThrow("takes only --json")
})

test("the ring says how far back it holds, and when that is less than asked", () => {
  const now = 4 * 60_000
  expect(ringText(RING, 60_000, now)).toBe("the replay ring holds 4 minutes back, from 00:00:00.000 (2 records, 2.0 MiB; it keeps the last 10 minutes, at most 64 MiB)")
  expect(ringText(RING, 600_000, now)).toContain("; that is less than the 10 minutes asked")
  expect(ringText({ ...RING, lost: 7 }, 60_000, now)).toContain("; 7 older records were dropped to stay under its cap")
  const { from: _, ...empty } = RING
  expect(ringText({ ...empty, records: 0, bytes: 0 }, 60_000, now)).toBe("the replay ring holds nothing yet (it keeps the last 10 minutes, at most 64 MiB)")
})

test("h7 debug --since reads the ring through the filters, says how far back first, and does not tap", async () => {
  const printed: string[] = []
  const noted: string[] = []
  const asked: TapAsk[] = []
  const since: SinceAsk[] = []
  const code = await runDebug(["--since", "5m", "--kind", "plugin,in", "--json"], {
    env: { H7_HOME: homeWithNode() },
    pair: async () => {},
    connect: async () => fakeLink([rec("in", "call commands.run"), rec("out", "reply"), rec("plugin", "notes run", {})], undefined, asked, since),
    print: (t) => printed.push(t),
    note: (t) => noted.push(t),
  })
  expect(code).toBe(0)
  expect(asked).toEqual([])
  expect(since).toEqual([{ ms: 300_000, includeSelf: false, kinds: ["plugin"] }])
  expect(noted).toHaveLength(1)
  expect(noted[0]).toStartWith("the replay ring holds ")
  expect(printed.map((p) => (JSON.parse(p) as DebugRecord).kind)).toEqual(["in", "plugin"])
})

test("a live tap prints the records it is asked for and closes its link", async () => {
  const h = homeWithNode()
  const out = join(h, "t.jsonl")
  const printed: string[] = []
  const closed = { n: 0 }
  const asked: TapAsk[] = []
  const code = await runDebug(["--type", "call *", "--count", "1", "--out", out, "--json", "--self"], {
    env: { H7_HOME: h },
    pair: async () => {},
    connect: async () => fakeLink([rec("link"), rec("in", "call commands.run"), rec("in", "call threads.list")], closed, asked),
    print: (t) => printed.push(t),
  })
  expect(code).toBe(0)
  expect(asked).toEqual([{ logs: true, includeSelf: true, kinds: [] }])
  expect(printed.map((p) => (JSON.parse(p) as DebugRecord).name)).toEqual(["call commands.run"])
  expect(readFileSync(out, "utf8")).toBe(`${printed[0]}\n`)
  expect(closed.n).toBeGreaterThan(0)
})

test("h7 debug clients lists the linked clients", async () => {
  const printed: string[] = []
  const code = await runDebug(["clients"], {
    env: { H7_HOME: homeWithNode() },
    pair: async () => {},
    connect: async () => fakeLink([]),
    print: (t) => printed.push(t),
  })
  expect(code).toBe(0)
  expect(printed).toEqual(clientsTable(STATE.clients))
  expect(printed[0]).toMatch(/^LINK +NAME +KIND +WIRE +VERSION +SINCE +ADDRESS$/)
  expect(printed[1]).toMatch(/^3 +tui-1 +tui +v1 +0\.6\.0-dev +00:00:00\.000 +h7:\/\/you\/laptop\/client\/tui-1$/)
  // A client that has not attached yet has no version to show.
  const { clientVersion: _, ...early } = STATE.clients[0]!
  expect(clientsTable([early])[1]).toMatch(/^3 +tui-1 +tui +v1 +- +00:00:00/)
})

test("h7 debug state names the server, who taps and the links", async () => {
  const printed: string[] = []
  const code = await runDebug(["state"], {
    env: { H7_HOME: homeWithNode() },
    pair: async () => {},
    connect: async () => fakeLink([]),
    print: (t) => printed.push(t),
  })
  expect(code).toBe(0)
  expect(printed).toEqual(stateText(STATE))
  expect(printed.slice(0, 4)).toEqual(["h7-server 0.6.0  pid 42  up since 1970-01-01T00:00:00.000Z", "node h7://you/laptop", "home /h", "tapping now: tui-1-debug"])
  const json: string[] = []
  await runDebug(["state", "--json"], { env: { H7_HOME: homeWithNode() }, pair: async () => {}, connect: async () => fakeLink([]), print: (t) => json.push(t) })
  expect(JSON.parse(json[0]!)).toEqual(STATE)
})
