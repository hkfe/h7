import { afterEach, expect, test } from "bun:test"
import { mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { DIR, KEEP, crashHandler, crashId, crashOf, writeCrash } from "../src/crash"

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

test("anything thrown is recorded, not only errors", () => {
  const crash = crashOf("a string", new Date(0))
  expect(crash.message).toBe("thrown: a string")
  expect(crash.backtrace).toEqual([])
  expect(crash.location).toBeNull()
})

test("ids are unique and sort in time order", () => {
  const at = new Date(Date.UTC(2026, 0, 2, 3, 4, 5, 6))
  const ids = [crashId(at), crashId(at), crashId(new Date(at.getTime() + 1))]
  expect(new Set(ids).size).toBe(3)
  expect([...ids].sort()).toEqual(ids)
})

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
  writeFileSync(join(dir, "server-20210101T000000Z-000000000-0000000001-000000.json"), "{}")
  for (let i = 0; i < KEEP + 3; i++) writeCrash(home, crashOf(new Error(`e${i}`), new Date(Date.UTC(2022, 0, 1, 0, 0, i))))
  const left = readdirSync(dir)
  expect(left).toContain("notes.txt")
  expect(left.filter((n) => n.endsWith(".json")).length).toBe(KEEP)
  expect(left.some((n) => n.startsWith("server-2021"))).toBe(false)
  expect(left).not.toContain(first.split(/[\\/]/).pop())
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
