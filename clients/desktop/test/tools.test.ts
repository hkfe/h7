// What a tool's line says and what opens under it, as data: the TUI's
// tests of view/tools.ts, and what an approval would change.

import { describe, expect, test } from "bun:test"

import type { ToolKind } from "../src/protocol"
import { type Bit, type Body, INLINE_DIFF, OPEN_ROWS, askedDiff, batchLine, kindColour, liveRows, outcome, serverCut, stripAnsi, type Tool, toolView } from "../src/view/tools"

const tool = (name: string, input: unknown, output: string, more: Partial<Tool> = {}): Tool => ({ id: "t", name, input, result: { output, isError: false }, ended: false, ...more })
const failed = (output: string): Tool => tool("Bash", {}, "", { result: { output, isError: true } })
const said = (bits: Bit[]) => bits.map((b) => b.text).join("")
const right = (t: Tool) => said(outcome(t).right)
/** Rows as text: `12 -one`. */
const rows = (body: Body | undefined) => body?.rows.map((r) => `${r.n ?? ""}${r.sign ? ` ${r.sign}` : r.n ? " " : ""}${r.text}`)
const numbered = (n: number, from = 1) => Array.from({ length: n }, (_, i) => String(from + i)).join("\n")

describe("outcome", () => {
  test("a command says its last line or its test count, and how long it took", () => {
    const run = (output: string) => outcome(tool("Bash", {}, output, { started: 1000, finished: 5000 }))
    expect(run("a\nlast\n\n")).toEqual({ right: [{ text: "last", tone: "plain" }], time: "4.0s", open: { kind: "lines", rows: [{ text: "a" }, { text: "last" }], hidden: 0, hiddenAt: "end" } })
    expect(run("running 14 tests\ntest result: ok. 14 passed; 0 failed").right).toEqual([{ text: "14 passed", tone: "ok" }])
    expect(run("")).toEqual({ right: [{ text: "no output", tone: "dim" }], time: "4.0s" })
    expect(right(tool("mcp__x__y", {}, ""))).toBe("done")
    expect(right(tool("Bash", {}, "x".repeat(500_000)))).toBe(`${"x".repeat(39)}…`)
  })

  test("one that runs says nothing yet; one that got no result was interrupted", () => {
    expect(outcome(tool("Bash", {}, "", { result: undefined }))).toEqual({ right: [] })
    expect(outcome(tool("Bash", {}, "", { result: undefined, ended: true }))).toEqual({ right: [{ text: "interrupted", tone: "dim" }] })
  })

  test("cargo's counts add up over its test binaries and doc-tests, and a failure in any shows", () => {
    const cargo = "test result: ok. 40 passed; 0 failed; 0 ignored\ntest result: FAILED. 7 passed; 2 failed; 0 ignored\ntest result: ok. 0 passed; 0 failed"
    expect(right(tool("Bash", {}, cargo.replace("7 passed; 2 failed", "9 passed; 0 failed")))).toBe("49 passed")
    expect(right(failed(`${cargo}\nExit code 101`))).toBe("exit 101 · 2 failed, 47 passed")
    // Another runner: the last count, but a failure anywhere shows.
    expect(right(tool("Bash", {}, "3 failed\n1 passed\n0 failed, 5 passed"))).toBe("3 failed, 5 passed")
  })

  test("a number as long as an output may be is read in no time, and the counts beside it stay", () => {
    const digits = "1".repeat(64_000)
    const start = performance.now()
    expect(right(tool("Bash", {}, `${digits}\n12 passed, 3 failed`))).toBe("3 failed, 12 passed")
    expect(right(tool("Bash", {}, `test result: ok. ${digits} 7 passed; 0 failed`))).toBe("7 passed")
    outcome(failed(digits))
    // Seconds before, a few ms now.
    expect(performance.now() - start).toBeLessThan(500)
  })

  test("a failure says its code, else its first line, and opens to the end of its output", () => {
    const out = outcome(failed("Exit code 1\nboom"))
    expect(out.right).toEqual([{ text: "exit 1", tone: "err" }])
    expect(rows(out.open)).toEqual(["Exit code 1", "boom"])
    expect(right(failed("no such file"))).toBe("no such file")
    expect(right(failed(""))).toBe("failed")
    const long = outcome(failed(numbered(OPEN_ROWS + 5))).open!
    expect([long.hidden, long.hiddenAt, long.rows[0]!.text, long.rows.at(-1)!.text]).toEqual([5, "start", "6", "205"])
  })

  test("a long output gives 200 rows and how many more, or all when asked", () => {
    const long = tool("Bash", {}, numbered(300_000))
    const { open } = outcome(long)
    expect([open!.rows.length, open!.hidden, open!.hiddenAt]).toEqual([OPEN_ROWS, 299_800, "end"])
    expect(outcome(long, true).open).toMatchObject({ hidden: 0, rows: { length: 300_000 } })
  })

  // The counts took the CLI's own lines for content: Grep's `Found 3
  // files` header, and a Read's system reminders.
  test("reads and searches count what the CLI found, not its header or reminders", () => {
    const grep = outcome(tool("Grep", { pattern: "fn" }, "Found 3 files\na.rs\nb.rs\nc.rs"))
    expect([said(grep.right), rows(grep.open)]).toEqual(["3 files", ["a.rs", "b.rs", "c.rs"]])
    expect(right(tool("Grep", {}, "Found 0 files"))).toBe("0 hits")
    expect(right(tool("Glob", {}, "No files found"))).toBe("0 hits")
    expect(right(tool("Grep", { output_mode: "count" }, "a.rs:2\nb.rs:1\n\nFound 3 total occurrences across 2 files."))).toBe("2 files")
    expect(right(tool("Grep", { output_mode: "content" }, "a.rs:2:fn x"))).toBe("1 hit")
    expect(outcome(tool("Read", {}, "<system-reminder>empty.</system-reminder>"))).toEqual({ right: [{ text: "0 lines", tone: "plain" }], open: undefined })
    const read = outcome(tool("Read", {}, "     1\u2192a\n     2\u2192b\n\n<system-reminder>\nconsider it\n</system-reminder>\n"))
    expect([said(read.right), rows(read.open)]).toEqual(["2 lines", ["1 a", "2 b"]])
  })

  test("a Read from an offset keeps the file's line numbers; a written file is numbered from 1", () => {
    expect(rows(outcome(tool("Read", {}, "   120\tfn a() {}\n   121\t}\n")).open)).toEqual(["120 fn a() {}", "121 }"])
    const write = outcome(tool("Write", { content: "a\r\n\tb\n" }, "ok"))
    expect([said(write.right), rows(write.open)]).toEqual(["2 lines", ["1 a", "2 \tb"]])
  })

  test("text cut says by whom: a row of its own, counted as no line", () => {
    const cut = `${"a".repeat(253)}\nb\n[90 more bytes cut]`
    expect(serverCut(`${"a".repeat(256)}\n[90 more bytes cut]`)).toBe(true)
    expect(serverCut("short\n[90 more bytes cut]")).toBe(false)
    expect(serverCut(cut)).toBe(true)
    const read = outcome(tool("Read", {}, cut))
    expect(said(read.right)).toBe("2 lines")
    expect(read.open!.rows[2]).toEqual({ text: "[90 more bytes cut]", cut: "h7" })
    expect(outcome(tool("Write", { content: cut }, "ok")).open!.rows).toHaveLength(3)
    // It shows also when rows before it do not.
    const grep = outcome(tool("Grep", {}, `${numbered(300)}\n(Results are truncated. Use a narrower path.)`)).open!
    expect([grep.hidden, grep.rows.at(-1)]).toEqual([100, { text: "(Results are truncated. Use a narrower path.)", cut: "upstream" }])
    expect(outcome(tool("Bash", {}, "a\n... [12 lines truncated] ...\nb")).open!.rows[1]!.cut).toBe("upstream")
    // Output that only quotes such a note is not marked.
    expect(outcome(tool("Bash", {}, "a\n[90 more bytes cut]")).open!.rows[1]!.cut).toBeUndefined()
  })

  test("escape sequences and control characters are stripped from output", () => {
    expect(stripAnsi("\x1b[31mred\x1b[0m \x1b]0;title\x07ok")).toBe("red ok")
    expect(stripAnsi("\x1b[1mbold\x1b(B\x1b[m \x1b7saved\x1b8 \x9b31mred")).toBe("bold saved red")
    expect(right(tool("Bash", {}, "\x1b[32ma\tb\x07\u202e\x1b[0m"))).toBe("a\tb")
    expect(liveRows({ ...tool("Bash", {}, ""), live: ["1", "2", "\x1b[31m3", "4"] })).toEqual([{ text: "2" }, { text: "3" }, { text: "4" }])
  })

  test("a Task says how long it took and what it spent; opened, its answer without the CLI's lines", () => {
    const output = "Hallo! I said hello.\nagentId: a1b2c3 (for resuming)\n<usage>total_tokens: 28123\ntool_uses: 0\nduration_ms: 6300</usage>"
    const task = outcome(tool("Task", {}, output))
    expect([said(task.right), rows(task.open)]).toEqual(["6.3s · 28k tokens", ["Hallo! I said hello."]])
    expect(right(tool("Task", {}, "All 3 checks pass.\nDetails follow."))).toBe("All 3 checks pass.")
  })

  test("an input that is not what the tool takes breaks nothing", () => {
    for (const name of ["Edit", "MultiEdit", "Write", "Read", "Grep", "Task", "TodoWrite", "Bash"])
      for (const input of [null, undefined, "x", 3, [], { edits: [null, 3], content: 4, old_string: {} }]) expect(outcome(tool(name, input, "ok")).right).toBeArray()
  })
})

describe("an edit", () => {
  const edit = (old_string: string, new_string: string, output = "ok", more = {}) => outcome(tool("Edit", { file_path: "a", old_string, new_string, ...more }, output))

  test("says +N −M; a small diff always shows, numbered from Claude's snippet, without numbers when it gave none", () => {
    const out = edit("one", "two\nthree", "Updated.\n    11\tbefore\n    12\ttwo\n    13\tthree")
    expect(out.right).toEqual([{ text: "+2", tone: "add" }, { text: " ", tone: "plain" }, { text: "−1", tone: "del" }])
    expect([out.shown!.kind, rows(out.shown), out.open]).toEqual(["diff", ["12 -one", "12 +two", "13 +three"], undefined])
    expect(edit("one", "two").shown!.rows).toEqual([{ sign: "-", text: "one" }, { sign: "+", text: "two" }])
    expect(said(edit("a", "b", "ok", { replace_all: true }).right)).toBe("+1 −1 · replace all")
  })

  test("line for line, each old line is over its new one", () => {
    expect(rows(edit("a\nb", "A\nB").shown)).toEqual([" -a", " +A", " -b", " +B"])
  })

  test("a diff over eight rows opens instead", () => {
    expect(edit(numbered(3), numbered(5)).shown!.rows).toHaveLength(INLINE_DIFF)
    const long = edit(numbered(4), numbered(5))
    expect([long.shown, long.open!.rows.length, long.open!.kind]).toEqual([undefined, 9, "diff"])
    // Too large to push as arguments.
    expect(edit("", numbered(400_000)).open!.hidden).toBe(399_800)
  })

  test("a MultiEdit shows each edit where it is", () => {
    const edits = [{ old_string: "a", new_string: "b" }, { old_string: "c", new_string: "" }]
    expect(rows(outcome(tool("MultiEdit", { edits }, "  7→b")).shown)).toEqual(["7 -a", "7 +b", " -c"])
  })
})

describe("what an approval would change", () => {
  test("an edit, a new file, or a Codex patch; anything else has no diff", () => {
    expect(askedDiff("Edit", { old_string: "a", new_string: "b" })).toEqual({ kind: "diff", rows: [{ sign: "-", text: "a" }, { sign: "+", text: "b" }], hidden: 0, hiddenAt: "end" })
    expect(askedDiff("Write", { content: "a\nb\n" })).toMatchObject({ kind: "lines", rows: [{ n: 1, text: "a" }, { n: 2, text: "b" }] })
    const diff = "@@ -3,3 +3,3 @@\n\n x\n-y\n+z\n"
    const changes = [{ path: "n", kind: { type: "add" }, diff: "- item\n" }, { path: "m", kind: { type: "update" }, diff }]
    expect(rows(askedDiff("Patch", { changes }))).toEqual(["n · add", "1 +- item", "m · update", "@@ -3,3 +3,3 @@", "3  ", "4  x", "5 -y", "5 +z"])
    for (const [name, input] of [["Bash", { command: "ls" }], ["Edit", { path: "a" }], ["Edit", null], ["MultiEdit", { edits: [{ old_string: "a" }] }], ["MultiEdit", {}], ["Patch", { changes: [{ path: "a" }] }], ["Write", {}]] as const) expect(askedDiff(name, input)).toBeUndefined()
  })

  test("nothing is hidden: characters stay as they are, and so does a final newline that comes or goes", () => {
    expect(rows(askedDiff("Edit", { old_string: "a\r\n", new_string: "a\u202e\n" }))).toEqual(["line endings change from CRLF to LF", " -a", " +a\u202e"])
    expect(rows(askedDiff("Edit", { old_string: "a", new_string: "a\n" }))).toEqual([" -a", " +a", " +"])
  })

  test("how the lines end is said once, not on each", () => {
    expect(askedDiff("Write", { content: "a\r\nb\r\n" })!.rows).toEqual([{ n: 1, text: "a" }, { n: 2, text: "b" }, { text: "line endings: CRLF", note: true }])
    expect(rows(askedDiff("Edit", { old_string: "a", new_string: "a\r\nb\n" }))).toEqual(["line endings: CRLF on 1 of 2 lines", " -a", " +a", " +b", " +"])
    // A CR anywhere else is a character of the line.
    expect(rows(askedDiff("Edit", { old_string: "a\rb", new_string: "c" }))).toEqual([" -a\rb", " +c"])
    const changes = [{ path: "n", kind: { type: "add" }, diff: "x\r\ny\r\n" }]
    expect(rows(askedDiff("Patch", { changes }))).toEqual(["n · add", "line endings: CRLF", "1 +x", "2 +y"])
  })

  test("what a diff would leave out is no diff: the card then shows the input as it is", () => {
    expect(askedDiff("Write", { content: numbered(OPEN_ROWS) })!.rows).toHaveLength(OPEN_ROWS)
    expect(askedDiff("Write", { content: numbered(OPEN_ROWS + 1) })).toBeUndefined()
    const edit = { old_string: "a", new_string: "b" }
    expect(askedDiff("MultiEdit", { edits: [{ ...edit, replace_all: false }] })).toBeDefined()
    expect(askedDiff("MultiEdit", { edits: [edit, { ...edit, replace_all: true }] })).toBeUndefined()
    const move = (move_path: string | null) => ({ changes: [{ path: "a", kind: { type: "update", move_path }, diff: "@@ -1 +1 @@\n-a\n+b\n" }] })
    expect(askedDiff("Patch", move(null))).toBeDefined()
    expect(askedDiff("Patch", move("/etc/b"))).toBeUndefined()
  })
})

test("a folded batch says its tools by kind, the most first, an MCP one by its own name", () => {
  const names = ["Task", "Read", "mcp__db__query", "Task", "Bash", "Task", "Read"]
  expect(batchLine(names.map((name) => tool(name, {}, "ok"))).words).toBe("3 Task · 2 Read · 1 query · 1 Bash")
  expect(batchLine([])).toEqual({ count: 0, words: "", right: [], time: undefined })
})

test("a tool of another kind is coloured as an MCP one; without a view it reads as its name", () => {
  expect([kindColour("other"), kindColour("look"), kindColour("teleport" as ToolKind)]).toEqual(["mcp", "look", "mcp"])
  expect(toolView("Bash")).toEqual({ kind: "other", verb: "Bash", target: "", summary: "Bash" })
})
