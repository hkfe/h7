// A stand-in for h7-server in memory, with the Rust core's checks in front
// of it, for the tests and `npm run dev:mock`. Never part of the app. It is
// the TUI's mock/server.ts with only what the page can ask for: threads,
// chats, opening, live events, subagents, segments, and the answers to
// what waits (./mock_gate.ts has the core's rules for those). Nobody can
// send a message through it: a test or a scene plays what another window
// would cause.
//
// It uses nothing of Bun or Node: dev:mock runs it inside the browser.

import { OpenError } from "../src/connection/client"
import type { OpenTransport, TransportHandlers } from "../src/connection/transport"
import type { ApproveScope, Chat, ClientMessage, Decision, ErrorCode, Event, ServerMessage, SessionInfo, ViewNode, ViewOp } from "../src/protocol"
import { AskGate, type AskEvent, type Dialog, type DialogAnswer, Dialogs, isAsk, modeRule, type Refused, trustPick } from "./mock_gate"
import { withView } from "./tool_view"

type Asked = Exclude<ClientMessage, { type: "hello" }>
type Mount = Extract<ServerMessage, { type: "view.mount" }>

/** What the core forwards (`Gate::rule` in src-tauri/src/gate.rs). */
const FORWARDED = new Set<string>(["sessions.list", "view.resync", "commands.list", "chats.list", "session.open", "session.detach", "session.agent", "session.approve", "session.answer", "session.set_mode", "ui.reply"])

/** What the server grants to a client that asks. */
const CAPS = ["images", "errors.v2", "lanes", "output.delta", "commands.claude", "view", "chips", "approvals.seen"]

interface Thread {
  info: SessionInfo
  seq: number
  /** What a window that opens it gets. */
  log: Event[]
  /** The log has streamed deltas not settled yet. */
  deltas: boolean
  /** Each subagent's own events, by its id. */
  agents: Map<string, Event[]>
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
  /** The folder of the last thread it opened: the server asks about trust only on the way to another. */
  folder?: string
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
  /** Types that get no answer. */
  readonly silent = new Set<string>()
  /** Events each coming open plays right after its reply, in the same chunk; first in, first out. */
  readonly after: Event[][] = []
  /** How the user answers the core's dialogs: yes, unless a test says otherwise. */
  confirm: (dialog: Dialog) => DialogAnswer | Promise<DialogAnswer> = () => "yes"
  /** Hears each answer the server took, after its reply: what Claude does next. */
  onAnswer: (answered: Answered) => void = () => {}
  /** The folders the server asks about when a window comes to one from another folder. */
  readonly untrusted = new Set<string>()
  /** Threads whose agent cannot run a changed input, as Codex. */
  readonly fixedInput = new Set<string>()
  private readonly now: () => number
  private readonly dialogs: Dialogs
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
    const c: Connection = { id: ++this.connected, handlers, caps, sessions: new Map(), chats: new Map(), folders: new Set(), opened: new Set(), views: new Map(), asks: new AskGate(this.now), out: [], over: false, deaf: false }
    this.connections.add(c)
    this.write(c, { type: "sessions_changed", sessions: this.records(), full: true })
    for (const [name, segment] of this.segments) this.mount(c, name, segment)
    return {
      hello: { protocol: 8, server_version: this.version, epoch: this.epoch, conn: c.id, caps },
      // A task of its own: a reply never comes while the page still sends.
      send: (line) => void setTimeout(() => this.receive(c, JSON.parse(line) as Asked)),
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

  /** A new thread, its log what `events` leave of it. Its id. */
  thread(change: Partial<SessionInfo> = {}, events: Event[] = []): string {
    const session_id = change.session_id ?? `s${++this.made}`
    const info: SessionInfo = { session_id, rev: 1, title: "", pinned: false, cwd: "/work/demo", mode: "default", busy: false, waiting: false, attached_clients: 0, ...change }
    const thread: Thread = { info, seq: 0, log: [], deltas: false, agents: new Map() }
    this.threads.set(session_id, thread)
    for (const event of events) this.take(thread, event)
    // What `change` says holds over what the events made of it.
    thread.info = { ...thread.info, ...change }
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
      if (changed) this.update(id, {})
    }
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
      thread.log = thread.log.filter((e) => e.kind !== "approval_needed" && e.kind !== "question")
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
    if (left > 0 || thread.info.chat_id || thread.log.some((e) => e.kind === "user")) return this.update(id!, { attached_clients: left })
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
        change({ busy: event.busy, mode: event.mode, model: event.model ?? thread.info.model, since_ms: event.busy === thread.info.busy ? thread.info.since_ms : Date.now() })
        break
      case "tool_call":
        change({ action: event.view?.summary })
        break
    }
    thread.log.push(event)
    return thread.info !== before
  }

  private receive(c: Connection, m: Asked) {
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
    const ruling = this.refuse.has(m.type) || this.silent.has(m.type) ? undefined : this.rule(c, m)
    if (!ruling) return send()
    if ("code" in ruling) return refuse(ruling)
    void this.dialogs.confirm(ruling, (dialog) => this.confirm(dialog)).then((no) => {
      if (c.over) return
      // What it was about may be gone, or another by now.
      const still = no ?? this.rule(c, m)
      if (still && "code" in still) refuse(still)
      else if (still && still.about !== ruling.about) refuse({ code: "forbidden", message: "what the user said yes to has changed" })
      else send()
    })
  }

  /** The core's rules: why `m` does not pass, or what the user is asked first. */
  private rule(c: Connection, m: Asked): Refused | Dialog | undefined {
    const no = this.forbidden(c, m)
    if (no) return no
    if (m.type === "session.approve") return c.asks.approve(m)
    if (m.type === "session.answer") return c.asks.answer(m)
    if (m.type === "ui.reply") return c.asks.pick(m)
    if (m.type === "session.set_mode") return modeRule(m.mode, this.threads.get(m.session_id)?.info.title || "a thread without a title", c.sessions.get(m.session_id) ?? "")
    return undefined
  }

  /** What the page was told of: why `m` does not pass, if it does not. */
  private forbidden(c: Connection, m: Asked): Refused | undefined {
    const no = (message: string) => ({ code: "forbidden" as const, message })
    if (!FORWARDED.has(m.type)) return no(`the app does not send ${m.type}`)
    if (m.type === "session.open") {
      if (m.env) return no("env does not pass")
      if (m.session_id !== undefined && !c.sessions.has(m.session_id)) return no(`no thread ${m.session_id} was named`)
      if (m.chat_id !== undefined && !c.chats.has(m.chat_id)) return no(`no chat ${m.chat_id} was named`)
      // With ids too: the server makes a new thread in the folder if the one named has just gone.
      const own = (m.session_id !== undefined && c.sessions.get(m.session_id) === m.cwd) || (m.chat_id !== undefined && c.chats.get(m.chat_id) === m.cwd)
      if (!own && !c.folders.has(sameFolder(m.cwd))) return no("not a folder you picked, or one of a known thread or chat")
    }
    if (m.type !== "session.open" && "session_id" in m && m.session_id !== undefined && !c.opened.has(m.session_id)) return no("this window has not opened that thread")
    return undefined
  }

  private serve(c: Connection, m: Asked) {
    const ok = (result: unknown = {}) => this.write(c, { type: "ok", id: m.id, result })
    const error = (code: ErrorCode, message: string) => this.write(c, { type: "error", id: m.id, code, message })
    switch (m.type) {
      case "sessions.list":
        return ok({ sessions: this.records() })
      case "commands.list":
        return ok({ commands: [] })
      case "chats.list": {
        // As the server: a chat a thread holds is a stored chat too.
        const held = this.records().flatMap((s): Chat[] => (s.chat_id ? [{ id: s.chat_id, title: s.title, cwd: s.cwd, updated_at: s.since_ms ?? 0, pinned: s.pinned, ...(s.name ? { name: s.name } : {}) }] : []))
        const ids = new Set(held.map((chat) => chat.id))
        const all = [...held, ...[...this.stored.values()].map((s) => s.chat).filter((chat) => !ids.has(chat.id))]
        return ok({ chats: all.filter((chat) => m.scope === "all" || chat.cwd === m.cwd) })
      }
      case "session.open": {
        const thread = this.resolve(m)
        if (!thread) return error("not_found", `no chat ${m.chat_id}`)
        return this.attach(c, m.id, thread, m.full ?? false)
      }
      case "session.detach":
        if (!this.threads.has(m.session_id)) return error("not_found", `no session ${m.session_id}`)
        ok()
        if (c.on === m.session_id) this.leave(c)
        return
      case "session.agent": {
        const thread = this.threads.get(m.session_id)
        const agent = thread?.log.find((e) => e.kind === "agent" && e.agent.id === m.agent_id)
        if (!thread || agent?.kind !== "agent") return error("not_found", `no agent ${m.agent_id}`)
        const events = thread.agents.get(m.agent_id) ?? []
        return this.reply(c, m.id, m.session_id, "events", { agent: agent.agent, next: events.length }, events)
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
    if (m.chat_id === undefined) return this.held(this.thread({ cwd: m.cwd }))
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
    this.reply(c, id, session_id, "transcript", { session: thread.info, seq: thread.seq }, again && !full ? [] : thread.log)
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
  private reply(c: Connection, id: number, session_id: string, key: "transcript" | "events", rest: object, events: Event[]) {
    const size = this.options.part ?? 2000
    const parts: Event[][] = []
    // The newest part is full, so the oldest is the short one.
    for (let end = events.length; end > 0; end -= size) parts.unshift(events.slice(Math.max(0, end - size), end))
    const newest = parts.pop() ?? []
    this.write(c, { type: "ok", id, result: { ...rest, [key]: newest, more: parts.length > 0 } })
    parts.forEach((part, i) => this.write(c, { type: "transcript", id, session_id, events: part, last: i === parts.length - 1 }))
  }
}

/** A folder without the separators at its end, as the core compares them. */
const sameFolder = (path: string) => path.replace(/\/+$/, "") || path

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
