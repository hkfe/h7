import { expect, test } from "bun:test"

import { alwaysAllowLabel, fillConfirm, MAX_HOLE, pluginToolAsk, pluginToolName } from "@h7/client"

test("a plugin tool goes by its H7 name on every backend", () => {
  // Claude and Codex call it by the MCP form; the server's view names it.
  expect(pluginToolName("mcp__h7__notes_search")).toBe("notes.search")
  expect(pluginToolName("mcp__h7__notes_search", { kind: "mcp", verb: "notes.search" })).toBe("notes.search")
  // The api backend calls it by its H7 name.
  expect(pluginToolName("notes.search")).toBe("notes.search")
  // The first _ ends the plugin's name; the tool's name may hold more.
  expect(pluginToolName("mcp__h7__my-notes_find_all")).toBe("my-notes.find_all")
  // Any other tool is no plugin's.
  expect(pluginToolName("Bash")).toBeUndefined()
  expect(pluginToolName("mcp__github__create_issue", { kind: "mcp", verb: "github:create_issue" })).toBeUndefined()
  expect(pluginToolName("mcp__h7__notes")).toBeUndefined()
  expect(pluginToolName("mcp__h7__Notes_search")).toBeUndefined()
  expect(pluginToolName("README.md")).toBeUndefined()
})

test("confirm holes are filled from the input", () => {
  const input = { query: "milk", limit: 3, tags: ["a", "b"], empty: "" }
  expect(fillConfirm("Search notes for {query}", input)).toBe("Search notes for milk")
  expect(fillConfirm("{query}, at most {limit}, tagged {tags}", input)).toBe('milk, at most 3, tagged ["a","b"]')
  expect(fillConfirm("[{empty}]", input)).toBe("[]")
  // A field the input lacks stays as the author wrote it.
  expect(fillConfirm("Open {path}", input)).toBe("Open {path}")
  expect(fillConfirm("Open {path}", null)).toBe("Open {path}")
  expect(fillConfirm("Open {path}", ["x"])).toBe("Open {path}")
  // Not from the input's prototype.
  expect(fillConfirm("{constructor}", {})).toBe("{constructor}")
  // A value stays on one line, and a long one is cut.
  expect(fillConfirm("Run {cmd}", { cmd: "a\nb\r\nc" })).toBe("Run a b c")
  const long = fillConfirm("{q}", { q: "x".repeat(MAX_HOLE + 50) })
  expect([...long].length).toBe(MAX_HOLE)
  expect(long.endsWith("…")).toBe(true)
})

test("always allow keeps a rule on the H7 name, whatever backend asked", () => {
  const tools = [{ name: "notes.search", confirm: "Search notes for {query}" }, { name: "notes.list" }]
  const claude = pluginToolAsk("mcp__h7__notes_search", { query: "milk" }, { kind: "mcp", verb: "notes.search" }, tools)
  const api = pluginToolAsk("notes.search", { query: "milk" }, undefined, tools)
  expect(claude).toEqual({ name: "notes.search", rule: "notes.search", says: "Search notes for milk" })
  expect(api).toEqual(claude)
  // A tool with no confirm text has none on the card.
  expect(pluginToolAsk("mcp__h7__notes_list", {}, undefined, tools)).toEqual({ name: "notes.list", rule: "notes.list" })
  expect(pluginToolAsk("Bash", { command: "ls" }, undefined, tools)).toBeUndefined()
  expect(alwaysAllowLabel("session")).toBe("Yes, and always allow this tool this session")
  expect(alwaysAllowLabel("global")).toBe("Yes, and always allow this tool everywhere")
})
