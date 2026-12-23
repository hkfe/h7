import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import { BUILTINS, claudeText } from "../mock/server"
import { filter, parseCommand, query, tag, toClaude } from "../src/state/menu"
import { exactAt, exactOnly, fitTag, grouped } from "../src/ui/menu"
import type { Command } from "../src/protocol"

const command = (name: string, source: Command["source"], extra: Partial<Command> = {}): Command => ({
  name,
  description: "does things",
  source,
  runs: true,
  ...extra,
})

test("every entry says where it comes from", () => {
  const all = [
    command("quit", "h7"),
    command("hello", "script", { detail: "hello.luau" }),
    command("compact", "claude"),
    command("tidy", "skill", { detail: "user" }),
    command("commit", "user"),
    command("deploy", "project"),
    command("acme:lint", "plugin"),
  ]
  expect(all.map((c) => tag(c, all))).toEqual([
    "h7",
    "script · hello.luau",
    "claude",
    "skill · user",
    "user",
    "project",
    "plugin",
  ])
})

test("a shared name lists both and marks the one that runs", () => {
  const all = [
    command("clear", "h7"),
    command("clear", "claude", { runs: false }),
    command("review", "skill", { detail: "user" }),
    command("review", "project", { runs: false }),
    command("model", "h7"),
  ]
  expect(all.map((c) => tag(c, all))).toEqual([
    "h7 · runs",
    "claude · shadowed",
    "skill · user · runs",
    "project · shadowed",
    "h7",
  ])
})

// #684: a plugin's /usage took the name of Claude Code's, which could not be
// reached. The server lists Claude's as /claude:usage, with what it sends.
test("a row the server gave a claude: name says what it sends; a real claude: skill does not", () => {
  const all = [
    command("clear", "h7"),
    command("usage", "script", { detail: "usage" }),
    command("clear", "claude", { runs: false }),
    command("claude:usage", "claude", { sends: "usage" }),
    command("claude:lint", "skill", { detail: "user" }),
    command("claude:x", "plugin"),
  ]
  expect(all.map((c) => tag(c, all))).toEqual([
    "h7 · runs",
    "script · usage",
    "claude · shadowed",
    "claude · sends /usage",
    "skill · user",
    "plugin",
  ])
})

// An older server gives no claude: names: Claude's row under a plugin's is picked instead.
test("from an older server, a Claude command a plugin's takes is reached by picking it; one H7's takes is not", () => {
  const all = [
    command("clear", "h7"),
    command("usage", "script", { detail: "usage" }),
    command("clear", "claude", { runs: false }),
    command("usage", "claude", { runs: false }),
  ]
  expect(all.map((c) => toClaude(c, all, true))).toEqual([false, false, false, true])
  expect(all.map((c) => toClaude(c, all, false))).toEqual([false, false, false, false])
  expect(all.map((c) => tag(c, all, true))).toEqual(["h7 · runs", "script · usage · runs", "claude · shadowed", "claude · pick to run"])
})

test("the menu shows only while typing the first word", () => {
  expect(query("/mo")).toBe("mo")
  expect(query("/")).toBe("")
  expect(query("/model haiku")).toBeUndefined()
  expect(query("hello")).toBeUndefined()
})

test("filter puts prefix matches first", () => {
  const all = [...BUILTINS, command("commit-model", "user")]
  expect(filter(all, "MOD").map((c) => c.name)).toEqual(["model", "mode", "commit-model"])
})

test("a command line splits into name and args", () => {
  expect(parseCommand("/model  haiku ")).toEqual({ name: "model", args: "haiku" })
  expect(parseCommand("/help")).toEqual({ name: "help", args: "" })
  expect(parseCommand("/rename a\nb")).toEqual({ name: "rename", args: "a\nb" })
  expect(parseCommand("hello")).toBeUndefined()
  expect(parseCommand("/")).toBeUndefined()
})

test("a name typed in full is highlighted first, even after a longer one or in a later group", () => {
  const all = [command("model", "plugin"), command("mode", "plugin"), command("foo-bar", "skill"), command("foo", "claude")]
  const mode = grouped(filter(all, "mode"), "mode")
  expect(mode.map((c) => c.name)).toEqual(["mode", "model"])
  expect(exactAt(mode, "mode")).toBe(0)
  const foo = grouped(filter(all, "foo"), "foo")
  expect(foo.map((c) => c.name)).toEqual(["foo-bar", "foo"])
  expect(exactAt(foo, "FOO")).toBe(1)
  expect(exactAt(foo, "fo")).toBe(0)
  // The same case first: the server tells these apart.
  const both = [command("claude:Review", "plugin"), command("claude:review", "skill")]
  expect(exactAt(both, "claude:review")).toBe(1)
  expect(exactOnly(both, "claude:review")).toBe(1)
  // Only the same case is picked with none highlighted: the server sends
  // `/claude:review` to Claude, not to a script named `claude:Review`.
  expect(exactOnly(both, "claude:REVIEW")).toBe(-1)
  expect(exactOnly([command("claude:Review", "script")], "claude:review")).toBe(-1)
})

test("a tag too wide for the row gives way to the name", () => {
  const full = "skill · project · sends /security-review"
  expect(fitTag(full, 60)).toBe(full)
  expect(fitTag(full, 20)).toBe("sends /security-rev…")
  expect(fitTag(full, 0)).toBe("")
})

test("a server's row marked to be picked is picked, whether or not the server is older", () => {
  const all = [
    command("usage", "script"),
    command("usage", "claude", { runs: false, sends: "usage" }),
    command("claude:usage", "skill"),
  ]
  expect(all.map((c) => toClaude(c, all, false))).toEqual([false, true, false])
  expect(all.map((c) => tag(c, all))).toEqual(["script · runs", "claude · pick to run", "skill"])
})

// The mock stands in for h7-server: its built-ins are the server's, so a
// claude: name it refuses or sends on is the one the server would.
test("the mock's built-ins are h7-server's: builtin.luau's, /plugin and /info", () => {
  const server = join(import.meta.dir, "..", "..", "..", "server", "h7-server", "src")
  const luau = readFileSync(join(server, "builtin.luau"), "utf8")
  const names = [...luau.matchAll(/h7\.command\("([^"]+)"/g)].map((m) => m[1]!)
  const requests = readFileSync(join(server, "requests.rs"), "utf8")
  const plugin = /const PLUGIN: &str = "([^"]+)"/.exec(requests)?.[1] ?? ""
  const info = /const INFO: &str = "([^"]+)"/.exec(requests)?.[1] ?? ""
  expect(BUILTINS.filter((c) => c.source === "h7").map((c) => c.name)).toEqual([...names, plugin, info])
  expect(claudeText("/claude:version", BUILTINS)).toEqual({ error: "/claude:version: H7's /version stands in for Claude's, which is not sent" })
  expect(claudeText("/claude:plugin x", BUILTINS)).toHaveProperty("error")
  // A default plugin's command is the user's choice: Claude's is sent.
  expect(claudeText("/claude:clear", BUILTINS)).toBe("/clear")
  expect(claudeText("/claude:rename a", BUILTINS)).toBe("/rename a")
})
