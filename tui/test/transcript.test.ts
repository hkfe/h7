import { describe, expect, test } from "bun:test"

import type { Event } from "../src/protocol"
import { codeLine, inline, markdownLines } from "../src/view/markdown"
import { type Line, plain, span, wrap, wrapHanging } from "../src/view/text"
import { stripAnsi, toolSummary, toolVerb } from "../src/view/tools"
import { Transcript } from "../src/view/transcript"

const strings = (lines: Line[]) => lines.map((l) => plain(l).trimEnd())

/** The chat's rows at `columns`, without blank rows. */
function texts(events: Event[], cwd = "", columns = 80, expanded = false): string[] {
  const t = new Transcript(cwd)
  events.forEach((e) => t.apply(e))
  return strings(t.rows(columns, { expanded: () => expanded }).lines).filter((l) => l.length > 0)
}

const bash = (id: string, command: string): Event => ({ kind: "tool_call", id, name: "Bash", input: { command } })
const result = (id: string, output: string, is_error = false): Event => ({ kind: "tool_result", id, output, is_error })
const ended: Event = { kind: "turn_ended", usage: {}, cost_usd: 0, duration_ms: 0, context_used: 0, context_window: 0 }

/** A row in the text column: after the gutter. */
const at = (text: string) => `       ${text}`
const you = (text: string) => `  you  ${text}`
const h7 = (text: string) => `   h7  ${text}`

describe("transcript", () => {
  test("streamed text is replaced by the finished block", () => {
    const events: Event[] = [
      { kind: "user", text: "hi" },
      { kind: "thinking_delta", text: "" },
      { kind: "text_delta", text: "Hel" },
      { kind: "text_delta", text: "lo" },
    ]
    expect(texts(events)).toEqual([you("hi"), h7("Hello")])
    expect(texts([...events, { kind: "text", text: "Hello **you**" }])).toEqual([you("hi"), h7("Hello you")])
  })

  // The owner's first message: "hey" showed only `• Hey! What` until the next
  // message. Every delta must show at once, and the finished block in full,
  // with nothing held back for a later event.
  test("a streaming answer shows every delta at once, and all of it when it ends", () => {
    const t = new Transcript()
    const shown = () => strings(t.rows(60).lines).filter(Boolean)
    t.apply({ kind: "user", text: "hey" })
    t.apply({ kind: "thinking_delta", text: "" })
    expect(shown()).toEqual([you("hey")])
    t.apply({ kind: "text_delta", text: "Hey! What" })
    expect(shown()).toEqual([you("hey"), h7("Hey! What")])
    t.apply({ kind: "text_delta", text: " are you working on" })
    expect(shown()).toEqual([you("hey"), h7("Hey! What are you working on")])
    t.apply({ kind: "text_delta", text: " today?" })
    t.apply({ kind: "text", text: "Hey! What are you working on today?" })
    expect(shown()).toEqual([you("hey"), h7("Hey! What are you working on today?")])
    t.apply(ended)
    expect(shown()).toEqual([you("hey"), h7("Hey! What are you working on today?")])
  })

  test("a final text without deltas, and deltas without a final text, both show in full", () => {
    expect(texts([{ kind: "user", text: "q" }, { kind: "text", text: "whole answer" }, ended])).toEqual([you("q"), h7("whole answer")])
    expect(texts([{ kind: "text_delta", text: "line one\nline " }, { kind: "text_delta", text: "two" }, ended])).toEqual([
      h7("line one"),
      at("line two"),
    ])
  })

  test("the speaker's name on a turn's first row; a blank row between turns and after tools; rows say which item they belong to", () => {
    const t = new Transcript()
    t.apply({ kind: "user", text: "hi" })
    t.apply({ kind: "text", text: "looking" })
    t.apply(bash("1", "ls"))
    t.apply(bash("2", "pwd"))
    t.apply({ kind: "text", text: "done" })
    t.apply({ kind: "user", text: "again" })
    t.apply({ kind: "text", text: "sure" })
    const { lines, owners } = t.rows(40)
    expect(strings(lines)).toEqual([
      you("hi"),
      "",
      h7("looking"),
      at("▸ run    ls"),
      at("▸ run    pwd"),
      "",
      at("done"),
      "",
      you("again"),
      "",
      h7("sure"),
    ])
    expect(owners).toEqual([0, 1, 1, 2, 3, 4, 4, 5, 5, 6, 6])
  })

  test("you in bold and your text in the terminal's colour; h7 in the accent; text hangs in its column", () => {
    const t = new Transcript()
    t.apply({ kind: "user", text: "one\ntwo" })
    t.apply({ kind: "text", text: "ok, and a longer line that wraps" })
    const { lines } = t.rows(28)
    expect(strings(lines)).toEqual([you("one"), at("two"), "", h7("ok, and a longer"), at("line that wraps")])
    expect(lines[0]!.find((s) => s.text === "you")?.style).toEqual({ bold: true })
    expect(lines[0]!.find((s) => s.text === "one")?.style).toBeUndefined()
    expect(lines[3]!.find((s) => s.text === "h7")?.style).toEqual({ fg: "accent", bold: true })
    // The answer is in the terminal's own colour.
    expect(lines[3]!.slice(3).every((s) => s.style?.fg === undefined)).toBe(true)
  })

  test("running and finished tools: an accent spinner, then a dim marker, a dim verb, the target and a dim detail", () => {
    const t = new Transcript()
    t.apply(bash("1", "sleep 1"))
    t.apply(bash("2", "ls"))
    t.apply(result("2", "a\nb\nc\nd\ne"))
    expect(strings(t.rows(80, { spinner: "⠙" }).lines)).toEqual([
      h7("⠙ run    sleep 1"),
      at("▸ run    ls · 5 lines"),
      at("    a"),
      at("    b"),
      at("    c"),
      at("    … +2 lines · ctrl+o to expand"),
    ])
    const running = t.rows(80, { spinner: "⠙" }).lines[0]!
    expect(running.find((s) => s.text === "⠙ ")?.style?.fg).toBe("accent")
    t.apply(result("1", ""))
    const { lines } = t.rows(80)
    expect(strings(lines)[0]).toBe(h7("▸ run    sleep 1 · no output"))
    const row = lines[0]!.slice(3)
    expect(row[0]).toEqual({ text: "▸ ", style: { fg: "dim" } })
    expect(row[1]).toEqual({ text: "run   ", style: { fg: "dim" } })
    expect(row.find((s) => s.text === "sleep 1")?.style).toBeUndefined()
    expect(row.find((s) => s.text === "no output")?.style?.fg).toBe("dim")
  })

  test("a turn that ends closes its tools", () => {
    expect(texts([bash("1", "sleep 9"), ended])).toEqual([h7("▸ run    sleep 9 · interrupted")])
  })

  test("reads and searches count lines; a failure has a red × and a dim error", () => {
    const t = new Transcript("/work")
    for (const e of [
      { kind: "tool_call", id: "2", name: "Read", input: { file_path: "/work/x.rs" } } as Event,
      result("2", "1\n2\n3\n4\n5\n6\n"),
      { kind: "tool_call", id: "4", name: "Grep", input: { pattern: "fn" } } as Event,
      result("4", "a.rs\nb.rs"),
      bash("3", "false"),
      result("3", "exit 1\nmore", true),
    ])
      t.apply(e)
    const { lines } = t.rows(80)
    expect(strings(lines).filter((l) => l)).toEqual([
      h7("▸ read   x.rs · 6 lines"),
      at('▸ search "fn" · 2 files'),
      at("× run    false · exit 1"),
      at("    … +1 line · ctrl+o to expand"),
    ])
    const failed = lines.findIndex((l) => plain(l).includes("× run"))
    expect(lines[failed]!.find((s) => s.text === "× ")?.style?.fg).toBe("red")
    expect(lines[failed]!.find((s) => s.text === "exit 1")?.style?.fg).toBe("dim")
  })

  test("an expanded tool shows all of its output", () => {
    const events = [bash("1", "seq 5"), result("1", "1\n2\n3\n4\n5\n")]
    expect(texts(events, "", 80, true)).toEqual([h7("▸ run    seq 5 · 5 lines"), ...["1", "2", "3", "4", "5"].map((n) => at(`    ${n}`))])
  })

  test("edits show +N −N in green and red, then a numbered diff on red and green lines", () => {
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
    expect(strings(lines)).toEqual([h7("▸ edit   src/a.rs  +2 −1"), at("    12 - one"), at("    12 + two"), at("    13 + three")])
    expect(lines[0]!.find((s) => s.text === "+2")?.style?.fg).toBe("green")
    expect(lines[0]!.find((s) => s.text === "−1")?.style?.fg).toBe("red")
    // The diff lines fill the text column on their colour, indented under the tool.
    expect(plain(lines[1]!).length).toBe(59)
    expect(lines[1]!.filter((s) => s.style?.bg).length).toBeGreaterThan(0)
    expect(lines[1]!.slice(2).every((s) => s.style?.bg === "removed")).toBe(true)
    expect(lines[2]!.slice(2).every((s) => s.style?.bg === "added")).toBe(true)
    expect(lines[1]![0]!.style?.bg).toBeUndefined()
    expect(lines[1]![1]!.style?.bg).toBeUndefined()
  })

  test("thinking is a dim italic line that unfolds; redacted thinking shows nothing", () => {
    const events: Event[] = [{ kind: "thinking_delta", text: "First idea.\nSecond idea." }]
    const t = new Transcript()
    events.forEach((e) => t.apply(e))
    expect(strings(t.rows(80).lines)).toEqual([h7("▸ thinking…")])
    t.apply({ kind: "text", text: "ok" })
    const folded = t.rows(80).lines
    expect(strings(folded)).toEqual([h7("▸ thinking"), at("ok")])
    expect(folded[0]!.find((s) => s.text === "thinking")?.style).toEqual({ fg: "dim", italic: true })
    expect(strings(t.rows(80, { expanded: () => true }).lines)).toEqual([
      h7("▸ thinking"),
      at("    First idea."),
      at("    Second idea."),
      at("ok"),
    ])
    expect(texts([{ kind: "thinking_delta", text: "" }, { kind: "text", text: "ok" }])).toEqual([h7("ok")])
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
    expect(strings(lines).filter(Boolean)).toEqual([h7("! heads up"), at("claude exited"), at("× broken")])
    expect(lines[lines.length - 1]![1]!.style?.fg).toBe("red")
  })

  test("other tools read with H7's lowercase verbs", () => {
    const title = (name: string, input: unknown) => {
      const t = toolVerb(name, input, "/w")
      return `${t.verb} ${t.target}`.trim()
    }
    expect(title("Write", { file_path: "/w/a.txt" })).toBe("write a.txt")
    expect(title("Glob", { pattern: "**/*.rs" })).toBe("search **/*.rs")
    expect(title("WebFetch", { url: "https://x.dev" })).toBe("fetch https://x.dev")
    expect(title("Task", { description: "look around" })).toBe("task look around")
    expect(title("TodoWrite", { todos: [] })).toBe("todos")
    expect(title("NewTool", { n: 1 })).toBe('newtool {"n":1}')
    expect(title("mcp__github__get_issue", { n: 1 })).toBe('github:get_issue {"n":1}')
  })

  test("long or structured inputs are summarized on one line", () => {
    expect(toolSummary("Bash", { command: "a\nb" })).toBe("a …")
    expect(toolSummary("Custom", { x: 1 })).toBe('{"x":1}')
    expect(toolSummary("Custom", {})).toBe("")
  })

  test("escape sequences are stripped from output", () => {
    expect(stripAnsi("\x1b[31mred\x1b[0m \x1b]0;title\x07ok")).toBe("red ok")
  })
})

describe("markdown", () => {
  test("blocks render with markers replaced; headings are bold, lists plain", () => {
    const lines = markdownLines("# Title\n## Sub\n- one\n2. two\n> quoted\n\n---\nplain", 20)
    expect(strings(lines)).toEqual(["Title", "Sub", "• one", "2. two", "│ quoted", "", "─".repeat(20), "plain"])
    expect(lines[0]![0]!.style).toMatchObject({ bold: true })
    expect(lines[1]![0]!.style).toEqual({ bold: true })
    expect(lines[2]![0]!.style?.fg).toBeUndefined()
  })

  test("fenced code is indented, with no box and no background", () => {
    const lines = markdownLines("Look:\n```rust\nlet x = 1;\n```\nafter", 20)
    expect(strings(lines)).toEqual(["Look:", "", "  let x = 1;", "", "after"])
    for (const row of lines) expect(row.every((s) => s.style?.bg === undefined)).toBe(true)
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
    expect(spans[1]!.style).toEqual({ fg: "violet" })
    expect(spans[3]!.style?.bold).toBe(true)
    expect(spans[5]!.style?.italic).toBe(true)
    const link = spans.find((s) => s.text === "docs")!
    expect(link.style).toMatchObject({ fg: "blue", underline: true, link: "https://x.dev" })
    expect(spans.find((s) => s.text === "https://y.dev")?.style?.link).toBe("https://y.dev")
  })

  test("code has light syntax colours", () => {
    const line = codeLine('let s = f("hi", 42); // note', "rust")
    expect(line[0]).toEqual({ text: "let", style: { fg: "magenta" } })
    expect(line.some((s) => s.text === '"hi"' && s.style?.fg === "green")).toBe(true)
    expect(line.some((s) => s.text === "f" && s.style?.fg === "blue")).toBe(true)
    expect(line.some((s) => s.text === "42" && s.style?.fg === "yellow")).toBe(true)
    expect(line[line.length - 1]!.text).toBe("// note")
    expect(codeLine("+added", "diff")[0]!.style?.fg).toBe("green")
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
