import { describe, expect, test } from "bun:test"

import type { Event } from "../src/protocol"
import { codeLine, inline, markdownLines } from "../src/view/markdown"
import { type Line, plain, span, wrap, wrapHanging } from "../src/view/text"
import { stripAnsi, toolSummary } from "../src/view/tools"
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

describe("transcript", () => {
  test("streamed text is replaced by the finished block", () => {
    const events: Event[] = [
      { kind: "user", text: "hi" },
      { kind: "thinking_delta", text: "" },
      { kind: "text_delta", text: "Hel" },
      { kind: "text_delta", text: "lo" },
    ]
    expect(texts(events)).toEqual(["▌ you", "▌ hi", "◆ h7", "  Hello"])
    expect(texts([...events, { kind: "text", text: "Hello **you**" }])).toEqual(["▌ you", "▌ hi", "◆ h7", "  Hello you"])
  })

  // The owner's first message: "hey" showed only `• Hey! What` until the next
  // message. Every delta must show at once, and the finished block in full,
  // with nothing held back for a later event.
  test("a streaming answer shows every delta at once, and all of it when it ends", () => {
    const t = new Transcript()
    const shown = () => strings(t.rows(60).lines).filter(Boolean)
    t.apply({ kind: "user", text: "hey" })
    t.apply({ kind: "thinking_delta", text: "" })
    expect(shown()).toEqual(["▌ you", "▌ hey"])
    t.apply({ kind: "text_delta", text: "Hey! What" })
    expect(shown()).toEqual(["▌ you", "▌ hey", "◆ h7", "  Hey! What"])
    t.apply({ kind: "text_delta", text: " are you working on" })
    expect(shown()).toEqual(["▌ you", "▌ hey", "◆ h7", "  Hey! What are you working on"])
    t.apply({ kind: "text_delta", text: " today?" })
    t.apply({ kind: "text", text: "Hey! What are you working on today?" })
    expect(shown()).toEqual(["▌ you", "▌ hey", "◆ h7", "  Hey! What are you working on today?"])
    t.apply(ended)
    expect(shown()).toEqual(["▌ you", "▌ hey", "◆ h7", "  Hey! What are you working on today?"])
  })

  test("a final text without deltas, and deltas without a final text, both show in full", () => {
    expect(texts([{ kind: "user", text: "q" }, { kind: "text", text: "whole answer" }, ended])).toEqual([
      "▌ you",
      "▌ q",
      "◆ h7",
      "  whole answer",
    ])
    expect(texts([{ kind: "text_delta", text: "line one\nline " }, { kind: "text_delta", text: "two" }, ended])).toEqual([
      "◆ h7",
      "  line one",
      "  line two",
    ])
  })

  test("rows say which item they belong to; an answer goes under one label", () => {
    const t = new Transcript()
    t.apply({ kind: "user", text: "hi" })
    t.apply(bash("1", "ls"))
    t.apply(bash("2", "pwd"))
    t.apply({ kind: "text", text: "done" })
    const { lines, owners, answering } = t.rows(40)
    expect(strings(lines)).toEqual(["▌ you", "▌ hi", "", "◆ h7", "  • Running ls", "  • Running pwd", "", "  done"])
    expect(owners).toEqual([0, 0, 1, 1, 1, 2, 3, 3])
    expect(answering).toBe(true)
    // A new turn: two blank rows, and the next answer gets its own label.
    t.apply({ kind: "user", text: "again" })
    expect(t.rows(40).answering).toBe(false)
    t.apply({ kind: "text", text: "sure" })
    expect(strings(t.rows(40).lines).slice(8)).toEqual(["", "", "▌ you", "▌ again", "", "◆ h7", "  sure"])
  })

  test("user messages have a blue rail and a dim label; answers a purple label", () => {
    const t = new Transcript()
    t.apply({ kind: "user", text: "one\ntwo" })
    t.apply({ kind: "text", text: "ok" })
    const { lines } = t.rows(20)
    expect(strings(lines)).toEqual(["▌ you", "▌ one", "▌ two", "", "◆ h7", "  ok"])
    expect(lines[0]![0]!.style?.fg).toBe("blue")
    expect(lines[0]![1]!.style?.fg).toBe("dim")
    expect(lines[1]![0]!.style?.fg).toBe("blue")
    expect(lines[4]!.every((s) => s.style?.fg === "magenta")).toBe(true)
  })

  test("running and finished tools: a spinner, then a check and a short result", () => {
    const t = new Transcript()
    t.apply(bash("1", "sleep 1"))
    t.apply(bash("2", "ls"))
    t.apply(result("2", "a\nb\nc"))
    expect(strings(t.rows(80, { spinner: "⠋" }).lines)).toEqual(["◆ h7", "  ⠋ Running sleep 1", "  ✓ Ran ls · 3 lines"])
    t.apply(result("1", ""))
    expect(strings(t.rows(80).lines)).toEqual(["◆ h7", "  ✓ Ran sleep 1", "  ✓ Ran ls · 3 lines"])
    const head = t.rows(80).lines[1]!
    expect(head.find((s) => s.text === "✓")?.style?.fg).toBe("green")
    expect(head.find((s) => s.text === "Ran")?.style?.bold).toBe(true)
    expect(head.find((s) => s.text === " sleep 1")?.style?.fg).toBe("muted")
  })

  test("a turn that ends closes its tools", () => {
    expect(texts([bash("1", "sleep 9"), ended])).toEqual(["◆ h7", "  ✓ Ran sleep 9"])
  })

  test("reads and searches count lines; failures show red", () => {
    const t = new Transcript()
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
      "◆ h7",
      "  ✓ Read /work/x.rs · 6 lines",
      "  ✓ Searched fn · 2 results",
      "  ✗ Ran false",
      "    │ exit 1 … +1 lines",
    ])
    expect(lines[lines.length - 1]!.find((s) => s.text === "exit 1")?.style?.fg).toBe("red")
    expect(lines[lines.length - 2]!.find((s) => s.text === "✗")?.style?.fg).toBe("red")
  })

  test("an expanded tool shows all of its output in a dim block", () => {
    const events = [bash("1", "seq 3"), result("1", "1\n2\n3\n")]
    expect(texts(events, "", 80, true)).toEqual(["◆ h7", "  ✓ Ran seq 3 · 3 lines", "    │ 1", "    │ 2", "    │ 3"])
  })

  test("edits show green and red counts and a diff, with paths made relative", () => {
    const edit: Event = {
      kind: "tool_call",
      id: "e",
      name: "Edit",
      input: { file_path: "/work/src/a.rs", old_string: "one", new_string: "two\nthree" },
    }
    const t = new Transcript("/work")
    t.apply(edit)
    t.apply(result("e", "ok"))
    const { lines } = t.rows(80)
    expect(strings(lines)).toEqual(["◆ h7", "  ✓ Edited src/a.rs  +2 −1", "    │ - one", "    │ + two", "    │ + three"])
    expect(lines[1]!.find((s) => s.text === "+2")?.style?.fg).toBe("green")
    expect(lines[1]!.find((s) => s.text === "−1")?.style?.fg).toBe("red")
    expect(lines[2]!.find((s) => s.text === "- one")?.style?.fg).toBe("red")
    expect(lines[3]!.find((s) => s.text === "+ two")?.style?.fg).toBe("green")
  })

  test("thinking is one dim italic line that unfolds; redacted thinking shows nothing", () => {
    const events: Event[] = [{ kind: "thinking_delta", text: "First idea.\nSecond idea." }, { kind: "text", text: "ok" }]
    const t = new Transcript()
    events.forEach((e) => t.apply(e))
    const folded = t.rows(80).lines
    expect(strings(folded)).toEqual(["◆ h7", "  Thought: First idea.", "", "  ok"])
    expect(folded[1]![1]!.style).toEqual({ fg: "dim", italic: true })
    expect(strings(t.rows(80, { expanded: () => true }).lines)).toEqual([
      "◆ h7",
      "  Thought",
      "    First idea.",
      "    Second idea.",
      "",
      "  ok",
    ])
    expect(texts([{ kind: "thinking_delta", text: "" }, { kind: "text", text: "ok" }])).toEqual(["◆ h7", "  ok"])
  })

  test("a streaming answer shows only what has been revealed, and is not cached", () => {
    const t = new Transcript()
    t.apply({ kind: "text_delta", text: "Hello there" })
    const shown = (text: string | undefined) => strings(t.rows(40, { shown: () => text }).lines)
    expect(shown("Hel")).toEqual(["◆ h7", "  Hel"])
    expect(shown(undefined)).toEqual(["◆ h7", "  Hello there"])
  })

  test("notices and the end of claude are shown", () => {
    expect(
      texts([
        { kind: "notice", text: "heads up", level: "warn" },
        { kind: "ended", reason: "claude exited" },
        { kind: "notice", text: "broken", level: "error" },
      ]),
    ).toEqual(["! heads up", "• claude exited", "✗ broken"])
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
  test("blocks render with markers replaced", () => {
    const lines = markdownLines("# Title\n- one\n2. two\n> quoted\n\n---\nplain", 20)
    expect(strings(lines)).toEqual(["Title", "• one", "2. two", "▎ quoted", "", "─".repeat(20), "plain"])
    expect(lines[0]![0]!.style).toMatchObject({ bold: true, fg: "accent" })
    expect(lines[1]![0]!.style?.fg).toBe("accent")
  })

  test("fenced code is a shaded block with its language", () => {
    const lines = markdownLines("Look:\n```rust\nlet x = 1;\n```\nafter", 20)
    expect(strings(lines)).toEqual(["Look:", "", "  rust", "  let x = 1;", "", "", "after"])
    for (const row of lines.slice(2, 5)) {
      expect(plain(row).length).toBe(20)
      expect(row.every((s) => s.style?.bg === "code")).toBe(true)
    }
    expect(lines[2]!.find((s) => s.text === "rust")?.style?.fg).toBe("dim")
  })

  test("a half-streamed fence is still a code block", () => {
    const lines = markdownLines("```\n# not a heading", 30)
    expect(strings(lines)).toEqual(["", "  # not a heading"])
    expect(lines[1]!.every((s) => s.style?.bg === "code")).toBe(true)
  })

  test("long code lines wrap inside the block", () => {
    const lines = markdownLines("```\naaaa bbbb cccc\n```", 14)
    expect(strings(lines)).toEqual(["", "  aaaa bbbb", "  cccc", ""])
    for (const row of lines) expect(row.every((s) => s.style?.bg === "code")).toBe(true)
  })

  test("long paragraphs and list items wrap, lists with a hanging indent", () => {
    expect(strings(markdownLines("- one two three four", 12))).toEqual(["• one two", "  three four"])
    expect(strings(markdownLines("  - nested item here", 14))).toEqual(["  ◦ nested", "    item here"])
  })

  test("inline code, bold, italic and links are styled", () => {
    const spans = inline("a `b` **c** *d* e* [docs](https://x.dev) https://y.dev.", undefined)
    expect(spans.map((s) => s.text).join("")).toBe("a b c d e* docs https://y.dev.")
    expect(spans[1]!.style).toMatchObject({ fg: "blue", bg: "highlight" })
    expect(spans[3]!.style?.bold).toBe(true)
    expect(spans[5]!.style?.italic).toBe(true)
    const link = spans.find((s) => s.text === "docs")!
    expect(link.style).toMatchObject({ fg: "cyan", underline: true, link: "https://x.dev" })
    expect(spans.find((s) => s.text === "https://y.dev")?.style?.link).toBe("https://y.dev")
  })

  test("code has syntax colours", () => {
    const line = codeLine('let s = f("hi", 42); // note', "rust")
    expect(line[0]).toEqual({ text: "let", style: { fg: "magenta", bg: "code" } })
    expect(line.some((s) => s.text === '"hi"' && s.style?.fg === "green")).toBe(true)
    expect(line.some((s) => s.text === "f" && s.style?.fg === "blue")).toBe(true)
    expect(line.some((s) => s.text === "42" && s.style?.fg === "orange")).toBe(true)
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
