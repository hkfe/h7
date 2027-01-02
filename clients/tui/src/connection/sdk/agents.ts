// The threads list (ctrl+b): 0.5's agents plugin, retired as a plugin and
// built into the TUI on 0.6. It is a `list` the window already draws; it
// follows the state tree with no timers, drawn again on every change while
// open. Its key is the TUI's own action `actions.threads`
// (input/actions.ts), bound through `keymap`: the App sends the chord, and
// SdkServer turns it into the action id before it reaches the list. (0.5's
// plan, ctrl+t, is gone: the thread's to-do list is not drawn.)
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


import type { Agent, Cell, Column, Row, Span, Style, UiPiece } from "../../model"
import { providerOf } from "../../state/accounts"
import { byFolder, folderLabel } from "../../state/folders"
import type { BackendState, UiMessage } from "../port"

export const THREADS_VIEW = "h7:threads"
/** The TUI's own key for the list, bound through `keymap` with the plugins' (SdkServer). */
// h7-lint: mirrors ACTIONS: the TUI's own key for the threads list.
export const LIST_KEYS: Readonly<Record<"actions.threads", readonly string[]>> = { "actions.threads": ["ctrl+b"] }

/** The action ids that open the list; also what Esc in a subagent opened from it sends back. */
// h7-lint: mirrors ACTIONS: the action that opens the threads list.
export const THREADS_KEYS: ReadonlySet<string> = new Set(["actions.threads", THREADS_VIEW])

// The title takes what the rest leave, up to 60 columns: on a wide
// window the columns stay together instead of spreading to its edges.
const THREAD_COLUMNS: Column[] = [
  { key: "name", min: 16, max: 60, flex: true },
  { key: "now", min: 16 },
  { key: "agent", min: 10, drop: 2 },
  { key: "where", min: 9, drop: 1 },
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
  /** The thread this window shows. */
  shown(): string | undefined
  backends(): Promise<BackendState[]>
  ui(message: UiMessage): void
}

const sp = (text: string, fg?: string, more: Style = {}): Span => ({ text, ...(fg || Object.keys(more).length > 0 ? { style: { ...(fg ? { fg } : {}), ...more } } : {}) })

/** How far a subagent sits in from its thread's title. */
const INDENT = "  "

const live = (a: Agent) => a.state === "running" || a.state === "waiting"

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
   * A key from the window (`ui.key`): the list's action, or a key in the
   * list with the row selected. False when it is neither.
   */
  key(key: string, view: string | undefined, row: string | undefined): boolean {
    if (view === THREADS_VIEW) {
      if (key === "enter") {
        if (row !== undefined) this.activate(view, row)
      } else if (key === "esc" || key === "q" || key === "close" || THREADS_KEYS.has(key)) this.close(view)
      return true
    }
    if (THREADS_KEYS.has(key)) {
      this.openThreads()
      return true
    }
    return false
  }

  /** The tree changed: the open list is drawn again (the window keeps its selection by row id). */
  changed(): void {
    if (this.threadsOpen) this.drawThreads(false)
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

  private close(view: string): void {
    if (view === THREADS_VIEW) this.threadsOpen = false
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
      // A blank row between folders.
      if (rows.length > 0) rows.push({ id: `s|${group.folder}`, heading: true, cells: { name: [] } })
      rows.push({
        id: `g|${group.folder}`,
        heading: true,
        cells: { name: [sp(folderLabel(group.folder, this.home), "t2", { bold: true })], now: [sp(`${group.items.length} ${group.items.length === 1 ? "thread" : "threads"}`, "t3")] },
      })
      for (const t of group.items) rows.push(...this.threadRow(t, t.address === here))
    }
    start ??= rows.find((r) => !r.heading)?.id
    return { rows, ...(start ? { start } : {}) }
  }

  private threadRow(t: ThreadInfo, here: boolean): Row[] {
    const rows: Row[] = []
    const name = t.title !== "" ? [sp(t.title, here ? "t0b" : "t1", here ? { bold: true } : {})] : [sp("new chat", "t3")]
    const others = here ? t.windows - 1 : t.windows
    const where = here ? [sp(others > 0 ? `here +${others}` : "here", "accent")] : others > 0 ? [sp(`${others} ${others === 1 ? "window" : "windows"}`, "t3")] : []
    rows.push({
      id: `t|${t.address}`,
      ...(t.status === "dormant" ? { dim: true } : {}),
      cells: {
        name,
        now: threadNow(t),
        agent: this.agentName(t),
        where,
        ...(t.sinceMs > 0 ? { time: { ago_ms: t.sinceMs } } : {}),
      },
    })
    // A dormant thread runs nothing: no subagents.
    if (t.status === "dormant") return rows
    const agents = this.host.agents(t.address)
    const finished = agents.filter((a) => !live(a))
    for (const a of agents.filter(live)) rows.push(agentRow(t.address, a, 1))
    // Subagents sit indented under their thread's title, with no tree lines.
    if (finished.length > 0) {
      const open = this.unfolded.has(t.address)
      const failed = finished.filter((a) => a.state === "failed").length
      const done = finished.length - failed
      const label = [sp(`${INDENT}${finished.length} ${finished.length === 1 ? "subagent" : "subagents"} finished`, "t3")]
      const said = [...(done > 0 ? [sp(`${done} done`, "t3")] : []), ...(failed > 0 ? [sp(`${done > 0 ? ", " : ""}${failed} failed`, "err")] : [])]
      rows.push({ id: `f|${t.address}`, cells: { name: label, now: said } })
      if (open) for (const a of finished) rows.push(agentRow(t.address, a, 2))
    }
    return rows
  }

  /** The coding agent it runs on ("Codex"), unless that is Claude Code, the default. */
  private agentName(t: ThreadInfo): Span[] {
    const agent = providerOf(t.backend)
    if (agent === "" || agent === "claude") return []
    return [sp(this.names.get(agent) ?? agent, "t3")]
  }

  private drawThreads(opening: boolean): void {
    const { rows, start } = this.threadRows()
    this.say({
      kind: "list",
      key: THREADS_VIEW,
      title: "Threads",
      columns: THREAD_COLUMNS,
      rows,
      // Where it opens; the window keeps its own selection after that.
      ...(opening && start ? { selected: start } : {}),
      keys: [
        { key: "↑↓", label: "move" },
        { key: "enter", label: "open or unfold" },
        { key: "esc", label: "back" },
      ],
      empty: "No threads yet. Type a message to start one; ctrl+r opens an earlier chat.",
    })
  }

  private say(piece: UiPiece): void {
    this.host.ui({ type: "ui", ui_id: `h7:agents:${piece.kind}`, piece })
  }
}

function threadNow(t: ThreadInfo): Span[] {
  switch (t.status) {
    case "dormant":
      return [sp("asleep", "t4")]
    case "waiting":
      return [sp("waiting on you", "accent", { bold: true })]
    case "running":
      return [sp("working", "agent")]
    case "failed":
      return [sp("last turn failed", "err")]
    default:
      return [sp("idle", "t3")]
  }
}

function agentRow(thread: string, a: Agent, depth: number): Row {
  const now: Span[] =
    a.state === "waiting"
      ? [sp("waiting on you", "accent", { bold: true })]
      : live(a)
        ? [sp(a.action ?? "working", a.action ? "t2" : "agent")]
        : a.state === "failed"
          ? [sp(a.result ?? "failed", "err")]
          : [sp(a.result ?? "done", "t3")]
  const at = live(a) ? a.started_at : (a.ended_at ?? a.started_at)
  const time: Cell | undefined = at > 0 ? { ago_ms: at } : undefined
  return {
    id: `a|${thread}|${a.id}`,
    cells: { name: [sp(`${INDENT.repeat(depth)}${a.name}`, live(a) ? "t2" : "t3")], now, ...(time ? { time } : {}) },
  }
}
