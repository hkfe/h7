// The chat as the TUI shows it, built from server events. A stored chat
// and a live one go through the same `apply`. The whole chat is drawn as
// rows for a width; finished items keep their rows until the width or
// their folding changes, so Markdown is parsed once per finished answer.
// Who says what is in a gutter on the left: the speaker's name, on the
// first row of each turn, and the text in a column to its right. A blank
// row between turns; a turn's tools and thoughts sit together.
//
//     you  make hello.py take a name
//
//      h7  I'll update hello.py to read
//          a name from the command line.
//          ▸ read    hello.py · 6 lines
//          ▸ edit    hello.py  +2 −1

import type { Event } from "../protocol"
import { markdownLines } from "./markdown"
import { type Line, type Style, span, wrap, wrapHanging } from "./text"
import { MARKER, type Tool, toolRows } from "./tools"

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
  /** The spinner's frame, this frame: running tools show it. */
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

/** The speaker gutter's width: names are right-aligned in it. */
export const GUTTER = 5
/** The column the chat's text starts at: after the gutter and two spaces. */
export const TEXT_COLUMN = GUTTER + 2

/** Tools and thoughts: they sit right under what came before in their turn. */
const compact = (item: Item) => item.kind === "tool" || item.kind === "thinking"

/** The gutter of a turn's first row: the name, right-aligned. */
function nameGutter(name: "you" | "h7"): Line {
  const style: Style = name === "h7" ? { fg: "accent", bold: true } : { bold: true }
  return [span(" ".repeat(GUTTER - name.length)), span(name, style), span("  ")]
}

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
    const inner = Math.max(8, columns - TEXT_COLUMN - 1)
    const pad = span(" ".repeat(TEXT_COLUMN))
    const lines: Line[] = []
    const owners: number[] = []
    /** The name the next row shows: a turn's first. */
    let name: "you" | "h7" | undefined = "h7"
    /** The last item drawn. */
    let previous: Item | undefined
    this.items.forEach((item, i) => {
      const open = folds(item) && expanded(i)
      const shown = item.kind === "assistant" ? options.shown?.(item) : undefined
      const key = `${inner}:${open}`
      let cached = this.cache.get(item)
      const keep = finished(item) && shown === undefined
      if (!cached || cached.key !== key || !keep) {
        const drawn: Item = shown === undefined ? item : { kind: "assistant", text: shown, done: false }
        cached = { key, lines: itemLines(drawn, inner, open, this.cwd, options.spinner) }
        if (keep) this.cache.set(item, cached)
      }
      if (cached.lines.length === 0) return
      if (item.kind === "user") name = "you"
      const first = name
      // A blank row between turns, and after tools; an answer and its tools and thoughts sit together.
      if (lines.length > 0 && (first !== undefined || (!compact(item) && previous?.kind === "tool"))) {
        lines.push([])
        owners.push(i)
      }
      cached.lines.forEach((line, n) => {
        lines.push(n === 0 && first ? [...nameGutter(first), ...line] : line.length > 0 ? [pad, ...line] : line)
        owners.push(i)
      })
      name = item.kind === "user" ? "h7" : undefined
      previous = item
    })
    return { lines, owners }
  }

  /** True while the model is thinking (and has not started answering). */
  thinking(): boolean {
    const last = this.items[this.items.length - 1]
    return last?.kind === "thinking" && !last.done
  }
}

/** One item's rows at `columns`, from the chat's text column. */
export function itemLines(item: Item, columns: number, expanded: boolean, cwd: string, spinner?: string): Line[] {
  switch (item.kind) {
    case "user":
      return item.text
        .replace(/\n$/, "")
        .split("\n")
        .flatMap((row) => wrap([span(row)], columns))
    case "assistant":
      return markdownLines(item.text, columns)
    case "thinking":
      return thinkingLines(item, columns, expanded)
    case "tool":
      return toolRows(item.tool, cwd, columns, expanded, spinner)
    case "notice": {
      const error = item.level === "error" || item.text.startsWith("error") || item.text.startsWith("could not")
      const warn = item.level === "warn"
      if (!error && !warn) return wrap([span(item.text, DIM)], columns)
      const mark = error ? span("× ", { fg: "red" }) : span("! ", { fg: "yellow" })
      return wrapHanging([mark, span(item.text)], columns)
    }
    case "info":
      return item.lines.flatMap((line) => wrapHanging(line, columns))
  }
}

const DIM: Style = { fg: "dim" }

/** A thought: one dim line, all of it under the line when unfolded. */
function thinkingLines(item: Extract<Item, { kind: "thinking" }>, columns: number, expanded: boolean): Line[] {
  const style: Style = { fg: "dim", italic: true }
  const text = item.text.trim()
  // Thinking Claude does not show (redacted) shows only on the spinner line.
  if (!text) return []
  const head: Line = [span(`${MARKER} `, DIM), span(item.done ? "thinking" : "thinking…", style)]
  if (!expanded) return [head]
  const rows = text.split("\n").flatMap((row) => wrapHanging([span("    "), span(row, style)], columns))
  return [head, ...rows]
}
