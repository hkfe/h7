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
  expect(parseArgs(["-V"])).toEqual({ kind: "version" })
  expect(parseArgs(["plugin", "install", "x", "--force"])).toEqual({ kind: "plugin", argv: ["install", "x", "--force"] })
  expect(parseArgs(["plugin"])).toEqual({ kind: "plugin", argv: [] })
  expect(parseArgs(["bug"])).toEqual({ kind: "bug", argv: [] })
  expect(parseArgs(["bug", "--crash", "x", "--with-log"])).toEqual({ kind: "bug", argv: ["--crash", "x", "--with-log"] })
  expect(parseArgs(["debug"])).toEqual({ kind: "debug", argv: [] })
  expect(parseArgs(["debug", "--session", "s1-2", "--out", "t.jsonl"])).toEqual({ kind: "debug", argv: ["--session", "s1-2", "--out", "t.jsonl"] })
  expect(parseArgs(["dev", "--name", "x"])).toEqual({ kind: "dev", argv: ["--name", "x"] })
  expect(parseArgs(["update"])).toEqual({ kind: "update", argv: [] })
  expect(parseArgs(["update", "--check"])).toEqual({ kind: "update", argv: ["--check"] })
  expect(() => parseArgs(["--nope"])).toThrow("unknown argument")
})

test("the usage lists every h7 plugin command h7-server runs", () => {
  expect(USAGE).toContain("h7 plugin <search|info|install|update|remove|list|reset-defaults|tools> ...")
})
