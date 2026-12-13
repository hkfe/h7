// The chat as the TUI shows it, built from server events. A stored chat
// and a live one go through the same `apply`. The whole chat is drawn as
// rows for a width; finished items keep their rows until the width or
// their folding changes, so Markdown is parsed once per finished answer.
//
//   ▌ you
//   ▌ make hello.py take a name
//
//   ◆ h7
//     I'll update hello.py to read a name.
//
//     ✓ Read hello.py · 6 lines
//     ✓ Edited hello.py  +2 −1

import type { Event } from "../protocol"
import { markdownLines } from "./markdown"
import { type Line, type Style, cut, span, wrap, wrapHanging } from "./text"
import { type Tool, toolLines } from "./tools"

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
  /** The last turn's `◆ h7` label is shown: more of the answer goes under it. */
  answering: boolean
}

/** How rows are drawn besides the width. */
export interface RowOptions {
  /** True if item `index` is unfolded. */
  expanded?: (index: number) => boolean
  /** The part of a streaming answer shown so far, if not all of it. */
  shown?: (item: Item) => string | undefined
  /** The running tools' icon. */
  spinner?: string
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

/** Items of an answer: they go under the `◆ h7` label. */
const answer = (item: Item) => item.kind === "assistant" || item.kind === "tool" || item.kind === "thinking"

/** Columns answers are indented by, under the label. */
export const ANSWER_INDENT = 2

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

  /** Blank rows before item `index`: none between tools, two before a new turn, else one. */
  private gapBefore(index: number): number {
    const kind = (i: number) => this.items[i]?.kind
    if (index === 0) return 0
    if (kind(index) === "tool" && kind(index - 1) === "tool") return 0
    return kind(index) === "user" ? 2 : 1
  }

  /** The whole chat as rows of at most `columns`. */
  rows(columns: number, options: RowOptions = {}): Rows {
    const expanded = options.expanded ?? (() => false)
    const lines: Line[] = []
    const owners: number[] = []
    let answering = false
    this.items.forEach((item, i) => {
      const open = folds(item) && expanded(i)
      const shown = item.kind === "assistant" ? options.shown?.(item) : undefined
      const key = `${columns}:${open}`
      let cached = this.cache.get(item)
      const keep = finished(item) && shown === undefined
      if (!cached || cached.key !== key || !keep) {
        const drawn: Item = shown === undefined ? item : { kind: "assistant", text: shown, done: false }
        cached = { key, lines: itemLines(drawn, columns, open, this.cwd, options.spinner) }
        if (keep) this.cache.set(item, cached)
      }
      if (cached.lines.length === 0) return
      const label = answer(item) && !answering
      if (item.kind === "user") answering = false
      else if (answer(item)) answering = true
      if (lines.length > 0) {
        const gap = label ? Math.max(1, this.gapBefore(i)) : this.gapBefore(i)
        for (let n = 0; n < gap; n++) {
          lines.push([])
          owners.push(i)
        }
      }
      if (label) {
        lines.push(LABEL)
        owners.push(i)
      }
      for (const line of cached.lines) {
        lines.push(line)
        owners.push(i)
      }
    })
    return { lines, owners, answering }
  }

  /** True while the model is thinking (and has not started answering). */
  thinking(): boolean {
    const last = this.items[this.items.length - 1]
    return last?.kind === "thinking" && !last.done
  }
}

/** The label over an answer. */
export const LABEL: Line = [span("◆ ", { fg: "magenta" }), span("h7", { fg: "magenta", bold: true })]

const RAIL = span("▌ ", { fg: "blue" })

/** One item's rows; answers come indented, to go under the label. */
export function itemLines(item: Item, columns: number, expanded: boolean, cwd: string, spinner?: string): Line[] {
  const indent = (rows: Line[]) => rows.map((row) => (row.length > 0 ? [span(" ".repeat(ANSWER_INDENT)), ...row] : row))
  const inner = Math.max(1, columns - ANSWER_INDENT)
  switch (item.kind) {
    case "user": {
      const rows = item.text
        .replace(/\n$/, "")
        .split("\n")
        .flatMap((row) => wrap([span(row, { fg: "fg" })], inner))
      return [[RAIL, span("you", { fg: "dim" })], ...rows.map((row) => [RAIL, ...row])]
    }
    case "assistant":
      return indent(markdownLines(item.text, inner))
    case "thinking":
      return indent(thinkingLines(item, inner, expanded))
    case "tool":
      return indent(toolLines(item.tool, cwd, expanded, spinner).flatMap((line) => wrapHanging(line, inner)))
    case "notice": {
      const error = item.level === "error" || item.text.startsWith("error") || item.text.startsWith("could not")
      const warn = item.level === "warn"
      const style: Style = error ? { fg: "red" } : warn ? { fg: "yellow" } : { fg: "dim" }
      return wrapHanging([span(error ? "✗ " : warn ? "! " : "• ", style), span(item.text, style)], columns)
    }
    case "info":
      return item.lines.flatMap((line) => wrapHanging(line, columns))
  }
}

/** A thought: its last line while it streams, its first when done, all of it unfolded. */
function thinkingLines(item: Extract<Item, { kind: "thinking" }>, columns: number, expanded: boolean): Line[] {
  const style: Style = { fg: "dim", italic: true }
  const text = item.text.trim()
  // Thinking Claude does not show (redacted) shows only on the working line.
  if (!text) return []
  if (!item.done) return [[span(`Thinking: ${cut(text.split("\n").pop()!.trim(), Math.max(10, columns - 10))}`, style)]]
  if (expanded) {
    return [[span("Thought", style)], ...text.split("\n").flatMap((row) => wrapHanging([span("  ", style), span(row, style)], columns))]
  }
  const first = text.split("\n").find((l) => l.trim().length > 0)
  return [[span(first ? `Thought: ${cut(first.trim(), Math.max(10, columns - 9))}` : "Thought", style)]]
}
