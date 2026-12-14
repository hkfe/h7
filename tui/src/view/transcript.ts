// The chat as the TUI shows it, built from server events. A stored chat
// and a live one go through the same `apply`. The whole chat is drawn as
// rows for a width; finished items keep their rows until the width or
// their folding changes, so Markdown is parsed once per finished answer.
// It reads like Claude Code, one blank row between items:
//
//   > make hello.py take a name
//
//   ● Read(hello.py)
//     └ Read 6 lines
//
//   ● I'll update hello.py to read a name.

import type { Event } from "../protocol"
import { markdownLines } from "./markdown"
import { MARK } from "../ui/spinner"
import { type Line, type Style, span, wrap, wrapHanging } from "./text"
import { type Tool, toolRows } from "./tools"

export type Item =
  | { kind: "user"; text: string }
  | { kind: "assistant"; text: string; done: boolean }
  | { kind: "thinking"; text: string; done: boolean }
  | { kind: "tool"; tool: Tool }
  | { kind: "notice"; text: string; level: "info" | "warn" | "error" }
  /** Lines shown as they are (help). */
  | { kind: "info"; lines: Line[] }

/** The chat's rows, and the item each row belongs to. */
export interface Rows {
  lines: Line[]
  owners: number[]
}

/** How rows are drawn besides the width. */
export interface RowOptions {
  /** True if item `index` is unfolded. */
  expanded?: (index: number) => boolean
  /** The part of a streaming answer shown so far, if not all of it. */
  shown?: (item: Item) => string | undefined
  /** Running tools' bullets are off, this frame: they blink. */
  blink?: boolean
}

function finished(item: Item): boolean {
  switch (item.kind) {
    case "assistant":
    case "thinking":
      return item.done
    case "tool":
      return item.tool.result !== undefined || item.tool.ended
    default:
      return true
  }
}

/** Items that fold: tools and thinking. */
export const folds = (item: Item | undefined) => item?.kind === "tool" || item?.kind === "thinking"

/** Columns an item's text is indented by, after its bullet. */
export const INDENT = 2

export class Transcript {
  items: Item[] = []
  private cache = new Map<Item, { key: string; lines: Line[] }>()

  /** `cwd`: the folder paths are shown relative to. */
  constructor(public cwd = "") {}

  apply(event: Event) {
    const last = this.items[this.items.length - 1]
    switch (event.kind) {
      case "user":
        this.settle()
        this.items.push({ kind: "user", text: event.text })
        break
      case "thinking_delta":
        if (last?.kind === "thinking" && !last.done) last.text += event.text
        else this.items.push({ kind: "thinking", text: event.text, done: false })
        break
      case "text_delta":
        this.finishThinking()
        if (last?.kind === "assistant" && !last.done) last.text += event.text
        else this.items.push({ kind: "assistant", text: event.text, done: false })
        break
      case "text": {
        this.finishThinking()
        const current = this.items[this.items.length - 1]
        if (current?.kind === "assistant" && !current.done) {
          current.text = event.text
          current.done = true
        } else {
          this.items.push({ kind: "assistant", text: event.text, done: true })
        }
        break
      }
      case "tool_call":
        this.settle()
        this.items.push({ kind: "tool", tool: { id: event.id, name: event.name, input: event.input, ended: false } })
        break
      case "tool_result": {
        for (let i = this.items.length - 1; i >= 0; i--) {
          const item = this.items[i]!
          if (item.kind === "tool" && item.tool.id === event.id) {
            item.tool.result = { output: event.output, isError: event.is_error }
            break
          }
        }
        break
      }
      case "notice":
        this.items.push({ kind: "notice", text: event.text, level: event.level })
        break
      case "turn_ended":
        this.close()
        break
      case "ended":
        this.close()
        this.items.push({ kind: "notice", text: event.reason, level: "info" })
        break
      default:
        break
    }
  }

  notice(text: string, level: "info" | "warn" | "error" = "info") {
    this.items.push({ kind: "notice", text, level })
  }

  info(lines: Line[]) {
    this.items.push({ kind: "info", lines })
  }

  /** Marks everything finished: streaming text, and tools that will get no result. */
  close() {
    this.settle()
    for (const item of this.items) if (item.kind === "tool") item.tool.ended = true
  }

  private finishThinking() {
    const last = this.items[this.items.length - 1]
    if (last?.kind === "thinking") last.done = true
  }

  private settle() {
    this.finishThinking()
    const last = this.items[this.items.length - 1]
    if (last?.kind === "assistant") last.done = true
  }

  /** The whole chat as rows of at most `columns`. */
  rows(columns: number, options: RowOptions = {}): Rows {
    const expanded = options.expanded ?? (() => false)
    const lines: Line[] = []
    const owners: number[] = []
    this.items.forEach((item, i) => {
      const open = folds(item) && expanded(i)
      const shown = item.kind === "assistant" ? options.shown?.(item) : undefined
      const key = `${columns}:${open}`
      let cached = this.cache.get(item)
      const keep = finished(item) && shown === undefined
      if (!cached || cached.key !== key || !keep) {
        const drawn: Item = shown === undefined ? item : { kind: "assistant", text: shown, done: false }
        cached = { key, lines: itemLines(drawn, columns, open, this.cwd, options.blink) }
        if (keep) this.cache.set(item, cached)
      }
      if (cached.lines.length === 0) return
      // One blank row between items.
      if (lines.length > 0) {
        lines.push([])
        owners.push(i)
      }
      for (const line of cached.lines) {
        lines.push(line)
        owners.push(i)
      }
    })
    return { lines, owners }
  }

  /** True while the model is thinking (and has not started answering). */
  thinking(): boolean {
    const last = this.items[this.items.length - 1]
    return last?.kind === "thinking" && !last.done
  }
}

/** `bullet` then `body`, its rows lined up after the bullet. */
function bulleted(bullet: Line, body: Line[]): Line[] {
  return body.map((row, i) => (i === 0 ? [...bullet, ...row] : row.length > 0 ? [span(" ".repeat(INDENT)), ...row] : row))
}

/** One item's rows at `columns`. */
export function itemLines(item: Item, columns: number, expanded: boolean, cwd: string, blink = false): Line[] {
  const inner = Math.max(1, columns - INDENT)
  switch (item.kind) {
    case "user": {
      const rows = item.text
        .replace(/\n$/, "")
        .split("\n")
        .flatMap((row) => wrap([span(row, USER)], inner))
      return bulleted([span("> ", USER)], rows)
    }
    case "assistant": {
      const rows = markdownLines(item.text, inner)
      if (rows.length === 0) return []
      return bulleted([span("● ")], rows)
    }
    case "thinking":
      return thinkingLines(item, columns, expanded)
    case "tool":
      return toolRows(item.tool, cwd, columns, expanded, blink)
    case "notice": {
      const error = item.level === "error" || item.text.startsWith("error") || item.text.startsWith("could not")
      const warn = item.level === "warn"
      if (!error && !warn) return wrapHanging([span("  └ ", DIM), span(item.text, DIM)], columns)
      const bullet = span("● ", { fg: error ? "red" : "yellow" })
      return wrapHanging([bullet, span(item.text)], columns)
    }
    case "info":
      return item.lines.flatMap((line) => wrapHanging(line, columns))
  }
}

const USER: Style = { fg: "dim" }
const DIM: Style = { fg: "dim" }

/** A thought: its last line while it streams, its first when done, all of it unfolded. */
function thinkingLines(item: Extract<Item, { kind: "thinking" }>, columns: number, expanded: boolean): Line[] {
  const style: Style = { fg: "dim", italic: true }
  const text = item.text.trim()
  // Thinking Claude does not show (redacted) shows only on the spinner line.
  if (!text) return []
  const head = item.done ? `${MARK} Thought` : `${MARK} Thinking…`
  if (!expanded) return [[span(item.done ? `${head} (ctrl+o to expand)` : head, style)]]
  const rows = text.split("\n").flatMap((row) => wrapHanging([span("  ", style), span(row, style)], columns))
  return [[span(head, style)], ...rows]
}
