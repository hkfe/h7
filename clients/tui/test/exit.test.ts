// The launcher's exit status (error codes spec 16): its own failures are
// coded and exit with their class's status; a program it runs passes its
// status through, and Ctrl+C is 130.

import { expect, test } from "bun:test"
import { Codes, H7Error } from "@h7/client"

import { childStatus, codedLines, crashed, exitStatus, fail, INTERRUPTED } from "../src/exit"
import { runUpdate } from "../src/update"

test("each launcher code exits with its class's status", () => {
  expect(exitStatus(Codes.CLIENT_NO_PYTHON)).toBe(5)
  expect(exitStatus(Codes.CLIENT_NO_UPDATER)).toBe(5)
  expect(exitStatus(Codes.CLIENT_SPAWN_FAILED)).toBe(5)
  expect(exitStatus(Codes.CLIENT_CRASHED)).toBe(1)
  // h7/cancelled ends a run the person stopped; a code this client does not know is a bug.
  expect(exitStatus(Codes.CANCELLED)).toBe(INTERRUPTED)
  expect(exitStatus("h7/no_such_code")).toBe(1)
  expect(exitStatus(Codes.BAD_ARGUMENT)).toBe(2)
})

test("a launcher failure prints as h7-server prints one: message and code, then next", () => {
  const said: string[] = []
  expect(fail(Codes.CLIENT_NO_PYTHON, "h7: no Python", (t) => void said.push(t))).toBe(5)
  expect(said).toEqual(["h7: no Python: h7/client_no_python", "  next:   install Python 3.9 or later and put it on PATH"])
  expect(codedLines("h7: x", Codes.CLIENT_CRASHED, "")).toEqual(["h7: x: h7/client_crashed"])
})

test("a child's status passes through; Ctrl+C is 130", () => {
  expect(childStatus({ status: 0, signal: null })).toBe(0)
  expect(childStatus({ status: 7, signal: null })).toBe(7)
  expect(childStatus({ status: null, signal: "SIGINT" })).toBe(130)
  // Windows says Ctrl+C with STATUS_CONTROL_C_EXIT.
  expect(childStatus({ status: 0xc000013a, signal: null })).toBe(130)
  expect(childStatus({ status: null, signal: "SIGTERM" })).toBe(143)
})

test("an error at the top level is h7/client_crashed, unless a coded error caused it", () => {
  expect(crashed(new Error("boom"))).toEqual({ lines: ["h7: boom: h7/client_crashed", "  next:   it is a bug in H7; h7 bug reports it"], status: 1 })
  const refused = new H7Error("h7/wire_not_admitted", "not admitted", { next: "pair this client" })
  const linked = crashed(new Error("could not reach h7-server at pipe:x", { cause: refused }))
  expect(linked.lines).toEqual(["h7: could not reach h7-server at pipe:x: h7/wire_not_admitted", "  next:   pair this client"])
  expect(linked.status).toBe(exitStatus("h7/wire_not_admitted"))
  // A refusal's text that already ends in its next step does not say it twice.
  expect(crashed(new Error("not admitted\npair this client", { cause: refused })).lines).toEqual(["h7: not admitted\npair this client: h7/wire_not_admitted"])
})

test("h7 update: no Python, no updater and a Python that cannot start are coded; the updater's status passes through", () => {
  const python = { program: "py", args: ["-3"] }
  const said: string[] = []
  const err = (t: string) => void said.push(t)
  expect(runUpdate([], {}, "/x/h7", { err, findPython: () => undefined })).toBe(5)
  expect(said[0]).toEndWith(": h7/client_no_python")
  expect(runUpdate([], {}, "/x/h7", { err, findPython: () => python, updater: () => undefined })).toBe(5)
  expect(said.some((l) => l.endsWith(": h7/client_no_updater"))).toBe(true)
  const spawnError = () => ({ status: null, signal: null, error: new Error("ENOENT") })
  expect(runUpdate([], {}, "/x/h7", { err, findPython: () => python, updater: () => "/up", spawn: spawnError })).toBe(5)
  expect(said.some((l) => l.endsWith(": h7/client_spawn_failed"))).toBe(true)
  expect(runUpdate([], {}, "/x/h7", { err, findPython: () => python, updater: () => "/up", spawn: () => ({ status: 3, signal: null, error: undefined }) })).toBe(3)
  expect(runUpdate([], {}, "/x/h7", { err, findPython: () => python, updater: () => "/up", spawn: () => ({ status: null, signal: "SIGINT", error: undefined }) })).toBe(130)
})
