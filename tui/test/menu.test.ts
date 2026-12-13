import { expect, test } from "bun:test"

import { BUILTINS } from "../mock/server"
import { filter, parseCommand, query, tag } from "../src/state/menu"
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
