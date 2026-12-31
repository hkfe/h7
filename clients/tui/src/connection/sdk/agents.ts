// The threads list (ctrl+b) and the plan (ctrl+t): 0.5's agents plugin,
// retired as a plugin and built into the TUI on 0.6. Both are `list`
// popups the window already draws; they follow the state tree with no
// timers, drawn again on every change while open. Their keys are the TUI's
// own actions `actions.threads` and `actions.plan` (input/actions.ts),
// bound through `keymap`: the App sends the chord, and SdkServer turns it
// into the action id before it reaches these lists.
//
// The threads list: every thread, grouped by folder (a heading per folder,
// each folder where its first thread would be). Within that order: this
// window's thread first (▶), then the ones that need you (waiting, with no
// window on them, the oldest wait first), then the rest by last activity,
// then the dormant ones, dimmed. A thread's running and waiting subagents
// are under it; its finished ones fold into one `✓ N done` row that Enter
// unfolds. Enter on a thread goes to it; on a subagent opens its
// transcript, where Esc comes back here. It opens on the first thread that
// needs you, so ctrl+b, Enter is the jump.
//
// The plan: the thread's todos (Claude's TodoWrite), each subagent under
// the todo that was in progress when it started, the others under "other
// agents". Enter opens an agent; Esc there comes back.

import type { Agent, Cell, Column, Row, Span, Style, Todo, UiPiece } from "../../model"
import { providerOf } from "../../state/accounts"
import { byFolder, folderLabel } from "../../state/folders"
import type { BackendState, UiMessage } from "../port"

export const THREADS_VIEW = "h7:threads"
export const PLAN_VIEW = "h7:plan"
/** The TUI's own keys for the two lists, bound through `keymap` with the plugins' (SdkServer). */
// h7-lint: mirrors ACTIONS: the TUI's own keys for the two lists.
export const LIST_KEYS: Readonly<Record<"actions.threads" | "actions.plan", readonly string[]>> = { "actions.threads": ["ctrl+b"], "actions.plan": ["ctrl+t"] }

/** The action ids that open each list; also what Esc in a subagent opened from it sends back. */
// h7-lint: mirrors ACTIONS: the action that opens the threads list.
export const THREADS_KEYS: ReadonlySet<string> = new Set(["actions.threads", THREADS_VIEW])
// h7-lint: mirrors ACTIONS: the action that opens the plan.
export const PLAN_KEYS: ReadonlySet<string> = new Set(["actions.plan", PLAN_VIEW])

const THREAD_COLUMNS: Column[] = [
  { key: "name", min: 12, max: 34, flex: true },
  { key: "where", min: 10, max: 14, drop: 1 },
  { key: "now", min: 12, flex: true },
  { key: "time", align: "right", min: 3, kind: "ago" },
]

const PLAN_COLUMNS: Column[] = [
  { key: "name", min: 12, flex: true },
  { key: "state", min: 5, max: 6, align: "right", drop: 1 },
  { key: "time", align: "right", min: 3, kind: "ago" },
]

/** One thread as the list reads it. */
export interface ThreadInfo {
  address: string
  title: string
  /** The Thread node's status: running, waiting, idle, dormant, failed. */
  status: string
  backend: string
  /** Its folder; empty when the node names none. */
  cwd: string
  /** Last activity, Unix ms. */
  sinceMs: number
  /** Windows showing it, this one included. */
  windows: number
}

/** What the lists need of the window's server. */
export interface AgentsHost {
  /** Every top-level thread the window follows. */
  threads(): ThreadInfo[]
  /** A thread's subagents, in the order this window saw them. */
  agents(thread: string): Agent[]
  /** A thread's todos, as its last TodoWrite left them. */
  todos(thread: string): Todo[]
  /** The thread this window shows. */
  shown(): string | undefined
  backends(): Promise<BackendState[]>
  ui(message: UiMessage): void
}

const sp = (text: string, fg?: string, more: Style = {}): Span => ({ text, ...(fg || Object.keys(more).length > 0 ? { style: { ...(fg ? { fg } : {}), ...more } } : {}) })

const live = (a: Agent) => a.state === "running" || a.state === "waiting"

/** A subagent's glyph, by its state. */
function agentGlyph(a: Agent): Span {
  switch (a.state) {
    case "running":
      return sp("⠋", "agent", { spin: true })
    case "waiting":
      return sp("◆", "accent", { bold: true })
    case "done":
      return sp("✓", "ok")
    default:
      return sp("×", "err")
  }
}

/** Waiting on an answer, with no window on it. */
const needsYou = (t: ThreadInfo, here: boolean) => t.status === "waiting" && !here && t.windows === 0

/** Every thread in the list's order: this window's, the ones that need you (oldest wait first), the rest by last activity, the dormant ones. */
export function orderThreads(all: readonly ThreadInfo[], here: string | undefined): ThreadInfo[] {
  const mine: ThreadInfo[] = []
  const need: ThreadInfo[] = []
  const active: ThreadInfo[] = []
  const dormant: ThreadInfo[] = []
  for (const t of all) {
    if (t.address === here) mine.push(t)
    else if (needsYou(t, false)) need.push(t)
    else if (t.status === "dormant") dormant.push(t)
    else active.push(t)
  }
  const by = (oldest: boolean) => (a: ThreadInfo, b: ThreadInfo) =>
    a.sinceMs !== b.sinceMs ? (oldest ? a.sinceMs - b.sinceMs : b.sinceMs - a.sinceMs) : a.address < b.address ? -1 : 1
  need.sort(by(true))
  active.sort(by(false))
  dormant.sort(by(false))
  return [...mine, ...need, ...active, ...dormant]
}

export class AgentsLists {
  private threadsOpen = false
  private planOpen = false
  /** Threads whose finished subagents the list shows. */
  private readonly unfolded = new Set<string>()
  /** Backend names, once read. */
  private names = new Map<string, string>()
  private namesAsked = false

  constructor(
    private readonly home: string,
    private readonly host: AgentsHost,
  ) {}

  /**
   * A key from the window (`ui.key`): one of the two actions, or a key in
   * one of these lists with the row selected. False when it is none of theirs.
   */
  key(key: string, view: string | undefined, row: string | undefined): boolean {
    if (view === THREADS_VIEW || view === PLAN_VIEW) {
      if (key === "enter") {
        if (row !== undefined) this.activate(view, row)
      } else if (key === "esc" || key === "q" || key === "close" || THREADS_KEYS.has(key) || PLAN_KEYS.has(key)) {
        this.close(view)
        // The other list's key over this one opens it.
        if (view === THREADS_VIEW && PLAN_KEYS.has(key)) this.openPlan()
        if (view === PLAN_VIEW && THREADS_KEYS.has(key)) this.openThreads()
      }
      return true
    }
    if (THREADS_KEYS.has(key)) {
      this.openThreads()
      return true
    }
    if (PLAN_KEYS.has(key)) {
      this.openPlan()
      return true
    }
    return false
  }

  /** The tree changed: an open list is drawn again (the window keeps its selection by row id). */
  changed(): void {
    if (this.threadsOpen) this.drawThreads(false)
    if (this.planOpen) this.drawPlan()
  }

  private openThreads(): void {
    this.threadsOpen = true
    if (!this.namesAsked) {
      this.namesAsked = true
      this.host
        .backends()
        .then((all) => {
          this.names = new Map(all.map((b) => [b.id, b.name]))
          this.changed()
        })
        .catch(() => (this.namesAsked = false))
    }
    this.drawThreads(true)
  }

  private openPlan(): void {
    if (!this.host.shown()) {
      this.say({ kind: "action", name: "toast", arg: "open a chat first" })
      return
    }
    this.planOpen = true
    this.drawPlan()
  }

  private close(view: string): void {
    if (view === THREADS_VIEW) this.threadsOpen = false
    else this.planOpen = false
    this.say({ kind: "close", key: view })
  }

  private activate(view: string, row: string): void {
    const [kind, ...rest] = row.split("|")
    const thread = rest[0] ?? ""
    if (kind === "f") {
      if (!this.unfolded.delete(thread)) this.unfolded.add(thread)
      return this.drawThreads(false)
    }
    if (kind === "t") {
      this.close(view)
      if (thread !== this.host.shown()) this.say({ kind: "action", name: "open_session", arg: thread })
      return
    }
    if (kind === "a") {
      const agent = rest[1] ?? ""
      if (!this.host.agents(thread).some((a) => a.id === agent)) {
        this.say({ kind: "action", name: "toast", arg: "that agent is gone" })
        return
      }
      this.close(view)
      this.say({ kind: "action", name: "open_agent", arg: agent, session_id: thread, back: view })
    }
  }

  // ------------------------------------------------------------ threads

  /** The threads list's rows, and the row it opens on. */
  threadRows(): { rows: Row[]; start?: string } {
    const here = this.host.shown()
    const list = orderThreads(this.host.threads(), here)
    const rows: Row[] = []
    let start: string | undefined
    const first = list.find((t) => needsYou(t, false))
    if (first) start = `t|${first.address}`
    else if (list[0]?.address === here && list[1]) start = `t|${list[1].address}`
    for (const group of byFolder(list, (t) => t.cwd)) {
      rows.push({
        id: `g|${group.folder}`,
        heading: true,
        cells: { name: [sp(folderLabel(group.folder, this.home), "t2", { bold: true })], where: [sp(`${group.items.length} ${group.items.length === 1 ? "thread" : "threads"}`, "t3")] },
      })
      for (const t of group.items) rows.push(...this.threadRow(t, t.address === here))
    }
    start ??= rows.find((r) => !r.heading)?.id
    return { rows, ...(start ? { start } : {}) }
  }

  private threadRow(t: ThreadInfo, here: boolean): Row[] {
    const rows: Row[] = []
    const name = t.title !== "" ? [sp(t.title, here ? "t0b" : "t1", here ? { bold: true } : {})] : [sp("new chat", "t3")]
    rows.push({
      id: `t|${t.address}`,
      ...(here ? { mark: sp("▶", "accent") } : {}),
      glyph: threadGlyph(t),
      ...(t.status === "dormant" ? { dim: true } : {}),
      cells: {
        name,
        where: here ? [sp(t.windows > 1 ? `here +${t.windows - 1}` : "here", "accent")] : t.windows > 0 ? [sp(`${t.windows} ${t.windows === 1 ? "window" : "windows"}`, "t2")] : [],
        now: this.onAgent(t, threadNow(t)),
        ...(t.sinceMs > 0 ? { time: { ago_ms: t.sinceMs } } : {}),
      },
    })
    // A dormant thread runs nothing: no subagents.
    if (t.status === "dormant") return rows
    const agents = this.host.agents(t.address)
    const finished = agents.filter((a) => !live(a))
    for (const a of agents.filter(live)) rows.push(agentRow(t.address, a, 1))
    if (finished.length > 0) {
      const open = this.unfolded.has(t.address)
      const failed = finished.filter((a) => a.state === "failed").length
      const label = [sp(`${finished.length - failed} done`, "t2")]
      if (failed > 0) label.push(sp(" · ", "t4"), sp(`${failed} failed`, "err"))
      if (open) label.push(sp(" ▾", "t3"))
      rows.push({ id: `f|${t.address}`, depth: 1, glyph: sp("✓", "ok"), cells: { name: label } })
      if (open) for (const a of finished) rows.push(agentRow(t.address, a, 2))
    }
    return rows
  }

  /** "Codex · idle": the agent it runs on, unless that is Claude Code, then what it is doing. */
  private onAgent(t: ThreadInfo, now: Span[]): Span[] {
    const agent = providerOf(t.backend)
    if (agent === "" || agent === "claude") return now
    let name = this.names.get(agent) ?? agent
    if ([...name].length > 16) name = `${[...name].slice(0, 15).join("")}…`
    return now.length === 0 ? [sp(name, "t3")] : [sp(`${name} · `, "t3"), ...now]
  }

  private drawThreads(opening: boolean): void {
    const { rows, start } = this.threadRows()
    this.say({
      kind: "list",
      key: THREADS_VIEW,
      title: "threads",
      placement: "popup",
      columns: THREAD_COLUMNS,
      rows,
      // Where it opens; the window keeps its own selection after that.
      ...(opening && start ? { selected: start } : {}),
      keys: [
        { key: "↑↓", label: "move" },
        { key: "enter", label: "open" },
        { key: "esc", label: "back" },
      ],
      empty: "no threads yet: ctrl+r opens a chat",
    })
  }

  // --------------------------------------------------------------- plan

  /** The plan's rows for `thread`, and "done/all" for its todos. */
  planRows(thread: string): { rows: Row[]; count: string } {
    const todos = this.host.todos(thread)
    const agents = this.host.agents(thread)
    const rows: Row[] = []
    const placed = new Set<string>()
    let done = 0
    todos.forEach((todo, i) => {
      const look = TODO[todo.status] ?? TODO.pending!
      if (todo.status === "completed") done++
      const words = todo.status === "in_progress" && todo.active_form ? todo.active_form : todo.content
      rows.push({ id: `todo|${i}`, heading: true, glyph: sp(look.glyph, look.color), cells: { name: [sp(words, look.text)] } })
      for (const a of agents) {
        if (a.todo === todo.content && !placed.has(a.id)) {
          placed.add(a.id)
          rows.push(planAgentRow(thread, a))
        }
      }
    })
    const others = agents.filter((a) => !placed.has(a.id))
    if (others.length > 0) {
      rows.push({ id: "others", heading: true, cells: { name: [sp("other agents", "t3")] } })
      for (const a of others) rows.push(planAgentRow(thread, a))
    }
    return { rows, count: `${done}/${todos.length}` }
  }

  private drawPlan(): void {
    const thread = this.host.shown()
    if (!thread) return
    const { rows, count } = this.planRows(thread)
    this.say({
      kind: "list",
      key: PLAN_VIEW,
      title: "plan",
      placement: "popup",
      columns: PLAN_COLUMNS,
      rows,
      ...(count !== "0/0" ? { right: `${count} done` } : {}),
      keys: [
        { key: "↑↓", label: "move" },
        { key: "enter", label: "open" },
        { key: "esc", label: "close" },
      ],
      empty: "no plan yet",
      width: 64,
    })
  }

  private say(piece: UiPiece): void {
    this.host.ui({ type: "ui", ui_id: `h7:agents:${piece.kind}`, piece })
  }
}

const TODO: Record<string, { glyph: string; color: string; text: string }> = {
  completed: { glyph: "✓", color: "ok", text: "t3" },
  in_progress: { glyph: "◆", color: "accent", text: "t0" },
  pending: { glyph: "○", color: "t3", text: "t2" },
}

function threadGlyph(t: ThreadInfo): Span {
  switch (t.status) {
    case "dormant":
      return sp("○", "t4")
    case "waiting":
      return sp("◆", "accent", { bold: true })
    case "running":
      return sp("⠋", "agent", { spin: true })
    case "failed":
      return sp("×", "err")
    default:
      return sp("·", "t3")
  }
}

function threadNow(t: ThreadInfo): Span[] {
  switch (t.status) {
    case "dormant":
      return []
    case "waiting":
      return [sp("waiting on you", "accent")]
    case "running":
      return [sp("working", "t2")]
    case "failed":
      return [sp("its last turn failed", "err")]
    default:
      return [sp("idle", "t3")]
  }
}

function agentRow(thread: string, a: Agent, depth: number): Row {
  const now: Span[] =
    a.state === "waiting"
      ? [sp("waiting on you", "accent")]
      : live(a)
        ? [sp(a.action ?? "working", a.action ? "t2" : "t3")]
        : a.state === "failed"
          ? [sp(a.result ?? "failed", "err")]
          : [sp(a.result ?? "done", "t3")]
  const at = live(a) ? a.started_at : (a.ended_at ?? a.started_at)
  const time: Cell | undefined = at > 0 ? { ago_ms: at } : undefined
  return {
    id: `a|${thread}|${a.id}`,
    depth,
    glyph: agentGlyph(a),
    cells: { name: [sp(a.name, live(a) ? "t1" : "t2")], now, ...(time ? { time } : {}) },
  }
}

function planAgentRow(thread: string, a: Agent): Row {
  const word = a.state === "waiting" ? [sp("asks", "accent")] : a.state === "done" ? [sp("done", "t3")] : a.state === "failed" ? [sp("failed", "err")] : []
  return {
    id: `a|${thread}|${a.id}`,
    depth: 1,
    glyph: agentGlyph(a),
    cells: { name: [sp(a.name, live(a) ? "t1" : "t2")], state: word, ...(live(a) && a.started_at > 0 ? { time: { ago_ms: a.started_at } } : {}) },
  }
}
