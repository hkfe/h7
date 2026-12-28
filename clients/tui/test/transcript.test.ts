import { describe, expect, test } from "bun:test"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { withView } from "../mock/view"
import type { Event, ToolKind } from "../src/protocol"
import { codeLine, inline, markdownLines } from "../src/view/markdown"
import { clip, cutTo, graphemes, type Line, plain, span, width, wrap, wrapHanging } from "../src/view/text"
import { cellsOf } from "../src/view/blend"
import { kindColour, outcome, stripAnsi, toolView } from "../src/view/tools"
import { Transcript as Bare } from "../src/view/transcript"

/** A transcript fed as h7-server feeds one: tool calls carry their views. */
class Transcript extends Bare {
  override apply(event: Event, now?: number) {
    return super.apply(withView(event, this.cwd), now)
  }
}

const strings = (lines: Line[]) => lines.map((l) => plain(l).trimEnd())
/** Leaders squeezed to `…` so rows read at any width. */
const squeeze = (row: string) => row.replace(/ …+ /g, " … ").replace(/(\S) {3,}(?=\S)/g, "$1  ")

/** The chat's rows at `columns`, without blank rows, leaders squeezed. */
function texts(events: Event[], cwd = "", columns = 80, expanded = false): string[] {
  const t = new Transcript(cwd)
  events.forEach((e) => t.apply(e))
  return strings(t.rows(columns, { expanded: () => expanded }).lines)
    .filter((l) => l.length > 0)
    .map(squeeze)
}

const bash = (id: string, command: string): Event => ({ kind: "tool_call", id, name: "Bash", input: { command } })
const result = (id: string, output: string, is_error = false): Event => ({ kind: "tool_result", id, output, is_error })
const ended: Event = { kind: "turn_ended", usage: {}, cost_usd: 0, duration_ms: 0, context_used: 0, context_window: 0 }

const you = (text: string) => ` ▌ ${text}`
const h7 = (text: string) => ` • ${text}`
const more = (text: string) => `   ${text}`

describe("transcript", () => {
  test("streamed text is replaced by the finished block", () => {
    const events: Event[] = [
      { kind: "user", text: "hi" },
      { kind: "thinking_delta", text: "" },
      { kind: "text_delta", text: "Hel" },
      { kind: "text_delta", text: "lo" },
    ]
    // Thinking Claude kept to itself: a quiet dot.
    expect(texts(events)).toEqual([you("hi"), " · thought", h7("Hello")])
    expect(texts([...events, { kind: "text", text: "Hello **you**" }])).toEqual([you("hi"), " · thought", h7("Hello you")])
  })

  // The owner's first message: "hey" showed only `• Hey! What` until the next
  // message. Every delta must show at once, and the finished block in full,
  // with nothing held back for a later event.
  test("a streaming answer shows every delta at once, and all of it when it ends", () => {
    const t = new Transcript()
    const shown = () => strings(t.rows(60).lines).filter(Boolean)
    t.apply({ kind: "user", text: "hey" })
    t.apply({ kind: "thinking_delta", text: "" })
    // While Claude thinks, only the working line says so.
    expect(shown()).toEqual([you("hey")])
    t.apply({ kind: "text_delta", text: "Hey! What" })
    const said = (text: string) => [you("hey"), " · thought", h7(text)]
    expect(shown()).toEqual(said("Hey! What"))
    t.apply({ kind: "text_delta", text: " are you working on" })
    expect(shown()).toEqual(said("Hey! What are you working on"))
    t.apply({ kind: "text_delta", text: " today?" })
    t.apply({ kind: "text", text: "Hey! What are you working on today?" })
    expect(shown()).toEqual(said("Hey! What are you working on today?"))
    t.apply(ended)
    expect(shown()).toEqual(said("Hey! What are you working on today?"))
  })

  test("a final text without deltas, and deltas without a final text, both show in full", () => {
    expect(texts([{ kind: "user", text: "q" }, { kind: "text", text: "whole answer" }, ended])).toEqual([you("q"), h7("whole answer")])
    expect(texts([{ kind: "text_delta", text: "line one\nline " }, { kind: "text_delta", text: "two" }, ended])).toEqual([
      h7("line one"),
      more("line two"),
    ])
  })

  test("a blank row between blocks, none inside a batch of tools; rows say which item they belong to", () => {
    const t = new Transcript()
    t.apply({ kind: "user", text: "hi" })
    t.apply({ kind: "text", text: "looking" })
    t.apply(bash("1", "ls"))
    t.apply(result("1", ""))
    t.apply(bash("2", "pwd"))
    t.apply(result("2", ""))
    t.apply({ kind: "text", text: "done" })
    t.apply({ kind: "user", text: "again" })
    const { lines, owners } = t.rows(40)
    expect(strings(lines).map(squeeze)).toEqual([you("hi"), "", h7("looking"), "", " ● Run ls … no output", " ● Run pwd … no output", "", h7("done"), "", you("again")])
    expect(owners).toEqual([0, 1, 1, 2, 2, 3, 4, 4, 5, 5])
  })

  test("your message is a warm band the width of the chat; the answer follows an accent dot, its text in the palette", () => {
    const t = new Transcript()
    t.apply({ kind: "user", text: "one\ntwo" })
    t.apply({ kind: "text", text: "ok, and a longer line that wraps" })
    const { lines } = t.rows(28)
    expect(strings(lines)).toEqual([you("one"), you("two"), "", h7("ok, and a longer line"), more("that wraps")])
    expect(plain(lines[0]!).length).toBe(28)
    expect(lines[0]!.every((s) => s.style?.bg === "user_bg")).toBe(true)
    expect(lines[0]!.find((s) => s.text === "▌")?.style?.fg).toBe("user_mark")
    expect(lines[0]!.find((s) => s.text === "one")?.style).toEqual({ fg: "user_fg", bold: true, bg: "user_bg" })
    expect(lines[3]!.find((s) => s.text === "•")?.style).toEqual({ fg: "accent" })
    expect(lines[3]!.find((s) => s.text.startsWith("ok"))?.style?.fg).toBe("assistant")
  })

  test("a long message shows its first eight rows, then how many more", () => {
    const text = Array.from({ length: 12 }, (_, i) => `row ${i + 1}`).join("\n")
    const rows = texts([{ kind: "user", text }])
    expect(rows.length).toBe(9)
    expect(rows[7]).toBe(you("row 8"))
    expect(rows[8]).toBe(you("[+4 rows · click to open]"))
  })

  // Wrapped rows under an open thought or a tool started at the rail's column, without it.
  test("every wrapped row under an open thought or a tool keeps its rail", () => {
    const long = "one two three four five six seven eight nine ten eleven twelve thirteen"
    const thought = texts([{ kind: "thinking", id: "t", text: long, duration_ms: 2000 }], "", 30, true)
    expect(thought.length).toBeGreaterThan(3)
    for (const row of thought.slice(1)) expect(row).toStartWith("   │ ")
    const run = texts([bash("1", "ls"), result("1", long)], "", 30, true)
    expect(run.length).toBeGreaterThan(3)
    for (const row of run.slice(1)) expect(row).toStartWith("   │ ")
  })

  // It folded with no way to open it.
  test("a long message opens like a tool, and shows every row", () => {
    const text = Array.from({ length: 12 }, (_, i) => `row ${i + 1}`).join("\n")
    const rows = texts([{ kind: "user", text }], "", 80, true)
    expect(rows.length).toBe(12)
    expect(rows[11]).toBe(you("row 12"))
  })

  test("a running tool's output split mid-line across deltas stays one line, and none are counted as dropped", () => {
    const t = new Transcript()
    t.apply(bash("1", "cargo test"), 1000)
    for (const text of ["Compi", "ling a\nCompiling", " b\n", "Running", " tests"]) t.apply({ kind: "tool_output", id: "1", text }, 1200)
    const tool = (t.items.find((i) => i.kind === "tool") as Extract<(typeof t.items)[number], { kind: "tool" }>).tool
    expect(tool.live).toEqual(["Compiling a", "Compiling b", "Running tests"])
    expect(tool.liveCut).toBeUndefined()
    for (let i = 0; i < 25; i++) t.apply({ kind: "tool_output", id: "1", text: i % 2 ? `${i}\n` : `part ${i} ` }, 1200)
    // The first two end the open line; then 11 lines and one still open: 15 lines, none dropped.
    expect(tool.live).toHaveLength(15)
    expect(tool.live?.[2]).toBe("Running testspart 0 1")
    expect(tool.liveCut).toBeUndefined()
  })

  test("a line ended at 64K: the newline that ends it, sent apart, adds no line, and more output starts a new one", () => {
    const t = new Transcript()
    t.apply(bash("1", "cat big"), 1000)
    const long = "x".repeat(64 * 1024)
    t.apply({ kind: "tool_output", id: "1", text: long }, 1200)
    t.apply({ kind: "tool_output", id: "1", text: "\n" }, 1200)
    t.apply({ kind: "tool_output", id: "1", text: "next\n" }, 1200)
    const tool = (t.items.find((i) => i.kind === "tool") as Extract<(typeof t.items)[number], { kind: "tool" }>).tool
    expect(tool.live).toEqual([long, "next"])
    const more = new Transcript()
    more.apply(bash("1", "cat big"), 1000)
    more.apply({ kind: "tool_output", id: "1", text: long }, 1200)
    more.apply({ kind: "tool_output", id: "1", text: "tail\n" }, 1200)
    const other = (more.items.find((i) => i.kind === "tool") as Extract<(typeof more.items)[number], { kind: "tool" }>).tool
    expect(other.live).toEqual([long, "tail"])
  })

  test("a line past 64K breaks at the same places however its parts came", () => {
    const live = (chunks: string[]) => {
      const t = new Transcript()
      t.apply(bash("1", "cat big"), 1000)
      for (const text of chunks) t.apply({ kind: "tool_output", id: "1", text }, 1200)
      return (t.items.find((i) => i.kind === "tool") as Extract<(typeof t.items)[number], { kind: "tool" }>).tool.live
    }
    const whole = "y".repeat(64 * 1024 + 4)
    const one = live([whole])
    expect(one).toEqual(["y".repeat(64 * 1024), "yyyy"])
    expect(live([whole.slice(0, 64 * 1024), whole.slice(64 * 1024)])).toEqual(one)
    expect(live([whole.slice(0, 10), whole.slice(10)])).toEqual(one)
    expect(live([`${whole}\nnext`])).toEqual([...one!, "next"])
    // A character of two UTF-16 units at the break stays whole, on the next line.
    const emoji = `${"y".repeat(64 * 1024 - 1)}😀z`
    const broken = live([emoji])
    expect(broken).toEqual(["y".repeat(64 * 1024 - 1), "😀z"])
    expect(live([emoji.slice(0, 64 * 1024 - 1), emoji.slice(64 * 1024 - 1)])).toEqual(broken)
    expect(live([emoji.slice(0, 10), emoji.slice(10)])).toEqual(broken)
  })

  test("from a server without output.delta, each tool_output is whole lines", () => {
    // A new client and an older server: the ACP server sent the whole content each time.
    const t = new Transcript("", () => false)
    t.apply(bash("1", "build"), 1000)
    for (const text of ["working", "working 50%", "a\nb\n"]) t.apply({ kind: "tool_output", id: "1", text }, 1200)
    const tool = (t.items.find((i) => i.kind === "tool") as Extract<(typeof t.items)[number], { kind: "tool" }>).tool
    expect(tool.live).toEqual(["working", "working 50%", "a", "b"])
    // With it, the second goes on with the first.
    const d = new Transcript("", () => true)
    d.apply(bash("1", "build"), 1000)
    for (const text of ["working", " 50%"]) d.apply({ kind: "tool_output", id: "1", text }, 1200)
    expect((d.items.find((i) => i.kind === "tool") as Extract<(typeof d.items)[number], { kind: "tool" }>).tool.live).toEqual(["working 50%"])
  })

  test("with output.delta, a lone \\r redraws the open line instead of adding to it", () => {
    const live = (chunks: string[]) => {
      const t = new Transcript("", () => true)
      t.apply(bash("1", "build"), 1000)
      for (const text of chunks) t.apply({ kind: "tool_output", id: "1", text }, 1200)
      return (t.items.find((i) => i.kind === "tool") as Extract<(typeof t.items)[number], { kind: "tool" }>).tool.live
    }
    expect(live(["working 10%", "\rworking 50%", "\rworking 90%"])).toEqual(["working 90%"])
    // A return at the end waits for the text that takes the line's place.
    expect(live(["10%\r", "50%\r", "90%"])).toEqual(["90%"])
    expect(live(["10%\r", "\n", "done\n"])).toEqual(["10%", "done"])
    expect(live(["a\r\nb\n"])).toEqual(["a", "b"])
    expect(live(["start\n10%\r20%\r30%\ndone"])).toEqual(["start", "30%", "done"])
  })

  test("a running tool: a spinner in its kind's colour, how long it has run, and the last three lines it printed", () => {
    const t = new Transcript()
    t.apply(bash("1", "cargo test"), 1000)
    for (const line of ["Compiling a", "Compiling b", "Compiling c", "Running tests"]) t.apply({ kind: "tool_output", id: "1", text: `${line}\n` }, 1200)
    const { lines } = t.rows(60, { spinner: "⠙", now: 1400 })
    expect(strings(lines)).toEqual([` ⠙ Run cargo test${" ".repeat(36)}0.4s`, "   │ Compiling b", "   │ Compiling c", "   │ Running tests"])
    expect(plain(lines[0]!).length).toBe(60)
    expect(lines[0]!.find((s) => s.text === "⠙")?.style?.fg).toBe("run")
    expect(lines[0]!.find((s) => s.text === "Run")?.style).toEqual({ fg: "tool_text", bold: true })
  })

  test("a finished tool is one line: a dot, the verb, what it worked on, leaders, what came of it, and ▸ if it opens", () => {
    const t = new Transcript()
    t.apply(bash("1", "cargo test"), 1000)
    t.apply(result("1", "running 14 tests\ntest result: ok. 14 passed; 0 failed"), 5000)
    const { lines } = t.rows(60)
    const row = plain(lines[0]!)
    expect(row.length).toBe(60)
    expect(row).toMatch(/^ ● Run cargo test …+ 14 passed · 4\.0s {2}▸ $/)
    expect(lines[0]!.find((s) => s.text === "●")?.style?.fg).toBe("run")
    expect(lines[0]!.find((s) => s.text === "14 passed")?.style?.fg).toBe("ok")
    expect(lines[0]!.find((s) => /^…+$/.test(s.text))?.style?.fg).toBe("t4")
  })

  test("cargo's counts add up over its test binaries and doc-tests, and a failure in any shows", () => {
    const cargo = [
      "     Running unittests src/lib.rs",
      "test result: ok. 40 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.10s",
      "     Running tests/e2e.rs",
      "test result: FAILED. 7 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.20s",
      "   Doc-tests h7_core",
      "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s",
    ].join("\n")
    const ok = new Transcript()
    ok.apply(bash("1", "cargo test"), 1000)
    ok.apply(result("1", cargo.replace("7 passed; 2 failed", "9 passed; 0 failed")), 2000)
    expect(plain(ok.rows(80).lines[0]!)).toContain("49 passed")
    const bad = new Transcript()
    bad.apply(bash("1", "cargo test"), 1000)
    bad.apply(result("1", `${cargo}\nerror: test failed, to rerun pass \`--test e2e\`\nExit code 101`, true), 2000)
    expect(plain(bad.rows(80).lines[0]!)).toContain("exit 101 · 2 failed, 47 passed")
  })

  test("a Read from an offset keeps the file's line numbers; Grep's own header and footer are not files", () => {
    const t = new Transcript("/work")
    t.apply({ kind: "tool_call", id: "r", name: "Read", input: { file_path: "/work/x.rs", offset: 120 } } as Event)
    t.apply(result("r", "   120\tfn a() {}\n   121\t}\n"))
    t.apply({ kind: "text", text: "then" })
    t.apply({ kind: "tool_call", id: "g", name: "Grep", input: { pattern: "fn" } } as Event)
    t.apply(result("g", "Found 2 files\nsrc/a.rs\nsrc/b.rs"))
    t.apply({ kind: "text", text: "and" })
    t.apply({ kind: "tool_call", id: "c", name: "Grep", input: { pattern: "fn", output_mode: "count" } } as Event)
    t.apply(result("c", "src/a.rs:3\nsrc/b.rs:1\n\nFound 4 total occurrences across 2 files."))
    const all = strings(t.rows(80, { expanded: () => true }).lines)
    expect(all).toContain("   │ 120  fn a() {}")
    expect(all).toContain("   │ 121  }")
    expect(all.map(squeeze)).toContain(" ● Search 'fn' … 2 files  −")
    expect(all.filter((l) => l.includes("Found"))).toEqual([])
    expect(all.filter((l) => /Search 'fn' …+ 2 files/.test(l))).toHaveLength(2)
  })

  test("a turn that ends closes its tools", () => {
    expect(texts([bash("1", "sleep 9"), ended])).toEqual([" ● Run sleep 9 … interrupted"])
  })

  test("reads and searches count; a failure is one red line that opens to its output", () => {
    const t = new Transcript("/work")
    for (const e of [
      { kind: "tool_call", id: "2", name: "Read", input: { file_path: "/work/x.rs" } } as Event,
      result("2", "1\n2\n3\n4\n5\n6\n"),
      { kind: "tool_call", id: "4", name: "Grep", input: { pattern: "fn" } } as Event,
      result("4", "a.rs\nb.rs"),
    ])
      t.apply(e)
    t.apply({ kind: "text", text: "now" })
    t.apply(bash("3", "cargo test"))
    t.apply(result("3", "Exit code 101\ntest result: FAILED. 13 passed; 1 failed", true))
    const { lines } = t.rows(80)
    expect(strings(lines).filter((l) => l).map(squeeze)).toEqual([
      " ● Read x.rs … 6 lines  ▸",
      " ● Search 'fn' … 2 files  ▸",
      h7("now"),
      " × Run cargo test … exit 101 · 1 failed, 13 passed  ▸",
    ])
    const failed = lines.findIndex((l) => plain(l).includes("× Run"))
    for (const text of ["×", "Run", "cargo test", "exit 101"]) expect(lines[failed]!.find((s) => s.text === text)?.style?.fg).toBe("err")
    expect(lines[failed]!.find((s) => s.text === "Run")?.style?.bold).toBe(true)
    const open = strings(t.rows(80, { expanded: (i) => i === 3 }).lines).filter(Boolean)
    expect(open.slice(-2)).toEqual(["   │ Exit code 101", "   │ test result: FAILED. 13 passed; 1 failed"])
  })

  // The counts took the CLI's own lines for content: Grep's `Found 3
  // files` header, and a Read's system reminders.
  test("reads and searches count what the CLI found, not its header or reminders", () => {
    const done = (name: string, input: unknown, output: string) =>
      outcome({ id: "t", name, input, result: { output, isError: false }, ended: false }, "/work", 80)
    const grep = done("Grep", { pattern: "fn" }, "Found 3 files\na.rs\nb.rs\nc.rs")
    expect(plain(grep.right)).toBe("3 files")
    expect(grep.open.map(plain)).toEqual(["a.rs", "b.rs", "c.rs"])
    expect(plain(done("Grep", { pattern: "x" }, "Found 0 files").right)).toBe("0 hits")
    const counted = done("Grep", { pattern: "fn", output_mode: "count" }, "a.rs:2\nb.rs:1\n\nFound 3 total occurrences across 2 files.")
    expect(plain(counted.right)).toBe("2 files")
    const empty = done("Read", { file_path: "/work/e.rs" }, "<system-reminder>Warning: the file exists but the contents are empty.</system-reminder>")
    expect(plain(empty.right)).toBe("0 lines")
    const read = done("Read", { file_path: "/work/x.rs" }, "     1\u2192a\n     2\u2192b\n\n<system-reminder>\nconsider it\n</system-reminder>\n")
    expect(plain(read.right)).toBe("2 lines")
    expect(read.open.map(plain).join("\n")).not.toContain("consider it")
  })

  test("an open tool shows its output on a rail; − says it is open", () => {
    const events = [bash("1", "seq 3"), result("1", "1\n2\n3\n")]
    expect(texts(events, "", 80, true)).toEqual([" ● Run seq 3 … 3  −", "   │ 1", "   │ 2", "   │ 3"])
  })

  test("an edit says +N −M; a diff of up to eight lines shows under it, numbered, on red and green rows", () => {
    const edit: Event = {
      kind: "tool_call",
      id: "e",
      name: "Edit",
      input: { file_path: "/work/src/a.rs", old_string: "one", new_string: "two\nthree" },
    }
    const t = new Transcript("/work")
    t.apply(edit)
    // Claude answers an edit with a `cat -n` snippet: the diff takes its line numbers.
    t.apply(result("e", "The file /work/src/a.rs has been updated.\n    11\tbefore\n    12\ttwo\n    13\tthree"))
    const { lines } = t.rows(60)
    expect(strings(lines).map(squeeze)).toEqual([" ● Edit src/a.rs … +2 −1", "   │  12 -  one", "   │  12 +  two", "   │  13 +  three"])
    expect(lines[0]!.find((s) => s.text === "+2")?.style?.fg).toBe("add_fg")
    expect(lines[0]!.find((s) => s.text === "−1")?.style?.fg).toBe("del_fg")
    expect(lines[0]!.find((s) => s.text === "●")?.style?.fg).toBe("edit")
    // The diff rows run to the edge on their colour; the rail does not.
    expect(plain(lines[1]!).length).toBe(60)
    expect(lines[1]!.slice(3).every((s) => s.style?.bg === "del_bg")).toBe(true)
    expect(lines[2]!.slice(3).every((s) => s.style?.bg === "add_bg")).toBe(true)
    expect(lines[1]![2]).toEqual({ text: "│ ", style: { fg: "t4" } })
  })

  test("a diff that changes line for line shows each old line over its new one", () => {
    const events: Event[] = [
      { kind: "tool_call", id: "e", name: "Edit", input: { file_path: "a.py", old_string: "a\nb", new_string: "A\nB" } },
      result("e", "ok"),
    ]
    expect(texts(events).slice(1)).toEqual(["   │  1 -  a", "   │  1 +  A", "   │  2 -  b", "   │  2 +  B"])
  })

  test("an edit's start is found once, when its result comes: a live one from the file, a stored one never", () => {
    const dir = mkdtempSync(join(tmpdir(), "h7-starts-"))
    try {
      writeFileSync(join(dir, "a.py"), "x\ny\nz\nA\n")
      const edit: Event = { kind: "tool_call", id: "e", name: "Edit", input: { file_path: "a.py", old_string: "a", new_string: "A" } }
      const live = new Transcript(dir)
      live.apply(edit, 1000)
      live.apply(result("e", "ok"), 1100)
      expect(strings(live.rows(60).lines).filter(Boolean).slice(1).map(squeeze)).toEqual(["   │  4 -  a", "   │  4 +  A"])
      // The file changes; drawing again, at another width, does not look at it.
      writeFileSync(join(dir, "a.py"), "A\n")
      expect(strings(live.rows(70).lines).filter(Boolean).slice(1).map(squeeze)).toEqual(["   │  4 -  a", "   │  4 +  A"])
      // A stored chat's file is not what it was: no number from it.
      const stored = new Transcript(dir)
      stored.apply(edit)
      stored.apply(result("e", "ok"))
      expect(strings(stored.rows(60).lines).filter(Boolean).slice(1).map(squeeze)).toEqual(["   │  1 -  a", "   │  1 +  A"])
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  })

  test("a diff over eight lines shows only +N −M, and opens", () => {
    const old = Array.from({ length: 4 }, (_, i) => `old ${i}`).join("\n")
    const add = Array.from({ length: 5 }, (_, i) => `new ${i}`).join("\n")
    const events: Event[] = [{ kind: "tool_call", id: "e", name: "Edit", input: { file_path: "a.rs", old_string: old, new_string: add } }, result("e", "ok")]
    expect(texts(events)).toEqual([" ● Edit a.rs … +5 −4  ▸"])
    expect(texts(events, "", 80, true).length).toBe(10)
    const eight = [{ ...events[0]!, input: { file_path: "a.rs", old_string: "a\nb\nc", new_string: "d\ne\nf\ng\nh" } } as Event, result("e", "ok")]
    expect(texts(eight).length).toBe(9)
  })

  // The owner: while Claude thought, "thinking" showed twice, in the chat
  // and on the working line.
  test("thinking: nothing in the chat while it runs; then how long and, once a script names it, what about; it opens to its text", () => {
    const t = new Transcript()
    t.apply({ kind: "thinking_delta", text: "First idea.\nSecond idea." }, 1000)
    expect(strings(t.rows(80, { spinner: "⠋", now: 3000 }).lines).filter(Boolean)).toEqual([])
    t.apply({ kind: "thinking", id: "th1", text: "First idea.\nSecond idea.", duration_ms: 4200 }, 5200)
    t.apply({ kind: "text", text: "ok" }, 5300)
    expect(strings(t.rows(80).lines)).toEqual([" ▸ thought for 4s", "", h7("ok")])
    t.label("th1", "reading argv")
    const folded = t.rows(80).lines
    expect(strings(folded)[0]).toBe(" ▸ thought for 4s · reading argv")
    expect(folded[0]!.find((s) => s.text === "▸")?.style?.fg).toBe("think")
    expect(strings(t.rows(80, { expanded: (i) => i === 0 }).lines)).toEqual([
      " − thought for 4s · reading argv",
      "   │ First idea.",
      "   │ Second idea.",
      "",
      h7("ok"),
    ])
    // Thinking Claude keeps to itself: a dot, and how long.
    expect(texts([{ kind: "thinking", id: "x", text: "", duration_ms: 6000 }])).toEqual([" · thought for 6s"])
    // A stored chat: no time.
    expect(texts([{ kind: "thinking", id: "x", text: "hmm" }])).toEqual([" ▸ thought"])
  })

  test("a finished thought's line ends in its first words while the setting shows them; a script's label wins", () => {
    let on = true
    const t = new Transcript("", () => true, () => false, () => on)
    t.apply({ kind: "thinking_delta", text: "I need to parse argv" }, 1000)
    expect(strings(t.rows(80).lines).filter(Boolean)).toEqual([])
    t.apply({ kind: "thinking", id: "th1", text: "I need to parse argv first. Then the flags.", duration_ms: 2000 }, 3000)
    expect(strings(t.rows(80).lines)[0]).toBe(" ▸ thought for 2s · parse argv first")
    on = false
    expect(strings(t.rows(80).lines)[0]).toBe(" ▸ thought for 2s")
    t.label("th1", "reading argv")
    expect(strings(t.rows(80).lines)[0]).toBe(" ▸ thought for 2s · reading argv")
  })

  test("a streaming answer shows only what has been revealed, and is not cached", () => {
    const t = new Transcript()
    t.apply({ kind: "text_delta", text: "Hello there" })
    const shown = (text: string | undefined) => strings(t.rows(40, { shown: () => text }).lines)
    expect(shown("Hel")).toEqual([h7("Hel")])
    expect(shown(undefined)).toEqual([h7("Hello there")])
  })

  test("notices and the end of claude are shown", () => {
    const t = new Transcript()
    t.apply({ kind: "notice", text: "heads up", level: "warn" })
    t.apply({ kind: "ended", reason: "claude exited" })
    t.apply({ kind: "notice", text: "broken", level: "error" })
    const { lines } = t.rows(80)
    expect(strings(lines).filter(Boolean)).toEqual([" ! heads up", " claude exited", " × broken"])
    expect(lines[lines.length - 1]![1]!.style?.fg).toBe("err")
  })

  test("a notice of several lines shows each on rows of its own", () => {
    const t = new Transcript()
    t.apply({ kind: "notice", text: "kept:\nfirst\nsecond", level: "warn" })
    t.apply({ kind: "notice", text: "one\ntwo", level: "info" })
    expect(strings(t.rows(80).lines).filter(Boolean)).toEqual([" ! kept:", "   first", "   second", " one", " two"])
  })

  // The owner's /plugin in 0.5.0: its help came one notice a line, and a
  // blank row after each spread it down the whole screen.
  test("notices of one level in a row sit together, without blank rows", () => {
    const t = new Transcript()
    t.apply({ kind: "notice", text: "Options:", level: "info" })
    t.apply({ kind: "notice", text: "  --ref REF   The branch or tag", level: "info" })
    t.apply({ kind: "notice", text: "  --force     Replace or remove", level: "info" })
    t.apply({ kind: "notice", text: "manager is turned off", level: "warn" })
    t.apply({ kind: "notice", text: "dispatch hit an error", level: "warn" })
    t.apply({ kind: "text", text: "Hello" })
    t.apply({ kind: "notice", text: "after", level: "info" })
    expect(strings(t.rows(80).lines)).toEqual([
      " Options:",
      "   --ref REF   The branch or tag",
      "   --force     Replace or remove",
      "",
      " ! manager is turned off",
      " ! dispatch hit an error",
      "",
      " • Hello",
      "",
      " after",
    ])
  })

  test("a tool reads as the server's view says, coloured by its kind", () => {
    const t = new Transcript()
    const view = { kind: "run", verb: "Run", target: "cargo test", summary: "Run cargo test" } as const
    t.apply({ kind: "tool_call", id: "t1", name: "Bash", input: { command: "cargo test" }, view })
    t.apply({ kind: "tool_result", id: "t1", output: "ok", is_error: false })
    const { lines } = t.rows(60)
    const line = lines.find((l) => plain(l).includes("cargo test"))!
    expect(plain(line)).toStartWith(" ● Run cargo test")
    expect(line.find((s) => s.text === "●")?.style?.fg).toBe("run")
  })

  test("a tool of another kind is coloured as an MCP one", () => {
    expect(toolView("Odd", { kind: "other", verb: "Odd", target: "", summary: "Odd" })).toEqual({ kind: "other", verb: "Odd", target: "", summary: "Odd" })
    expect(kindColour("other")).toBe("mcp")
    expect(kindColour("look")).toBe("look")
    expect(kindColour("teleport" as ToolKind)).toBe("mcp")
  })

  test("a tool without a view (an older server) reads as its name", () => {
    expect(toolView("Bash")).toEqual({ kind: "other", verb: "Bash", target: "", summary: "Bash" })
  })

  test("escape sequences are stripped from output", () => {
    expect(stripAnsi("\x1b[31mred\x1b[0m \x1b]0;title\x07ok")).toBe("red ok")
  })

  test("tput sgr0's ESC ( B, ESC 7 and 8 and a C1 CSI are stripped too", () => {
    expect(stripAnsi("\x1b[1mbold\x1b(B\x1b[m \x1b7saved\x1b8 \x9b31mred")).toBe("bold saved red")
  })

  test("single-row helpers drop newlines and control characters, and tabs become spaces", () => {
    expect(plain(clip([span("a\nb"), span("\tc\x07\x08\u202e")], 20))).toBe("ab    c")
    expect(cutTo("one\ntwo\rthree\x0c", 40)).toBe("onetwothree")
    expect(cutTo("x\ny".repeat(10), 5)).toBe("xyxy…")
  })
})

// Text was measured one code point at a time: a skin-toned emoji was
// split across rows, and VS16 emoji counted one column short.
describe("graphemes", () => {
  test("an emoji with a skin tone or a variation selector is measured and cut whole", () => {
    const thumb = "\u{1F44D}\u{1F3FD}"
    expect(graphemes(`a${thumb}e\u0301`)).toEqual(["a", thumb, "e\u0301"])
    expect(wrap([span(thumb.repeat(3))], 2).map(plain)).toEqual([thumb, thumb, thumb])
    const warn = "\u26A0\uFE0F"
    for (const cut of [plain(clip([span(`${warn}xyz`)], 3)), cutTo(`${warn}xyz`, 3)]) {
      expect(width(cut)).toBeLessThanOrEqual(3)
      expect(cut.startsWith(warn)).toBe(true)
    }
    expect(cellsOf([span(thumb)]).map((c) => c.ch)).toEqual([thumb, ""])
  })
})

describe("markdown", () => {
  test("blocks render with markers replaced; headings are bold, lists plain", () => {
    const lines = markdownLines("# Title\n## Sub\n- one\n2. two\n> quoted\n\n---\nplain", 20)
    expect(strings(lines)).toEqual(["Title", "Sub", "• one", "2. two", "│ quoted", "", "─".repeat(20), "plain"])
    expect(lines[0]![0]!.style).toMatchObject({ fg: "heading", bold: true })
    expect(lines[1]![0]!.style).toEqual({ fg: "heading", bold: true })
    expect(lines[2]![0]!.style?.fg).toBe("accent_dim")
    expect(lines[7]![0]!.style?.fg).toBe("assistant")
  })

  test("fenced code is indented, with no box and no background", () => {
    const lines = markdownLines("Look:\n```rust\nlet x = 1;\n```\nafter", 20)
    expect(strings(lines)).toEqual(["Look:", "", "  let x = 1;", "", "after"])
    for (const row of lines) expect(row.every((s) => s.style?.bg === undefined)).toBe(true)
  })

  // Any ``` or ~~~ line closed the block, so an example of a fence turned
  // the rest of the answer inside out.
  test("a fence closes only on a run of its own character as long, alone", () => {
    const text = "````md\n```bash\nls\n```\n~~~\n````\n# Title"
    expect(strings(markdownLines(text, 30))).toEqual(["  ```bash", "  ls", "  ```", "  ~~~", "", "Title"])
  })

  test("a half-streamed fence is still a code block", () => {
    expect(strings(markdownLines("```\n# not a heading", 30))).toEqual(["  # not a heading"])
  })

  test("long code lines wrap under the indent", () => {
    expect(strings(markdownLines("```\naaaa bbbb cccc\n```", 14))).toEqual(["  aaaa bbbb", "  cccc"])
  })

  test("long paragraphs and list items wrap, lists with a hanging indent", () => {
    expect(strings(markdownLines("- one two three four", 12))).toEqual(["• one two", "  three four"])
    expect(strings(markdownLines("  - nested item here", 14))).toEqual(["  ◦ nested", "    item here"])
  })

  test("inline code is coloured (no background); bold, italic and links are styled", () => {
    const spans = inline("a `b` **c** *d* e* [docs](https://x.dev) https://y.dev.", undefined)
    expect(spans.map((s) => s.text).join("")).toBe("a b c d e* docs https://y.dev.")
    expect(spans[1]!.style).toEqual({ fg: "code" })
    expect(spans[3]!.style?.bold).toBe(true)
    expect(spans[5]!.style?.italic).toBe(true)
    const link = spans.find((s) => s.text === "docs")!
    expect(link.style).toMatchObject({ fg: "web", underline: true, link: "https://x.dev" })
    expect(spans.find((s) => s.text === "https://y.dev")?.style?.link).toBe("https://y.dev")
  })

  test("emphasis needs flanking delimiters: globs, **kwargs and snake__case stay as written; \\* escapes", () => {
    const text = (t: string) => inline(t, undefined).map((s) => s.text).join("")
    const styled = (t: string) => inline(t, undefined).filter((s) => s.style?.bold || s.style?.italic).map((s) => s.text)
    for (const t of ["f(*args, **kwargs)", "src/**/*.ts and *.js", "my__var__name", "a * b * c"]) {
      expect(text(t)).toBe(t)
      expect(styled(t)).toEqual([])
    }
    expect(text("\\*not\\* italic")).toBe("*not* italic")
    expect(styled("\\*not\\* italic")).toEqual([])
    expect(styled("**bold** and __strong__ and *it*")).toEqual(["bold", "strong", "it"])
  })

  test("code has light syntax colours", () => {
    const line = codeLine('let s = f("hi", 42); // note', "rust")
    expect(line[0]).toEqual({ text: "let", style: { fg: "code_kw" } })
    expect(line.some((s) => s.text === '"hi"' && s.style?.fg === "code_str")).toBe(true)
    expect(line.some((s) => s.text === "f" && s.style?.fg === "t0")).toBe(true)
    expect(line.some((s) => s.text === "42" && s.style?.fg === "code")).toBe(true)
    expect(line[line.length - 1]!.text).toBe("// note")
    expect(codeLine("+added", "diff")[0]!.style?.fg).toBe("add_fg")
  })

  test("colours a very long line in linear time", () => {
    // A minified line, like a lockfile excerpt or a bundled JS line.
    const raw = "a,".repeat(100_000) + " // end"
    const start = performance.now()
    const line = codeLine(raw, "json")
    expect(performance.now() - start).toBeLessThan(2000)
    expect(line.map((s) => s.text).join("")).toBe(raw)
    expect(line[line.length - 1]!.text).toBe("// end")
    expect(codeLine("x = 1 -- note", "lua").at(-1)!.text).toBe("-- note")
    expect(codeLine("x = 1 # note", "python").at(-1)!.text).toBe("# note")
    expect(codeLine("a - b / c", "lua").some((s) => s.style?.italic === true)).toBe(false)
  })
})

describe("wrap", () => {
  test("wraps at spaces and keeps styles", () => {
    const bold = { bold: true }
    const rows = wrap([span("hello "), span("big world", bold)], 10)
    expect(strings(rows)).toEqual(["hello big", "world"])
    expect(rows[1]![0]!.style).toEqual(bold)
  })

  test("breaks long words and keeps empty lines", () => {
    expect(strings(wrap([span("abcdefgh")], 3))).toEqual(["abc", "def", "gh"])
    expect(wrap([span("")], 3).length).toBe(1)
  })

  test("hanging rows line up after the gutter; control characters go", () => {
    expect(strings(wrapHanging([span("• "), span("one two three")], 9))).toEqual(["• one two", "  three"])
    expect(strings(wrap([span("a\tb\x1b[0m")], 20))).toEqual(["a    b[0m"])
  })
})

// The owner, with 15 subagents: a Task's line ended in the CLI's raw
// `duration_ms: 6300</usage>`.
describe("a Task's result", () => {
  const output = [
    "Hallo! I said hello in German.",
    "agentId: a1b2c3 (for resuming to continue this agent's work if needed)",
    "<usage>total_tokens: 28123",
    "tool_uses: 0",
    "duration_ms: 6300</usage>",
  ].join("\n")
  const events: Event[] = [
    { kind: "tool_call", id: "t1", name: "Task", input: { description: "say hello in German", subagent_type: "general-purpose", prompt: "hi" } },
    { kind: "tool_result", id: "t1", output, is_error: false },
  ]

  test("its line says how long it took and what it spent, never the tags", () => {
    const rows = texts(events)
    expect(rows[0]).toContain("Task say hello in German")
    expect(rows[0]).toMatch(/… 6\.3s · 28k tokens  ▸$/)
    expect(rows.join("\n")).not.toMatch(/usage>|duration_ms|agentId/)
  })

  test("opened, it shows the answer without the CLI's lines", () => {
    const rows = texts(events, "", 80, true)
    expect(rows.join("\n")).toContain("Hallo! I said hello in German.")
    expect(rows.join("\n")).not.toMatch(/usage>|duration_ms|agentId|total_tokens/)
  })

  test("without a usage block, the answer's first line", () => {
    const plain = [events[0]!, { kind: "tool_result", id: "t1", output: "All 3 checks pass.\nDetails follow.", is_error: false } as Event]
    expect(texts(plain)[0]).toMatch(/… All 3 checks pass\.  ▸$/)
  })
})

// The owner: a table in an answer showed as raw `| a | b |` text.
describe("markdown tables", () => {
  const table = [
    "Results:",
    "",
    "| Language | Greeting | Time |",
    "|:---------|:--------:|-----:|",
    "| German | Hallo | 6.3s |",
    "| Japanese | こんにちは | 12s |",
    "| a \\| b | ok | 1s |",
  ].join("\n")
  const show = (columns: number) => markdownLines(table, columns).map((l) => plain(l))

  test("draw as aligned columns in light box lines", () => {
    expect(show(60)).toEqual([
      "Results:",
      "",
      "┌──────────┬────────────┬──────┐",
      "│ Language │  Greeting  │ Time │",
      "├──────────┼────────────┼──────┤",
      "│ German   │   Hallo    │ 6.3s │",
      "│ Japanese │ こんにちは │  12s │",
      "│ a | b    │     ok     │   1s │",
      "└──────────┴────────────┴──────┘",
    ])
    const lines = markdownLines(table, 60)
    expect(lines[2]![0]!.style).toEqual({ fg: "t4" })
    expect(lines[3]!.find((s) => s.text === "Language")?.style).toEqual({ fg: "t0b", bold: true })
  })

  test("too wide, the widest columns narrow and their cells wrap; nothing passes the edge", () => {
    const wide = ["| Step | What happens |", "|---|---|", "| 1 | the server starts and reads every plugin it finds in the folder |"].join("\n")
    const rows = markdownLines(wide, 40).map((l) => plain(l))
    for (const row of rows) expect(width(row)).toBeLessThanOrEqual(40)
    expect(rows[0]).toBe("┌──────┬───────────────────────────────┐")
    expect(rows.slice(3, -1).every((r) => r.startsWith("│ ") && r.endsWith(" │"))).toBe(true)
    expect(rows.slice(3, -1).map((r) => r.split("│")[2]!.trim()).join(" ")).toBe(
      "the server starts and reads every plugin it finds in the folder",
    )
  })

  test("a row of pipes without its divider is text", () => {
    expect(show(60).length).toBeGreaterThan(0)
    expect(markdownLines("a | b", 40).map((l) => plain(l))).toEqual(["a | b"])
  })
})

test("a tool's mark changes with each output, past the 20 lines it shows", () => {
  const t = new Transcript()
  t.apply({ kind: "tool_call", id: "1", name: "Bash", input: { command: "watch" } })
  for (let i = 0; i < 25; i++) t.apply({ kind: "tool_output", id: "1", text: "tick\n" })
  const before = t.marks()
  t.apply({ kind: "tool_output", id: "1", text: "tick\n" })
  expect(t.marks()).not.toEqual(before)
})

test("a thought's mark changes when it finishes, its text the same", () => {
  const t = new Transcript()
  t.apply({ kind: "thinking_delta", text: "an idea" }, 1000)
  const before = t.marks()
  t.apply({ kind: "thinking", id: "th1", text: "an idea", duration_ms: 1000 }, 2000)
  expect(t.marks()).not.toEqual(before)
})
