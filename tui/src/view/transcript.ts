// The chat as the TUI shows it, built from server events. A stored chat
// and a live one go through the same `apply`. The whole chat is drawn as
// rows for a width; finished items keep their rows until the width or
// their folding changes.

import type { Event } from "../protocol"
import { markdownLines } from "./markdown"
import { type Line, type Style, cut, fill, span, wrap, wrapHanging } from "./text"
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

  /** A blank row goes before every item but a tool after a tool. */
  private gapBefore(index: number): boolean {
    const tool = (i: number) => this.items[i]?.kind === "tool"
    return index > 0 && !(tool(index) && tool(index - 1))
  }

  /** The whole chat as rows of at most `columns`; `expanded` says which items are unfolded. */
  rows(columns: number, expanded: (index: number) => boolean = () => false): Rows {
    const lines: Line[] = []
    const owners: number[] = []
    this.items.forEach((item, i) => {
      const open = folds(item) && expanded(i)
      const key = `${columns}:${open}`
      let cached = this.cache.get(item)
      if (!cached || cached.key !== key || !finished(item)) {
        cached = { key, lines: itemLines(item, columns, open, this.cwd) }
        if (finished(item)) this.cache.set(item, cached)
      }
      if (cached.lines.length === 0) return
      if (lines.length > 0 && this.gapBefore(i)) {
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

const USER: Style = { bg: "surface" }

/** One item's rows. */
export function itemLines(item: Item, columns: number, expanded: boolean, cwd: string): Line[] {
  switch (item.kind) {
    case "user": {
      const rows = item.text
        .replace(/\n$/, "")
        .split("\n")
        .flatMap((row) => wrap([span(row, USER)], Math.max(1, columns - 2)))
      return rows.map((row) => fill([span("▌ ", { fg: "accent", bg: "surface" }), ...row], columns, USER))
    }
    case "assistant":
      return markdownLines(item.text, columns)
    case "thinking": {
      const style: Style = { dim: true, italic: true }
      const text = item.text.trim()
      // Thinking Claude does not show (redacted) shows only in the header, while it lasts.
      if (!text) return []
      if (!item.done) return [[span(`Thinking: ${cut(text.split("\n").pop()!.trim(), Math.max(10, columns - 10))}`, style)]]
      if (expanded && text) {
        return [[span("Thought", style)], ...text.split("\n").flatMap((row) => wrapHanging([span("  ", style), span(row, style)], columns))]
      }
      const first = text.split("\n").find((l) => l.trim().length > 0)
      return [[span(first ? `Thought: ${cut(first.trim(), Math.max(10, columns - 9))}` : "Thought", style)]]
    }
    case "tool":
      return toolLines(item.tool, cwd, expanded).flatMap((line) => wrapHanging(line, columns))
    case "notice": {
      const error = item.level === "error" || item.text.startsWith("error") || item.text.startsWith("could not")
      const warn = item.level === "warn"
      const style: Style = error ? { fg: "red" } : warn ? { fg: "yellow" } : { dim: true }
      return wrapHanging([span(error ? "✗ " : "• ", style), span(item.text, style)], columns)
    }
    case "info":
      return item.lines.flatMap((line) => wrapHanging(line, columns))
  }
}
