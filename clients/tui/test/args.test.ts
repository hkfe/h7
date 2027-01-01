import { expect, test } from "bun:test"

import { parseArgs, USAGE } from "../src/args"

test("the command line", () => {
  expect(parseArgs([])).toEqual({ kind: "run", pick: false, continueNewest: false, resume: undefined })
  expect(parseArgs(["--resume", "abc"])).toMatchObject({ resume: "abc", pick: false })
  expect(parseArgs(["--resume"])).toMatchObject({ resume: undefined, pick: true })
  expect(parseArgs(["--resume="])).toMatchObject({ resume: undefined, pick: true })
  expect(parseArgs(["-c"])).toMatchObject({ continueNewest: true })
  expect(parseArgs(["--continue"])).toMatchObject({ continueNewest: true })
  expect(parseArgs(["stop"])).toEqual({ kind: "stop" })
  expect(parseArgs(["stop", "--when-idle"])).toEqual({ kind: "stop", whenIdle: true })
  expect(parseArgs(["stop", "--when-idle", "--update", "0.5.1"])).toEqual({ kind: "stop", whenIdle: true, update: "0.5.1" })
  expect(() => parseArgs(["stop", "--update"])).toThrow("--update takes a version")
  expect(() => parseArgs(["stop", "--update", "0.5.1"])).toThrow("--update goes with --when-idle")
  expect(() => parseArgs(["stop", "now"])).toThrow("unknown argument")
  expect(parseArgs(["-V"])).toEqual({ kind: "version" })
  expect(parseArgs(["plugin", "install", "x", "--force"])).toEqual({ kind: "plugin", argv: ["install", "x", "--force"] })
  expect(parseArgs(["plugin"])).toEqual({ kind: "plugin", argv: [] })
  expect(parseArgs(["bug"])).toEqual({ kind: "bug", argv: [] })
  expect(parseArgs(["bug", "--crash", "x", "--with-log"])).toEqual({ kind: "bug", argv: ["--crash", "x", "--with-log"] })
  expect(parseArgs(["account", "add", "codex", "Work", "--", "--device-auth"])).toEqual({ kind: "account", argv: ["add", "codex", "Work", "--", "--device-auth"] })
  expect(parseArgs(["explain", "h7/busy"])).toEqual({ kind: "explain", argv: ["h7/busy"] })
  expect(parseArgs(["explain", "--list", "wire", "--json"])).toEqual({ kind: "explain", argv: ["--list", "wire", "--json"] })
  expect(parseArgs(["debug"])).toEqual({ kind: "debug", argv: [] })
  expect(parseArgs(["debug", "--session", "s1-2", "--out", "t.jsonl"])).toEqual({ kind: "debug", argv: ["--session", "s1-2", "--out", "t.jsonl"] })
  expect(parseArgs(["dev", "--name", "x"])).toEqual({ kind: "dev", argv: ["--name", "x"] })
  expect(parseArgs(["update"])).toEqual({ kind: "update", argv: [] })
  expect(parseArgs(["update", "--check"])).toEqual({ kind: "update", argv: ["--check"] })
  expect(() => parseArgs(["--nope"])).toThrow("unknown argument")
})

test("the usage names h7 explain", () => {
  expect(USAGE).toContain("h7 explain CODE")
})

test("the usage lists every h7 plugin command h7-server runs, and dev", () => {
  expect(USAGE).toContain("h7 plugin <list|install|update|pin|unpin|rollback|remove|reload|log|health|search|info|dev|fork> ...")
  expect(parseArgs(["plugin", "dev", "my-plugin"])).toEqual({ kind: "plugin", argv: ["dev", "my-plugin"] })
})
