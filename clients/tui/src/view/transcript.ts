// The chat as the TUI shows it, built from server events. A stored chat
// and a live one go through the same `apply`. The whole chat is drawn as
// rows for a width; finished items keep their rows until the width or
// their folding changes, so Markdown is parsed once per finished answer.
//
// Your message is a warm band with an ember `▌`; the answer follows a `•`.
// Tools sit one to a line; tools with nothing between them are a batch,
// and once the model moves on a batch of three or more folds into one
// line. Thinking is one quiet line. A blank row between blocks.
//
//  ▌ make hello.py take a name
//
//  ● Read hello.py ……………………………………………………………………… 6 lines  ▸
//  ● Edit hello.py ……………………………………………………………………………… +2 −1
//    │   5 -  print('hello')
//
//  ▸ thought for 4s · reading argv
//
//  • Done. hello.py reads a name.

import type { Event, RouteTone, ShownProblem } from "../model"
import { markdownLines } from "./markdown"
import { type Line, type Span, type Style, clip, fill, plain, span, width, wrap, wrapHanging } from "./text"
import { thoughtWords } from "./thought"
import { type Tool, dur, editStarts, outcome, running, serverCut, toolLine, toolRows } from "./tools"

/**
 * The seq of the thread log entry each event came from, as the SDK server
 * read it: plugin UI decorations and cards (spec 9.6) name entries by seq.
 */
export const entrySeqs = new WeakMap<Event, number>()

export type Item =
  /** `context`: the sources of the context chips that went with it, as tags under it. */
  | { kind: "user"; text: string; context?: string[] }
  /** `origin`: the route that wrote it, in the catalog's words ("Codex, GPT-6.3"). */
  | { kind: "assistant"; text: string; done: boolean; origin?: string }
  | {
      kind: "thinking"
      text: string
      done: boolean
      /** The thought's id, once the whole of it came. */
      id?: string
      started?: number
      /** How long it took, when known. */
      ms?: number
    }
  | { kind: "tool"; tool: Tool }
  /**
   * A notice; `id` is the server's (its Notice node), and `resolved` is set
   * once the server removed it: it then shows plain, as an info line. One
   * with a `problem` shows its key hints and opens to its details.
   */
  | { kind: "notice"; text: string; level: "info" | "warn" | "error"; id?: string; resolved?: boolean; problem?: ShownProblem }
  /** Lines shown as they are (help). */
  | { kind: "info"; lines: Line[] }
  /**
   * A route row (routes spec 11), by the SDK's row key: the thread moved,
   * waits to move (always last), what history a message carried, or a
   * summary, which opens to its text.
   */
  | { kind: "route"; key: string; tone: RouteTone; text: string; body?: string }
  /** What the user answered a subagent: `◆ agent 2 · name   approved <what> ……… 1 · by you`. */
  | { kind: "record"; n: number; name: string; verb: string; what: string; answer: string; question: boolean }

/**
 * The chat's rows, and the item each row belongs to: a folded batch's row
 * belongs to `batchKey(first)`, a custom row's to its view id, and the
 * blank row before a custom row to none (`NaN`).
 */
export interface Rows {
  lines: Line[]
  owners: (number | string)[]
  /** The first row of the target `focus` named, if it is drawn. */
  focusAt?: number
}

/** What plugins draw on one row (decorations, protocol 8), as lines for a width. */
export interface RowDecor {
  /** Instead of the row's body. */
  replace?: (columns: number) => Line[]
  /** Lines under the row. */
  below: ((columns: number) => Line[])[]
  /** A few words after the row's first line. */
  label: Line
  /** One cell left of the row's first line. */
  gutter?: Span
}

/** A plugin's own row: after the block of entry `after`, or at the end when there is none. */
export interface CustomRowLines {
  view: string
  after?: string
  lines: (columns: number) => Line[]
}

/** What the transcript mode cursor is on: an item (or a folded batch, `batchKey`), or a custom row. */
export type Target = { item: number } | { custom: string }

/** How rows are drawn besides the width. */
export interface RowOptions {
  /** True if item `index` (or batch `batchKey(first)`) is open. */
  expanded?: (index: number) => boolean
  /** The part of a streaming answer shown so far, if not all of it. */
  shown?: (item: Item) => string | undefined
  /** The spinner's frame, this frame: running tools and thoughts show it. */
  spinner?: string
  /** Now, for how long running tools and thoughts have run. */
  now?: number
  /** True for a running tool that waits on the user's approval. */
  waiting?: (tool: Tool) => boolean
  /** True for a tool an open approval or question is about: no decoration replaces it. Default: `waiting`. */
  asked?: (tool: Tool) => boolean
  /** The decorations on the row of entry `id`, if any. */
  decor?: (id: string) => RowDecor | undefined
  /** Plugins' own rows. */
  custom?: CustomRowLines[]
  /** The transcript mode cursor: its row gets a `›` left of it. */
  focus?: Target
  /** Transcript mode: a replaced row without a gutter decoration shows `◇`, so the plugin's drawing is told from the base row. */
  hints?: boolean
}

/** The cursor's mark, left of its row. */
const CURSOR: Span = { text: "›", style: { fg: "accent", bold: true } }
/** A replaced row's mark in transcript mode. */
const REPLACED: Span = { text: "◇", style: { fg: "t3" } }

/** The column the chat starts at. */
export const TEXT_COLUMN = 1
/** Your message's rows past this many fold into `[+N rows · click to open]`. */
export const USER_ROWS = 8
/** A batch of this many tools folds once the model moves on. */
export const FOLD_AT = 3

/** The key a batch's folding is kept under: below every item's index. */
export const batchKey = (first: number) => -(first + 1)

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

/** Items that open: tools, thoughts, your long messages, summaries, and problems with details. */
export const folds = (item: Item | undefined) =>
  item?.kind === "tool" ||
  item?.kind === "thinking" ||
  item?.kind === "user" ||
  (item?.kind === "route" && item.body !== undefined) ||
  (item?.kind === "notice" && item.problem?.detail !== undefined)

const T1: Style = { fg: "t1" }
const T2: Style = { fg: "t2" }
const T3: Style = { fg: "t3" }
const T4: Style = { fg: "t4" }
const isRecord = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === "object" && !Array.isArray(value)

/** The longest a running tool's line grows: past it, more output starts a new line. */
const LINE_MAX = 64 * 1024

/** A script's few words for a thought, and their look. */
export interface Label {
  text: string
  style?: Style
}

/** What an item is, then `#` and what changes in it as more of it comes. */
function markOf(item: Item): string {
  switch (item.kind) {
    case "user":
    case "assistant":
    case "notice":
      return `${item.kind}#${item.text.length}`
    // One that finished adds its row.
    case "thinking":
      return `${item.kind}#${item.text.length}:${item.done ? 1 : 0}`
    // Its output while it runs; once done, its result only: a replay from
    // the stored log has no output events, and is no new row.
    case "tool":
      return `tool:${item.tool.id}#${item.tool.result ? "done" : (item.tool.outputs ?? 0)}`
    case "route":
      return `route:${item.key}#${item.text.length}`
    default:
      return `${item.kind}#`
  }
}

/** What an item is, from its mark (see `markOf`). */
export const markKind = (mark: string) => mark.slice(0, mark.lastIndexOf("#"))

/** How a thought's own words come in (0.5's thinking plugin faded them in). */
const FADE_IN: Style = { anim: { preset: "fade_in" } }

/** A block: one item, or a batch of tools. */
type Block = { kind: "item"; index: number } | { kind: "batch"; first: number; last: number; closed: boolean }

export class Transcript {
  items: Item[] = []
  /** Short labels scripts gave thoughts, by the thought's id, with their style (a fade in, say). */
  labels = new Map<string, Label>()
  private cache = new Map<Item, { key: string; lines: Line[] }>()
  /** Counts what came: the chat's events, notices, records. Unfolding, a resize or a status does not count. */
  changes = 0
  /** Items the window added (notices, help, records), not the server's: a replay of the chat lacks them. */
  private own = new WeakSet<Item>()
  /** The seq of the log entry that made each item, when known (`entrySeqs`). */
  private seqs = new WeakMap<Item, number>()

  /**
   * `cwd`: the folder paths are shown relative to. `delta`: the server
   * sends tool output as what it adds, which may end mid-line
   * (`output.delta`); else each event is whole lines, as before.
   * `working`: the subagent a tool call started still runs or waits (a
   * background one's call is answered at once, while it works on).
   * `words`: a finished thought's line ends in its first words (the
   * `thinking.summary` setting), when no script labelled it.
   */
  constructor(
    public cwd = "",
    private delta: () => boolean = () => true,
    private working: (id: string) => boolean = () => false,
    private words: () => boolean = () => false,
  ) {}

  /** Applies a server event; `now` when it comes live, to time tools and thoughts. */
  apply(event: Event, now?: number) {
    const before = this.items.length
    this.applyEvent(event, now)
    const seq = entrySeqs.get(event)
    if (seq !== undefined) for (let i = before; i < this.items.length; i++) this.seqs.set(this.items[i]!, seq)
    // A route that waits for the turn to end stays the last row.
    const waiting = this.items.findIndex((item) => item.kind === "route" && item.tone === "pending")
    if (waiting >= 0 && waiting < this.items.length - 1) this.items.push(...this.items.splice(waiting, 1))
  }

  /**
   * The item of log entry `seq`: the last one an entry up to it made;
   * undefined when none did.
   */
  itemAtSeq(seq: number): number | undefined {
    for (let i = this.items.length - 1; i >= 0; i--) {
      const s = this.seqs.get(this.items[i]!)
      if (s !== undefined && s <= seq) return i
    }
    return undefined
  }

  private applyEvent(event: Event, now?: number) {
    // The server's last item: a notice of the window's own after a reply
    // still streaming does not cut it in two.
    const last = this.lastServer()
    switch (event.kind) {
      case "user":
        this.settle(now)
        this.items.push(userItem(event.text, event.context ?? []))
        break
      case "thinking_delta":
        if (last?.kind === "thinking" && !last.done) last.text += event.text
        else this.items.push({ kind: "thinking", text: event.text, done: false, started: now })
        break
      case "thinking": {
        // The whole thought: it ends the one streaming, or stands alone in a stored chat.
        const open = last?.kind === "thinking" && last.id === undefined ? last : undefined
        const item = open ?? { kind: "thinking" as const, text: "", done: true }
        if (!open) this.items.push(item)
        item.id = event.id
        if (event.text) item.text = event.text
        item.done = true
        item.ms = event.duration_ms ?? (item.started !== undefined && now !== undefined ? now - item.started : item.ms)
        break
      }
      case "text_delta":
        this.finishThinking(now)
        if (last?.kind === "assistant" && !last.done) last.text += event.text
        else this.items.push({ kind: "assistant", text: event.text, done: false })
        break
      case "text": {
        this.finishThinking(now)
        const current = this.lastServer()
        const origin = event.origin ? { origin: event.origin } : {}
        if (current?.kind === "assistant" && !current.done) {
          current.text = event.text
          current.done = true
          Object.assign(current, origin)
        } else {
          this.items.push({ kind: "assistant", text: event.text, done: true, ...origin })
        }
        break
      }
      case "route": {
        // The same row again (a summary that came, a pending route that went): in its place.
        const at = this.items.findIndex((item) => item.kind === "route" && item.key === event.key)
        if (event.gone) {
          if (at < 0) return
          this.items.splice(at, 1)
          break
        }
        const item: Item = { kind: "route", key: event.key, tone: event.tone, text: event.text, ...(event.body === undefined ? {} : { body: event.body }) }
        if (at >= 0) this.items[at] = item
        else this.items.push(item)
        break
      }
      case "tool_call":
        // The agent's to-do list (Claude's TodoWrite) is not drawn: the
        // work itself shows in the chat.
        if (event.name === "TodoWrite") return
        this.settle(now)
        this.items.push({ kind: "tool", tool: { id: event.id, name: event.name, input: event.input, view: event.view, ended: false, started: now } })
        break
      case "tool_output": {
        const tool = this.tool(event.id)
        if (tool) {
          // A delta may end mid-line: the next goes on with that line. An
          // older server's event is whole lines.
          const delta = this.delta()
          const raw = event.text.replace(delta ? /\r\n/g : /\r/g, delta ? "\n" : "")
          const text = delta || raw.endsWith("\n") ? raw : `${raw}\n`
          const parts = text.split("\n")
          const open = parts[parts.length - 1] !== ""
          if (!open) parts.pop()
          // A lone \r goes back to the start of the line, as progress output
          // does: what comes after it takes the line's place. One at the end
          // waits for the text that takes its place.
          let anew = false
          let back = false
          if (delta) {
            parts.forEach((part, i) => {
              const runs = part.split("\r")
              let k = runs.length - 1
              while (k > 0 && runs[k] === "") k--
              parts[i] = runs[k]!
              if (i === 0) anew = k > 0 || (tool.liveBack === true && runs[0] !== "")
              if (i === parts.length - 1 && open) back = runs.length > 1 && runs[runs.length - 1] === ""
            })
          }
          const live = [...(tool.live ?? [])]
          if (delta && tool.liveOpen && live.length > 0 && parts.length > 0) {
            const before = live.pop()!
            if (!anew) parts[0] = before + parts[0]!
          }
          // A line that never ends is ended at each 64K, as each line kept
          // is bounded, however the output came in parts: what comes after
          // goes on a new line, and the newline that ends it adds none.
          for (const part of parts) {
            for (let at = 0; at < part.length; ) {
              // Not between the two halves of a character.
              let to = Math.min(at + LINE_MAX, part.length)
              if (to < part.length && /[\uD800-\uDBFF]/.test(part[to - 1]!)) to--
              live.push(part.slice(at, to))
              at = to
            }
            if (part === "") live.push("")
          }
          // The server cut this delta: its last line is the server's note, a line of its own.
          const cut = serverCut(event.text)
          const notes = tool.liveNotes || cut ? [...(tool.liveNotes ?? [])] : undefined
          if (notes) {
            while (notes.length < live.length) notes.push(false)
            if (cut) notes[live.length - 1] = true
          }
          if (text) {
            tool.liveOpen = !cut && open
            tool.liveBack = !cut && back ? true : undefined
          }
          // Only the last 20 lines are kept while it runs: the pager says how many went.
          if (live.length > 20) tool.liveCut = (tool.liveCut ?? 0) + live.length - 20
          tool.live = live.slice(-20)
          tool.liveNotes = notes?.slice(-20)
          tool.outputs = (tool.outputs ?? 0) + 1
        }
        break
      }
      case "approval_needed": {
        // Codex revises a patch before it asks, with no event of its own:
        // the tool shows what was asked, not its first draft. Only its own
        // keys. An input cut to send is not what the tool was given: the
        // tool says its input may be an earlier draft instead.
        const tool = event.tool_use_id && !event.agent_id ? this.tool(event.tool_use_id) : undefined
        const asked = event.input
        if (tool && !tool.result && tool.name === event.tool && isRecord(tool.input) && isRecord(asked)) {
          const input = tool.input
          if (event.cut) tool.draft = true
          else {
            tool.input = Object.fromEntries(Object.entries(input).map(([k, v]) => [k, k in asked ? asked[k] : v]))
            // The view of what was asked: the tool now does that.
            if (event.view) tool.view = event.view
            tool.draft = undefined
          }
        }
        break
      }
      case "tool_result": {
        const tool = this.tool(event.id)
        if (tool) {
          tool.result = { output: event.output, isError: event.is_error }
          tool.finished = now
          // Found once here, never while drawing; the file is only looked in for a live edit.
          if (!event.is_error) tool.starts = editStarts(tool, this.cwd, now !== undefined)
        }
        break
      }
      case "notice":
        this.items.push({ kind: "notice", text: event.text, level: event.level, ...(event.problem === undefined ? {} : { problem: event.problem }) })
        break
      case "turn_ended":
        this.close(now)
        break
      case "ended":
        this.close(now)
        this.items.push({ kind: "notice", text: event.reason, level: "info" })
        break
      default:
        // Nothing of the chat changed (a status, usage).
        return
    }
    this.changes++
  }

  /** The server's last item: the window's own notices after it are not part of the chat's flow. */
  lastServer(): Item | undefined {
    for (let i = this.items.length - 1; i >= 0; i--) if (!this.own.has(this.items[i]!)) return this.items[i]
    return undefined
  }

  private tool(id: string): Tool | undefined {
    for (let i = this.items.length - 1; i >= 0; i--) {
      const item = this.items[i]!
      if (item.kind === "tool" && item.tool.id === id) return item.tool
    }
    return undefined
  }

  /** A finished thought's own words, faded in, when the setting shows them. */
  private ownLabel(item: Extract<Item, { kind: "thinking" }>): Label | undefined {
    if (!item.done || !this.words()) return undefined
    const text = thoughtWords(item.text)
    return text ? { text, style: FADE_IN } : undefined
  }

  /** A script's label for thought `id`; empty text removes it. */
  label(id: string, text: string, style?: Style) {
    if (text) this.labels.set(id, style ? { text, style } : { text })
    else this.labels.delete(id)
  }

  notice(text: string, level: "info" | "warn" | "error" = "info", id?: string, problem?: ShownProblem) {
    this.changes++
    this.ownPush({ kind: "notice", text, level, ...(id === undefined ? {} : { id }), ...(problem === undefined ? {} : { problem }) })
  }

  /** The server removed notice `id`: each item of it shows as resolved. True when one was shown. */
  resolveNotice(id: string): boolean {
    let found = false
    for (const item of this.items) {
      if (item.kind === "notice" && item.id === id && !item.resolved) {
        item.resolved = true
        found = true
      }
    }
    if (found) this.changes++
    return found
  }

  info(lines: Line[]) {
    this.changes++
    this.ownPush({ kind: "info", lines })
  }

  /** A record of what the user answered subagent `n`. */
  /**
   * `at`: the item index it goes at, the end when it is past it (as many
   * items as there were when the answer was given: the server takes it a
   * moment later, after events that may have come). Returns where it went.
   */
  record(item: Omit<Extract<Item, { kind: "record" }>, "kind">, at = this.items.length): number {
    this.changes++
    const record: Item = { kind: "record", ...item }
    if (at >= this.items.length) {
      this.ownPush(record)
      return this.items.length - 1
    }
    this.own.add(record)
    this.items.splice(at, 0, record)
    return at
  }

  private ownPush(item: Item) {
    this.own.add(item)
    this.items.push(item)
  }

  /** The window's own items, each with how many of the server's come before it (see `putOwn`). */
  ownItems(): { after: number; item: Item }[] {
    const out: { after: number; item: Item }[] = []
    let server = 0
    for (const item of this.items) {
      if (this.own.has(item)) out.push({ after: server, item })
      else server++
    }
    return out
  }

  /**
   * Puts back what `ownItems` took from this chat shown before: each after
   * as many of the server's items as it followed, so the items and rows
   * before a spot are the same as they were. `was`: the server's items'
   * marks then (see `marks`): one the replay lacks (the server keeps no
   * thought cut off short) is not counted, so what came after it stays after.
   */
  putOwn(kept: { after: number; item: Item }[], was?: string[]) {
    if (kept.length === 0) return
    if (was) {
      const now = this.marks()
      // How many of the first `n` items then are still there.
      const still = [0]
      let j = 0
      for (const mark of was) {
        const there = j < now.length && markKind(now[j]!) === markKind(mark)
        if (there) j++
        still.push(still.at(-1)! + (there ? 1 : 0))
      }
      kept = kept.map(({ after, item }) => ({ after: after < still.length ? still[after]! : after - was.length + still.at(-1)!, item }))
    }
    const out: Item[] = []
    let server = 0
    let k = 0
    for (const item of this.items) {
      while (k < kept.length && kept[k]!.after <= server) out.push(this.kept(kept[k++]!.item))
      out.push(item)
      if (!this.own.has(item)) server++
    }
    while (k < kept.length) out.push(this.kept(kept[k++]!.item))
    this.items = out
  }

  private kept(item: Item): Item {
    this.own.add(item)
    return item
  }

  /**
   * A mark of each of the server's items: one that differs later means
   * messages came (a new item, a reply that went on streaming, output of
   * any tool running), or one that is not there now went.
   */
  marks(): string[] {
    return this.items.filter((item) => !this.own.has(item)).map(markOf)
  }

  /** Where the server's `n`th item is among all items (the window's own too). */
  serverAt(n: number): number {
    let server = 0
    for (let i = 0; i < this.items.length; i++) {
      if (this.own.has(this.items[i]!)) continue
      if (server++ === n) return i
    }
    return this.items.length
  }

  /** Marks everything finished: streaming text, and tools that will get no result. */
  close(now?: number) {
    this.settle(now)
    for (const item of this.items) if (item.kind === "tool") item.tool.ended = true
  }

  private finishThinking(now?: number) {
    const last = this.lastServer()
    if (last?.kind === "thinking" && !last.done) {
      last.done = true
      if (last.ms === undefined && last.started !== undefined && now !== undefined) last.ms = now - last.started
    }
  }

  private settle(now?: number) {
    this.finishThinking(now)
    const last = this.lastServer()
    if (last?.kind === "assistant") last.done = true
  }

  /** The chat in blocks: lone items, and runs of tools. */
  private blocks(): Block[] {
    const out: Block[] = []
    this.items.forEach((item, i) => {
      const previous = out[out.length - 1]
      if (item.kind === "tool" && previous?.kind === "batch" && previous.last === i - 1) previous.last = i
      else if (item.kind === "tool") out.push({ kind: "batch", first: i, last: i, closed: false })
      else out.push({ kind: "item", index: i })
    })
    out.forEach((b, n) => {
      if (b.kind === "batch") b.closed = n < out.length - 1
    })
    return out
  }

  /** True if the batch starting at `first` folds into one line. */
  private folded(b: Extract<Block, { kind: "batch" }>): boolean {
    if (!b.closed || b.last - b.first + 1 < FOLD_AT) return false
    for (let i = b.first; i <= b.last; i++) {
      const item = this.items[i]!
      if (item.kind === "tool" && (running(item.tool) || this.working(item.tool.id))) return false
    }
    return true
  }

  /** The keys of the folded batches, for Alt+O. */
  foldedBatches(): number[] {
    return this.blocks().flatMap((b) => (b.kind === "batch" && this.folded(b) ? [batchKey(b.first)] : []))
  }

  /**
   * Each item's entry id, as the server names its rows for decorations:
   * a tool's call id, a thought's id, `user:<n>`, `assistant:<n>` and
   * `notice:<n>` counted from 1 among the server's items. The window's
   * own items have none.
   */
  entryIds(): (string | undefined)[] {
    let users = 0
    let answers = 0
    let notices = 0
    return this.items.map((item) => {
      if (this.own.has(item)) return undefined
      switch (item.kind) {
        case "user":
          return `user:${++users}`
        case "assistant":
          return `assistant:${++answers}`
        case "notice":
          return `notice:${++notices}`
        case "thinking":
          return item.id
        case "tool":
          return item.tool.id
        default:
          return undefined
      }
    })
  }

  /** The last item of the block item `index` is in: a custom row after it comes after that. */
  private blockEnds(): Map<number, number> {
    const ends = new Map<number, number>()
    for (const b of this.blocks()) {
      if (b.kind === "item") ends.set(b.index, b.index)
      else for (let i = b.first; i <= b.last; i++) ends.set(i, b.last)
    }
    return ends
  }

  /** Custom rows by the item they follow (`-1`: the end). */
  private customAfter(custom: CustomRowLines[]): Map<number, CustomRowLines[]> {
    const out = new Map<number, CustomRowLines[]>()
    if (custom.length === 0) return out
    const ids = this.entryIds()
    const ends = this.blockEnds()
    for (const row of custom) {
      const at = row.after === undefined ? -1 : ids.indexOf(row.after)
      const end = at < 0 ? -1 : ends.get(at)!
      const list = out.get(end) ?? []
      list.push(row)
      out.set(end, list)
    }
    return out
  }

  /**
   * What the transcript mode cursor can be on, top to bottom: each item
   * that draws a row (a folded batch as one), and the custom rows.
   */
  targets(custom: CustomRowLines[] = [], expanded: (index: number) => boolean = () => false): Target[] {
    const out: Target[] = []
    const after = this.customAfter(custom)
    const draws = (i: number) => {
      const item = this.items[i]!
      return !(item.kind === "thinking" && !item.done)
    }
    for (const block of this.blocks()) {
      if (block.kind === "item") {
        if (draws(block.index)) out.push({ item: block.index })
      } else if (this.folded(block)) {
        out.push({ item: batchKey(block.first) })
        if (expanded(batchKey(block.first))) for (let i = block.first; i <= block.last; i++) out.push({ item: i })
      } else for (let i = block.first; i <= block.last; i++) out.push({ item: i })
      const last = block.kind === "item" ? block.index : block.last
      for (const row of after.get(last) ?? []) out.push({ custom: row.view })
    }
    for (const row of after.get(-1) ?? []) out.push({ custom: row.view })
    return out
  }

  /** The whole chat as rows of at most `columns`. */
  rows(columns: number, options: RowOptions = {}): Rows {
    const expanded = options.expanded ?? (() => false)
    const inner = Math.max(8, columns - 1)
    const lines: Line[] = []
    const owners: (number | string)[] = []
    let focusAt: number | undefined
    const focus = options.focus
    const ids = options.decor ? this.entryIds() : undefined
    const after = this.customAfter(options.custom ?? [])
    // Counted once a draw, not once an answer: rows() runs on every change.
    const routes = this.routeCount()
    // The cursor's mark, else the gutter: in place of the row's first cell.
    const push = (rows: Line[], owner: number | string, indent = TEXT_COLUMN, mark?: Span) => {
      rows.forEach((row, n) => {
        let line = row.length > 0 && indent > 0 ? [span(" ".repeat(indent)), ...row] : row
        if (n === 0 && mark) line = markFirst(line, mark)
        lines.push(line)
        owners.push(owner)
      })
    }
    const focused = (owner: number) => focus !== undefined && "item" in focus && focus.item === owner
    // Item `i`'s rows with its decorations, `columns` wide, then `indent` in.
    const item = (i: number, columns: number, indent: number) => {
      const id = ids?.[i]
      let decor = id === undefined ? undefined : options.decor?.(id)
      // A row that waits on the user's approval or answer is never replaced: the server may not know yet.
      const row = this.items[i]!
      if (decor?.replace && row.kind === "tool" && (options.asked ?? options.waiting)?.(row.tool) === true) decor = { below: decor.below, label: decor.label, ...(decor.gutter ? { gutter: decor.gutter } : {}) }
      let rows = decor?.replace ? decor.replace(columns) : this.itemRows(i, columns, expanded(i), options, routes)
      if (decor) rows = decorated(rows, decor, columns)
      // Your message draws its own band from column 0; a replace has none, so it sits at the chat's column.
      const at = decor?.replace && row.kind === "user" ? TEXT_COLUMN : indent
      // In transcript mode a replaced row always shows that a plugin drew it: its gutter waits.
      let mark = decor?.replace && options.hints ? REPLACED : decor?.gutter
      if (focused(i)) {
        mark = CURSOR
        focusAt = lines.length
      }
      push(rows, i, at, mark)
    }
    const customs = (rows: CustomRowLines[]) => {
      for (const row of rows) {
        const drawn = row.lines(inner)
        if (drawn.length === 0) continue
        if (lines.length > 0) {
          lines.push([])
          owners.push(Number.NaN)
        }
        const on = focus !== undefined && "custom" in focus && focus.custom === row.view
        if (on) focusAt = lines.length
        push(drawn, row.view, TEXT_COLUMN, on ? CURSOR : undefined)
      }
    }
    const isRecord = (b: Block | undefined) => b?.kind === "item" && this.items[b.index]!.kind === "record"
    const level = (b: Block | undefined) => {
      const it = b?.kind === "item" ? this.items[b.index] : undefined
      return it?.kind === "notice" ? it.level : undefined
    }
    let previous: Block | undefined
    for (const block of this.blocks()) {
      const owner = block.kind === "item" ? block.index : block.first
      // Records of answers sit together, and so do notices of one level
      // in a row (a command's help comes one notice a line).
      const together = (isRecord(block) && isRecord(previous)) || (level(block) !== undefined && level(block) === level(previous))
      previous = block
      if (lines.length > 0 && !together) {
        lines.push([])
        owners.push(owner)
      }
      const last = block.kind === "item" ? block.index : block.last
      if (block.kind === "item") item(block.index, inner, this.items[block.index]!.kind === "user" ? 0 : 1)
      else if (this.folded(block)) {
        const key = batchKey(block.first)
        const open = expanded(key)
        if (focused(key)) focusAt = lines.length
        push([this.batchLine(block.first, block.last, inner, open)], key, TEXT_COLUMN, focused(key) ? CURSOR : undefined)
        if (open) for (let i = block.first; i <= block.last; i++) item(i, inner - 3, 4)
      } else for (let i = block.first; i <= block.last; i++) item(i, inner, TEXT_COLUMN)
      customs(after.get(last) ?? [])
    }
    customs(after.get(-1) ?? [])
    return focusAt === undefined ? { lines, owners } : { lines, owners, focusAt }
  }

  /**
   * The route an agent answer names above it: once the thread has run on
   * more than one route, the first answer of each turn, and any answer
   * whose route is not the one before it. `routes` is `routeCount()`.
   */
  private originOf(i: number, routes: number): string | undefined {
    const item = this.items[i]!
    if (item.kind !== "assistant" || item.origin === undefined || routes < 2) return undefined
    for (let j = i - 1; j >= 0; j--) {
      const before = this.items[j]!
      if (before.kind === "user" || before.kind === "route") return item.origin
      if (before.kind === "assistant" && before.origin !== undefined) return before.origin === item.origin ? undefined : item.origin
    }
    return item.origin
  }

  /** How many routes wrote the agent's answers. */
  private routeCount(): number {
    const origins = new Set<string>()
    for (const it of this.items) if (it.kind === "assistant" && it.origin !== undefined) origins.add(it.origin)
    return origins.size
  }

  /** Item `i`'s rows, from the cache when it is finished; `routes` is `routeCount()`. */
  private itemRows(i: number, columns: number, open: boolean, options: RowOptions, routes: number): Line[] {
    const item = this.items[i]!
    const shown = item.kind === "assistant" ? options.shown?.(item) : undefined
    const label = item.kind === "thinking" && item.id ? (this.labels.get(item.id) ?? this.ownLabel(item)) : undefined
    const origin = this.originOf(i, routes)
    const key = `${columns}:${open}:${label ? JSON.stringify(label) : ""}:${origin ?? ""}`
    let cached = this.cache.get(item)
    const keep = finished(item) && shown === undefined
    if (!cached || cached.key !== key || !keep) {
      const drawn: Item = shown === undefined ? item : { kind: "assistant", text: shown, done: false }
      const waits = item.kind === "tool" && options.waiting?.(item.tool) === true
      const lines = itemLines(drawn, columns, open, this.cwd, waits ? "◆" : options.spinner, options.now, label, waits)
      cached = { key, lines: origin === undefined ? lines : [clip([span(origin, T3)], columns), ...lines] }
      if (keep) this.cache.set(item, cached)
    }
    return cached.lines
  }

  /** A folded batch: `● 3 tools · 2 Edit · 1 Bash ……… 14 passed · 4.2s  ▸`. */
  private batchLine(first: number, last: number, columns: number, open: boolean): Line {
    const tools: Tool[] = []
    for (let i = first; i <= last; i++) {
      const item = this.items[i]!
      if (item.kind === "tool") tools.push(item.tool)
    }
    // By kind, the most first: `6 Task · 3 Read · 1 Bash`.
    const counts = new Map<string, number>()
    for (const tool of tools) {
      const kind = tool.name.startsWith("mcp__") ? tool.name.split("__").pop()! : tool.name
      counts.set(kind, (counts.get(kind) ?? 0) + 1)
    }
    const words = [...counts.entries()].sort((a, b) => b[1] - a[1]).map(([kind, n]) => `${n} ${kind}`)
    const lastTool = tools[tools.length - 1]!
    const right: Line = []
    if (lastTool.name === "Bash" || lastTool.name === "PowerShell") {
      // The last command's result, without its time: the batch has its own.
      const result = outcome(lastTool, this.cwd, columns).right
      right.push(...result)
    }
    const tail: Line = []
    const start = tools[0]!.started
    const end = lastTool.finished
    if (start !== undefined && end !== undefined) tail.push(...(right.length > 0 ? [span(" · ", T4)] : []), span(dur(end - start), T3))
    tail.push(span("  "), span(open ? "−" : "▸", T3))
    return toolLine(
      [span("●", T2)],
      [span(`${tools.length} tools`, { fg: "t0b", bold: true })],
      [span("· ", T4), span(words.join(" · "), T2)],
      right,
      tail,
      columns,
      true,
    )
  }
}

/** `rows` with a decoration's label after the first and its lines below, each at most `columns`. */
function decorated(rows: Line[], decor: RowDecor, columns: number): Line[] {
  const out = [...rows]
  if (decor.label.length > 0) out[0] = out.length > 0 ? withLabel(out[0]!, decor.label, columns) : clip(decor.label, columns)
  for (const below of decor.below) out.push(...below(columns))
  return out
}

/** `line` with `label` after its text, inside its trailing fill (your message's band). */
function withLabel(line: Line, label: Line, columns: number): Line {
  const full = width(plain(line))
  let end = line.length
  while (end > 0 && line[end - 1]!.text.trim() === "") end--
  const filled = end < line.length ? line[line.length - 1]!.style : undefined
  const out = clip([...line.slice(0, end), span(" "), ...label], Math.max(columns, full))
  return filled ? fill(out, full, filled) : out
}

/** `line` with `mark` in place of its first cell. */
function markFirst(line: Line, mark: Span): Line {
  const first = line[0]
  if (!first) return [mark]
  const rest = [...first.text].slice(1).join("")
  return [mark, ...(rest ? [{ ...first, text: rest }] : []), ...line.slice(1)]
}

/** One item's rows at `columns`. */
export function itemLines(
  item: Item,
  columns: number,
  open: boolean,
  cwd: string,
  spinner?: string,
  now?: number,
  label?: Label,
  waits = false,
): Line[] {
  switch (item.kind) {
    case "user":
      return [...userLines(item.text, columns + 1, open), ...contextTags(item.context ?? [], columns)]
    case "assistant": {
      const rows = markdownLines(item.text, Math.max(4, columns - 2))
      return rows.map((row, i) => (i === 0 ? [span("•", { fg: "accent" }), span(" "), ...row] : row.length > 0 ? [span("  "), ...row] : row))
    }
    case "thinking":
      return thinkingLines(item, columns, open, spinner, now, label)
    case "tool":
      return toolRows(item.tool, cwd, columns, open, spinner, now, waits)
    case "notice": {
      // A notice the server resolved shows plain, as an info line.
      const error = !item.resolved && (item.level === "error" || item.text.startsWith("error") || item.text.startsWith("could not"))
      const warn = !item.resolved && item.level === "warn"
      // Each of its lines on rows of its own (a draft it shows has several).
      const lines = item.text.split(/\r\n?|\n/)
      const extra = item.problem && !item.resolved ? problemRows(item.problem, columns, open) : []
      if (!error && !warn) return [...lines.flatMap((text) => (text ? wrap([span(text, T3)], columns) : [[]])), ...extra]
      const mark = error ? span("× ", { fg: "err" }) : span("! ", { fg: "accent" })
      return [...lines.flatMap((text, i) => (i === 0 ? wrapHanging([mark, span(text, T1)], columns) : wrapHanging([span("  "), span(text, T1)], columns))), ...extra]
    }
    case "info":
      return item.lines.flatMap((line) => wrapHanging(line, columns))
    case "route":
      return routeLines(item, columns, open)
    case "record":
      return [
        toolLine(
          [span("◆", { fg: "accent_dim" })],
          [span(`agent ${item.n}`, { fg: "agent", bold: true }), span(" · ", T4), span(item.name, T2)],
          [span(`  ${item.verb} `, T2), span(item.what, T3)],
          [span(item.answer, item.question ? { fg: "accent" } : T3)],
          [span(" · by you", T3), span("  ")],
          columns,
          true,
        ),
      ]
  }
}

/** The hint line under a notice with a problem: each key and what it does, and enter for the details. */
export function hintLine(problem: ShownProblem, open: boolean): string {
  const parts = problem.hints.map((h) => `${h.key} ${h.label}`)
  if (problem.detail) parts.push(open ? "enter hides details" : "enter details")
  return parts.join(" · ")
}

/** Under a notice with a problem: its details when open, then its key hints. */
function problemRows(problem: ShownProblem, columns: number, open: boolean): Line[] {
  const detail = open && problem.detail ? problem.detail.split(/\r\n?|\n/).flatMap((text) => wrapHanging([span("  "), span(text, T3)], columns)) : []
  const hints = hintLine(problem, open)
  return [...detail, ...(hints ? wrapHanging([span("  "), span(hints, T4)], columns) : [])]
}

/**
 * A route row: a move in the accent, the rest quiet. A summary is one line
 * that opens to its text.
 */
function routeLines(item: Extract<Item, { kind: "route" }>, columns: number, open: boolean): Line[] {
  if (item.tone === "route") return wrap([span(item.text, { fg: "accent" })], columns)
  if (item.body === undefined) return wrap([span(item.text, T3)], columns)
  const head = wrapHanging([span(open ? "− " : "▸ ", T3), span(item.text, T2)], columns)
  if (!open) return head
  return [...head, ...item.body.split(/\r\n?|\n/).flatMap((text) => (text ? wrap([span("  "), span(text, T3)], columns) : [[]]))]
}

/**
 * A user message: the text the user typed, without the `<context>`
 * blocks of the chips that went with it (the server lists their sources).
 */
export function userItem(text: string, context: readonly string[]): Extract<Item, { kind: "user" }> {
  const end = "\n</context>\n\n"
  let rest = text
  for (let i = 0; i < context.length; i++) {
    const at = rest.startsWith('<context source="') ? rest.indexOf(end) : -1
    if (at < 0) break
    rest = rest.slice(at + end.length)
  }
  return context.length > 0 ? { kind: "user", text: rest, context: [...context] } : { kind: "user", text }
}

/** The tags under a message the chips went with: `[git: PR #212]`, dim. */
function contextTags(context: readonly string[], columns: number): Line[] {
  if (context.length === 0) return []
  const line: Line = [span("  ")]
  context.forEach((source, i) => {
    if (i > 0) line.push(span(" "))
    line.push(span(`[${source}]`, { fg: "t3" }))
  })
  return wrap(line, Math.max(4, columns))
}

/** Your message: a warm band the width of the chat, `▌` down its left; long ones fold unless `open`. */
export function userLines(text: string, columns: number, open = false): Line[] {
  const band = (row: Line): Line =>
    fill(clip([span(" ", { bg: "user_bg" }), span("▌", { fg: "user_mark", bg: "user_bg" }), span(" ", { bg: "user_bg" }), ...row], columns), columns, {
      bg: "user_bg",
    })
  const style: Style = { fg: "user_fg", bold: true, bg: "user_bg" }
  const rows = text
    .replace(/\n$/, "")
    .split("\n")
    .flatMap((row) => wrap([span(row, style)], Math.max(4, columns - 4)))
  if (open || rows.length <= USER_ROWS) return rows.map(band)
  const more = rows.length - USER_ROWS
  return [...rows.slice(0, USER_ROWS).map(band), band([span(`[+${more} rows · click to open]`, { fg: "accent", bg: "user_bg" })])]
}

/**
 * A thought: nothing while it runs (the working line under the chat says
 * Claude is thinking, once); then `▸ thought for 4s · <label>`, or
 * `· thought for 6s` when Claude kept it to itself; open, its text on a
 * rail.
 */
function thinkingLines(
  item: Extract<Item, { kind: "thinking" }>,
  columns: number,
  open: boolean,
  spinner?: string,
  now?: number,
  label?: Label,
): Line[] {
  const text = item.text.trim()
  if (!item.done) return []
  const secs = item.ms !== undefined ? ` for ${Math.max(1, Math.round(item.ms / 1000))}s` : ""
  const about: Line = label ? [span(" · ", T4), span(label.text, { ...T3, ...label.style })] : []
  if (!text) return [[span("·", T4), span(" "), span(`thought${secs}`, T3)]]
  const head: Line = [span(open ? "−" : "▸", { fg: "think" }), span(" "), span(`thought${secs}`, T3), ...about]
  if (!open) return [head]
  // Every wrapped row keeps the rail.
  const rows = text
    .split("\n")
    .flatMap((row) => wrap([span(row, { fg: "think_txt", italic: true })], columns - 4))
    .map((r): Line => [span("  "), span("│ ", T4), ...r])
  return [head, ...rows]
}
