import { afterEach, expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync, rmSync, statSync, utimesSync, writeFileSync, writeSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { DIR, KEEP, crashHandler, crashId, crashOf, renameHeld, writeCrash } from "../src/crash"

const temps: string[] = []
const temp = () => {
  const dir = mkdtempSync(join(tmpdir(), "h7-crash-"))
  temps.push(dir)
  return dir
}
afterEach(() => {
  for (const dir of temps.splice(0)) rmSync(dir, { recursive: true, force: true })
})

// The server's record (server/h7-server/src/crash.rs `Crash`), field by field.
const FIELDS = [
  "v", "id", "at", "component", "kind", "recovered", "version", "protocol",
  "os", "arch", "thread", "message", "location", "backtrace",
]

test("a record has the server's fields and types", () => {
  const crash = crashOf(new TypeError("boom"), new Date(Date.UTC(2026, 11, 18, 4, 5, 6, 789)))
  expect(Object.keys(crash).sort()).toEqual([...FIELDS].sort())
  expect(crash).toMatchObject({ v: 1, component: "tui", kind: "uncaught", recovered: false, thread: null })
  expect(crash.at).toBe("2026-12-18T04:05:06Z")
  expect(crash.id).toMatch(/^20261218T040506Z-789000000-\d{10}-\d{6}$/)
  expect(crash.message).toBe("TypeError: boom")
  expect(crash.backtrace.length).toBeGreaterThan(0)
  expect(crash.backtrace.every((l) => l.startsWith("at "))).toBe(true)
  expect(crash.location).toMatch(/:\d+:\d+$/)
  expect(typeof crash.protocol).toBe("number")
  expect(["windows", "macos", "linux"]).toContain(crash.os)
})

test("half a surrogate pair is written as JSON any reader takes", () => {
  const home = temp()
  const path = writeCrash(home, crashOf(new Error("cut \uD83D text"), new Date(0)))
  const text = readFileSync(path, "utf8")
  expect(text).not.toContain("\\ud83d")
  expect(JSON.parse(text).message).toBe("Error: cut \uFFFD text")
})

test("a location keeps a path with spaces", () => {
  const error = new Error("x")
  error.stack = "Error: x\n    at f (C:\\Program Files\\H7\\main.ts:4:2)\n    at C:\\Program Files\\H7\\a.ts:1:1"
  expect(crashOf(error, new Date(0)).location).toBe("C:\\Program Files\\H7\\main.ts:4:2")
  error.stack = "Error: x\n    at /opt/my h7/a.ts:1:1"
  expect(crashOf(error, new Date(0)).location).toBe("/opt/my h7/a.ts:1:1")
})

test("anything thrown is recorded, not only errors", () => {
  const crash = crashOf("a string", new Date(0))
  expect(crash.message).toBe("thrown: a string")
  expect(crash.backtrace).toEqual([])
  expect(crash.location).toBeNull()
  // Not even printable.
  expect(crashOf(Object.create(null), new Date(0)).message).toBe("thrown: an unprintable object")
})

test("ids are unique and sort in time order", () => {
  const at = new Date(Date.UTC(2026, 0, 2, 3, 4, 5, 6))
  const ids = [crashId(at), crashId(at), crashId(at, 1, 500), crashId(new Date(at.getTime() + 1)), crashId(new Date(at.getTime() + 1000))]
  expect(new Set(ids).size).toBe(5)
  expect([...ids].sort()).toEqual(ids)
  expect(ids[0]).toMatch(/^\d{8}T\d{6}Z-\d{9}-\d{10}-\d{6,}$/)
})

// KEEP + 4 records, each fsynced: on a disk that other work keeps busy one
// fsync can take a few hundred ms, and 24 of them add up to more than
// bun's default 5 s.
test("a record is a new private file, and the newest are kept", () => {
  const home = temp()
  const dir = join(home, DIR)
  const first = writeCrash(home, crashOf(new Error("first"), new Date(Date.UTC(2020, 0, 1))))
  expect(JSON.parse(readFileSync(first, "utf8")).message).toBe("Error: first")
  if (process.platform !== "win32") expect(statSync(first).mode & 0o777).toBe(0o600)
  // Never over another.
  const again = JSON.parse(readFileSync(first, "utf8"))
  expect(() => writeCrash(home, again)).toThrow()
  // Files that are not records stay; records of both components count.
  writeFileSync(join(dir, "notes.txt"), "mine")
  // Looks like a record, is not one of ours: stays.
  writeFileSync(join(dir, "server-20000101Tx.json"), "{}")
  writeFileSync(join(dir, "server-20210101T000000Z-000000000-0000000001-000000.json"), "{}")
  for (let i = 0; i < KEEP + 3; i++) writeCrash(home, crashOf(new Error(`e${i}`), new Date(Date.UTC(2022, 0, 1, 0, 0, i))))
  const left = readdirSync(dir)
  expect(left).toContain("notes.txt")
  expect(left).toContain("server-20000101Tx.json")
  expect(left.filter((n) => n.endsWith(".json")).length).toBe(KEEP + 1)
  expect(left.some((n) => n.startsWith("server-2021"))).toBe(false)
  expect(left).not.toContain(first.split(/[\\/]/).pop())
}, 30_000)

test("a write that fails partway leaves no broken record", () => {
  const home = temp()
  const dir = join(home, DIR)
  let calls = 0
  // Some bytes go, then the disk is full.
  const full = ((fd: number, bytes: Buffer, offset: number) => {
    if (++calls > 1) throw Object.assign(new Error("ENOSPC: no space left on device"), { code: "ENOSPC" })
    return writeSync(fd, bytes, offset, 5)
  }) as typeof writeSync
  expect(() => writeCrash(home, crashOf(new Error("lost"), new Date(Date.UTC(2022, 0, 1))), full)).toThrow("ENOSPC")
  expect(readdirSync(dir)).toEqual([])
})

test("a record is written whole to a temporary file, never in place", () => {
  const home = temp()
  const dir = join(home, DIR)
  const crash = crashOf(new Error("whole"), new Date(Date.UTC(2022, 0, 1)))
  const path = join(dir, `tui-${crash.id}.json`)
  let seen = -1
  // A writer killed here would leave only the empty reservation, which counts for nothing.
  const watch = ((fd: number, bytes: Buffer, offset: number) => {
    seen = statSync(path).size
    return writeSync(fd, bytes, offset)
  }) as typeof writeSync
  expect(writeCrash(home, crash, watch)).toBe(path)
  expect(seen).toBe(0)
  expect(JSON.parse(readFileSync(path, "utf8")).message).toBe("Error: whole")
  expect(readdirSync(dir)).toEqual([`tui-${crash.id}.json`])
})

test("on Windows a rename held up by another program is tried again", () => {
  const home = temp()
  const dir = join(home, DIR)
  const crash = crashOf(new Error("held"), new Date(Date.UTC(2022, 0, 1)))
  let tries = 0
  // An antivirus has the file open for the first two tries.
  const held = ((from: string, to: string) => {
    if (++tries <= 2) throw Object.assign(new Error("EPERM: operation not permitted"), { code: "EPERM" })
    renameSync(from, to)
  }) as typeof renameSync
  const path = writeCrash(home, crash, writeSync, (from, to) => renameHeld(from, to, held, true))
  expect(tries).toBe(3)
  expect(JSON.parse(readFileSync(path, "utf8")).message).toBe("Error: held")
  expect(readdirSync(dir)).toEqual([`tui-${crash.id}.json`])
  // Elsewhere, or another error, is not tried again.
  tries = 0
  expect(() => renameHeld("a", "b", held, false)).toThrow("EPERM")
  expect(tries).toBe(1)
  const gone = (() => {
    tries++
    throw Object.assign(new Error("ENOENT: no such file"), { code: "ENOENT" })
  }) as typeof renameSync
  tries = 0
  expect(() => renameHeld("a", "b", gone, true)).toThrow("ENOENT")
  expect(tries).toBe(1)
})

test("a temporary record a killed writer left goes once it is old", () => {
  const home = temp()
  const dir = join(home, DIR)
  mkdirSync(dir, { recursive: true })
  const old = "tui-20220101T000000Z-000000000-0000000001-000000.json.1-0.tmp"
  const young = "tui-20220101T000000Z-000000000-0000000002-000000.json.2-0.tmp"
  const theirs = "server-20220101T000000Z-000000000-0000000003-000000.json.3-0.tmp"
  for (const name of [old, young, theirs]) writeFileSync(join(dir, name), "{")
  const hourAgo = new Date(Date.now() - 3_600_000)
  utimesSync(join(dir, old), hourAgo, hourAgo)
  utimesSync(join(dir, theirs), hourAgo, hourAgo)
  writeCrash(home, crashOf(new Error("now"), new Date(Date.UTC(2022, 0, 2))))
  const left = readdirSync(dir)
  expect(left).not.toContain(old)
  expect(left).toContain(young)
  expect(left).toContain(theirs)
})

test("empty reservations do not count toward the records kept", () => {
  const home = temp()
  const dir = join(home, DIR)
  const at = (i: number) => new Date(Date.UTC(2022, 0, 1, 0, 0, i))
  for (let i = 0; i < KEEP; i++) writeCrash(home, crashOf(new Error(`e${i}`), at(i)))
  // Writers killed or still at work: reserved, nothing written yet.
  const reserved = [
    "server-20230101T000000Z-000000000-0000000001-000000.json",
    "tui-20230101T000000Z-000000000-0000000002-000000.json",
  ]
  for (const name of reserved) writeFileSync(join(dir, name), "")
  writeCrash(home, crashOf(new Error("newest"), at(KEEP)))
  const left = readdirSync(dir)
  // Only the oldest real record goes; the reservations stay.
  expect(left.length).toBe(KEEP + reserved.length)
  for (const name of reserved) expect(left).toContain(name)
  const messages = left
    .filter((n) => !reserved.includes(n))
    .map((n) => JSON.parse(readFileSync(join(dir, n), "utf8")).message)
  expect(messages).not.toContain("Error: e0")
  expect(messages).toContain("Error: e1")
})

test("an uncaught error is recorded, the terminal put back, and the window exits 1, once", async () => {
  const home = temp()
  const said: string[] = []
  const steps: string[] = []
  const handle = crashHandler(() => home, {
    restore: async () => void steps.push("restore"),
    exit: (code) => void steps.push(`exit ${code}`),
    stderr: (text) => void said.push(text),
  })
  await handle(new Error("nobody caught me"))
  await handle(new Error("while leaving"))
  expect(steps).toEqual(["restore", "exit 1"])
  const records = readdirSync(join(home, DIR))
  expect(records.length).toBe(1)
  expect(records[0]).toMatch(/^tui-\d{8}T\d{6}Z-.*\.json$/)
  expect(said.join("")).toContain("nobody caught me")
  expect(said.join("")).toContain("h7 bug")
})

test("the terminal is put back before anything is said", async () => {
  const home = temp()
  const steps: string[] = []
  const handle = crashHandler(() => home, {
    restore: async () => void steps.push("restore"),
    exit: (code) => void steps.push(`exit ${code}`),
    stderr: () => void steps.push("say"),
  })
  await handle(new Error("x"))
  expect(steps[0]).toBe("restore")
  expect(steps.at(-1)).toBe("exit 1")
})

test("the window exits 1 even when nothing else works", async () => {
  const steps: string[] = []
  const handle = crashHandler(() => { throw new Error("no home") }, {
    restore: async () => { throw new Error("no terminal") },
    exit: (code) => void steps.push(`exit ${code}`),
    stderr: () => { throw new Error("no stderr") },
  })
  await handle(Object.create(null))
  expect(steps).toEqual(["exit 1"])
})

test("a crash that cannot be recorded still puts the terminal back", async () => {
  const home = join(temp(), "file")
  writeFileSync(home, "not a folder")
  const said: string[] = []
  const steps: string[] = []
  const handle = crashHandler(() => home, {
    restore: async () => void steps.push("restore"),
    exit: (code) => void steps.push(`exit ${code}`),
    stderr: (text) => void said.push(text),
  })
  await handle(new Error("x"))
  expect(steps).toEqual(["restore", "exit 1"])
  expect(said.join("")).toContain("could not record the crash")
  expect(said.join("")).not.toContain("h7 bug")
})

test("what was typed and not sent is said after the terminal is back", async () => {
  const home = temp()
  const steps: string[] = []
  const handle = crashHandler(() => home, {
    restore: async () => void steps.push("restore"),
    exit: (code) => void steps.push(`exit ${code}`),
    stderr: (text) => void steps.push(text),
    unsent: () => "[/w/s1]\nhalf a thought",
  })
  await handle(new Error("x"))
  expect(steps[0]).toBe("restore")
  expect(steps).toContain("h7: not sent:\n[/w/s1]\nhalf a thought\n")
  expect(steps.at(-1)).toBe("exit 1")
})
