import { expect, test } from "bun:test"

import { exactAt, exactOnly, parseCommand, query } from "../src/state/menu"

const named = (...names: string[]) => names.map((name) => ({ name }))

test("the menu shows only while typing the first word", () => {
  expect(query("/mo")).toBe("mo")
  expect(query("/")).toBe("")
  expect(query("/model haiku")).toBeUndefined()
  expect(query("hello")).toBeUndefined()
})

test("a command line splits into name and args", () => {
  expect(parseCommand("/model  haiku ")).toEqual({ name: "model", args: "haiku" })
  expect(parseCommand("/help")).toEqual({ name: "help", args: "" })
  expect(parseCommand("/rename a\nb")).toEqual({ name: "rename", args: "a\nb" })
  expect(parseCommand("hello")).toBeUndefined()
  expect(parseCommand("/")).toBeUndefined()
})

test("a name typed in full is highlighted, in the same case first", () => {
  const rows = named("model", "mode", "claude:Review", "claude:review")
  expect(exactAt(rows, "mode")).toBe(1)
  expect(exactAt(rows, "MODE")).toBe(1)
  expect(exactAt(rows, "mo")).toBe(0)
  // Listed for a description first, the row whose name starts with what is typed is highlighted.
  expect(exactAt(named("plugin", "resume"), "res")).toBe(1)
  expect(exactAt(named("plugin", "help"), "zz")).toBe(0)
  expect(exactAt(rows, "claude:review")).toBe(3)
  expect(exactOnly(rows, "claude:review")).toBe(3)
  // Only the same case is highlighted when none would be: the server matches names in the same case.
  expect(exactOnly(rows, "claude:REVIEW")).toBe(-1)
})
