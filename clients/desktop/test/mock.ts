// A stand-in for h7-server in memory, with the Rust core's checks in front
// of it, for the tests and `npm run dev:mock`. Never part of the app. It is
// the TUI's mock/server.ts with only what the page uses: threads, chats,
// opening, live events, subagents and segments, messages with their queue,
// stops and H7's commands, the models plugin's list, the other bundled
// plugins' views (./mock_views.ts), and the answers to what
// waits (./mock_gate.ts has the core's rules for those). A message starts a turn that runs until the
// test or the scene ends it (`reply`), as Claude would.
//
// It uses nothing of Bun or Node: dev:mock runs it inside the browser.

import { OpenError } from "../src/connection/client"
import type { Native } from "../src/connection/native"
import type { OpenTransport, TransportHandlers } from "../src/connection/transport"
import type { ApproveScope, Attachment, BackendTag, Chat, ClientMessage, Command, Decision, ErrorCode, Event, Queued, QueueOp, SendState, ServerMessage, SessionInfo, ViewNode, ViewOp, ViewSurface } from "../src/protocol"
import { type AskEvent, AskGate, bypassDialog, type Dialog, type DialogAnswer, Dialogs, isAsk, modeRule, pluginDialog, type Refused, trustPick } from "./mock_gate"
import { type Mount, PluginViews, type Tree, TREES, wtRule } from "./mock_views"
import { ownOf, ownView } from "../src/state/plugins"
import { withView } from "./tool_view"

/** What the page asks of the system, answered as by a user who picks no folder. */
export const noNative: Native = {
  openLink: async () => {},
  pickFolder: async () => null,
  listFiles: async () => ({ files: [], more: false }),
  loadDrafts: async () => [],
  keepDraft: async () => {},
}

type Asked = Exclude<ClientMessage, { type: "hello" }>

/** What the core forwards of what the page asks (`Gate::rule` in src-tauri/src/gate.rs). */
const FORWARDED = new Set<string>([
  "sessions.list",
  "view.resync",
  "commands.list",
  "chats.list",
  "session.open",
  "session.detach",
  "session.agent",
  "session.send",
  "session.queue",
  "session.interrupt",
  "command.run",
  "session.approve",
  "session.answer",
  "session.seen",
  "session.set_mode",
  "ui.load",
  "ui.reply",
  "view.event",
  "window.state",
])

/** Those that are about a thread this connection opened, and nothing else. */
const OWN = new Set<string>(["session.detach", "session.agent", "session.send", "session.queue", "session.interrupt", "session.approve", "session.answer", "session.seen", "session.set_mode"])

/** The core's longest `session.send` or `session.queue`, and its longest other line, in bytes. */
const MAX_SEND = 12 * 1024 * 1024 + 64 * 1024
const MAX_REQUEST = 256 * 1024
const MAX_IMAGES = 10
const MAX_IMAGE_BYTES = 5 * 1024 * 1024
const IMAGE_TYPES = ["image/png", "image/jpeg", "image/gif", "image/webp"]

/** The most messages a thread's queue holds, and the most of their texts a record carries, in bytes: of one, and of all. */
const MAX_QUEUED = 64
const QUEUED_PREVIEW = 4096
const QUEUED_BUDGET = 16 * 1024

/** The most ids of messages a thread remembers (`kept.rs`). */
const MAX_RECEIPTS = 32

/** What `commands.list` says unless a test sets it: H7's own, as the server lists them, and some of Claude's. */
export const COMMANDS: readonly Command[] = [
  ...(
    [
      ["help", "Keys and commands"],
      ["quit", "Leave H7"],
      ["version", "H7's version and debug details"],
      ["plugin", "Plugins: /plugin search|info|install|update|remove|list|reset-defaults"],
      ["info", "This thread: its folder, chat and environment"],
    ] as const
  ).map(([name, description]): Command => ({ name, description, source: "h7", runs: true })),
  ...(
    [
      ["backend", "backend", "Carry on with another coding agent: /backend [id] [--new]"],
      ["chats", "clear", "Start a new chat in this thread's folder"],
      ["fork", "fork", "Branch this thread into a new chat: /fork [name]"],
      ["groups", "group", "How threads are grouped: /group by repo|folder|tag|none"],
      ["models", "mode", "Switch the permission mode: /mode [mode]"],
      ["models", "model", "Switch the model: /model [model] [effort]"],
      ["chats", "pin", "Pin this chat to the top of the chat list"],
      ["manager", "plugins", "Every plugin: installed, in the registry, and their updates. /plugins [tab] [words]"],
      ["chats", "rename", "Name this chat in H7: /rename <name>, or /rename alone to type it"],
      ["chats", "resume", "Open another chat"],
      ["groups", "tag", "Tag this chat: /tag <name>, /tag -<name> removes it"],
      ["chats", "unpin", "Unpin this chat"],
      ["usage", "usage", "Tokens and costs by day, model, thread and plugin, and your plan's limits: /usage [days]"],
      ["worktrees", "wt", "Start a thread in a git worktree, list worktrees or clean them up"],
    ] as const
  ).map(([plugin, name, description]): Command => ({ name, description, source: "script", detail: `${plugin}/src/init.luau`, runs: true })),
  { name: "review", description: "Review a pull request", source: "project", runs: true },
  { name: "release-notes", description: "Draft the notes of a release", source: "user", runs: true },
  { name: "csv-check", description: "Check a CSV file against its schema", source: "skill", runs: true },
  { name: "tracker:issue", description: "Open an issue in the tracker", source: "plugin", detail: "tracker", runs: true },
  { name: "compact", description: "Free up context by summarising the conversation so far", source: "claude", runs: true },
  { name: "cost", description: "Show the total cost and duration of the session", source: "claude", runs: true },
  // H7's own stands in front of these two: the list gives them another name.
  { name: "claude:clear", description: "Start a new session with empty context", source: "claude", runs: true, sends: "clear" },
  { name: "claude:model", description: "Set the AI model for Claude Code", source: "claude", runs: true, sends: "model" },
]

/** What the models plugin offers for a Claude thread: `older` ones come last. */
const MODELS: Choice[] = [
  { id: "opus", about: "The most capable, for complex work" },
  { id: "sonnet", about: "Fast and capable, for everyday tasks" },
  { id: "haiku", about: "The fastest, for quick answers" },
  { id: "claude-opus-5-5", about: "Opus 5.5, for complex work", older: true },
]
const EFFORTS: Choice[] = [
  { id: "default", about: "What the CLI picks for the model" },
  { id: "low", about: "Quick answers, little thinking" },
  { id: "medium", about: "Some thinking, for everyday tasks" },
  { id: "high", about: "Thinks it through" },
  { id: "xhigh", about: "Thinks hard, for tricky problems" },
  { id: "max", about: "Thinks as long as it needs" },
]
/** The other list with the same view id (`/mode`): the core lets nothing of it by but Esc. */
const MODES: Choice[] = [
  { id: "default", about: "Ask before edits and commands" },
  { id: "acceptEdits", about: "Make edits without asking; ask before commands" },
  { id: "plan", about: "Read and plan only; change nothing" },
  { id: "bypassPermissions", about: "Never ask (only where the CLI allows it)" },
]

interface Choice {
  id: string
  about: string
  older?: boolean
}

/** The list the models plugin has open in one window. */
interface Pick {
  session_id: string
  title: "model" | "effort" | "permission mode"
  choices: Choice[]
  current: string | undefined
  selected: string
}

/** A queued message, whole. */
interface Waiting {
  id: string
  rev: number
  text: string
  attachments: Attachment[]
  send_id?: string
  /** It goes only once one is sent now. */
  waits: boolean
}

type Decoration = Extract<ViewSurface, { kind: "decoration" }>

/** What the server grants to a client that asks. */
const CAPS = ["images", "errors.v2", "lanes", "output.delta", "commands.claude", "view", "chips", "approvals.seen", "window.state"]

interface Thread {
  info: SessionInfo
  seq: number
  /** What a window that opens it gets. */
  log: Event[]
  /** The log has streamed deltas not settled yet. */
  deltas: boolean
  /** Each subagent's own events, by its id. */
  agents: Map<string, Event[]>
  /** What waits for the turn to end, first to go first; the record lists it. */
  queue: Waiting[]
  /** The number of the next queued message. */
  nextQueued: number
  /** The one "send now" put first: it goes even if the turn fails. */
  nextNow?: string
  /** What became of each message sent with an id, oldest first. */
  sends: Map<string, SendState>
  /** The id of the message whose turn runs. */
  turnSend?: string
  /** A stop that waits for the open ask. */
  held: boolean
  /** How many turns started here or were stopped. */
  turns: number
}

interface Connection {
  id: number
  handlers: TransportHandlers
  caps: string[]
  /** The one thread it is on. */
  on?: string
  /** What the core lets through: the ids the server named here, each with its folder, those folders, and the threads opened here. */
  sessions: Map<string, string>
  chats: Map<string, string>
  folders: Set<string>
  opened: Set<string>
  views: Map<string, Mount>
  /** What it may answer. */
  asks: AskGate
  /** The folder it loaded, or of the last thread it opened: by itself the server asks about trust only on the way to another. */
  folder?: string
  /** The surfaces the page says it draws: a plugin opens no other. */
  surfaces: readonly string[]
  /** The bundled plugins' floats and screens, but for the models' list. */
  plugins: PluginViews
  pick?: Pick
  /** What it is sent next, all in one task: as messages that come in one chunk. */
  out: ServerMessage[]
  /** The connection ended; `deaf`: the page closed it, so it hears nothing more. */
  over: boolean
  deaf: boolean
}

export interface MockSegment {
  bar: string
  order: number
  tree: ViewNode
}

export interface MockOptions {
  /** What the server grants, as an older one would; all of `CAPS` by default. */
  caps?: string[]
  /** The most events in one part of a transcript; the server counts bytes instead. */
  part?: number
  /** The clock of the core's first second and pauses; a test may move it. */
  now?: () => number
}

/** What the user answered, as the server took it. */
export type Answered = { session_id: string; ask: AskEvent } & ({ decision: Decision; input?: unknown; reason?: string; scope?: ApproveScope } | { answers: Record<string, string> })

export class MockServer {
  /** Each new server has a higher one. */
  epoch = 1
  version = "0.5.0-mock"
  /** Why no connection opens; they do without. */
  down: OpenError | undefined
  /** Every request that came, in order, those the core refused too. */
  readonly received: Asked[] = []
  /** Types answered this many ms late: for races. Later requests do not wait for them. */
  readonly slow = new Map<string, number>()
  /** Types refused, and why. */
  readonly refuse = new Map<string, { code: ErrorCode; message: string }>()
  /** Commands whose plugin the user turned off: they are answered `handled: false`. */
  readonly off = new Set<string>()
  /** Types that get no answer. */
  readonly silent = new Set<string>()
  /** Events each coming open plays right after its reply, in the same chunk; first in, first out. */
  readonly after: Event[][] = []
  /** What `commands.list` says. */
  commands: readonly Command[] = COMMANDS
  /** A message started a turn in thread `id`: a scene answers it. Without one the test does (`reply`). */
  onTurn: ((id: string, text: string) => void) | undefined
  /** Whether Claude takes a queued message into a turn that waits for an answer; an older one does not. */
  steers = true
  /** The next this many messages are answered `sending`: the server has them and Claude not yet, so no turn starts. */
  holdSends = 0
  /** The connections of the next this many messages drop once they are taken, before the reply. */
  cutSends = 0
  /** The mode new threads start in, as `permission_mode` in config.toml. */
  newMode = "default"
  /** Claude's own settings start new threads in bypass mode. */
  newMayBypass = false
  /** The reply to a message comes after its turn's first events, as it may from the server. */
  replyLast = false
  private readonly pickedFolders = new Set<string>()
  /** How the user answers the core's dialogs: yes, unless a test says otherwise. */
  confirm: (dialog: Dialog) => DialogAnswer | Promise<DialogAnswer> = () => "yes"
  /** Hears each answer the server took, after its reply: what Claude does next. */
  onAnswer: (answered: Answered) => void = () => {}
  /** The folders the server asks about when a window comes to one from another folder. */
  readonly untrusted = new Set<string>()
  /** Threads whose agent cannot run a changed input, as Codex. */
  readonly fixedInput = new Set<string>()
  /** The worktrees of every repository. */
  trees: readonly Tree[] = TREES
  /** What decorates rows, by view id up to `#w` and row. */
  private readonly decorations = new Map<string, { name: string; surface: Decoration; tree: ViewNode }>()
  private readonly now: () => number
  private readonly dialogs: Dialogs
  /** The threads in bypass mode that the user said may be written to. */
  private readonly bypass = new Set<string>()
  /** The plugins of the user's own that they said yes to. */
  private readonly used = new Set<string>()
  /** What a command of the user's own plugin does, once the core let it through; false for what H7's of that name does. */
  onOwn: (plugin: string, name: string, args: string) => boolean = () => false
  /** The open questions whether to trust a folder, by their id. */
  private readonly picks = new Map<string, string>()
  private readonly threads = new Map<string, Thread>()
  private readonly stored = new Map<string, { chat: Chat; log: Event[] }>()
  private readonly segments = new Map<string, MockSegment>()
  private readonly connections = new Set<Connection>()
  private made = 0
  private connected = 0
  private uis = 0

  constructor(private readonly options: MockOptions = {}) {
    this.now = options.now ?? Date.now
    this.dialogs = new Dialogs(this.now)
  }

  /** The core's dialogs that came up, in order. */
  get asked(): readonly Dialog[] {
    return this.dialogs.shown
  }

  // The page's side.

  /** Opens a connection, as the Rust core does for the page. */
  readonly open: OpenTransport = async (declared, handlers) => {
    if (this.down) throw this.down
    const caps = (this.options.caps ?? CAPS).filter((cap) => declared.caps.includes(cap))
    const c: Connection = { id: ++this.connected, handlers, caps, sessions: new Map(), chats: new Map(), folders: new Set(), opened: new Set(), views: new Map(), asks: new AskGate(this.now), surfaces: caps.includes("view") ? (declared.view?.surfaces ?? []) : [], plugins: undefined!, out: [], over: false, deaf: false }
    c.plugins = this.pluginsOf(c)
    this.connections.add(c)
    this.write(c, { type: "sessions_changed", sessions: this.records(), full: true })
    for (const [name, segment] of this.segments) this.mount(c, name, segment)
    return {
      hello: { protocol: 8, server_version: this.version, epoch: this.epoch, conn: c.id, caps },
      // A task of its own: a reply never comes while the page still sends.
      send: (line) => void setTimeout(() => this.receive(c, JSON.parse(line) as Asked, line)),
      close: () => {
        c.deaf = true
        this.end(c)
      },
    }
  }

  /** The requests of `type` that came, without their ids. */
  requests(type: Asked["type"]) {
    return this.received.filter((m) => m.type === type).map(({ id: _, ...rest }) => rest)
  }

  /** How many windows are connected. */
  get windows(): number {
    return this.connections.size
  }

  // What the test or the scene makes happen.

  /** The ids of the threads, oldest first. */
  ids(): string[] {
    return [...this.threads.keys()]
  }

  /** A new thread, its log what `events` leave of it. Its id. */
  thread(change: Partial<SessionInfo> = {}, events: Event[] = []): string {
    const session_id = change.session_id ?? `s${++this.made}`
    const info: SessionInfo = { session_id, rev: 1, title: "", pinned: false, cwd: "/work/demo", mode: "default", busy: false, waiting: false, attached_clients: 0, ...change }
    const thread: Thread = { info, seq: 0, log: [], deltas: false, agents: new Map(), queue: [], nextQueued: 1, sends: new Map(), held: false, turns: 0 }
    this.threads.set(session_id, thread)
    for (const event of events) this.take(thread, event)
    // What `change` says holds over what the events made of it.
    thread.info = { ...thread.info, ...change }
    if (change.queued) this.queueAs(thread, change.queued)
    this.tell([thread.info])
    return session_id
  }

  /** A stored chat no thread holds. */
  chat(chat: Partial<Chat> & { id: string }, events: Event[] = []) {
    this.stored.set(chat.id, { chat: { title: "", cwd: "/work/demo", updated_at: Date.now(), pinned: false, ...chat }, log: events })
  }

  /** A chat was renamed or pinned: every window hears it. */
  chatChanged(id: string, change: Partial<Chat>) {
    const stored = this.stored.get(id)
    if (!stored) throw new Error(`no chat ${id}`)
    stored.chat = { ...stored.chat, ...change }
    this.all({ type: "chats_changed", chat: stored.chat })
  }

  record(id: string): SessionInfo {
    return this.held(id).info
  }

  log(id: string): readonly Event[] {
    return this.held(id).log
  }

  /** Plays events in thread `id`: into its log, its record and the windows on it. */
  play(id: string, ...events: Event[]) {
    const thread = this.held(id)
    for (const given of events) {
      const event = withView(given, thread.info.cwd)
      const changed = this.take(thread, event)
      for (const c of this.on(id)) this.write(c, { type: "event", session_id: id, seq: thread.seq, event })
      if (event.kind === "turn_ended") this.turnEnded(thread, event.is_error ?? false)
      if (changed) this.update(id, {})
      // The turn is over: the next message of the queue is one of its own.
      if (event.kind === "status" && !event.busy) this.sendNext(thread)
    }
  }

  /** Claude's turn in thread `id` says `events` and ends, `failed` or well; the next queued message then goes. */
  reply(id: string, events: Event[] = [], failed = false) {
    const { info } = this.held(id)
    this.play(id, ...events, ended(failed), { kind: "status", model: info.model, mode: info.mode, busy: false })
  }

  /** How many turns started in thread `id` or were stopped: another number means that the one a scene plays is over. */
  turn(id: string): number {
    return this.threads.get(id)?.turns ?? -1
  }

  /** Another window sends `text` to thread `id`: a turn starts, or it waits in the queue. */
  sendElsewhere(id: string, text: string, attachments: Attachment[] = []) {
    this.deliver(this.held(id), text, attachments)
  }

  /** Another window changes queued message `item` of thread `id`, as `session.queue` does. Throws when it is not there. */
  changeQueue(id: string, item: string, op: QueueOp) {
    const thread = this.held(id)
    const refused = this.changed(thread, item, thread.queue.find((q) => q.id === item)?.rev ?? 0, op)
    if (refused) throw new Error(refused.message)
  }

  /** What became of message `send_id` of thread `id`; none: the server knows no such id. */
  receipt(id: string, send_id: string): SendState | undefined {
    return this.held(id).sends.get(send_id)
  }

  /** Sets that, as when a message that was on its way arrives or does not; none: the server forgets it, and it may be sent again. */
  settleSend(id: string, send_id: string, state: SendState | undefined) {
    const { sends } = this.held(id)
    if (state === undefined) sends.delete(send_id)
    else sends.set(send_id, state)
  }

  /** The user picked `folder` in the system's dialog: every connection may use it, for the app's life. */
  pick(folder: string): string {
    this.pickedFolders.add(sameFolder(folder))
    return folder
  }

  /** Plays subagent `agent`'s own events, numbered as the server numbers them. */
  playAgent(id: string, agent_id: string, ...events: Event[]) {
    for (const event of events) {
      const index = this.held(id).agents.get(agent_id)?.length ?? 0
      this.play(id, { kind: "agent_event", agent_id, index, event })
    }
  }

  /** The user answered an ask, in another window. */
  answer(id: string, request_id: string) {
    this.play(id, { kind: "approval_resolved", request_id })
    const thread = this.held(id)
    // The stop that waited for it goes now.
    if (thread.held && !thread.info.waiting) this.stopTurn(thread)
  }

  /** Asks every window whether to trust `folder`, as a message to an agent there would. The question's id. */
  trust(folder: string): string {
    const ui_id = this.trusting(folder)
    this.all({ type: "ui", ui_id, piece: trustPick(folder) })
    return ui_id
  }

  /** Question `ui_id` was answered in another window, or withdrawn. */
  answerPick(ui_id: string) {
    this.picks.delete(ui_id)
    this.all({ type: "ui", ui_id: `ui-${++this.uis}`, piece: { kind: "answered", ui_id } })
  }

  /** Changes a thread's record; the windows on it and the lists hear it. */
  update(id: string, change: Partial<SessionInfo>) {
    const thread = this.held(id)
    thread.info = { ...thread.info, ...change, rev: thread.info.rev + 1 }
    if ("queued" in change) this.queueAs(thread, change.queued ?? [])
    const event: Event = { kind: "session_updated", session: thread.info }
    for (const c of this.on(id)) this.write(c, { type: "event", session_id: id, seq: thread.seq, event })
    this.tell([thread.info])
  }

  /** Another window closed thread `id`. */
  closeThread(id: string) {
    const thread = this.held(id)
    this.threads.delete(id)
    const event: Event = { kind: "ended", reason: "the thread was closed" }
    for (const c of this.on(id)) {
      this.write(c, { type: "event", session_id: id, seq: ++thread.seq, event })
      c.on = undefined
    }
    this.tell([], [id])
  }

  /**
   * Thread `id` is gone and nobody hears it, as when a server that starts
   * again did not keep it. Its chat, if it has one, is stored.
   */
  forget(id: string) {
    const { info, log } = this.held(id)
    this.threads.delete(id)
    if (info.chat_id) this.chat({ id: info.chat_id, title: info.title, name: info.name, cwd: info.cwd, pinned: info.pinned }, log)
  }

  /** A plugin says something: in the windows on `id`, or in all. */
  notice(text: string, id?: string) {
    const message: ServerMessage = { type: "ui", ui_id: `ui-${++this.uis}`, ...(id ? { session_id: id } : {}), piece: { kind: "notice", text, level: "info" } }
    for (const c of id ? this.on(id) : [...this.connections]) this.write(c, message)
  }

  /** A plugin's toast: in the windows on `id`, about thread `about`; null for none. */
  toast(text: string, id: string, about: string | null = id) {
    for (const c of this.on(id)) this.write(c, { type: "ui", ui_id: `ui-${++this.uis}`, ...(about === null ? {} : { session_id: about }), piece: { kind: "action", name: "toast", arg: text } })
  }

  /** `/mode` ran for the windows on `id`, as no page can ask: its list has the model picker's view id. */
  openModes(id: string) {
    for (const c of this.on(id)) this.openPick(c, { session_id: id, title: "permission mode", choices: MODES, current: this.record(id).mode, selected: this.record(id).mode })
  }

  /** Registers or replaces segment `name` (`<plugin>/<id>`) in every window that draws views. */
  segment(name: string, segment: MockSegment) {
    this.segments.set(name, segment)
    for (const c of this.connections) {
      const view = `${name}#w${c.id}`
      const shown = c.views.get(view)
      if (!shown) {
        this.mount(c, name, segment)
        continue
      }
      const rev = shown.rev + 1
      const surface = { kind: "segment" as const, bar: segment.bar, order: segment.order }
      const ops: ViewOp[] = [{ op: "replace", path: [], node: segment.tree }]
      c.views.set(view, { ...shown, rev, tree: segment.tree, surface })
      this.write(c, { type: "view.patch", view, rev, ops, surface })
    }
  }

  /** Plugin `name` (`<plugin>/<id>`) decorates `row` of thread `id`, or draws it anew; without a tree it no longer does. */
  decorate(id: string, row: string, name: string, place: "replace" | "below" | "label" | "gutter", tree: ViewNode | undefined) {
    const key = `${name}#${row}`
    if (tree) this.decorations.set(key, { name, surface: { kind: "decoration", session_id: id, row, place }, tree })
    else this.decorations.delete(key)
    for (const c of this.on(id)) {
      const view = `${name}#w${c.id}#d:${row}`
      if (!tree) this.closeView(c, view)
      else if (c.views.has(view)) this.redraw(c, view, tree)
      else this.mountView(c, view, { kind: "decoration", session_id: id, row, place }, tree)
    }
  }

  /** A plugin opens a view in the windows on `id`: one this window may not know. */
  openView(id: string, name: string, surface: ViewSurface, tree: ViewNode) {
    for (const c of this.on(id)) this.mountView(c, `${name}#w${c.id}#float`, surface, tree)
  }

  /** The plugin of a view `openView` opened draws it anew. */
  drawView(id: string, name: string, tree: ViewNode) {
    for (const c of this.on(id)) this.redraw(c, `${name}#w${c.id}#float`, tree)
  }

  /** A plugin puts `text` in the box of the windows on `id` (`Window:Compose`). */
  compose(id: string, text: string) {
    for (const c of this.on(id)) this.write(c, { type: "ui", ui_id: `ui-${++this.uis}`, session_id: id, piece: { kind: "action", name: "compose", arg: text } })
  }

  /** The views of plugins a window has open, by id up to `#w`: floats, splits and screens. */
  opened(window = 0): string[] {
    const c = [...this.connections][window]
    return [...(c?.views.values() ?? [])].filter(({ surface }) => ["float", "split", "screen"].includes(surface.kind)).map(({ view }) => view.split("#w", 1)[0]!)
  }

  /** Cuts every window off; new ones connect at once, unless `down`. */
  drop(error?: Error) {
    for (const c of [...this.connections]) {
      this.end(c)
      // What was sent before the drop still arrives, then the end.
      setTimeout(() => {
        for (const message of c.out.splice(0)) if (!c.deaf) c.handlers.message(message)
        if (!c.deaf) c.handlers.closed(error)
      })
    }
  }

  /** The server dies; none listens until `start`. */
  kill() {
    this.down = new OpenError("nothing_listens", "nothing listens (mock)")
    this.drop()
  }

  /** `h7 stop`: every window hears it was on purpose. */
  stop() {
    this.all({ type: "server_stopping" })
    this.kill()
  }

  /** The next server: it kept the threads, but no turn runs in them. */
  start() {
    this.down = undefined
    this.epoch++
    for (const thread of this.threads.values()) {
      const { busy, waiting: _, asks: __, action: ___, ...info } = thread.info
      thread.info = { ...info, busy: false, waiting: false, attached_clients: 0, rev: info.rev + 1, ...(busy ? { interrupted: true } : {}) }
      settle(thread.log, true)
      thread.deltas = false
      // The transcript comes from Claude's own file, which has no `send_id`.
      thread.log = thread.log.filter((e) => e.kind !== "approval_needed" && e.kind !== "question").map((e) => (e.kind === "user" ? { kind: "user", text: e.text } : e))
      // The queue is kept and waits. Of the ids, one never settled is unknown.
      for (const item of thread.queue) item.waits = true
      this.listQueue(thread)
      for (const [id, state] of thread.sends) {
        if (id === thread.turnSend && state === "accepted") thread.sends.set(id, "interrupted")
        else if (state === "sending") thread.sends.set(id, "unknown")
      }
      Object.assign(thread, { turnSend: undefined, nextNow: undefined, held: false })
    }
  }

  // The server's side.

  private held(id: string): Thread {
    const thread = this.threads.get(id)
    if (!thread) throw new Error(`no thread ${id}`)
    return thread
  }

  private records(): SessionInfo[] {
    return [...this.threads.values()].map((t) => t.info)
  }

  private on(id: string): Connection[] {
    return [...this.connections].filter((c) => c.on === id)
  }

  private all(message: ServerMessage) {
    for (const c of this.connections) this.write(c, message)
  }

  private tell(sessions: SessionInfo[], removed: string[] = []) {
    this.all({ type: "sessions_changed", sessions, removed })
  }

  /** Sends `message`, a copy: a page that changes what it got changes nothing here. */
  private write(c: Connection, message: ServerMessage) {
    if (c.over) return
    this.names(c, message)
    c.asks.heard(message)
    if (c.out.length === 0) {
      setTimeout(() => {
        if (!c.over) for (const each of c.out.splice(0)) if (!c.over) c.handlers.message(each)
      })
    }
    c.out.push(JSON.parse(JSON.stringify(message)) as ServerMessage)
  }

  /** As the core: the ids and folders a message names may be asked for from now on. */
  private names(c: Connection, message: ServerMessage) {
    // No folder does not replace a known one.
    const add = (known: Map<string, string>, id: string, cwd: string) => known.set(id, cwd || (known.get(id) ?? ""))
    const session = (info: SessionInfo) => {
      add(c.sessions, info.session_id, info.cwd)
      if (info.cwd) c.folders.add(sameFolder(info.cwd))
      for (const id of [info.chat_id, ...(info.aliases ?? [])]) if (id) add(c.chats, id, info.cwd)
    }
    const chat = (named: Chat) => {
      add(c.chats, named.id, named.cwd)
      if (named.cwd) c.folders.add(sameFolder(named.cwd))
    }
    if (message.type === "sessions_changed") {
      message.sessions.forEach(session)
      for (const id of message.removed ?? []) {
        c.sessions.delete(id)
        c.opened.delete(id)
      }
    }
    else if (message.type === "chats_changed") chat(message.chat)
    else if (message.type === "event" && message.event.kind === "session_updated") session(message.event.session)
    else if (message.type === "ok") {
      const result = message.result as { session?: SessionInfo; sessions?: SessionInfo[]; chats?: Chat[] }
      if (result.session) session(result.session)
      result.sessions?.forEach(session)
      result.chats?.forEach(chat)
    }
  }

  private mount(c: Connection, name: string, segment: MockSegment) {
    if (!c.caps.includes("view")) return
    const surface = { kind: "segment" as const, bar: segment.bar, order: segment.order }
    const mount: Mount = { type: "view.mount", view: `${name}#w${c.id}`, window: c.id, surface, rev: 1, tree: segment.tree }
    c.views.set(mount.view, mount)
    this.write(c, mount)
  }

  private mountView(c: Connection, view: string, surface: ViewSurface, tree: ViewNode) {
    if (!c.surfaces.includes(surface.kind)) return
    // The server takes an open one away first.
    this.closeView(c, view)
    const mount: Mount = { type: "view.mount", view, window: c.id, surface, rev: 1, tree }
    c.views.set(view, mount)
    this.write(c, mount)
  }

  private closeView(c: Connection, view: string) {
    if (c.views.delete(view)) this.write(c, { type: "view.unmount", view })
  }

  private redraw(c: Connection, view: string, tree: ViewNode) {
    const shown = c.views.get(view)
    if (!shown) return
    const rev = shown.rev + 1
    c.views.set(view, { ...shown, rev, tree })
    this.write(c, { type: "view.patch", view, rev, ops: [{ op: "replace", path: [], node: tree }] })
  }

  /** The bundled plugins, for window `c`. */
  private pluginsOf(c: Connection): PluginViews {
    const act = (name: "toast" | "open_session", arg: string, about?: string) => this.write(c, { type: "ui", ui_id: `ui-${++this.uis}`, ...(about ? { session_id: about } : {}), piece: { kind: "action", name, arg } })
    const host = {
      window: c.id,
      mount: (view: string, surface: ViewSurface, tree: ViewNode) => this.mountView(c, view, surface, tree),
      redraw: (view: string, tree: ViewNode) => this.redraw(c, view, tree),
      close: (view: string) => this.closeView(c, view),
      toast: (text: string, about?: string) => act("toast", text, about),
      openThread: (id: string) => act("open_session", id),
      threads: () => this.records(),
      update: (id: string, change: Partial<SessionInfo>) => this.threads.has(id) && this.update(id, change),
      fork: (from: string, backend: BackendTag) => {
        const { cwd, title } = this.record(from)
        return this.thread({ cwd, title: `${title} · ${backend.name}`, backend })
      },
      notice: (id: string, text: string) => this.threads.has(id) && this.play(id, { kind: "notice", text, level: "info" }),
    }
    return new PluginViews(host, () => this.trees)
  }

  private openPick(c: Connection, pick: Pick) {
    c.pick = pick
    this.mountView(c, pickView(c), { kind: "float", anchor: "center", width: 64, footer: "↑↓ or 1-9 choose · enter apply · esc cancel", focus: true, keys: ["1", "2", "3", "4", "5", "6", "7", "8", "9", "enter"] }, pickTree(pick))
  }

  /** `view.event`: on the models plugin's list, on another plugin's view, or Esc on any. */
  private viewEvent(c: Connection, m: Extract<Asked, { type: "view.event" }>) {
    const shown = c.views.get(m.view)
    if (!shown) return this.write(c, { type: "error", id: m.id, code: "not_found", message: `no view ${m.view}` })
    // One on a node of the tree counts only for the tree the window sees; a key is the whole view's.
    const stale = m.event !== "key" && m.rev < shown.rev
    this.write(c, { type: "ok", id: m.id, result: stale ? { stale } : {} })
    if (stale) return
    if (m.event === "key" && m.value === "esc") {
      // As the server does: the window closes it itself and hears no unmount.
      c.views.delete(m.view)
      if (m.view === pickView(c)) c.pick = undefined
      return
    }
    const { surface } = shown
    if (surface.kind === "decoration") {
      // The approvals plugin says which rule asked.
      return this.toast("asked by your rule: Bash(git push:*)", surface.session_id)
    }
    const { pick } = c
    if (m.view !== pickView(c)) return c.plugins.event(m.view, m.node, m.event, m.value)
    if (!pick) return
    if (m.event === "select") {
      pick.selected = String(m.value)
      const rev = shown.rev + 1
      const tree = pickTree(pick)
      c.views.set(m.view, { ...shown, rev, tree })
      return this.write(c, { type: "view.patch", view: m.view, rev, ops: [{ op: "replace", path: [], node: tree }] })
    }
    const chosen = m.value === "enter" ? pick.choices.find((choice) => choice.id === pick.selected) : pick.choices[Number(m.value) - 1]
    if (!chosen) return
    c.pick = undefined
    this.closeView(c, m.view)
    // The thread may have ended meanwhile.
    if (this.threads.has(pick.session_id)) this.chose(c, pick, chosen.id)
  }

  /** What the plugin does with a choice: the model, then how hard it thinks. */
  private chose(c: Connection, { session_id, title, current }: Pick, id: string) {
    const { model, mode, effort, busy } = this.record(session_id)
    const status = (change: { model?: string; effort?: string }): Event => ({ kind: "status", model, mode, effort, busy, ...change })
    if (title === "effort") {
      if (id === current) return
      this.toast(`effort ${id}: from your next message`, session_id)
      return this.play(session_id, status({ effort: id === "default" ? undefined : id }))
    }
    if (title !== "model") return
    if (id !== current) this.play(session_id, status({ model: id }))
    const at = effort ?? "default"
    this.openPick(c, { session_id, title: "effort", choices: EFFORTS, current: at, selected: at })
  }

  /** The window is gone: it leaves its thread, which ends if nobody used it. */
  private end(c: Connection) {
    if (c.over) return
    c.over = true
    this.connections.delete(c)
    this.leave(c)
  }

  /** Takes `c` off its thread, or off `id`, the one it was on before. */
  private leave(c: Connection, id = c.on) {
    if (c.on === id) c.on = undefined
    const thread = id === undefined ? undefined : this.threads.get(id)
    if (!thread) return
    const left = this.on(id!).length
    if (left > 0 || thread.info.chat_id || thread.sends.size > 0 || thread.log.some((e) => e.kind === "user")) return this.update(id!, { attached_clients: left })
    this.threads.delete(id!)
    this.tell([], [id!])
  }

  /** `event` in the thread's log and record, as the server's hub keeps them. True when the record is another. */
  private take(thread: Thread, given: Event): boolean {
    const event = withView(given, thread.info.cwd)
    const before = thread.info
    const change = (more: Partial<SessionInfo>) => (thread.info = { ...thread.info, ...more })
    const { log } = thread
    const without = (gone: (e: Event) => boolean) => (thread.log = thread.log.filter((e) => !gone(e)))
    thread.seq++
    if (thread.deltas && FINISHES.has(event.kind)) {
      settle(log, event.kind === "turn_ended" || event.kind === "ended")
      thread.deltas = false
    }
    thread.deltas ||= event.kind === "text_delta" || event.kind === "thinking_delta"
    switch (event.kind) {
      case "agent_event": {
        const own = thread.agents.get(event.agent_id) ?? []
        thread.agents.set(event.agent_id, [...own, event.event])
        return false
      }
      case "session_updated":
        thread.info = event.session
        return false
      case "approval_resolved":
      case "approval_cancelled": {
        without((e) => isAsk(e) && e.request_id === event.request_id)
        const next = thread.log.find(isAsk)
        change({ waiting: next !== undefined, asks: next && asked(next) })
        return true
      }
      case "approval_needed":
      case "question":
        without((e) => isAsk(e) && e.request_id === event.request_id)
        change({ waiting: true, asks: thread.info.asks ?? asked(event) })
        break
      case "agent":
        without((e) => e.kind === "agent" && e.agent.id === event.agent.id)
        break
      case "todos":
        without((e) => e.kind === "todos")
        break
      case "user":
        if (!thread.info.title) change({ title: event.text.split("\n").find((l) => l.trim())?.trim() ?? "" })
        break
      case "started":
        change({ chat_id: thread.info.chat_id ?? event.session_id, model: event.model })
        break
      case "status":
        change({ busy: event.busy, mode: event.mode, model: event.model ?? thread.info.model, effort: event.effort, since_ms: event.busy === thread.info.busy ? thread.info.since_ms : Date.now() })
        break
      case "tool_call":
        change({ action: event.view?.summary })
        break
    }
    thread.log.push(event)
    return thread.info !== before
  }

  /** Lists the queue in the record, as the server does: a long text by its start, `cut`. */
  private listQueue(thread: Thread) {
    let left = QUEUED_BUDGET
    const queued = thread.queue.map(({ id, rev, text, attachments, waits }): Queued => {
      const start = startOf(text, Math.min(left, QUEUED_PREVIEW))
      left -= new TextEncoder().encode(start).length
      return { id, rev, text: start, ...(attachments.length > 0 ? { images: attachments.length } : {}), ...(start !== text ? { cut: true } : {}), ...(waits ? { waits } : {}) }
    })
    const { queued: _, ...info } = thread.info
    thread.info = queued.length > 0 ? { ...info, queued } : info
  }

  /** Makes the queue what a record says: a test or a scene set it. */
  private queueAs(thread: Thread, queued: readonly Queued[]) {
    thread.queue = queued.map(({ id, rev, text, images = 0, waits = false }) => ({ id, rev, text, waits, attachments: Array.from({ length: images }, () => PIXEL) }))
    thread.nextQueued = Math.max(thread.nextQueued, ...queued.map(({ id }) => Number(/^q(\d+)$/.exec(id)?.[1] ?? 0) + 1))
    this.listQueue(thread)
  }

  /** The queue changed: every window hears it. */
  private queueChanged(thread: Thread) {
    this.listQueue(thread)
    this.update(thread.info.session_id, {})
  }

  private notes(thread: Thread, text: string) {
    this.play(thread.info.session_id, { kind: "notice", text, level: "info" })
  }

  /** Takes a message: a turn starts, or while one runs it waits, ahead of those that wait for a "send now". */
  private deliver(thread: Thread, text: string, attachments: Attachment[], send_id?: string, steer = false) {
    if (!thread.info.busy) return this.startTurn(thread, text, send_id)
    const waiting = thread.queue.findIndex((q) => q.waits)
    const item: Waiting = { id: `q${thread.nextQueued++}`, rev: 1, text, attachments, waits: false, ...(send_id !== undefined ? { send_id } : {}) }
    thread.queue.splice(steer ? 0 : waiting < 0 ? thread.queue.length : waiting, 0, item)
    this.queueChanged(thread)
    if (steer) return void this.notes(thread, `Queued first: ${this.notInto(text)}, so it is sent when this turn ends.`)
    this.notes(thread, waiting < 0 ? "Queued: this message is sent when the current turn ends." : "Queued, ahead of the messages that wait: it is sent when the current turn ends.")
  }

  /** Whether the turn that runs takes `text` now; and why not. */
  private intoTurn = (thread: Thread, text: string) => this.steers && thread.info.waiting === true && !text.startsWith("/")
  private notInto = (text: string) =>
    text.startsWith("/") ? "a command never goes into a running turn" : this.steers ? "a message goes into a turn only while it waits on an approval" : "this CLI cannot take a message in the middle of a turn"

  private startTurn(thread: Thread, text: string, send_id?: string) {
    const { session_id } = thread.info
    thread.turns++
    thread.turnSend = send_id
    if (send_id !== undefined) thread.sends.set(send_id, "accepted")
    const { interrupted: _, dormant: __, ...info } = thread.info
    thread.info = info
    this.play(session_id, { kind: "user", text, ...(send_id !== undefined ? { send_id } : {}) }, { kind: "status", model: info.model, mode: info.mode, busy: true })
    if (!info.chat_id) this.play(session_id, { kind: "started", session_id: `chat-${session_id}`, model: info.model ?? "opus", cwd: info.cwd, tools: [], mcp_servers: [], slash_commands: [] })
    this.onTurn?.(session_id, text)
  }

  /** A turn ended: a failed one makes the queue wait, but for what was sent now. */
  private turnEnded(thread: Thread, failed: boolean) {
    const now = thread.nextNow
    thread.nextNow = undefined
    thread.turnSend = undefined
    thread.held = false
    if (!failed || thread.queue.length === 0) return
    for (const item of thread.queue) item.waits = item.id !== now
    this.queueChanged(thread)
    if (thread.queue.some((q) => q.waits)) this.notes(thread, "After the failed turn: the queued messages wait. Send one now to go on.")
  }

  /** Starts the turn of the next queued message, if one goes. */
  private sendNext(thread: Thread) {
    const at = thread.queue.findIndex((q) => !q.waits)
    if (at < 0 || thread.info.busy) return
    const [item] = thread.queue.splice(at, 1)
    this.queueChanged(thread)
    this.startTurn(thread, item!.text, item!.send_id)
  }

  /** `session.interrupt`: the turn ends, and the queue waits. With an ask open it goes once that is answered. */
  private interrupt(thread: Thread) {
    if (!thread.info.busy) return
    if (thread.queue.length > 0) {
      for (const item of thread.queue) item.waits = true
      thread.nextNow = undefined
      this.queueChanged(thread)
      this.notes(thread, "Stopped: the queued messages wait. Send one now to go on.")
    }
    if (!thread.info.waiting) return this.stopTurn(thread)
    thread.held = true
    this.notes(thread, "The interrupt waits for the open approval or question: it goes once that is answered.")
  }

  private stopTurn(thread: Thread) {
    thread.turns++
    this.notes(thread, "interrupted")
    this.reply(thread.info.session_id)
  }

  /** `session.queue`, but for `get`: what is wrong with it, if it is refused. */
  private changed(thread: Thread, id: string, rev: number, op: QueueOp): { code: ErrorCode; message: string } | undefined {
    const { queue } = thread
    const at = queue.findIndex((q) => q.id === id)
    const item = queue[at]
    if (!item) return { code: "not_found", message: `no queued message ${id}: it was sent or withdrawn` }
    if (item.rev !== rev) return { code: "bad_request", message: `queued message ${id} changed (rev ${item.rev}, not ${rev}): look again` }
    switch (op.kind) {
      case "get":
        return undefined
      case "edit":
        item.text = op.text
        item.rev++
        return void this.queueChanged(thread)
      case "withdraw":
        queue.splice(at, 1)
        if (item.send_id !== undefined) thread.sends.set(item.send_id, "withdrawn")
        return void this.queueChanged(thread)
      case "move": {
        queue.splice(at, 1)
        const to = Math.min(op.to, queue.length)
        // The ones that go stay together at the front: the order listed is the order sent.
        const going = queue.filter((q) => !q.waits).length
        if (going < queue.length || item.waits) item.waits = item.waits ? to >= going : to > going
        queue.splice(to, 0, item)
        if (queue[0]!.id !== thread.nextNow) thread.nextNow = undefined
        return void this.queueChanged(thread)
      }
      case "send_now": {
        queue.splice(at, 1)
        for (const q of queue) q.waits = false
        item.waits = false
        if (!thread.info.busy) {
          this.queueChanged(thread)
          return void this.startTurn(thread, item.text, item.send_id)
        }
        if (this.intoTurn(thread, item.text)) {
          // Into the turn that runs, which stays the one it is.
          this.queueChanged(thread)
          if (item.send_id !== undefined) thread.sends.set(item.send_id, "accepted")
          return void this.play(thread.info.session_id, { kind: "user", text: item.text, ...(item.send_id !== undefined ? { send_id: item.send_id } : {}) })
        }
        queue.unshift(item)
        thread.nextNow = item.id
        this.queueChanged(thread)
        return void this.notes(thread, `It goes next: ${this.notInto(item.text)}, so it is sent when this turn ends.`)
      }
    }
  }

  /** `session.send`, once the core let it through. */
  private send(c: Connection, m: Extract<Asked, { type: "session.send" }>) {
    const { send_id, attachments = [] } = m
    const thread = this.threads.get(m.session_id)
    const error = (code: ErrorCode, message: string) => this.write(c, { type: "error", id: m.id, code, message })
    if (!thread) return error("not_found", `no session ${m.session_id}`)
    const text = this.forClaude(m.text)
    if (typeof text !== "string") return error("bad_request", text.error)
    const say = (state: SendState, duplicate = false) => this.write(c, { type: "ok", id: m.id, result: send_id === undefined ? {} : { send_id, state, ...(duplicate ? { duplicate } : {}) } })
    const had = send_id === undefined ? undefined : thread.sends.get(send_id)
    if (had !== undefined) return say(had, true)
    if (m.steer && thread.info.busy && this.intoTurn(thread, text)) {
      if (send_id !== undefined) thread.sends.set(send_id, "accepted")
      if (!this.replyLast) say("accepted")
      this.play(m.session_id, { kind: "user", text, ...(send_id !== undefined ? { send_id } : {}) })
      if (this.replyLast) say("accepted")
      return
    }
    if (thread.info.busy && thread.queue.length >= MAX_QUEUED) return error("busy", `${MAX_QUEUED} messages wait already: send or withdraw one first`)
    if (send_id !== undefined && this.holdSends > 0) {
      this.holdSends--
      thread.sends.set(send_id, "sending")
      return say("sending")
    }
    const state: SendState = thread.info.busy ? "queued" : "accepted"
    if (send_id !== undefined) {
      thread.sends.set(send_id, state)
      for (const [old, was] of thread.sends) {
        if (thread.sends.size <= MAX_RECEIPTS) break
        if (was !== "queued" && old !== thread.turnSend) thread.sends.delete(old)
      }
    }
    if (this.cutSends > 0) {
      this.cutSends--
      this.end(c)
      setTimeout(() => {
        if (!c.deaf) c.handlers.closed()
      })
      return this.deliver(thread, text, attachments, send_id, m.steer)
    }
    if (!this.replyLast) say(state)
    this.deliver(thread, text, attachments, send_id, m.steer)
    if (this.replyLast) say(state)
  }

  /** `/claude:name rest` as Claude gets it, `/name rest`; H7's own names are refused (`claude_text` in requests.rs). */
  private forClaude(text: string): string | { error: string } {
    const given = /^\/(claude:\S+)/.exec(text)?.[1]
    if (given === undefined || this.commands.some((c) => c.name === given && c.sends === undefined)) return text
    const name = given.slice("claude:".length)
    if (this.commands.some((c) => c.source === "h7" && c.name === name)) return { error: `/${given}: H7's /${name} stands in for Claude's, which is not sent` }
    return `/${name}${text.slice(1 + given.length)}`
  }

  /** Runs one of H7's commands as the default plugins do; false: it is not H7's. What it shows comes before the reply. */
  private command(c: Connection, m: Extract<Asked, { type: "command.run" }>): boolean {
    if (this.off.has(m.name)) return false
    if (!this.commands.some((one) => one.name === m.name && (one.source === "h7" || one.source === "script"))) return false
    const thread = m.session_id === undefined ? undefined : this.threads.get(m.session_id)
    const args = m.args.trim()
    const own = this.ownCommand(m.name)
    if (own !== undefined && this.onOwn(own, m.name, args)) return true
    if (c.plugins.command(m.name, args, thread?.info)) return true
    const act = (name: "toast" | "open_session" | "resume", arg?: string) =>
      this.write(c, { type: "ui", ui_id: `ui-${++this.uis}`, ...(thread ? { session_id: thread.info.session_id } : {}), piece: { kind: "action", name, ...(arg !== undefined ? { arg } : {}) } })
    if (m.name === "resume") act("resume")
    else if (!thread) act("toast", m.name === "clear" ? "no chat open: your next message starts one" : "open a chat first")
    else if (m.name === "clear") {
      // As the server: it makes the thread, sends the window there, and only then lists it.
      const { cwd, model } = thread.info
      const id = `s${++this.made}`
      act("open_session", id)
      this.thread({ session_id: id, cwd, model })
    } else if (m.name === "model") {
      if (args === "") {
        const { session_id, model } = thread.info
        // A full id is the row of its alias, as in the plugin; with none in use the first is chosen, and no row is marked.
        const at = (MODELS.find((choice) => choice.id === model) ?? MODELS.find((choice) => model?.includes(choice.id)))?.id
        this.openPick(c, { session_id, title: "model", choices: MODELS, current: at, selected: at ?? MODELS[0]!.id })
      } else this.play(thread.info.session_id, { kind: "status", model: args.split(" ")[0], mode: thread.info.mode, busy: thread.info.busy })
    } else if (m.name === "tag") act("toast", args === "" ? "no tags" : args.startsWith("-") ? `untagged ${args.slice(1)}` : `tagged ${args}`)
    else if (m.name === "group") act("toast", args === "" ? "grouped by default" : `grouped ${args}`)
    else if (m.name === "plugin" || m.name === "plugins" || m.name === "dispatch") act("toast", `the mock server has no /${m.name}`)
    else if (!thread.info.chat_id) act("toast", "send a message first: the chat has no id yet")
    else if (m.name === "fork") {
      const { cwd, model, title } = thread.info
      const id = `s${++this.made}`
      act("open_session", id)
      this.thread({ session_id: id, chat_id: `chat-${id}`, cwd, model, title: args || title, ...(args ? { name: args } : {}) }, thread.log.filter((e) => e.kind !== "status"))
    } else if (m.name === "pin" || m.name === "unpin") {
      this.update(thread.info.session_id, { pinned: m.name === "pin" })
      act("toast", `${m.name}ned`)
    } else if (m.name === "rename") {
      this.update(thread.info.session_id, { name: args || undefined, ...(args ? { title: args } : {}) })
      act("toast", args ? `renamed to ${args}` : "name removed")
    }
    return true
  }

  private receive(c: Connection, m: Asked, line: string) {
    if (c.over) return
    this.received.push(m)
    const refuse = (no: Refused) => this.write(c, { type: "error", id: m.id, ...no })
    /** The server's part: it answers late, never or with an error if told so. */
    const run = () => {
      if (c.over || this.silent.has(m.type)) return
      const no = this.refuse.get(m.type)
      if (no) refuse(no)
      else this.serve(c, m)
    }
    const send = () => {
      c.asks.sent(m)
      const late = this.slow.get(m.type)
      if (late) setTimeout(run, late)
      else run()
    }
    // What the server is told to refuse or to leave unanswered is that, whatever the core would say.
    const ruling = this.refuse.has(m.type) || this.silent.has(m.type) ? undefined : this.rule(c, m, line)
    if (!ruling) return send()
    if ("code" in ruling) return refuse(ruling)
    void this.dialogs.confirm(ruling, (dialog) => this.confirm(dialog)).then((no) => {
      if (c.over) return
      // What it was about may be gone, or another by now.
      const still = no ?? this.rule(c, m, line, ruling.about)
      if (still && "code" in still) refuse(still)
      else if (still && still.about !== ruling.about) refuse({ code: "forbidden", message: "what the user said yes to has changed" })
      else send()
    })
  }

  /** The core's rules: why `m` does not pass, or what the user is asked first. */
  private rule(c: Connection, m: Asked, line: string, agreed?: string): Refused | Dialog | undefined {
    const no = this.forbidden(c, m, line)
    if (no) return no
    if (m.type === "session.approve") return c.asks.approve(m) ?? (m.reason?.trim() ? this.unasked(c, m.session_id, agreed) : undefined)
    if (m.type === "session.answer") {
      const own = c.asks.answer(m)
      return own === true ? this.unasked(c, m.session_id, agreed) : own || undefined
    }
    if (m.type === "ui.reply") return c.asks.pick(m)
    if (m.type === "session.seen") return c.asks.seen(m)
    if (m.type === "window.state" && m.window !== c.id) return { code: "forbidden", message: "that is not this window" }
    if (m.type === "session.send" || (m.type === "session.queue" && (m.op.kind === "edit" || m.op.kind === "send_now"))) return this.unasked(c, m.session_id, agreed)
    const titled = (id: string) => ({ id, title: this.threads.get(id)?.info.title || "a thread without a title", folder: c.sessions.get(id) ?? "" })
    if (m.type === "command.run" && m.name === "wt") return wtRule(m.args.trim(), m.session_id === undefined ? undefined : titled(m.session_id))
    if (m.type === "command.run") {
      const own = this.ownCommand(m.name)
      if (own !== undefined) return this.uses(own, `It is to run its command /${m.name}.`, agreed)
      if (m.name === "dispatch" && !["", "status", "clean"].includes(m.args.trim())) {
        const { title, folder } = titled(m.session_id!)
        return { title: "Report a problem with H7?", text: `In the thread\n│ ${title}\nin the folder\n│ ${folder}\n\nYour report:\n│ ${m.args.trim()}`, yes: "Go on", about: `dispatch ${m.session_id} ${m.args.trim()}` }
      }
    }
    if (m.type === "view.event") {
      const own = ownView(m.view)
      const no = this.viewRule(c, m)
      const closes = m.event === "key" && m.node.length === 0 && m.value === "esc"
      return no ?? (own !== undefined && !closes && c.views.get(m.view)?.surface.kind !== "decoration" ? this.uses(own, "It is to get what is typed and pressed in what it shows.", agreed) : undefined)
    }
    if (m.type === "session.set_mode") return modeRule(m.mode, this.threads.get(m.session_id)?.info.title || "a thread without a title", c.sessions.get(m.session_id) ?? "")
    return undefined
  }

  /** Asked before the page's words go to thread `id` while it is, or may be, in bypass mode (`Threads::unasked`; the mock is never a server too old to tell). */
  private unasked(c: Connection, id: string, agreed?: string): Dialog | undefined {
    const info = this.threads.get(id)?.info
    const sure = info?.mode === "bypassPermissions"
    if (!info || !(sure || info.may_bypass)) return void this.bypass.delete(id)
    const dialog = bypassDialog(id, info.title || "a thread without a title", c.sessions.get(id) ?? "", sure)
    if (agreed === dialog.about) this.bypass.add(id)
    return this.bypass.has(id) ? undefined : dialog
  }

  /** The user's own plugin that has `/name`, by the list of commands. */
  private ownCommand(name: string): string | undefined {
    const command = this.commands.find((one) => one.runs && one.source === "script" && one.name === name)
    return command && ownOf(command)
  }

  /** Asks once for each plugin of the user's own. */
  private uses(plugin: string, wants: string, agreed: string | undefined): Dialog | undefined {
    const dialog = pluginDialog(plugin, wants)
    if (agreed === dialog.about) this.used.add(plugin)
    return this.used.has(plugin) ? undefined : dialog
  }

  /** What the page was told of: why `m` does not pass, if it does not. */
  private forbidden(c: Connection, m: Asked, line: string): Refused | undefined {
    const no = (message: string) => ({ code: "forbidden" as const, message })
    const bad = (message: string) => ({ code: "bad_request" as const, message })
    const limit = m.type === "session.send" || m.type === "session.queue" ? MAX_SEND : MAX_REQUEST
    // Most lines are far shorter: only one that may be over is counted.
    if (line.length * 3 > limit && new TextEncoder().encode(line).length > limit) return { code: "too_large", message: `a request over ${limit} bytes` }
    if (!FORWARDED.has(m.type)) return no("the app may not send this request")
    if (OWN.has(m.type) && !c.opened.has((m as { session_id: string }).session_id)) return no("this window has not opened that thread")
    const knows = (folder: string) => c.folders.has(sameFolder(folder)) || this.pickedFolders.has(sameFolder(folder))
    if (m.type === "session.open") {
      if (m.env) return no("env does not pass")
      if (m.session_id !== undefined && !c.sessions.has(m.session_id)) return no(`no thread ${m.session_id} was named`)
      if (m.chat_id !== undefined && !c.chats.has(m.chat_id)) return no(`no chat ${m.chat_id} was named`)
      // With ids too: the server makes a new thread in the folder if the one named has just gone.
      const own = (m.session_id !== undefined && c.sessions.get(m.session_id) === m.cwd) || (m.chat_id !== undefined && c.chats.get(m.chat_id) === m.cwd)
      if (!own && !knows(m.cwd)) return no("not a folder you picked, or one of a known thread or chat")
    }
    if (m.type === "commands.list" || m.type === "command.run") {
      if (m.session_id !== undefined && !c.opened.has(m.session_id)) return no("this window has not opened that thread")
      if (!(m.session_id !== undefined && c.sessions.get(m.session_id) === m.cwd) && !knows(m.cwd)) return no("not a folder you picked, or one of a known thread or chat")
    }
    if (m.type === "ui.load" && !knows(m.cwd)) return no("not a folder you picked, or one of a known thread or chat")
    if (m.type === "command.run") {
      const why = this.ownCommand(m.name) !== undefined ? undefined : (notRun(m.name, m.args) ?? (m.name === "backend" && m.session_id === undefined ? "/backend needs a thread" : undefined))
      if (why !== undefined) return no(why)
    }
    if (m.type === "session.send") {
      if (m.send_id !== undefined) {
        const bytes = new TextEncoder().encode(m.send_id).length
        if (bytes === 0 || bytes > 128) return bad("a send_id is 1 to 128 bytes")
      }
      const images = m.attachments ?? []
      if (images.length > MAX_IMAGES) return bad(`${images.length} images: a message takes at most ${MAX_IMAGES}`)
      for (const [i, { media_type, data }] of images.entries()) {
        if (!IMAGE_TYPES.includes(media_type)) return bad(`image #${i + 1} is not a PNG, JPEG, GIF or WebP`)
        if (data.length > MAX_IMAGE_BYTES) return bad(`image #${i + 1} is over ${MAX_IMAGE_BYTES} bytes of base64`)
        if (data === "" || data.length % 4 !== 0 || !/^[A-Za-z0-9+/]*={0,2}$/.test(data)) return bad(`image #${i + 1} is not base64`)
      }
    }
    return undefined
  }

  /** `view.event`: Esc on what this window has open, what the table says for the bundled plugins, a press on a mark. */
  private viewRule(c: Connection, m: Extract<Asked, { type: "view.event" }>): Refused | Dialog | undefined {
    const no = (message: string) => ({ code: "forbidden" as const, message })
    const shown = c.views.get(m.view)
    if (!shown || shown.surface.kind === "segment" || shown.surface.kind === "row") return no("the app has no such float")
    if (shown.surface.kind === "decoration") {
      const mark = m.view.startsWith(`approvals/matched#w${c.id}#d:`) && c.opened.has(shown.surface.session_id)
      return mark && m.event === "activate" && m.node.length === 0 && (m.value ?? null) === null ? undefined : no("the app may only press this mark")
    }
    if (m.event === "key" && m.node.length === 0 && m.value === "esc") return undefined
    if (m.view === pickView(c)) return choosesModel(c, m) ? undefined : no("only Esc, or a choice in the list of models")
    if (ownView(m.view) !== undefined && (shown.surface.kind === "float" || shown.surface.kind === "screen")) return m.event !== "key" || m.node.length > 0 || shown.surface.keys?.includes(String(m.value)) ? undefined : no("the plugin does not take this key")
    const { title = "", cwd = "" } = c.on === undefined ? {} : (this.threads.get(c.on)?.info ?? {})
    return c.plugins.rule(shown, m, { title, folder: cwd })
  }

  private serve(c: Connection, m: Asked) {
    const ok = (result: unknown = {}) => this.write(c, { type: "ok", id: m.id, result })
    const error = (code: ErrorCode, message: string) => this.write(c, { type: "error", id: m.id, code, message })
    switch (m.type) {
      case "sessions.list":
        return ok({ sessions: this.records() })
      case "commands.list":
        return ok({ commands: this.commands })
      case "command.run":
        return ok({ handled: this.command(c, m) })
      case "session.send":
        return this.send(c, m)
      case "session.queue": {
        const thread = this.threads.get(m.session_id)
        if (!thread) return error("not_found", `no session ${m.session_id}`)
        const item = thread.queue.find((q) => q.id === m.item)
        const refused = this.changed(thread, m.item, m.rev, m.op)
        if (refused) return error(refused.code, refused.message)
        if (m.op.kind !== "get") return ok()
        return ok({ rev: item!.rev, text: item!.text, ...(item!.attachments.length > 0 ? { attachments: item!.attachments } : {}) })
      }
      case "session.interrupt": {
        const thread = this.threads.get(m.session_id)
        if (!thread) return error("not_found", `no session ${m.session_id}`)
        ok()
        return this.interrupt(thread)
      }
      case "chats.list": {
        // As the server: a chat a thread holds is a stored chat too.
        const held = this.records().flatMap((s): Chat[] => (s.chat_id ? [{ id: s.chat_id, title: s.title, cwd: s.cwd, updated_at: s.since_ms ?? 0, pinned: s.pinned, ...(s.name ? { name: s.name } : {}), ...(s.backend ? { backend: s.backend } : {}) }] : []))
        const ids = new Set(held.map((chat) => chat.id))
        const all = [...held, ...[...this.stored.values()].map((s) => s.chat).filter((chat) => !ids.has(chat.id))]
        return ok({ chats: all.filter((chat) => m.scope === "all" || chat.cwd === m.cwd) })
      }
      case "session.open": {
        const thread = this.resolve(m)
        if (!thread) return error("not_found", `no chat ${m.chat_id}`)
        return this.attach(c, m.id, thread, m.full ?? false)
      }
      case "session.seen":
      case "window.state":
        return ok()
      case "session.detach":
        if (!this.threads.has(m.session_id)) return error("not_found", `no session ${m.session_id}`)
        // Another thread opened in its place leaves the list open, for the thread it was asked in.
        if (c.pick) this.closeView(c, pickView(c))
        c.pick = undefined
        ok()
        if (c.on === m.session_id) this.leave(c)
        return
      case "session.agent": {
        const thread = this.threads.get(m.session_id)
        const agent = thread?.log.find((e) => e.kind === "agent" && e.agent.id === m.agent_id)
        if (!thread || agent?.kind !== "agent") return error("not_found", `no agent ${m.agent_id}`)
        const events = thread.agents.get(m.agent_id) ?? []
        return this.inParts(c, m.id, m.session_id, "events", { agent: agent.agent, next: events.length }, events)
      }
      case "session.approve":
      case "session.answer": {
        const thread = this.threads.get(m.session_id)
        if (!thread) return error("not_found", `no session ${m.session_id}`)
        const ask = thread.log.find((e): e is AskEvent => isAsk(e) && e.request_id === m.request_id)
        if (!ask) return error("not_found", "no such request")
        if (m.type === "session.approve" && m.input !== undefined && this.fixedInput.has(m.session_id)) return error("bad_request", "codex cannot run a call with changed input")
        // "Don't ask again" answers the others its rule covers too.
        const rule = m.type === "session.approve" && m.decision === "always" && ask.kind === "approval_needed" ? ask.always : undefined
        const covered = thread.log.filter((e): e is AskEvent => e === ask || (e.kind === "approval_needed" && rule !== undefined && e.always === rule))
        // Every window hears that it was answered, this one before the reply.
        this.play(m.session_id, ...covered.map((e): Event => ({ kind: "approval_resolved", request_id: e.request_id })))
        ok()
        const { session_id } = m
        const how = m.type === "session.answer" ? { answers: m.answers } : { decision: m.decision, input: m.input, reason: m.reason, scope: m.scope }
        // The stop that waited for it goes now.
        if (thread.held && !thread.info.waiting) this.stopTurn(thread)
        for (const each of covered) this.onAnswer({ session_id, ask: each, ...(each === ask ? how : { decision: "allow" as const }) })
        return
      }
      case "session.set_mode": {
        const { session_id, mode } = m
        if (!this.threads.has(session_id)) return error("not_found", `no session ${session_id}`)
        ok()
        // The mode is another once Claude confirms it.
        setTimeout(() => this.threads.has(session_id) && this.update(session_id, { mode }))
        return
      }
      case "ui.load":
        c.folder = m.cwd
        return ok({ pieces: this.untrusted.has(m.cwd) ? [{ ui_id: this.trusting(m.cwd), piece: trustPick(m.cwd) }] : [] })
      case "ui.reply": {
        const folder = this.picks.get(m.ui_id)
        if (folder === undefined) return error("not_found", `no pick-list ${m.ui_id}`)
        // The folder's other copies of the question are void, and it is not asked again.
        for (const [id, asked] of this.picks) if (asked === folder) this.picks.delete(id)
        this.untrusted.delete(folder)
        ok()
        const text = m.value === 0 ? `trusted ${folder}: its Claude settings load when Claude next starts there` : `not loading ${folder}/.claude until H7 restarts`
        return this.write(c, { type: "ui", ui_id: `ui-${++this.uis}`, piece: { kind: "notice", text, level: "info" } })
      }
      case "view.event":
        return this.viewEvent(c, m)
      case "view.resync": {
        const shown = c.views.get(m.view)
        if (!shown) return error("not_found", `no view ${m.view}`)
        ok()
        return this.write(c, shown)
      }
      default:
        return error("bad_request", `the mock does not answer ${m.type}`)
    }
  }

  /** The thread by its id, else the chat's, else a new one; none for a chat nobody knows. */
  private resolve(m: Extract<Asked, { type: "session.open" }>): Thread | undefined {
    const held = m.session_id === undefined ? undefined : this.threads.get(m.session_id)
    if (held) return held
    if (m.chat_id === undefined) return this.held(this.thread({ cwd: m.cwd, mode: this.newMode, may_bypass: this.newMayBypass }))
    const id = m.chat_id
    const holds = [...this.threads.values()].find((t) => t.info.chat_id === id || t.info.aliases?.includes(id))
    if (holds) return holds
    const stored = this.stored.get(id)
    if (!stored) return undefined
    const { title, name, cwd, pinned } = stored.chat
    return this.held(this.thread({ chat_id: id, title, name, cwd, pinned }, stored.log))
  }

  /** Puts `c` on `thread`: the reply, then what `after` holds for it. */
  private attach(c: Connection, id: number, thread: Thread, full: boolean) {
    const session_id = thread.info.session_id
    const left = c.on
    const again = left === session_id
    if (!again) {
      c.on = session_id
      thread.info = { ...thread.info, attached_clients: this.on(session_id).length, rev: thread.info.rev + 1 }
    }
    c.opened.add(session_id)
    this.inParts(c, id, session_id, "transcript", { session: thread.info, seq: thread.seq }, again && !full ? [] : thread.log)
    // As the server: a window has only the decorations of the thread it is on.
    if (!again) {
      for (const [view, { surface }] of [...c.views]) if (surface.kind === "decoration") this.closeView(c, view)
      for (const { name, surface, tree } of this.decorations.values()) if (surface.session_id === session_id) this.mountView(c, `${name}#w${c.id}#d:${surface.row}`, surface, tree)
    }
    const after = this.after.shift()
    if (after) this.play(session_id, ...after)
    if (again) return
    this.tell([thread.info])
    // After the reply, as the server does.
    if (left !== undefined) this.leave(c, left)
    const { cwd } = thread.info
    const before = c.folder
    c.folder = cwd
    if (before === undefined || before === cwd || !this.untrusted.has(cwd)) return
    this.write(c, { type: "ui", ui_id: this.trusting(cwd), piece: trustPick(cwd) })
  }

  /** A new question whether to trust `folder`: its id. */
  private trusting(folder: string): string {
    const ui_id = `ui-${++this.uis}`
    this.picks.set(ui_id, folder)
    return ui_id
  }

  /** A reply with a list that may be long: it has the newest events, and the earlier ones follow, oldest first. */
  private inParts(c: Connection, id: number, session_id: string, key: "transcript" | "events", rest: object, events: Event[]) {
    const size = this.options.part ?? 2000
    const parts: Event[][] = []
    // The newest part is full, so the oldest is the short one.
    for (let end = events.length; end > 0; end -= size) parts.unshift(events.slice(Math.max(0, end - size), end))
    const newest = parts.pop() ?? []
    this.write(c, { type: "ok", id, result: { ...rest, [key]: newest, more: parts.length > 0 } })
    parts.forEach((part, i) => this.write(c, { type: "transcript", id, session_id, events: part, last: i === parts.length - 1 }))
  }
}

const pickView = (c: Connection) => `models/pick#w${c.id}#float`

/** The tree of the models plugin's list (plugins/models/src/init.luau). */
function pickTree(pick: Pick): ViewNode {
  const text = (said: string, color: string, more: object = {}): ViewNode => ({ t: "Text", p: { text: said, color, ...more } })
  const row = ({ id, about }: Choice, i: number): ViewNode => {
    const current = id === pick.current
    const parts = [text(`${i + 1}.`, "t3"), text(id, current ? "accent" : "t1", { bold: current }), text(about, "t3")]
    return { t: "Row", p: { gap: 1 }, c: current ? [...parts, text("(current)", "accent")] : parts }
  }
  const items = pick.choices.map(({ id }): object => ({ id }))
  const rows = pick.choices.map(row)
  const older = pick.choices.findIndex((choice) => choice.older)
  if (older >= 0) {
    items.splice(older, 0, { id: "#older", heading: true })
    rows.splice(older, 0, text("Older", "t3"))
  }
  const list: ViewNode = { t: "List", p: { items, selected: pick.selected }, c: rows }
  return { t: "Column", p: {}, c: [text(pick.title, "t2"), list] }
}

/** The core's rule for the models plugin's float: a choice in the list of models or efforts. */
function choosesModel(c: Connection, m: Extract<Asked, { type: "view.event" }>): boolean {
  const shown = c.views.get(m.view)
  if (shown?.surface.kind !== "float") return false
  const whole = m.node.length === 0
  const title = shown.tree.c?.[0]?.p?.text
  if (title !== "model" && title !== "effort") return false
  // No digits: the server takes a key for whatever list is open by then.
  if (whole) return m.event === "key" && m.value === "enter"
  const items = shown.tree.c?.[1]?.p?.items as { id: string }[] | undefined
  return m.event === "select" && m.node.join() === "1" && items?.some((item) => item.id === m.value) === true
}

/** A folder without the separators at its end, as the core compares them. */
const sameFolder = (path: string) => path.replace(/\/+$/, "") || path

/** A picture of one point, for a queue that says it has some. */
const PIXEL: Attachment = { kind: "image", media_type: "image/png", data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=" }

/** The start of `text` that takes at most `most` bytes, no character cut. */
function startOf(text: string, most: number): string {
  if (text.length * 3 <= most) return text
  let bytes = 0
  let start = ""
  for (const char of text) {
    bytes += new TextEncoder().encode(char).length
    if (bytes > most) return start
    start += char
  }
  return text
}

/** Why the core does not run `/name args` for the page, if it does not (`gate/settings.rs`). */
function notRun(name: string, given: string): string | undefined {
  const args = given.trim()
  if (new TextEncoder().encode(args).length > 1024 || /\p{Cc}/u.test(args)) return "a command takes one line of at most 1024 bytes"
  switch (name) {
    case "clear":
    case "resume":
    case "pin":
    case "unpin":
      return args === "" ? undefined : `/${name} takes no arguments`
    case "rename":
    case "fork":
    case "tag":
    case "group":
    // It has a rule of its own (`wtRule`): some of it is asked first.
    case "wt":
      return undefined
    // So has this one.
    case "dispatch":
    case "plugins":
      return undefined
    case "plugin":
      return /^(|help|list|info \w[\w.-]*|search( \w[\w.-]*)*)$/.test(args) ? undefined : "plugins are installed, changed and set up in the terminal window only"
    case "backend":
      return args === "" ? undefined : "/backend takes nothing after it here: choose in its list"
    case "usage":
      return /^\d{0,4}$/.test(args) ? undefined : "/usage takes a number of days"
    case "model": {
      const [model, effort, ...more] = args.split(" ").filter((word) => word !== "")
      if (model !== undefined && !/^[A-Za-z0-9][A-Za-z0-9\-._:/@[\]]{0,127}$/.test(model)) return "a model name has letters, digits and -._:/@[] only, a letter or digit first"
      if (effort !== undefined && !/^[A-Za-z]{1,16}$/.test(effort)) return "an effort is one short word"
      return more.length > 0 ? "/model takes a model and an effort" : undefined
    }
    default:
      return "the app may not run this command"
  }
}

/** A turn's end, with what one costs. */
const ended = (is_error: boolean): Event => ({ kind: "turn_ended", usage: { output_tokens: 420 }, cost_usd: 0.02, duration_ms: 1200, context_used: 8000, context_window: 200_000, ...(is_error ? { is_error } : {}) })

/** What an ask asks, as the record says it. */
const asked = (event: AskEvent): string => (event.kind === "question" ? (event.questions[0]?.question ?? "") : (event.view?.summary ?? event.tool))

/** Events after which the deltas before them are no longer needed (`finishes_block`). */
const FINISHES = new Set<Event["kind"]>(["text", "thinking", "tool_call", "turn_ended", "ended"])

/** Drops the streamed deltas; text a turn's end cut short stays, joined, where it began (`settle_deltas`). */
function settle(log: Event[], cutShort: boolean) {
  const first = log.findIndex((e) => e.kind === "text_delta")
  const text = log.map((e) => (e.kind === "text_delta" ? e.text : "")).join("")
  const at = log.slice(0, Math.max(first, 0)).filter((e) => e.kind !== "thinking_delta").length
  const kept = log.filter((e) => e.kind !== "text_delta" && e.kind !== "thinking_delta")
  if (cutShort && text) kept.splice(at, 0, { kind: "text", text })
  log.splice(0, log.length, ...kept)
}
