import { expect, test } from "bun:test"
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { H7Error } from "@h7/client"

import { DEBUG_TOOLS, nodeFile } from "../src/connection/sdk/identity"
import { type DebugLink, type DebugRecord, fromWire, globRe, linkDebug, matches, parseDebug, redact, runDebug, Sink } from "../src/debug"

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
  expect(parseDebug(["--help"])).toEqual({ kind: "help" })
})

test("an envelope body comes back as JSON; a cut one stays text", () => {
  const r = fromWire({ at: 5n, kind: "in", client: WINDOW, name: "call commands.run", body: '{"kind":"call","payload":null}' })
  expect(r).toEqual({ at: 5, kind: "in", client: WINDOW, name: "call commands.run", body: { kind: "call", payload: null } })
  expect(fromWire({ at: 1n, kind: "out", client: WINDOW, name: "reply", body: "{cut" }).body).toBe("{cut")
  expect(fromWire({ at: 1n, kind: "link", client: WINDOW, name: "", body: "" }).body).toBeNull()
})

test("--redact keeps ids and the target, never what was said", () => {
  const body = { kind: "call", id: "a", from: WINDOW, to: "h7://you/laptop/svc/threads", payload_hex: "00", payload: { frame: "h7.svc.common.Call", target: "send", body: { text: "my secret plan" } } }
  const out = redact(rec("in", "call threads.send", body))
  expect(JSON.stringify(out)).not.toContain("secret")
  expect(out.body).toEqual({ kind: "call", id: "a", from: WINDOW, to: "h7://you/laptop/svc/threads", payload: { frame: "h7.svc.common.Call", target: "send" }, redacted: true })
  expect(redact(rec("in", "call x", "{cut text")).body).toEqual({ redacted: true })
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
  writeFileSync(nodeFile(h), 'owner = "you"\nnode = "laptop"\n')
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

test("a server that does not know its client yet is told to restart", async () => {
  const linked = await linkDebug(homeWithNode(), {
    env: {},
    pair: async () => {},
    connect: async () => {
      throw new H7Error("h7/wire_not_admitted", "not admitted")
    },
  })
  expect(linked.link ? "" : linked.text).toContain("run h7 stop, open h7 again")
})

function fakeLink(records: DebugRecord[], closed = { n: 0 }): DebugLink {
  return {
    clients: async () => [{ address: WINDOW, kind: "client", version: 1, features: [] }],
    tap: async function* () {
      yield* records
    },
    close: () => void closed.n++,
  }
}

test("a live tap prints the records it is asked for and closes its link", async () => {
  const h = homeWithNode()
  const out = join(h, "t.jsonl")
  const printed: string[] = []
  const closed = { n: 0 }
  const code = await runDebug(["--type", "call *", "--count", "1", "--out", out, "--json"], {
    env: { H7_HOME: h },
    pair: async () => {},
    connect: async () => fakeLink([rec("link"), rec("in", "call commands.run"), rec("in", "call threads.list")], closed),
    print: (t) => printed.push(t),
  })
  expect(code).toBe(0)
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
  expect(printed).toHaveLength(1)
  expect(printed[0]).toContain(WINDOW)
})
