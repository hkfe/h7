import { expect, test } from "bun:test"
import { existsSync, readFileSync } from "node:fs"

import { ATTACH_ASK, type BugDeps, type LiveReport, runBug } from "../src/bug"
import type { DebugLink, DebugRecord, ServerState, SinceAsk, SinceItem } from "../src/debug"

const NODE = "h7://you/laptop"

const STATE: ServerState = {
  server: { version: "0.6.0-dev", pid: 42, started: 0, home: "/h", node: NODE, tappers: [] },
  clients: [{ address: `${NODE}/client/tui-1`, kind: "client", version: 1, features: [], clientVersion: "0.6.0-dev" }],
}

const SAID: DebugRecord = {
  at: 1,
  kind: "in",
  client: `${NODE}/client/tui-1`,
  name: "call threads.send",
  body: { kind: "call", id: "a", from: `${NODE}/client/tui-1`, to: `${NODE}/thread/3`, payload: { frame: "call", target: "send", body: { text: "my secret plan" } } },
}

interface Seen {
  since: SinceAsk[]
  closed: number
  asked: string[]
  /** What h7-server bug was given: its argv and the --live file as it was. */
  ran?: { argv: string[]; live?: LiveReport }
}

function fake(seen: Seen): DebugLink {
  return {
    clients: async () => STATE.clients,
    state: async () => STATE,
    tap: async function* () {},
    since: async function* (ask: SinceAsk): AsyncIterable<SinceItem> {
      seen.since.push(ask)
      yield { ring: { from: 0, records: 1, bytes: 300, keepMs: 600_000, maxBytes: 64 << 20, lost: 0 } }
      yield { record: SAID }
    },
    close: () => void seen.closed++,
  }
}

function deps(seen: Seen, over: Partial<BugDeps> = {}): BugDeps {
  return {
    env: { H7_HOME: "/nowhere" },
    link: async () => fake(seen),
    terminal: true,
    ask: async (q) => {
      seen.asked.push(q)
      return ""
    },
    run: (argv) => {
      const at = argv.indexOf("--live")
      const file = at >= 0 ? argv[at + 1]! : undefined
      seen.ran = { argv, live: file ? (JSON.parse(readFileSync(file, "utf8")) as LiveReport) : undefined }
      return 0
    },
    note: () => {},
    ...over,
  }
}

const fresh = (): Seen => ({ since: [], closed: 0, asked: [] })

test("h7 bug asks before it attaches the ring, and no is the default", async () => {
  const seen = fresh()
  expect(await runBug(["--with-log"], deps(seen))).toBe(0)
  expect(seen.asked).toEqual([ATTACH_ASK])
  expect(ATTACH_ASK).toBe("Attach the last 10 minutes of debug records (redacted)? [y/N] ")
  // Nothing was read from the ring, and nothing of it handed over.
  expect(seen.since).toEqual([])
  expect(seen.ran?.argv.slice(0, 2)).toEqual(["--with-log", "--live"])
  expect(seen.ran?.live).toEqual({
    server: ["h7-server 0.6.0-dev, up since 1970-01-01T00:00:00.000Z", "client tui-1: tui, wire v1, version 0.6.0-dev"],
  })
  expect(seen.closed).toBe(1)
  // The file goes once h7-server is done with it.
  expect(existsSync(seen.ran!.argv[2]!)).toBe(false)
})

test("without a terminal it never asks and attaches nothing", async () => {
  const seen = fresh()
  const noted: string[] = []
  await runBug([], deps(seen, { terminal: false, note: (t) => noted.push(t) }))
  expect(seen.asked).toEqual([])
  expect(seen.since).toEqual([])
  expect(seen.ran?.live?.records).toBeUndefined()
  expect(noted).toEqual(["h7 bug: no terminal to ask in, so no debug records are attached"])
})

test("yes attaches the ring's records, redacted and without this node's address", async () => {
  const seen = fresh()
  await runBug([], deps(seen, { ask: async () => "y" }))
  expect(seen.since).toEqual([{ ms: 0, includeSelf: false, kinds: ["plugin"] }])
  const live = seen.ran?.live
  expect(live?.ring).toStartWith("the replay ring holds ")
  expect(live?.records).toHaveLength(1)
  const line = live!.records![0]!
  expect(line).not.toContain("my secret plan")
  expect(line).not.toContain(NODE)
  expect(JSON.parse(line)).toMatchObject({ kind: "in", client: "h7://<node>/client/tui-1", body: { redacted: true } })
})

test("with no server running the report has no live section", async () => {
  const seen = fresh()
  const noted: string[] = []
  await runBug(["--out", "r.md"], deps(seen, { link: async () => "h7-server is not running", note: (t) => noted.push(t) }))
  expect(seen.ran?.argv).toEqual(["--out", "r.md"])
  expect(seen.asked).toEqual([])
  expect(noted[0]).toContain("no live section")
})

test("--list asks the server nothing", async () => {
  const seen = fresh()
  let linked = false
  await runBug(["--list"], deps(seen, { link: async () => ((linked = true), fake(seen)) }))
  expect(linked).toBe(false)
  expect(seen.ran?.argv).toEqual(["--list"])
})

test("--help, an unknown flag or a missing value go straight to h7-server", async () => {
  for (const argv of [["--help"], ["-h"], ["--bogus"], ["--crash"], ["--with-log", "--out"]]) {
    const seen = fresh()
    let linked = false
    await runBug(argv, deps(seen, { link: async () => ((linked = true), fake(seen)) }))
    expect(linked).toBe(false)
    expect(seen.asked).toEqual([])
    expect(seen.ran?.argv).toEqual(argv)
  }
})

test("--issue never offers the ring", async () => {
  const seen = fresh()
  const noted: string[] = []
  await runBug(["--issue"], deps(seen, { ask: async () => "y", note: (t) => noted.push(t) }))
  expect(seen.asked).toEqual([])
  expect(seen.since).toEqual([])
  expect(seen.ran?.live?.server).toHaveLength(2)
  expect(seen.ran?.live?.records).toBeUndefined()
  expect(noted).toEqual(["h7 bug: --issue files the report in public, so no debug records are attached"])
})

test("a plugin entry's fault is left out of the records", async () => {
  const seen = fresh()
  const entry: DebugRecord = {
    at: 2,
    kind: "plugin",
    client: `${NODE}/plugin/notes`,
    name: "notes on_send",
    body: { plugin: "notes", entry: "on_send", name: "on_send", us: 310, outcome: "error", fault: "bad arg: my secret plan" },
  }
  const link: DebugLink = {
    ...fake(seen),
    since: async function* (): AsyncIterable<SinceItem> {
      yield { record: entry }
    },
  }
  await runBug([], deps(seen, { link: async () => link, ask: async () => "y" }))
  const line = seen.ran!.live!.records![0]!
  expect(line).not.toContain("my secret plan")
  expect(JSON.parse(line)).toMatchObject({ kind: "plugin", body: { outcome: "error", us: 310, fault: "<left out>" } })
})
