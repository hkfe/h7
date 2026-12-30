import { afterAll, expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { checkServer, filesIn, must, mustAnswer, output } from "./shared"

const folder = mkdtempSync(join(tmpdir(), "h7-shared-"))
afterAll(() => rmSync(folder, { recursive: true, force: true }))

test("files are listed by their paths from the folder", () => {
  mkdirSync(join(folder, "b", "c"), { recursive: true })
  writeFileSync(join(folder, "b", "c", "d"), "")
  writeFileSync(join(folder, "a"), "")
  expect(filesIn(folder)).toEqual(["a", "b/c/d"])
})

test("all problems are told at once, and none is no error", () => {
  must([], "H7.app")
  expect(() => must(["one", "two"], "H7.app")).toThrow("H7.app:\n- one\n- two")
})

test("a command that fails is told with what it said, unless it may fail", () => {
  const fail = ["-e", "console.error('why'); process.exit(3)"]
  expect(() => output(process.execPath, fail)).toThrow(/failed \(3\):\nwhy/)
  expect(output(process.execPath, fail, { mayFail: true })).toBe("why")
  expect(() => output(join(folder, "none"), [], { mayFail: true })).toThrow("cannot run ")
})

test("a program that is no h7-server of the version is refused", () => {
  expect(() => checkServer(process.execPath, "1.2.3")).toThrow('not "h7-server 1.2.3"')
})

test("a testkit build is refused, and a right server is not", () => {
  checkServer("h7-server", "1.2.3", () => "h7-server 1.2.3")
  // A build that knows its commit names it.
  checkServer("h7-server", "1.2.3-dev", () => "h7-server 1.2.3-dev+cf747ae")
  expect(() => checkServer("h7-server", "1.2.3", () => "h7-server 1.2.3-dev+cf747ae")).toThrow("-dev")
  expect(() => checkServer("h7-server", "1.2.3", () => "h7-server 1.2.3+testkit")).toThrow("+testkit")
  expect(() => checkServer("h7-server", "1.2.3", () => "h7-server 1.2.3+cf747ae+testkit")).toThrow("+testkit")
})

test("a home without a server does not answer", async () => {
  await expect(mustAnswer(join(folder, "home"), "the window closed")).rejects.toThrow("any more after the window closed")
})
