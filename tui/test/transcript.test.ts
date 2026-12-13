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
  return strings(t.rows(columns, () => expanded).lines).filter((l) => l.length > 0)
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
    expect(texts(events)).toEqual(["▌ hi", "Hello"])
    expect(texts([...events, { kind: "text", text: "Hello **you**" }])).toEqual(["▌ hi", "Hello you"])
  })

  // The owner's first message: "hey" showed only `• Hey! What` until the next
  // message. Every delta must show at once, and the finished block in full,
  // with nothing held back for a later event.
  test("a streaming answer shows every delta at once, and all of it when it ends", () => {
    const t = new Transcript()
    const shown = () => strings(t.rows(60).lines).filter(Boolean)
    t.apply({ kind: "user", text: "hey" })
    t.apply({ kind: "thinking_delta", text: "" })
    expect(shown()).toEqual(["▌ hey"])
    t.apply({ kind: "text_delta", text: "Hey! What" })
    expect(shown()).toEqual(["▌ hey", "Hey! What"])
    t.apply({ kind: "text_delta", text: " are you working on" })
    expect(shown()).toEqual(["▌ hey", "Hey! What are you working on"])
    t.apply({ kind: "text_delta", text: " today?" })
    t.apply({ kind: "text", text: "Hey! What are you working on today?" })
    expect(shown()).toEqual(["▌ hey", "Hey! What are you working on today?"])
    t.apply(ended)
    expect(shown()).toEqual(["▌ hey", "Hey! What are you working on today?"])
  })

  test("a final text without deltas, and deltas without a final text, both show in full", () => {
    expect(texts([{ kind: "user", text: "q" }, { kind: "text", text: "whole answer" }, ended])).toEqual(["▌ q", "whole answer"])
    expect(texts([{ kind: "text_delta", text: "line one\nline " }, { kind: "text_delta", text: "two" }, ended])).toEqual([
      "line one",
      "line two",
    ])
  })

  test("rows say which item they belong to, with a blank row between items", () => {
    const t = new Transcript()
    t.apply({ kind: "user", text: "hi" })
    t.apply(bash("1", "ls"))
    t.apply(bash("2", "pwd"))
    t.apply({ kind: "text", text: "done" })
    const { lines, owners } = t.rows(40)
    expect(strings(lines)).toEqual(["▌ hi", "", "⚙ Running ls", "⚙ Running pwd", "", "done"])
    expect(owners).toEqual([0, 1, 1, 2, 3, 3])
  })

  test("user messages have a bar and a background across the row", () => {
    const t = new Transcript()
    t.apply({ kind: "user", text: "one\ntwo" })
    const { lines } = t.rows(20)
    expect(strings(lines)).toEqual(["▌ one", "▌ two"])
    expect(plain(lines[0]!).length).toBe(20)
    expect(lines[0]!.every((s) => s.style?.bg === "surface")).toBe(true)
    expect(lines[0]![0]!.style?.fg).toBe("accent")
  })

  test("running and finished tools: an icon and a one-line summary", () => {
    const t = new Transcript()
    t.apply(bash("1", "sleep 1"))
    t.apply(bash("2", "ls"))
    t.apply(result("2", "a\nb\nc"))
    expect(strings(t.rows(80).lines)).toEqual(["⚙ Running sleep 1", "⚙ Ran ls", "  └ a … +2 lines"])
    t.apply(result("1", ""))
    expect(strings(t.rows(80).lines)).toEqual(["⚙ Ran sleep 1", "  └ (no output)", "⚙ Ran ls", "  └ a … +2 lines"])
  })

  test("a turn that ends closes its tools", () => {
    expect(texts([bash("1", "sleep 9"), ended])).toEqual(["⚙ Ran sleep 9"])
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
      "⚙ Read /work/x.rs",
      "  └ 6 lines",
      "⚙ Searched fn",
      "  └ 2 results",
      "✗ Ran false",
      "  └ exit 1 … +1 lines",
    ])
    expect(lines[lines.length - 1]![1]!.style?.fg).toBe("red")
    expect(lines[lines.length - 2]![0]!.style?.fg).toBe("red")
  })

  test("an expanded tool shows all of its output", () => {
    const events = [bash("1", "seq 3"), result("1", "1\n2\n3\n")]
    expect(texts(events, "", 80, true)).toEqual(["⚙ Ran seq 3", "  └ 1", "    2", "    3"])
  })

  test("edits show counts and a diff in green and red, with paths made relative", () => {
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
    expect(strings(lines)).toEqual(["⚙ Edited src/a.rs (+2 -1)", "  └ -one", "    +two", "    +three"])
    expect(lines[1]![1]!.style?.fg).toBe("red")
    expect(lines[2]![1]!.style?.fg).toBe("green")
  })

  test("thinking is one dim italic line that unfolds; redacted thinking shows nothing", () => {
    const events: Event[] = [{ kind: "thinking_delta", text: "First idea.\nSecond idea." }, { kind: "text", text: "ok" }]
    const t = new Transcript()
    events.forEach((e) => t.apply(e))
    const folded = t.rows(80).lines
    expect(strings(folded)).toEqual(["Thought: First idea.", "", "ok"])
    expect(folded[0]![0]!.style).toEqual({ dim: true, italic: true })
    expect(strings(t.rows(80, () => true).lines)).toEqual(["Thought", "  First idea.", "  Second idea.", "", "ok"])
    expect(texts([{ kind: "thinking_delta", text: "" }, { kind: "text", text: "ok" }])).toEqual(["ok"])
  })

  test("notices and the end of claude are shown", () => {
    expect(
      texts([
        { kind: "notice", text: "heads up", level: "warn" },
        { kind: "ended", reason: "claude exited" },
        { kind: "notice", text: "broken", level: "error" },
      ]),
    ).toEqual(["• heads up", "• claude exited", "✗ broken"])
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
  test("blocks render full width with markers replaced", () => {
    const lines = markdownLines("# Title\n- one\n2. two\n> quoted\n\n---\nplain", 20)
    expect(strings(lines)).toEqual(["Title", "• one", "2. two", "▌ quoted", "", "─".repeat(20), "plain"])
    expect(lines[0]![0]!.style).toMatchObject({ bold: true, fg: "accent" })
  })

  test("fenced code is a shaded block with its language", () => {
    const lines = markdownLines("Look:\n```rust\nlet x = 1;\n```\nafter", 20)
    expect(strings(lines)).toEqual(["Look:", "", " rust", " let x = 1;", "", "", "after"])
    for (const row of lines.slice(2, 5)) {
      expect(plain(row).length).toBe(20)
      expect(row.every((s) => s.style?.bg === "code")).toBe(true)
    }
  })

  test("a half-streamed fence is still a code block", () => {
    const lines = markdownLines("```\n# not a heading", 30)
    expect(strings(lines)).toEqual(["", " # not a heading"])
    expect(lines[1]!.every((s) => s.style?.bg === "code")).toBe(true)
  })

  test("long paragraphs and list items wrap, lists with a hanging indent", () => {
    expect(strings(markdownLines("- one two three four", 12))).toEqual(["• one two", "  three four"])
  })

  test("inline code, bold, italic and links are styled", () => {
    const spans = inline("a `b` **c** *d* e* [docs](https://x.dev) https://y.dev.", undefined)
    expect(spans.map((s) => s.text).join("")).toBe("a b c d e* docs (https://x.dev) https://y.dev.")
    expect(spans[1]!.style).toMatchObject({ fg: "accent", bg: "code" })
    expect(spans[3]!.style?.bold).toBe(true)
    expect(spans[5]!.style?.italic).toBe(true)
    const link = spans.find((s) => s.text === "docs")!
    expect(link.style).toMatchObject({ fg: "accent", underline: true, link: "https://x.dev" })
    expect(spans.find((s) => s.text === "https://y.dev")?.style?.link).toBe("https://y.dev")
  })

  test("code is lightly highlighted", () => {
    const line = codeLine('let s = "hi"; // note', "rust")
    expect(line[0]).toEqual({ text: "let", style: { fg: "magenta", bg: "code" } })
    expect(line.some((s) => s.text === '"hi"' && s.style?.fg === "green")).toBe(true)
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
