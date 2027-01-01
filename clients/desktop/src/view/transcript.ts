// The chat as data, built from server events: the top half of the TUI's
// view/transcript.ts, by the same names. A stored chat and a live one go
// through the same `apply`.
//
// An item is one object for as long as its transcript lives. An event
// changes at most a few items in place and tells their watches, so a word
// that streams in redraws one row. The transcript's own watch says only
// that `blocks()` is another list.

import { atOnce, type Pace } from "../state/pace"
import { Watch } from "../state/watch"
import type { Event, Level, RouteTone, ShownProblem } from "../model"
import { type Tool, running, serverCut } from "./tools"

/** What `notice` has besides its words; nothing where it has none. */
export const moreOf = ({ detail, steps }: ShownProblem): ShownProblem => ({ ...(detail === undefined ? {} : { detail }), ...(steps === undefined ? {} : { steps }) })

interface Base {
  /**
   * Its name, the same after a replay: `tool:<call id>`, and `user:<n>`,
   * `assistant:<n>`, `thinking:<n>`, `notice:<n>` counted from 1 among the
   * server's items of that kind; `own:<n>` for the window's. Given when the
   * item is made and never changed (`route:<its row>` for a move), but for a thought: it is `cut:<n>`, and
   * not counted, until the whole of it came, as a replay lacks one cut off
   * short. A call id that comes twice gets `~2`.
   */
  key: string
  /** Something in this item changed. */
  readonly watch: Watch
}

export type Item = Base &
  (
    | {
        kind: "user"
        text: string
        /** The sources of the context chips that went with it, as tags under it. */
        context?: string[]
      }
    /** `origin`: the id of what wrote it; `by`: its name ("Codex, GPT-6.3"), where the chat says it above the answer. */
    | { kind: "assistant"; text: string; done: boolean; origin?: string; by?: string }
    | {
        kind: "thinking"
        text: string
        /** False while it streams: no row then, the working line says it. */
        done: boolean
        /** The thought's id, once the whole of it came. */
        id?: string
        started?: number
        /** How long it took, when known. */
        ms?: number
      }
    | { kind: "tool"; tool: Tool }
    /** `id`: the server's, for one that goes when the server takes it back. */
    | ({ kind: "notice"; text: string; level: Level; id?: string } & ShownProblem)
    /** What the chat runs on (see RouteTone); a summary opens to its text. */
    | { kind: "route"; tone: RouteTone; text: string; body?: string }
  )

export type ItemOf<K extends Item["kind"]> = Extract<Item, { kind: K }>
/** An item before it has its key and watch. */
type Fresh = Item extends infer T ? (T extends Item ? Omit<T, "key" | "watch"> : never) : never

/** A batch of this many tools folds once the model moves on. */
export const FOLD_AT = 3

/**
 * What is drawn together: one item, or the tools with nothing between them.
 * `items` is never empty. The same object while nothing in it changes; a
 * batch that grows or folds is a new object with the same key.
 */
export interface Block {
  /** Its first item's key, with `batch:` before it for tools: what `Page.isOpen` keeps a folded batch under. */
  readonly key: string
  readonly items: readonly Item[]
  /** Tools that fold into one line, unless the user opened it. */
  readonly folded: boolean
}

/**
 * Items the window added, with how many of the server's came before each.
 * A thought that did not come whole is not counted: the server keeps none
 * cut off short, so a replay lacks it.
 */
export type OwnItems = { after: number; item: Item }[]

/** The longest a running tool's line grows: past it, more output starts a new line. */
const LINE_MAX = 64 * 1024
/** They come many times a frame. */
const STREAMS = new Set<Event["kind"]>(["text_delta", "thinking_delta", "tool_output"])
/** How many lines of a running tool's output are kept. */
const LIVE_KEPT = 20

const isRecord = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === "object" && !Array.isArray(value)

/** A block as it grows: `blocks()` makes a Block of it when asked. */
interface Group {
  tools: boolean
  items: Item[]
  /** How many of its tools run. */
  running: number
  /** Something came after it. */
  closed: boolean
  block?: Block
}

const folds = (g: Group) => g.tools && g.closed && g.items.length >= FOLD_AT && g.running === 0
/** A thought draws nothing while it streams. */
const draws = (item: Item) => item.kind !== "thinking" || item.done
/** False for an item a replay may lack (see `OwnItems`). */
const kept = (item: Item) => !item.key.startsWith("cut:")

/** The entry of the thread's log an event came in; none for a word that streams, and for what the window says (as the TUI's). */
export const entrySeqs = new WeakMap<Event, number>()

/** Counted over all transcripts: an item put back into another (`putOwn`) never meets its own key there. */
let owned = 0

export class Transcript {
  /** `blocks()` changed: an item came or went, a thought got its row, a batch folded. */
  readonly watch = new Watch()
  items: Item[] = []

  /** The window's own items (see `ownItems`). */
  private own = new Set<Item>()
  private last: Item | undefined
  private counts = { user: 0, assistant: 0, thinking: 0, notice: 0, cut: 0 }
  /** How often each call id came, and every tool's key. */
  private ids = new Map<string, number>()
  private toolKeys = new Set<string>()
  /** The last tool of each call id, the group of each tool, and the tools that run. */
  private calls = new Map<string, ItemOf<"tool">>()
  private groupOf = new Map<Item, Group>()
  private runs = new Set<ItemOf<"tool">>()
  /** The answer that streams, and the last thought until its whole text came. */
  private writing: ItemOf<"assistant"> | undefined
  private thought: ItemOf<"thinking"> | undefined
  /** The answer a thought cut off: it goes when that thought is whole, as it does from the server's log. */
  private cutOff: ItemOf<"assistant"> | undefined

  /** The rows of what the chat runs on, by key, and the move that waits: that one is no item, it stands after all of them. */
  private routes = new Map<string, ItemOf<"route">>()
  private waiting: Block | undefined
  /** The names of all that wrote an answer here, by id. Who wrote which is said once they are two. */
  private origins = new Map<string, string>()
  private wrote = new Set<string>()

  private groups: Group[] = []
  /** What `blocks()` gave last, while it is still so. */
  private list: readonly Block[] | undefined
  /** What the current step changed, told once it is done. */
  private touched = new Set<Item>()
  private moved = false

  /**
   * `pace`: when the rows hear of what streams in; of the rest they
   * always hear at once.
   */
  constructor(
    private readonly pace: Pace = atOnce,
  ) {}

  /** The log entry each item is of, where it is known. */
  private readonly seqs = new WeakMap<Item, number>()

  /** Applies a server event; `now` when it comes live, to time tools and thoughts. */
  apply(event: Event, now?: number) {
    const seq = entrySeqs.get(event)
    // An answer or a thought that streamed is that of the entry with the whole of it.
    const streamed = event.kind === "text" ? this.writing : event.kind === "thinking" ? this.thought : undefined
    const before = this.items.length
    this.take(event, now)
    if (seq === undefined) return
    if (streamed) this.seqs.set(streamed, seq)
    for (let i = before; i < this.items.length; i++) this.seqs.set(this.items[i]!, seq)
  }

  /** The item of log entry `seq`: the last one that an entry up to it made. */
  itemAtSeq(seq: number): Item | undefined {
    return this.items.findLast((item) => (this.seqs.get(item) ?? Number.POSITIVE_INFINITY) <= seq)
  }

  private take(event: Event, now?: number) {
    switch (event.kind) {
      case "user":
        this.settle(now)
        this.push(userItem(event.text, event.context ?? []))
        break
      case "thinking_delta":
        if (this.thought && !this.thought.done) {
          this.thought.text += event.text
          this.touched.add(this.thought)
        } else {
          this.cutAnswer()
          this.thought = this.push({ kind: "thinking", text: event.text, done: false, started: now }, "cut")
        }
        break
      case "thinking": {
        // The whole thought: it ends the one streaming, or stands alone in a stored chat.
        const open = this.thought && (!this.thought.done || this.thought === this.last) ? this.thought : undefined
        const ms = event.duration_ms ?? (open?.started !== undefined && now !== undefined ? now - open.started : open?.ms)
        this.thought = undefined
        if (!open) this.cutAnswer()
        this.dropCutOff()
        if (!open) {
          this.push({ kind: "thinking", text: event.text, done: true, id: event.id, ms })
          break
        }
        open.id = event.id
        this.rename(open, `thinking:${++this.counts.thinking}`)
        if (event.text) open.text = event.text
        open.ms = ms
        this.show(open)
        break
      }
      case "text_delta":
        this.finishThinking(now)
        if (this.writing) {
          this.writing.text += event.text
          this.touched.add(this.writing)
        } else if (event.text) this.writing = this.push({ kind: "assistant", text: event.text, done: false })
        break
      case "text":
        this.finishThinking(now)
        // It takes the place of what streamed, also when a notice came between.
        if (this.writing) {
          const { writing } = this
          writing.text = event.text
          this.finishWriting()
          this.credit(writing, event.origin)
        } else this.credit(this.push({ kind: "assistant", text: event.text, done: true }), event.origin)
        break
      case "route":
        this.route(event)
        break
      case "origin":
        this.origins.set(event.id, event.name)
        this.creditAll()
        break
      case "tool_call":
        this.settle(now)
        this.push({ kind: "tool", tool: { id: event.id, name: event.name, input: event.input, view: event.view, ended: false, started: now } })
        break
      case "tool_output": {
        const item = this.calls.get(event.id)
        if (!item) break
        addOutput(item.tool, event.text)
        this.touched.add(item)
        break
      }
      case "approval_needed": {
        // Codex revises a patch before it asks, with no event of its own:
        // the tool shows what was asked, not its first draft. Only its own
        // keys. An input cut to send is not what the tool was given: the
        // tool says its input may be an earlier draft instead.
        const item = event.tool_use_id && !event.agent_id ? this.calls.get(event.tool_use_id) : undefined
        const asked = event.input
        const tool = item?.tool
        if (item && tool && !tool.result && tool.name === event.tool && isRecord(tool.input) && isRecord(asked)) {
          if (event.cut) tool.draft = true
          else {
            tool.input = Object.fromEntries(Object.entries(tool.input).map(([k, v]) => [k, Object.hasOwn(asked, k) ? asked[k] : v]))
            // The view of what was asked: the tool now does that.
            if (event.view) tool.view = event.view
            tool.draft = undefined
          }
          this.touched.add(item)
        }
        break
      }
      case "tool_result": {
        const item = this.calls.get(event.id)
        if (!item) break
        item.tool.result = { output: event.output, isError: event.is_error }
        item.tool.finished = now
        this.touched.add(item)
        this.stopped(item)
        break
      }
      case "notice":
        this.push({ kind: "notice", text: event.text, level: levelOf(event.text, event.level), ...moreOf(event) })
        break
      case "turn_ended":
        this.finish(now)
        break
      case "ended":
        this.finish(now)
        this.push({ kind: "notice", text: event.reason, level: levelOf(event.reason, "info") })
        break
      default:
        // Nothing of the chat (a status, usage), or an event from a newer server.
        return
    }
    if (STREAMS.has(event.kind) && !this.moved) this.pace(this.late)
    else this.tell()
  }

  /** The blocks that draw something, top to bottom (not a thought still streaming). */
  blocks(): readonly Block[] {
    return (this.list ??= [...this.groups.filter((g) => draws(g.items[0]!)).map(blockOf), ...(this.waiting ? [this.waiting] : [])])
  }

  /** The server's last item: the window's own notices after it are not part of the chat's flow. */
  lastServer(): Item | undefined {
    return this.last
  }

  /** The tool of call `id`, the last one of that id. */
  tool(id: string): Tool | undefined {
    return this.calls.get(id)?.tool
  }

  /** The tools that run, in the order they were called. */
  running(): Tool[] {
    return Array.from(this.runs, (item) => item.tool)
  }

  /** The window says something in the chat; `id`: the server's notice it is, which shows once, with its latest words. */
  notice(text: string, level: Level = "info", id?: string, more: ShownProblem = {}) {
    const known = id === undefined ? undefined : this.noticeOf(id)
    if (known) {
      Object.assign(known, { text, level: levelOf(text, level), detail: more.detail, steps: more.steps })
      this.touched.add(known)
      return this.tell()
    }
    const item: Item = { key: `own:${++owned}`, watch: new Watch(), kind: "notice", text, level: levelOf(text, level), ...(id === undefined ? {} : { id }), ...moreOf(more) }
    this.own.add(item)
    this.items.push(item)
    this.group(item)
    this.tell()
  }

  private noticeOf(id: string): ItemOf<"notice"> | undefined {
    for (const item of this.own) if (item.kind === "notice" && item.id === id) return item
    return undefined
  }

  /** The server took notice `id` back. */
  dropNotice(id: string) {
    const item = this.noticeOf(id)
    if (!item) return
    this.own.delete(item)
    this.items = this.items.filter((each) => each !== item)
    this.regroup()
    this.tell()
  }

  /** The window's own items: a replay of the chat lacks them. */
  ownItems(): OwnItems {
    const out: OwnItems = []
    let after = 0
    for (const item of this.items) {
      if (this.own.has(item)) out.push({ after, item })
      else if (kept(item)) after++
    }
    return out
  }

  /** Puts back what `ownItems` took from this chat shown before. */
  putOwn(back: OwnItems) {
    if (back.length === 0) return
    const out: Item[] = []
    let server = 0
    let k = 0
    for (const item of this.items) {
      while (k < back.length && back[k]!.after <= server) out.push(back[k++]!.item)
      out.push(item)
      if (!this.own.has(item) && kept(item)) server++
    }
    while (k < back.length) out.push(back[k++]!.item)
    for (const { item } of back) this.own.add(item)
    this.items = out
    this.regroup()
    this.tell()
  }

  private regroup() {
    this.groups = []
    this.groupOf.clear()
    for (const item of this.items) this.group(item)
    this.move()
  }

  /** Marks everything finished: streaming text, and tools that will get no result. */
  close(now?: number) {
    this.finish(now)
    this.tell()
  }

  /** `tell`, once for all that streamed in until then. */
  private readonly late = () => this.tell()

  /** The step is done: tells what it changed, each once. */
  private tell() {
    const { touched, moved } = this
    if (touched.size > 0) this.touched = new Set()
    this.moved = false
    for (const item of touched) item.watch.changed()
    if (moved) this.watch.changed()
  }

  private move() {
    this.list = undefined
    this.moved = true
  }

  /** Adds an item of the server's at the end. */
  private push<K extends Item["kind"]>(fresh: Extract<Fresh, { kind: K }>, name: string = fresh.kind): ItemOf<K> {
    const key = fresh.kind === "tool" ? this.toolKey((fresh as { tool: Tool }).tool.id) : `${name}:${++this.counts[name as keyof Transcript["counts"]]}`
    const item = { key, watch: new Watch(), ...fresh } as unknown as ItemOf<K>
    this.items.push(item)
    this.last = item
    if (item.kind === "tool") {
      const call = item as ItemOf<"tool">
      this.calls.set(call.tool.id, call)
      this.runs.add(call)
    }
    this.group(item)
    return item
  }

  /** A row of what the chat runs on: a new one, or one there is with other words. */
  private route({ key: row, tone, text, body, gone }: Extract<Event, { kind: "route" }>) {
    const key = `route:${row}`
    if (gone || tone === "pending") {
      const waits = this.waiting?.key === key
      if (gone && !waits) return
      this.waiting = gone ? undefined : { key, folded: false, items: [{ key, watch: new Watch(), kind: "route", tone, text }] }
      return this.move()
    }
    const known = this.routes.get(key)
    if (known) {
      Object.assign(known, { tone, text, body })
      this.touched.add(known)
      return
    }
    const item: ItemOf<"route"> = { key, watch: new Watch(), kind: "route", tone, text, ...(body === undefined ? {} : { body }) }
    this.routes.set(key, item)
    this.items.push(item)
    this.last = item
    this.group(item)
  }

  private nameOf(origin: string): string {
    return this.origins.get(origin) ?? origin
  }

  /** `origin` wrote the answer. */
  private credit(item: ItemOf<"assistant">, origin: string | undefined) {
    if (origin === undefined) return
    item.origin = origin
    const fresh = !this.wrote.has(origin)
    this.wrote.add(origin)
    // With a second one in the chat, those before it say theirs too.
    if (fresh) this.creditAll()
    else if (this.many()) this.creditFrom(this.items.lastIndexOf(item))
  }

  private many(): boolean {
    return new Set(Array.from(this.wrote, (origin) => this.nameOf(origin))).size > 1
  }

  private creditAll() {
    if (this.wrote.size > 1) this.creditFrom(0)
  }

  /** Says over each answer from item `from` on who wrote it, unless that one wrote the answer before it in the same turn. */
  private creditFrom(from: number) {
    const many = this.many()
    let before: string | undefined
    for (let i = from - 1; i >= 0; i--) {
      const each = this.items[i]!
      if (each.kind === "user" || each.kind === "route") break
      if (each.kind !== "assistant" || each.origin === undefined) continue
      before = this.nameOf(each.origin)
      break
    }
    for (let i = from; i < this.items.length; i++) {
      const each = this.items[i]!
      if (each.kind === "user" || each.kind === "route") before = undefined
      if (each.kind !== "assistant" || each.origin === undefined) continue
      const name = this.nameOf(each.origin)
      const by = many && name !== before ? name : undefined
      before = name
      if (each.by === by) continue
      each.by = by
      this.touched.add(each)
    }
  }

  /** Another key for the item of a block of its own. */
  private rename(item: Item, key: string) {
    item.key = key
    const group = this.groups.findLast((g) => g.items[0] === item)
    // Mostly it has no row yet, and so no block with the old key.
    if (!group?.block) return
    group.block = undefined
    this.move()
  }

  /** A thought starts while an answer streams: what comes after it is another answer. */
  private cutAnswer() {
    if (!this.writing) return
    this.cutOff = this.writing
    this.finishWriting()
  }

  /** The server's log drops the words of an answer that a whole thought cut off: here they go too, or every later answer would have another key than in a replay. */
  private dropCutOff() {
    const item = this.cutOff
    this.cutOff = undefined
    // One that is no longer the last answer keeps its key: another is counted after it.
    if (!item || item.key !== `assistant:${this.counts.assistant}`) return
    this.counts.assistant--
    this.items = this.items.filter((each) => each !== item)
    this.groups = this.groups.filter((group) => group.items[0] !== item)
    if (this.last === item) this.last = this.items.findLast((each) => !this.own.has(each))
    this.move()
  }

  private toolKey(id: string): string {
    let n = this.ids.get(id) ?? 0
    let key: string
    do key = `tool:${id}${++n > 1 ? `~${n}` : ""}`
    while (this.toolKeys.has(key))
    this.ids.set(id, n)
    this.toolKeys.add(key)
    return key
  }

  /** Puts the last item into its group: tools with nothing between them share one. */
  private group(item: Item) {
    const before = this.groups[this.groups.length - 1]
    const tools = item.kind === "tool"
    let group = before
    if (!before || !tools || !before.tools) {
      group = { tools, items: [], running: 0, closed: false }
      if (before) {
        before.closed = true
        if (folds(before)) this.move()
      }
      this.groups.push(group)
    }
    group!.items.push(item)
    if (tools) {
      this.groupOf.set(item, group!)
      if (running(item.tool)) group!.running++
    }
    if (draws(item)) this.move()
  }

  /** A tool got its result, or will get none. */
  private stopped(item: ItemOf<"tool">) {
    const group = this.groupOf.get(item)!
    if (this.runs.delete(item)) group.running--
    if (!folds(group)) return
    // The line of a folded batch says what came of its tools.
    group.block = undefined
    this.move()
  }

  private finish(now?: number) {
    this.settle(now)
    for (const item of this.runs) {
      item.tool.ended = true
      this.touched.add(item)
      this.stopped(item)
    }
  }

  private finishThinking(now?: number) {
    const thought = this.thought
    if (!thought || thought.done) return
    if (thought.ms === undefined && thought.started !== undefined && now !== undefined) thought.ms = now - thought.started
    this.show(thought)
  }

  /** The thought is over: it gets its row. */
  private show(thought: ItemOf<"thinking">) {
    this.touched.add(thought)
    if (thought.done) return
    thought.done = true
    this.move()
  }

  private finishWriting() {
    if (!this.writing) return
    this.writing.done = true
    this.touched.add(this.writing)
    this.writing = undefined
  }

  private settle(now?: number) {
    this.cutOff = undefined
    this.finishThinking(now)
    this.finishWriting()
  }
}

/** The group as a Block: the one made before, unless it grew or folded since. */
function blockOf(g: Group): Block {
  const folded = folds(g)
  if (g.block?.folded === folded && g.block.items.length === g.items.length) return g.block
  const first = g.items[0]!.key
  return (g.block = { key: g.tools ? `batch:${first}` : first, items: g.items.slice(), folded })
}

/** Some notices say in words only that something failed. */
function levelOf(text: string, level: Level): Level {
  return level === "info" && /^(error|could not)/.test(text) ? "error" : level
}

/**
 * A user message: the text the user typed, without the `<context>`
 * blocks of the chips that went with it (the server lists their sources).
 */
function userItem(text: string, context: readonly string[]): { kind: "user"; text: string; context?: string[] } {
  const end = "\n</context>\n\n"
  let rest = text
  for (let i = 0; i < context.length; i++) {
    const at = rest.startsWith('<context source="') ? rest.indexOf(end) : -1
    if (at < 0) break
    rest = rest.slice(at + end.length)
  }
  return context.length > 0 ? { kind: "user", text: rest, context: [...context] } : { kind: "user", text }
}

/** More output of a running tool: it may end mid-line, and the next goes on with that line. */
function addOutput(tool: Tool, output: string) {
  const text = output.replace(/\r\n/g, "\n")
  const parts = text.split("\n")
  const open = parts[parts.length - 1] !== ""
  if (!open) parts.pop()
  // A lone \r goes back to the start of the line, as progress output
  // does: what comes after it takes the line's place. One at the end
  // waits for the text that takes its place.
  let anew = false
  let back = false
  parts.forEach((part, i) => {
    const runs = part.split("\r")
    let k = runs.length - 1
    while (k > 0 && runs[k] === "") k--
    parts[i] = runs[k]!
    if (i === 0) anew = k > 0 || (tool.liveBack === true && runs[0] !== "")
    if (i === parts.length - 1 && open) back = runs.length > 1 && runs[runs.length - 1] === ""
  })
  const live = [...(tool.live ?? [])]
  if (tool.liveOpen && live.length > 0 && parts.length > 0) {
    const before = live.pop()!
    if (!anew) parts[0] = before + parts[0]!
  }
  // A line that never ends is ended at each 64K, however the output came
  // in parts: what comes after goes on a new line, and the newline that
  // ends it adds none.
  for (const part of parts) {
    if (part.length <= LINE_MAX) {
      live.push(part)
      continue
    }
    for (let at = 0; at < part.length; ) {
      // Not between the two halves of a character.
      let to = Math.min(at + LINE_MAX, part.length)
      if (to < part.length && /[\uD800-\uDBFF]/.test(part[to - 1]!)) to--
      live.push(part.slice(at, to))
      at = to
    }
  }
  if (text) {
    // The server cut this output: its last line is the server's note, a line of its own.
    const cut = serverCut(output)
    tool.liveOpen = !cut && open
    tool.liveBack = !cut && back ? true : undefined
  }
  if (live.length > LIVE_KEPT) tool.liveCut = (tool.liveCut ?? 0) + live.length - LIVE_KEPT
  tool.live = live.slice(-LIVE_KEPT)
}
