// Starting the server when nothing listens (src/connection/start.ts), as
// the window's first link does.

import { describe, expect, test } from "bun:test"
import { mkdtempSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { MockServer } from "../mock/server"
import { connectError, connectOrStart, START_TIMEOUT_MS, startDetached } from "../src/connection/start"
import { demo, waitFor } from "./helpers"

test("startup starts the server when nothing listens, then retries", async () => {
  const server = new MockServer(demo)
  let started = ""
  const client = await connectOrStart({
    address: "mem:mock",
    server: "/bin/h7-server",
    connect: () => server.connect(),
    start: (path) => {
      started = path
      void server.listen()
    },
  })
  try {
    expect(started).toBe("/bin/h7-server")
    expect(client.serverVersion).toBe("0.1.0-mock")
  } finally {
    client.close()
    await server.close()
  }
})

test("startup waits longer than a new server waits for the old one to let go", () => {
  // h7-server's lock::WAIT is 15 s.
  expect(START_TIMEOUT_MS).toBeGreaterThan(15_000)
})

test("startup stops waiting as soon as the started server exits", async () => {
  const began = Date.now()
  const error = await connectOrStart({ address: "mem:none", connect: () => Promise.reject(Object.assign(new Error("connect ENOENT"), { code: "ENOENT" })), start: () => ({ exited: () => "it exited with code 3" }) }).catch((e) => e)
  expect(String(error)).toContain("it exited with code 3")
  expect(Date.now() - began).toBeLessThan(2000)
})

test("startup gives up after the timeout", async () => {
  const error = await connectOrStart({ address: "mem:none", connect: () => Promise.reject(Object.assign(new Error("connect ENOENT"), { code: "ENOENT" })), timeoutMs: 300, start: () => {} }).catch((e) => e)
  expect(String(error)).toContain("could not reach h7-server")
})

describe("starting the server", () => {
  // A server that failed at once (a bad config.toml) was only seen as
  // `connect ENOENT` after the whole wait, its reason in a log nobody read.
  test("a server that exits says so at once, with its log's last line", async () => {
    const rows: [string, string][] = [
      // 0.6's tracing lines (`<home>/logs/server.log`).
      [
        "2026-12-25T10:00:00.000001Z  INFO h7_server_06: h7-server 0.6.0 listening\n2026-12-25T10:00:01.000002Z ERROR h7_server_06: cannot read the config: bad toml\n",
        "it exited with code 1: ERROR h7_server_06: cannot read the config: bad toml",
      ],
      ["1700000000 h7-server 0.1 listening\n1700000001 cannot read the config: bad toml\n", "it exited with code 1: cannot read the config: bad toml"],
    ]
    for (const [lines, said] of rows) {
      const log = join(mkdtempSync(join(tmpdir(), "h7-test-")), "server.log")
      writeFileSync(log, lines)
      const began = Date.now()
      const error = await connectOrStart({
        address: "mem:none",
        connect: () => Promise.reject(Object.assign(new Error("connect ENOENT"), { code: "ENOENT" })),
        log,
        timeoutMs: 10_000,
        start: () => ({ exited: () => "it exited with code 1" }),
      }).catch((e) => e)
      expect(String(error)).toContain(said)
      expect(String(error)).toContain(log)
      expect(Date.now() - began).toBeLessThan(5000)
    }
  })

  // A spawn error was an 'error' event nobody listened to: an uncaught
  // exception. A bare name was refused though PATH has it.
  test("a server that cannot be spawned is a failed start, not a crash; a bare name is looked up", async () => {
    const started = startDetached("h7-no-such-server-for-tests")
    await waitFor(() => started.exited() !== undefined, "the failed start")
    expect(started.exited()).toMatch(/cannot start h7-no-such-server-for-tests|exited/)
    expect(() => startDetached(join(tmpdir(), "h7-missing", "h7-server"))).toThrow("not found")
  })

  // A pipe held by an elevated server gave a bare EPERM.
  test("a pipe the window may not open says an elevated server holds it", () => {
    const denied = Object.assign(new Error("connect EPERM"), { code: "EPERM" })
    expect(connectError(denied, "\\\\.\\pipe\\h7-x").message).toContain("started as administrator")
    const other = Object.assign(new Error("boom"), { code: "EPIPE" })
    expect(connectError(other, "x")).toBe(other)
  })
})
