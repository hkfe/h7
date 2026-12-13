import { describe, expect, test } from "bun:test"

import type { Event } from "../src/protocol"
import { codeLine, inline, Markdown, render } from "../src/view/markdown"
import { type Line, plain, span, wrap, wrapHanging } from "../src/view/text"
import { stripAnsi, toolSummary } from "../src/view/tools"
import { Transcript } from "../src/view/transcript"

const strings = (lines: Line[]) => lines.map(plain)

/** History so far and the live part, without blank lines (on a copy). */
function texts(events: Event[], cwd = ""): string[] {
  const t = new Transcript(cwd)
  events.forEach((e) => t.apply(e))
  return strings([...t.takeHistory(), ...t.liveLines()]).filter((l) => l.length > 0)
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
    expect(texts(events)).toEqual(["› hi", "∴ Thought", "• Hello"])
    expect(texts([...events, { kind: "text", text: "Hello **you**" }])).toEqual(["› hi", "∴ Thought", "• Hello you"])
  })

  test("a streaming answer moves to history line by line", () => {
    const t = new Transcript()
    t.apply({ kind: "text_delta", text: "One" })
    expect(t.takeHistory()).toEqual([])
    expect(strings(t.liveLines())).toEqual(["• One"])
    t.apply({ kind: "text_delta", text: " line\n\nTw" })
    expect(strings(t.takeHistory())).toEqual(["", "• One line"])
    // The blank line waits for the text after it.
    expect(strings(t.liveLines())).toEqual(["", "  Tw"])
    t.apply({ kind: "text_delta", text: "o\n" })
    expect(strings(t.takeHistory())).toEqual(["", "  Two"])
    expect(t.liveLines()).toEqual([])
    t.apply({ kind: "text", text: "One line\n\nTwo\n" })
    expect(t.takeHistory()).toEqual([])
    expect(t.liveLines()).toEqual([])
  })

  test("finished cells move into history in order", () => {
    const t = new Transcript()
    t.apply(bash("1", "sleep 1"))
    t.apply(bash("2", "ls"))
    t.apply(result("2", "a"))
    // The first tool still runs, so both stay live.
    expect(t.takeHistory()).toEqual([])
    expect(strings(t.liveLines())).toEqual(["• Running sleep 1", "• Ran ls", "  └ a"])
    t.apply(result("1", ""))
    expect(strings(t.takeHistory())).toEqual(["", "• Ran sleep 1", "  └ (no output)", "• Ran ls", "  └ a"])
    expect(t.liveLines()).toEqual([])
  })

  test("a turn that ends closes its tools", () => {
    const t = new Transcript()
    t.apply(bash("1", "sleep 9"))
    t.apply(ended)
    expect(strings(t.takeHistory())).toEqual(["", "• Ran sleep 9"])
  })

  test("commands show their first output lines and failures show red", () => {
    const t = new Transcript()
    for (const e of [
      bash("1", "seq 6"),
      result("1", "1\n2\n3\n4\n5\n6\n"),
      { kind: "tool_call", id: "2", name: "Read", input: { file_path: "/work/x.rs" } } as Event,
      result("2", "file text"),
      bash("3", "false"),
      result("3", "exit 1", true),
    ])
      t.apply(e)
    const lines = t.takeHistory()
    expect(strings(lines).filter((l) => l)).toEqual([
      "• Ran seq 6",
      "  └ 1",
      "    2",
      "    3",
      "    4",
      "    … +2 lines",
      "• Read /work/x.rs",
      "• Ran false",
      "  └ exit 1",
    ])
    expect(lines[lines.length - 1]![1]!.style?.fg).toBe("red")
    expect(lines[lines.length - 2]![0]!.style?.fg).toBe("red")
  })

  test("edits show counts and a diff with paths made relative", () => {
    const edit: Event = {
      kind: "tool_call",
      id: "e",
      name: "Edit",
      input: { file_path: "/work/src/a.rs", old_string: "one", new_string: "two\nthree" },
    }
    expect(texts([edit, result("e", "ok")], "/work")).toEqual([
      "• Edited src/a.rs (+2 -1)",
      "  └ -one",
      "    +two",
      "    +three",
    ])
  })

  test("notices and the end of claude are shown", () => {
    expect(
      texts([
        { kind: "notice", text: "heads up", level: "warn" },
        { kind: "ended", reason: "claude exited" },
      ]),
    ).toEqual(["• heads up", "• claude exited"])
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
    const lines = render("# Title\n- one\n2. two\n> quoted\n```rust\nlet x = 1;\n```\nplain")
    expect(strings(lines)).toEqual(["Title", "- one", "2. two", "▌ quoted", "  let x = 1;", "plain"])
  })

  test("inline code, bold and italic are styled", () => {
    const spans = inline("a `b` **c** *d* e*", undefined)
    expect(spans.map((s) => s.text).join("")).toBe("a b c d e*")
    expect(spans[1]!.style?.fg).toBe("accent")
    expect(spans[3]!.style?.bold).toBe(true)
    expect(spans[5]!.style?.italic).toBe(true)
  })

  test("code is lightly highlighted", () => {
    const line = codeLine('let s = "hi"; // note', "rust")
    expect(line[1]).toEqual({ text: "let", style: { fg: "magenta" } })
    expect(line.some((s) => s.text === '"hi"' && s.style?.fg === "green")).toBe(true)
    expect(line[line.length - 1]!.text).toBe("// note")
    expect(codeLine("+added", "diff")[1]!.style?.fg).toBe("green")
  })

  test("the fence state carries across lines", () => {
    const md = new Markdown()
    expect(md.line("```")).toBeUndefined()
    expect(plain(md.line("# not a heading")!)).toBe("  # not a heading")
    expect(md.line("```")).toBeUndefined()
    expect(plain(md.line("# heading")!)).toBe("heading")
  })
})

describe("wrap", () => {
  test("wraps at spaces and keeps styles", () => {
    const bold = { bold: true }
    const rows = wrap([span("hello "), span("big world", bold)], 10)
    expect(strings(rows)).toEqual(["hello big ", "world"])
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
