// The threads the server holds and the stored chats, and the sidebar's
// groups and lines made from them. What a thread's row says and the order
// are the `agents` plugin's threads list (plugins/agents/src/threads.luau).

import type { ChatsChangedMessage, SessionsChangedMessage } from "../connection/client"
import type { Link } from "../connection/link"
import type { Agent, BackendTag, Chat, SessionInfo } from "../protocol"
import { oneLine, revealed } from "../view/unseen"
import type { Target } from "./session"
import type { Swarms } from "./swarms"
import { agentMark, endsOf, endsSay } from "./tasks"
import { Watch } from "./watch"

/** What a thread is called in lists: its name (a plugin's, for one it runs in the background), or its chat's title. */
export function label(session: SessionInfo): string {
  return oneLine(session.background?.name || session.name || session.title) || "new chat"
}

/** The title a chat shows: its H7 name, else its title. */
export const chatTitle = (chat: Chat) => oneLine(chat.name || chat.title) || "(untitled)"

/** What a chat or thread says of the coding agent it runs on; nothing for Claude Code. */
export const backendName = ({ backend }: { backend?: BackendTag }) => oneLine(backend?.name ?? "")

/** The coding agent a thread runs on, Claude Code too; nothing where that is not sure: H7 0.5.0 says it of no thread, and another agent's model gives it away. */
export const agentName = (info: { backend?: BackendTag; model?: string | null }) =>
  backendName(info) || (/^(gpt|codex|gemini|o\d)/i.test(info.model ?? "") ? "" : "Claude Code")

/** What the mark before a thread's row says; a subagent's row uses the same. */
export type Mark = "needs" | "working" | "done" | "idle" | "failed" | "stopped" | "dormant"

export interface ThreadRow {
  /** The session id: stable while the thread lives. */
  key: string
  mark: Mark
  title: string
  /** What it does or asks, under the title; empty for none. */
  note: string
  /** Its coding agent (`backendName`). */
  backend: string
  /** Since when it is as it is, Unix ms; the row says how long ago. */
  since?: number
  /** What a click opens. */
  target: Target
}

export interface Group {
  /** `swarms`, `needs`, `folder:<path>`, `dormant`, `progress` or `archived`. */
  key: string
  tone: "needs" | "plain"
  label: string
  rows: ThreadRow[]
  /** How many stored chats there are, when more than the rows: a last line shows them all. */
  all?: number
}

/** Which threads the sidebar's Threads section shows: all, those that need the user, or those of the folder shown last. */
export type Filter = "all" | "needs" | "folder"

/** What the sidebar shows: the swarms and threads, or one of the lists that take their place. */
export type SideView = "main" | "progress" | "archived"

/** The sidebar's sections; an empty one has no rows. */
export interface Side {
  /** The threads that are swarms, dormant ones too. */
  swarms: Group
  /** The others, without empty groups: what needs the user, each folder, the dormant ones. */
  threads: Group[]
  /** Every thread at work, swarms too. */
  progress: Group
  /** The stored chats no thread has. */
  archived: Group
}

/** One line of the sidebar's list. Its key is stable, so its element stays while what it says changes. */
export type Line =
  | { kind: "group"; key: string; tone: Group["tone"]; label: string; count: number }
  | { kind: "thread"; key: string; current: boolean; row: ThreadRow }
  | { kind: "agent"; key: string; current: boolean; id: string; mark: Mark; title: string; note: string; since: number }
  /** The finished subagents, folded into one line that shows or hides them. */
  | { kind: "finished"; key: string; open: boolean; mark: Mark; title: string }
  /** Under the archived chats: opens the list of every stored chat. */
  | { kind: "all"; key: string; title: string }

/** What the window shows, for the lines. */
export interface Shown {
  /** The thread shown. */
  sessionId?: string
  /** The thread or chat being opened: its row is the current one at once. */
  opening?: Target
  agents: readonly Agent[]
  /** The subagent whose page is shown. */
  viewing?: string
  /** Whether the finished subagents are unfolded. */
  unfolded: boolean
}

/** More finished subagents than this fold into one line. */
const FINISHED = 3

/** How many chats the home screen lists. */
const RECENT = 4

/** How many stored chats the sidebar lists. */
const ARCHIVED_ROWS = 50

/**
 * A thread's mark. The server's dormant ones: idle for a while with no
 * window, or not woken since it started. No thread is ever `done`: a
 * record does not say how its last turn ended.
 */
function markOf(info: SessionInfo): Mark {
  if (info.dormant) return "dormant"
  if (info.waiting) return "needs"
  if (info.background?.ended) return "failed"
  return info.busy ? "working" : "idle"
}

function noteOf(info: SessionInfo, mark: Mark): string {
  switch (mark) {
    case "needs":
      return info.asks ? `asks: ${revealed(info.asks)}` : "waiting on you"
    case "working":
      return revealed(info.action || info.background?.action || "thinking")
    case "failed":
      return "its claude ended"
    default:
      return info.interrupted ? "stopped in the middle of a turn" : ""
  }
}

function rowOf(info: SessionInfo): ThreadRow {
  const mark = markOf(info)
  const title = label(info)
  return {
    key: info.session_id,
    mark,
    title,
    note: noteOf(info, mark),
    backend: backendName(info),
    since: info.since_ms,
    target: { session_id: info.session_id, ...(info.chat_id ? { chat_id: info.chat_id } : {}), cwd: info.cwd, title },
  }
}

/** A stored chat no thread has: nothing runs in it, as in a dormant one. */
const chatRow = (chat: Chat): ThreadRow => ({
  key: `chat:${chat.id}`,
  mark: "dormant",
  title: chatTitle(chat),
  note: "",
  backend: backendName(chat),
  since: chat.updated_at,
  target: chatTarget(chat),
})

/** What opens a chat no thread has: its own folder as it was listed, also when it has none: the Rust core knows it by that. */
const chatTarget = (chat: Chat): Target => ({ chat_id: chat.id, cwd: chat.cwd, title: chatTitle(chat) })

const has = (info: SessionInfo, chat: Chat) => info.chat_id === chat.id || info.aliases?.includes(chat.id) === true

/** By when each last changed, then by id, so that the order never depends on the server's. */
const bySince = (oldest: boolean) => (a: ThreadRow, b: ThreadRow) =>
  (oldest ? 1 : -1) * ((a.since ?? 0) - (b.since ?? 0)) || (a.key < b.key ? -1 : 1)

/** One key for the ways to write a folder, as far as its text says: Windows reads `/` as `\` and no case. */
export function folderOf(path: string): string {
  const windows = /^(?:[a-z]:|\\\\)/i.test(path)
  const key = windows ? path.replace(/\//g, "\\").toLowerCase() : path
  return key.replace(windows ? /\\+$/ : /\/+$/, "") || path
}

/** Each folder's name: its last part, with the ones before it as far as two folders share it. */
function folderNames(folders: string[]): Map<string, string> {
  const parts = (path: string) => path.split(/[\\/]/).filter(Boolean)
  return new Map(
    folders.map((folder) => {
      const own = parts(folder)
      const others = folders.filter((other) => other !== folder).map(parts)
      const separator = folder.includes("\\") ? "\\" : "/"
      const last = (path: string[], n: number) => path.slice(-n).join(separator)
      for (let n = 1; n <= own.length; n++) {
        if (!others.some((other) => last(other, n) === last(own, n))) return [folder, last(own, n)]
      }
      return [folder, folder]
    }),
  )
}

/** The rows of `sessions`, apart: what needs you (the oldest wait first), then the others and the dormant ones, the newest first. */
function sorted(sessions: readonly SessionInfo[]) {
  const needs: ThreadRow[] = []
  const active: ThreadRow[] = []
  const dormant: ThreadRow[] = []
  for (const info of sessions) {
    const row = rowOf(info)
    ;(row.mark === "needs" ? needs : row.mark === "dormant" ? dormant : active).push(row)
  }
  return { needs: needs.sort(bySince(true)), active: active.sort(bySince(false)), dormant: dormant.sort(bySince(false)) }
}

/** Threads in groups: what needs you, each folder by its latest thread, then the dormant ones. */
export function groupsOf(sessions: readonly SessionInfo[]): Group[] {
  const { needs, active, dormant } = sorted(sessions)
  const folders = new Map<string, ThreadRow[]>()
  for (const row of active) {
    const folder = folderOf(row.target.cwd)
    const rows = folders.get(folder)
    if (rows) rows.push(row)
    else folders.set(folder, [row])
  }
  // As the first one writes it: the key is not for reading.
  const written = new Map([...folders].map(([folder, [row]]) => [folder, row!.target.cwd.replace(/[\\/]+$/, "") || row!.target.cwd]))
  const names = folderNames([...written.values()])
  const groups: Group[] = [
    { key: "needs", tone: "needs", label: "Needs you", rows: needs },
    ...[...folders].map(([folder, rows]): Group => ({ key: `folder:${folder}`, tone: "plain", label: oneLine(names.get(written.get(folder)!)!), rows })),
    { key: "dormant", tone: "plain", label: "Dormant", rows: dormant },
  ]
  return groups.filter((group) => group.rows.length > 0)
}

/** The stored chats that none of `sessions` has, as they come, and how many chats there are when those are too many. */
export function archivedOf(sessions: readonly SessionInfo[], chats: readonly Chat[]): Group {
  const stored = chats.filter((chat) => !sessions.some((info) => has(info, chat)))
  return {
    key: "archived",
    tone: "plain",
    label: "Archived",
    rows: stored.slice(0, ARCHIVED_ROWS).map(chatRow),
    ...(stored.length > ARCHIVED_ROWS ? { all: chats.length } : {}),
  }
}

function agentLine(agent: Agent, viewing: string | undefined): Line {
  return {
    kind: "agent",
    key: `agent:${agent.id}`,
    current: agent.id === viewing,
    id: agent.id,
    mark: agentMark(agent),
    title: oneLine(agent.name),
    note: revealed((agent.ended_at === undefined ? agent.action : agent.result) ?? ""),
    since: agent.ended_at ?? agent.started_at,
  }
}

/** The shown thread's subagents: the ones at work, then the finished ones, the latest first. */
function agentLines({ agents, viewing, unfolded }: Shown): Line[] {
  const live = (agent: Agent) => agent.state === "running" || agent.state === "waiting"
  const working = agents.filter(live).sort((a, b) => a.n - b.n)
  const finished = agents.filter((agent) => !live(agent)).sort((a, b) => (b.ended_at ?? 0) - (a.ended_at ?? 0) || b.n - a.n)
  const lines = working.map((agent) => agentLine(agent, viewing))
  if (finished.length <= FINISHED) return [...lines, ...finished.map((agent) => agentLine(agent, viewing))]
  const ends = endsOf(finished)
  lines.push({ kind: "finished", key: "finished", open: unfolded, mark: ends.failed > 0 ? "failed" : ends.done > 0 ? "done" : "stopped", title: endsSay(ends) })
  // The one whose page is shown stays in sight.
  const seen = unfolded ? finished : finished.filter((agent) => agent.id === viewing)
  return [...lines, ...seen.map((agent) => agentLine(agent, viewing))]
}

/** The sidebar's list, line by line. */
export function linesOf(groups: readonly Group[], shown: Shown): Line[] {
  const { opening } = shown
  const isCurrent = ({ key, target }: ThreadRow) =>
    opening
      ? opening.session_id === key || (opening.chat_id !== undefined && opening.chat_id === target.chat_id)
      : key === shown.sessionId && shown.viewing === undefined
  return groups.flatMap((group): Line[] => [
    { kind: "group", key: `group:${group.key}`, tone: group.tone, label: group.label, count: group.rows.length },
    ...group.rows.flatMap((row): Line[] => [
      { kind: "thread", key: `thread:${row.key}`, current: isCurrent(row), row },
      // A dormant thread runs nothing: no subagents.
      ...(row.key === shown.sessionId && row.mark !== "dormant" ? agentLines(opening ? { ...shown, viewing: undefined } : shown) : []),
    ]),
    ...(group.all === undefined ? [] : [{ kind: "all" as const, key: "all", title: `Show all ${group.all}` }]),
  ])
}

/** The line `step` rows from `key`, group names left out, no further than the ends; the first or last row from none. */
export function moved(lines: readonly Line[], key: string | undefined, step: number): string | undefined {
  const rows = lines.filter((line) => line.kind !== "group")
  const at = rows.findIndex((line) => line.key === key)
  const to = at >= 0 ? at + step : step > 0 ? 0 : rows.length - 1
  return rows[Math.min(rows.length - 1, Math.max(0, to))]?.key
}

/** The row the keys start on, as in the TUI's list: the thread that needs you longest, but for the one shown; else the first other one. */
export function startOf(lines: readonly Line[]): string | undefined {
  const threads = lines.filter((line) => line.kind === "thread")
  const others = threads.filter((line) => !line.current)
  return (others.find((line) => line.row.mark === "needs") ?? others[0] ?? threads[0])?.key
}

/** How long ago for a sidebar row: 48s, 2m, 3h, 1d. */
export function since(time: number, now: number): string {
  const secs = Math.max(0, Math.floor((now - time) / 1000))
  if (secs < 60) return `${secs}s`
  if (secs < 3600) return `${Math.floor(secs / 60)}m`
  if (secs < 86400) return `${Math.floor(secs / 3600)}h`
  return `${Math.floor(secs / 86400)}d`
}

/** When the times of `lines` are next worth writing again: each second only while one counts seconds. */
export function nextTick(lines: readonly Line[], now: number): number {
  const young = lines.some((line) => {
    const time = line.kind === "thread" ? line.row.since : line.kind === "agent" ? line.since : undefined
    return time !== undefined && now - time < 60_000
  })
  return young ? 1000 : 15_000
}

/** The chats whose title, folder or agent has `filter` in it, or whose id starts with it. */
export function matching(chats: readonly Chat[], filter: string): readonly Chat[] {
  const wanted = filter.trim().toLowerCase()
  if (!wanted) return chats
  return chats.filter(
    (chat) => [chatTitle(chat), chat.cwd, backendName(chat)].some((text) => text.toLowerCase().includes(wanted)) || chat.id.startsWith(wanted),
  )
}

/** Whether two paths name one folder, as far as their text says. */
export const sameFolder = (a: string, b: string | undefined) => b !== undefined && folderOf(a) === folderOf(b)

/** Pinned chats first, then the newest. */
const byPin = (chats: Chat[]) => [...chats].sort((a, b) => Number(b.pinned) - Number(a.pinned) || b.updated_at - a.updated_at)

export class Threads {
  /** The threads or the chats changed. */
  readonly watch = new Watch()
  /** Whether the server answered `sessions.list` on this connection. */
  listed = false
  /** Stored chats of every folder, pinned first, then newest; none until `loadChats` was answered. */
  chats: readonly Chat[] | undefined
  /** Whether the server answered `chats.list` on this connection: only then can one of them be opened. */
  chatsListed = false
  /** Why the last `chats.list` failed; until the next one is answered. */
  chatsProblem: string | undefined
  /** The folder of the thread shown last (Session sets it): the home screen lists its chats. */
  folder: string | undefined
  /** Every session the server holds, by id. */
  private held = new Map<string, SessionInfo>()
  /** Sessions the server said are gone: a late record of one does not bring it back. */
  private gone = new Set<string>()
  /** How often the link dropped: work begun before a drop stops after it. */
  private drops = 0
  /** The `chats.list` on its way: whoever asks meanwhile waits for the same one. */
  private loading: Promise<void> | undefined
  /** Chats that changed since it was asked for: it may have been read before. */
  private changedChats = new Map<string, Chat>()

  constructor(
    private readonly link: Link,
    private readonly swarms: Pick<Swarms, "has"> = { has: () => false },
  ) {}

  /** The threads the server holds, in the order they came. */
  get sessions(): SessionInfo[] {
    return [...this.held.values()]
  }

  get(sessionId: string): SessionInfo | undefined {
    return this.held.get(sessionId)
  }

  /** Asks for the threads the server holds. */
  async list() {
    const drop = this.drops
    const { sessions } = await this.link.request({ type: "sessions.list" })
    if (drop !== this.drops) return
    for (const info of sessions) this.keep(info)
    this.listed = true
    this.retag()
    this.watch.changed()
  }

  /**
   * Asks for the stored chats (`chats.list`, scope `all`). A chat can be
   * opened only once this connection named it, so a reconnect asks again
   * before it opens one. It never rejects: after a failure the chats known
   * stay, and `chatsProblem` says why.
   */
  loadChats(): Promise<void> {
    if (this.loading) return this.loading
    const loading = this.askChats().finally(() => {
      if (this.loading === loading) this.loading = undefined
    })
    return (this.loading = loading)
  }

  private async askChats() {
    const drop = this.drops
    this.changedChats.clear()
    try {
      // The folder says only whose chats come first, and they are sorted
      // here. The real one may be on the network, which the Rust core
      // refuses until the server named it.
      const { chats } = await this.link.request({ type: "chats.list", cwd: "/", scope: "all" })
      if (drop !== this.drops) return
      this.chats = byPin(chats.map((chat) => this.changedChats.get(chat.id) ?? chat))
      this.retag()
      this.chatsListed = true
      this.chatsProblem = undefined
    } catch (error) {
      if (drop !== this.drops) return
      this.chatsProblem = error instanceof Error ? error.message : String(error)
    }
    this.watch.changed()
  }

  /** What opens `chat`: the thread that has it, when the server holds one. */
  chatTarget(chat: Chat): Target {
    const held = this.sessions.find((info) => has(info, chat))
    return held ? rowOf(held).target : chatTarget(chat)
  }

  /** The home screen's chats: the latest of the folder shown last; of every folder when that has none. */
  recent(): { inFolder: boolean; chats: Chat[] } {
    const chats = this.chats ?? []
    const here = chats.filter((chat) => sameFolder(chat.cwd, this.folder))
    return { inFolder: here.length > 0, chats: (here.length > 0 ? here : chats).slice(0, RECENT) }
  }

  /** The sidebar's sections; `filter` is of the threads only. */
  side(filter: Filter): Side {
    const { sessions } = this
    const swarms: SessionInfo[] = []
    const others: SessionInfo[] = []
    for (const info of sessions) (this.swarms.has(info) ? swarms : others).push(info)
    const { needs, active, dormant } = sorted(swarms)
    const working = sorted(sessions).active.filter((row) => row.mark === "working")
    return {
      swarms: { key: "swarms", tone: "plain", label: "Swarms", rows: [...needs, ...active, ...dormant] },
      threads: groupsOf(others.filter((info) => this.passes(info, filter))),
      progress: { key: "progress", tone: "plain", label: "In progress", rows: working },
      archived: archivedOf(sessions, this.chats ?? []),
    }
  }

  private passes(info: SessionInfo, filter: Filter): boolean {
    if (filter === "needs") return markOf(info) === "needs"
    return filter === "all" || sameFolder(info.cwd, this.folder)
  }

  /** The threads as the sidebar shows them with no filter, the swarms first: what the keys count and step through. */
  groups(): Group[] {
    const { swarms, threads } = this.side("all")
    return swarms.rows.length > 0 ? [swarms, ...threads] : threads
  }

  /** Sessions came, changed or went: the newest record of each is kept. */
  sessionsChanged(message: SessionsChangedMessage) {
    if (message.full) {
      this.held.clear()
      this.gone.clear()
    }
    for (const info of message.sessions) this.keep(info)
    for (const id of message.removed ?? []) {
      this.held.delete(id)
      this.gone.add(id)
    }
    this.retag()
    this.watch.changed()
  }

  /** A chat was renamed or (un)pinned. */
  chatChanged(message: ChatsChangedMessage) {
    const { chat } = message
    if (this.loading) this.changedChats.set(chat.id, chat)
    // Not listed yet: the list brings it.
    if (!this.chats) return
    // One row for a thread that changed agent: the chat it had before goes.
    const held = this.sessions.find((info) => info.chat_id === chat.id)
    this.chats = byPin([...this.chats.filter((known) => known.id !== chat.id && !(held && has(held, known))), chat])
    this.retag()
    this.watch.changed()
  }

  /** The connection dropped: what is known stays in sight, but is no longer an answer. */
  lost() {
    this.drops++
    this.listed = false
    this.chatsListed = false
    this.loading = undefined
    this.watch.changed()
  }

  /** A chat a thread has is on the agent its record names: another may have taken over since the chats were listed. */
  private retag() {
    const sessions = this.sessions
    const chats = this.chats?.map((chat) => {
      const held = sessions.find((info) => has(info, chat))
      return !held || held.backend?.id === chat.backend?.id ? chat : { ...chat, backend: held.backend }
    })
    // The same list while nothing changed: what is drawn from it stays.
    if (chats?.some((chat, i) => chat !== this.chats![i])) this.chats = chats
  }

  /** Keeps `info` if it is newer than what is held. */
  private keep(info: SessionInfo) {
    if (this.gone.has(info.session_id)) return
    const known = this.held.get(info.session_id)
    if (known && (known.rev ?? 0) > (info.rev ?? 0)) return
    this.held.set(info.session_id, info)
  }
}
