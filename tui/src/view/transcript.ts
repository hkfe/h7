// The chat as the TUI shows it, built from server events. A stored chat
// and a live one go through the same `apply`.
//
// Finished cells move into history (the terminal's scrollback) in order
// and are never drawn again; a streaming answer moves there line by line
// as each line completes. What is not finished yet is the live part,
// drawn in the viewport.

import type { Event } from "../protocol"
import { Markdown } from "./markdown"
import { type Line, type Style, cut, span } from "./text"
import { type Tool, toolLines } from "./tools"

export type Item =
  | { kind: "user"; text: string }
  | { kind: "assistant"; text: string; done: boolean }
  | { kind: "thinking"; text: string; done: boolean }
  | { kind: "tool"; tool: Tool }
  | { kind: "notice"; text: string; level: "info" | "warn" | "error" }
  /** Lines shown as they are (help). */
  | { kind: "info"; lines: Line[] }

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

/** An answer on its way to history. */
class Stream {
  /** Source lines handled. */
  lines = 0
  markdown = new Markdown()
  /** Its first line (with the bullet) was written. */
  started = false
  /** Blank lines held back until more text follows. */
  blanks = 0

  clone(): Stream {
    const copy = new Stream()
    copy.lines = this.lines
    copy.markdown = this.markdown.clone()
    copy.started = this.started
    copy.blanks = this.blanks
    return copy
  }

  push(raw: string, gap: boolean, out: Line[]) {
    const line = this.markdown.line(raw.replace(/\r$/, ""))
    if (!line) return
    if (line.map((s) => s.text).join("").trim() === "") {
      if (this.started) this.blanks++
      return
    }
    let gutter = "  "
    if (this.started) {
      for (; this.blanks > 0; this.blanks--) out.push([])
    } else {
      if (gap) out.push([])
      this.started = true
      gutter = "• "
    }
    out.push([span(gutter), ...line])
  }
}

export class Transcript {
  items: Item[] = []
  /** Items wholly written to history. */
  private flushed = 0
  /** The answer being written to history line by line (`items[flushed]`). */
  private stream: Stream | undefined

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
        for (let i = this.items.length - 1; i >= this.flushed; i--) {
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
    for (const item of this.items.slice(this.flushed)) if (item.kind === "tool") item.tool.ended = true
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

  /** A blank line goes before every cell but a tool after a tool. */
  private gapBefore(index: number): boolean {
    const tool = (i: number) => this.items[i]?.kind === "tool"
    return !(index > 0 && tool(index) && tool(index - 1))
  }

  /** The lines ready for history since the last call. */
  takeHistory(): Line[] {
    const out: Line[] = []
    for (let item = this.items[this.flushed]; item; item = this.items[this.flushed]) {
      const gap = this.gapBefore(this.flushed)
      if (item.kind === "assistant") {
        const stream = (this.stream ??= new Stream())
        const complete = completeLines(item.text, item.done)
        for (const raw of complete.slice(stream.lines)) stream.push(raw, gap, out)
        stream.lines = Math.max(stream.lines, complete.length)
        if (!item.done) break
        this.stream = undefined
      } else {
        if (!finished(item)) break
        if (gap) out.push([])
        out.push(...cellLines(item, this.cwd))
      }
      this.flushed++
    }
    return out
  }

  /** What is not in history yet: running tools, the line of the answer being written, and what follows. */
  liveLines(): Line[] {
    const out: Line[] = []
    for (let i = this.flushed; i < this.items.length; i++) {
      const item = this.items[i]!
      const gap = i > this.flushed && this.gapBefore(i)
      if (item.kind === "assistant") {
        const stream = i === this.flushed && this.stream ? this.stream.clone() : new Stream()
        const complete = completeLines(item.text, item.done)
        for (const raw of complete.slice(stream.lines)) stream.push(raw, gap, out)
        if (!item.done) stream.push(item.text.slice(item.text.lastIndexOf("\n") + 1), gap, out)
      } else if (item.kind === "thinking" && !item.done) {
        // The working line says it is thinking.
      } else {
        if (gap) out.push([])
        out.push(...cellLines(item, this.cwd))
      }
    }
    return out
  }

  /** True while the model is thinking (and has not started answering). */
  thinking(): boolean {
    const last = this.items[this.items.length - 1]
    return last?.kind === "thinking" && !last.done
  }
}

/** The complete source lines of an answer: all once done, else those before the last newline. */
function completeLines(text: string, done: boolean): string[] {
  if (done) return text.split("\n")
  const end = text.lastIndexOf("\n")
  return end === -1 ? [] : text.slice(0, end).split("\n")
}

/** A cell other than a streaming answer. */
function cellLines(item: Item, cwd: string): Line[] {
  switch (item.kind) {
    case "user":
      return item.text
        .replace(/\n$/, "")
        .split("\n")
        .map((row, i) => [span(i === 0 ? "› " : "  ", { dim: true, bold: true }), span(row, { dim: true })])
    case "assistant": {
      const stream = new Stream()
      const out: Line[] = []
      for (const raw of item.text.split("\n")) stream.push(raw, false, out)
      return out
    }
    case "thinking": {
      const style: Style = { dim: true, italic: true }
      const first = item.text
        .split("\n")
        .map((l) => l.trim())
        .find((l) => l.length > 0)
      return [[span("∴ ", style), span(first ? cut(first, 100) : "Thought", style)]]
    }
    case "tool":
      return toolLines(item.tool, cwd)
    case "notice": {
      const error = item.level === "error" || item.text.startsWith("error") || item.text.startsWith("could not")
      const warn = item.level === "warn"
      const style: Style = error ? { fg: "red" } : warn ? { fg: "yellow" } : { dim: true }
      return [[span(error ? "■ " : "• ", style), span(item.text, style)]]
    }
    case "info":
      return item.lines
  }
}
