// A stand-in for the server behind the App's Server port, for tests: it
// takes the App's requests and replays scripted sessions, in memory (each
// window is a MockClient). Never shipped.

import { userItem } from "../src/view/transcript"
import { type Attachment, type Chat, type Chip, type ClientMessage, type Command, type ErrorCode, type Event, type Queued, type SendState, type ServerMessage, type SessionInfo, type UiPiece, type ViewNode, type ViewOp } from "../src/model"
import { MockClient } from "./client"
import { catalogCommand, MockCatalog, mockModels, threadAt } from "./catalog"
import { withView } from "./view"

/** How often the server looks whether a held interrupt can go (`ASK_POLL`). */
const ASK_POLL_MS = 50

export type Step = { delay: number } | { event: Event; denied?: Step[] }

/** The most of a queued text a record carries, in bytes of its JSON (UTF-8), as the server's limit. */
const QUEUED_PREVIEW = 4096
/** The most text of all of a thread's queued messages its record carries, in bytes of JSON. */
const QUEUED_BUDGET = 16 * 1024
/** The most messages a thread's queue holds. */
const MAX_QUEUED = 64
/** The most a queued message's text (as JSON) and images take, as the server's `MAX_ITEM`: its `get` reply fits in a line. */
const MAX_ITEM = 16 * 1024 * 1024 - 64 * 1024

/** What a queued message takes, as the server counts it: its text as JSON (UTF-8) and its images' data. */
function queuedSize(text: string, attachments: Attachment[]): number {
  return Buffer.byteLength(JSON.stringify(text)) + attachments.reduce((sum, a) => sum + a.data.length, 0)
}

/** `text` cut where its JSON (UTF-8, escapes counted) would pass `most` bytes, at a character's edge, and that size. */
function utf8Start(text: string, most: number): [string, number] {
  let bytes = 0
  let end = 0
  for (const ch of text) {
    const size = Buffer.byteLength(JSON.stringify(ch)) - 2
    if (bytes + size > most) break
    bytes += size
    end += ch.length
  }
  return [text.slice(0, end), bytes]
}

export interface Turn {
  /** A regular expression (ignoring case) the sent text must match; the turn without one is the default. */
  match?: string
  steps: Step[]
}

export interface Script {
  model?: string
  /** Stored chats; `$CWD` in a chat's cwd is the folder the client asks about. */
  chats?: (Chat & { transcript?: Event[] })[]
  /** Extra commands (Claude's, skills, ...), after the built-ins and demo scripts. */
  commands?: Command[]
  /** What `ui.load` gives: the theme and keys. */
  ui?: UiPiece[]
  /** Keys a script takes, with the pieces it shows for each. */
  keys?: Record<string, UiPiece[]>
  /** Commands whose plugin does not answer in time: `command.run` is `busy`. */
  busy?: string[]
  /** How long `command.run` takes to answer, in ms. */
  runDelay?: number
  /** How many `commands.list` requests answer `busy` before one is listed. */
  busyLists?: number
  /** Messages whose `session.send` is refused (`bad_request`), as typed. */
  refuseSend?: string[]
  /** Capabilities left out, as a server older than them. */
  without?: string[]
  turns: Turn[]
}

/**
 * As h7-server lists them: its built-ins (`builtin.luau`'s and `/plugin`),
 * then the default plugins' commands and the demo script's.
 */
export const BUILTINS: Command[] = [
  { name: "help", description: "Keys and commands", source: "h7", runs: true },
  { name: "quit", description: "Leave H7", source: "h7", runs: true },
  { name: "version", description: "H7's version and debug details", source: "h7", runs: true },
  { name: "plugin", description: "Plugins: /plugin search|info|install|update|remove|list|reset-defaults", source: "h7", runs: true },
  { name: "info", description: "This thread: its folder, chat and environment", source: "h7", runs: true },
  { name: "clear", description: "Start a new chat in this folder", source: "script", detail: "chats", runs: true },
  { name: "model", description: "Switch the model: /model <name>", source: "script", detail: "models", runs: true },
  { name: "mode", description: "Switch the permission mode: /mode <default|acceptEdits|plan|auto>", source: "script", detail: "models", runs: true },
  { name: "resume", description: "Open another chat", source: "script", detail: "chats", runs: true },
  { name: "rename", description: "Name this chat in H7: /rename <name>", source: "script", detail: "chats", runs: true },
  { name: "pin", description: "Pin this chat to the top of the chat list (/unpin to undo)", source: "script", detail: "chats", runs: true },
  { name: "hello", description: "Say hello", source: "script", detail: "hello.luau", runs: true },
  { name: "pick", description: "Pick a fruit", source: "script", detail: "demo.luau", runs: true },
  { name: "status", description: "Toggle a footer segment", source: "script", detail: "demo.luau", runs: true },
  { name: "panel", description: "Toggle a panel", source: "script", detail: "demo.luau", runs: true },
]

interface Session {
  info: SessionInfo
  seq: number
  transcript: Event[]
  clients: Set<Connection>
  started: boolean
  /** Bumped to stop a running turn. */
  turn: number
  /** Approvals and questions waiting for a reply. */
  waiting: Map<string, (reply: ClientMessage) => void>
  /** Messages sent during a turn, each run as a turn of its own after it (also in `info.queued`), with their images, whether they take the chips when they go, and the `send_id` they were sent with. */
  queued: (Queued & { attachments: Attachment[]; withChips: boolean; sendId?: string })[]
  /** The number the next queued message's id gets. */
  nextQueued: number
  /** What became of each message sent with a `send_id`. */
  sends: Map<string, SendState>
  /** The `send_id` of the message whose turn runs, if it had one. */
  turnSend?: string
  /** An interrupt that came while an ask was open: as the server, it goes once the last one is answered. */
  held: boolean
  /** The latest status and panel pieces, by kind and key, replayed on attach. */
  pieces: Map<string, UiPiece>
  /** What it keeps of the shell that opened it (`session.open`'s `env`). */
  env?: Record<string, string>
  /** Context chips for the next message (see `attachChip`). */
  chips: Chip[]
  /** The sources of the chips each message sent with some took, until its turn shows it. */
  contexts: Map<string, string[]>
}

/** As h7-core writes chips before a message: a `<context>` block each. */
function withContext(chips: Chip[], text: string): string {
  const attr = (s: string) => s.replace(/&/g, "&amp;").replace(/"/g, "&quot;").replace(/</g, "&lt;").replace(/>/g, "&gt;")
  return chips.map((c) => `<context source="${attr(`${c.plugin}: ${c.title}`)}">\n${c.body.replaceAll("</context>", "&lt;/context>")}\n</context>\n\n`).join("") + text
}

/** The capabilities the mock grants: h7-server's `caps::ALL` but `ui.form`, `debug` and `debug.lock` (it answers no `debug.*`). */
const CAPS = ["ui.screen", "ui.keys", "ui.list", "images", "errors.v2", "lanes", "output.delta", "update", "view", "chips", "clipboard", "approvals.seen", "window.state"]
/** The services the mock lists as an H7 0.6 server does, whatever the client declared: its catalog and the shared actions. Not as an older server (`caps` given). */
const SERVICE_CAPS = ["catalog.v1", "actions.v1"]

interface Connection {
  /** The window's end. */
  client: MockClient
  /** Cut off or closed: nothing more goes either way. */
  destroyed: boolean
  /** Its number (its window). */
  id: number
  /** The capabilities it was granted. */
  caps: string[]
  /** Written in this I/O turn, not read yet. */
  outbox?: ServerMessage[]
  /** The one thread it is on. */
  on?: string
  /** Its views by id, at their rev, as h7-server keeps them (for `view.resync`). */
  views?: Map<string, Extract<ServerMessage, { type: "view.mount" }>>
}

/** A plugin's segment, as `UI:Segment` registers it. */
interface MockSegment {
  bar: string
  order: number
  tree: ViewNode
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms))

export class MockServer {
  /** As the server's: each mock server is a new one, so no id it gives was another's. */
  private static epochs = 0
  private readonly epoch = ++MockServer.epochs
  /** Connections made, for each one's number. */
  private connected = 0
  /** The next this many `session.send` requests fail, as a send cut off. */
  refuseSends = 0
  /** The next this many `session.send` requests with a `send_id` are not written to Claude yet when the server replies (`sending`): no turn starts. */
  holdSends = 0
  /** The next this many `command.run` requests fail (`busy`). */
  refuseCommands = 0
  /** The next `session.send` reply goes out in one write with these events after it, as a socket may deliver them. */
  withReply: Event[] = []
  /** Every request received, in order. */
  readonly received: ClientMessage[] = []
  /** Taking connections (between `listen` and `close`). */
  private listening = false
  private sessions = new Map<string, Session>()
  private picks = new Map<string, (value: unknown) => void>()
  /** Every `ui.key` request, in order. */
  readonly keys: Extract<ClientMessage, { type: "ui.key" }>[] = []
  private nextId = 1
  private chipIds = 0
  private connections = new Set<Connection>()
  private segments = new Set<string>()
  /** The test plugin's segments in the bars, by `<plugin>/<id>`: each window with `view` has them mounted. */
  private viewSegments = new Map<string, MockSegment>()
  /** The version `h7 update` waits to switch to, and its connection (`server.update_ready`). */
  private updateWaits: { by: Connection; version: string } | undefined
  /** How long a new connection takes to be made, in ms: a window is seen reconnecting meanwhile. */
  connectDelay = 0
  /** Requests answered this many ms late, by type: for races. */
  readonly slow = new Map<ClientMessage["type"], number>()
  /** Requests refused with this message, by type, changing nothing: as a rule the server could not keep. */
  readonly refuse = new Map<ClientMessage["type"], string>()
  /** The code a refusal in `refuse` goes with; `internal` when not set. */
  readonly refuseCode = new Map<ClientMessage["type"], ErrorCode>()
  /**
   * Events each coming attach plays in its thread right after its reply,
   * written in the same chunk as the reply (live events a client reads
   * together with it), first in first out.
   */
  readonly after: Event[][] = []
  /** Status and panel pieces each new thread starts with, as a plugin's would be. */
  readonly startPieces: Extract<UiPiece, { kind: "status" | "panel" }>[] = []
  /** Folders gone from disk: a new chat there is refused, as the server's is. */
  readonly missing = new Set<string>()
  onStop: (() => void) | undefined
  private served: MockCatalog | undefined

  constructor(
    private script: Script,
    /** `caps`: what it grants, as an older server would; all of `CAPS` by default. */
    private options: { stepDelay?: number; caps?: string[] } = {},
  ) {}

  /** The catalog it serves through its gateway: the commands, the models and each thread's selection. */
  get catalog(): MockCatalog {
    if (!this.served) throw new Error("the mock serves its catalog once it listens")
    return this.served
  }

  /** The server lists its commands again (a plugin's changed): the catalog's list is written again, whole, from the script's. */
  relist() {
    this.catalog.writeCommands([...BUILTINS, ...(this.script.commands ?? [])].map(catalogCommand))
  }

  /** Starts taking connections (and serving its catalog). */
  async listen(): Promise<void> {
    this.served ??= await MockCatalog.create([...BUILTINS, ...(this.script.commands ?? [])], mockModels(this.script.model))
    this.listening = true
  }

  async close(): Promise<void> {
    this.listening = false
    for (const c of [...this.connections]) this.cut(c)
  }

  /** Cuts every client off and keeps listening, sessions and all: as when the server lets a window go. */
  drop() {
    for (const c of [...this.connections]) this.cut(c)
  }

  /**
   * A new window's connection, with the capabilities the mock grants (all
   * of CAPS, or the `caps` it was made with) and the thread list. Fails as
   * a pipe nobody listens on when the mock is not listening.
   */
  async connect(): Promise<MockClient> {
    if (this.connectDelay > 0) await sleep(this.connectDelay)
    if (!this.listening) throw Object.assign(new Error("connect ECONNREFUSED (the mock server is not listening)"), { code: "ECONNREFUSED" })
    const id = ++this.connected
    const caps = (this.options.caps ?? CAPS)
      .filter((cap) => !this.script.without?.includes(cap))
      .concat(this.options.caps ? [] : SERVICE_CAPS.filter((cap) => !this.script.without?.includes(cap)))
    const c = { destroyed: false, id, caps } as Connection
    c.client = new MockClient(
      { conn: id, caps, serverVersion: "0.1.0-mock", epoch: this.epoch },
      (sent) => {
        // A copy as of now, as a pipe carries it.
        const message = JSON.parse(JSON.stringify(sent)) as ClientMessage
        setImmediate(() => {
          if (!c.destroyed) void this.handle(c, message)
        })
      },
      () => setImmediate(() => this.disconnect(c)),
    )
    this.connections.add(c)
    this.write(c, { type: "sessions_changed", sessions: [...this.sessions.values()].map((x) => x.info), full: true })
    if (this.updateWaits && caps.includes("update")) this.write(c, { type: "update_ready", version: this.updateWaits.version })
    // As the server's surface manager: every segment, mounted on a window that draws views.
    for (const [name, segment] of this.viewSegments) this.mountSegment(c, name, segment)
    return c.client
  }

  /** Cuts `c` off: its window hears the connection closed. */
  private cut(c: Connection) {
    if (c.destroyed) return
    c.destroyed = true
    setImmediate(() => c.client.cut())
    this.disconnect(c)
  }

  /** `c` is gone: as the server does, it leaves its thread, and an update it waited for goes. */
  private disconnect(c: Connection) {
    c.destroyed = true
    if (!this.connections.delete(c)) return
    if (this.updateWaits?.by === c) {
      this.updateWaits = undefined
      this.updateReady(undefined)
    }
    this.leave(c)
  }

  /**
   * Messages for `c`'s window, read one I/O turn later together with all
   * else written to it in this turn, as a pipe delivers what was written
   * at once in one read. Each is a copy as of now: the window never shares
   * the mock's records.
   */
  private deliver(c: Connection, written: ServerMessage[]) {
    if (c.destroyed) return
    const messages = JSON.parse(JSON.stringify(written)) as ServerMessage[]
    if (c.outbox) return void c.outbox.push(...messages)
    c.outbox = messages
    // What was written before a cut still arrives, before the cut does.
    setImmediate(() => {
      const read = c.outbox ?? []
      c.outbox = undefined
      c.client.receive(read)
    })
  }

  /** Forgets session `sessionId` and tells nobody: requests about it get `not_found`. */
  forget(sessionId: string) {
    this.sessions.delete(sessionId)
  }

  /** Plays one event in session `sessionId`, to its clients and its transcript. */
  play(sessionId: string, event: Event) {
    const s = this.sessions.get(sessionId)
    if (s) this.emit(s, event)
  }

  /** Changes a session's record, as a rename or pin on the server does. */
  record(sessionId: string, change: Partial<SessionInfo>) {
    const s = this.sessions.get(sessionId)
    if (s) this.update(s, change)
  }

  /** Sets what became of a message sent with `sendId`, as a restart of the server leaves it; none: the server forgot it (it did not go). */
  receipt(sessionId: string, sendId: string, state: SendState | undefined) {
    const sends = this.sessions.get(sessionId)?.sends
    if (state === undefined) sends?.delete(sendId)
    else sends?.set(sendId, state)
  }

  /** Tells every client a chat changed, open or not. */
  chatsChanged(chat: Chat) {
    for (const c of this.connections) this.write(c, { type: "chats_changed", chat })
  }

  /** Clipboard requests sent and not answered yet, by `req`, with the window asked. */
  private clipboardAsked = new Map<number, Connection>()

  /**
   * Asks one window to copy `text`, or (without) to read, as the server asks
   * the window a key was pressed in: the newest granted `clipboard`. The
   * request's `req`.
   */
  clipboard(text?: string): number {
    const req = this.nextId++
    const message: ServerMessage = text === undefined ? { type: "clipboard.read", req } : { type: "clipboard.copy", req, text }
    const target = [...this.connections].filter((c) => c.caps.includes("clipboard")).at(-1)
    if (target) {
      this.clipboardAsked.set(req, target)
      this.write(target, message)
    }
    return req
  }

  /** Sends a plugin UI piece to every client. */
  ui(piece: UiPiece, sessionId?: string): string {
    const ui_id = `ui-${this.nextId++}`
    const message: ServerMessage = { type: "ui", ui_id, piece, ...(sessionId ? { session_id: sessionId } : {}) }
    for (const c of this.connections) this.write(c, message)
    return ui_id
  }

  /** Registers (or replaces) segment `name` (`<plugin>/<id>`): mounted, or replaced at the next rev, in every window with `view`. */
  segment(name: string, segment: MockSegment) {
    this.viewSegments.set(name, segment)
    for (const c of this.connections) {
      const view = `${name}#w${c.id}`
      const shown = c.views?.get(view)
      if (shown) {
        const ops: ViewOp[] = [{ op: "replace", path: [], node: segment.tree }]
        const surface = { kind: "segment" as const, bar: segment.bar, order: segment.order }
        c.views!.set(view, { ...shown, rev: shown.rev + 1, tree: segment.tree, surface })
        this.write(c, { type: "view.patch", view, rev: shown.rev + 1, ops, surface })
      } else this.mountSegment(c, name, segment)
    }
  }

  /** Removes segment `name`: unmounted everywhere. */
  dropSegment(name: string) {
    this.viewSegments.delete(name)
    for (const c of this.connections) {
      const view = `${name}#w${c.id}`
      if (c.views?.delete(view)) this.write(c, { type: "view.unmount", view })
    }
  }

  /** Sends `message` as is to every window with `view`, kept nowhere: a patch a client must refuse, say. */
  rawView(message: Extract<ServerMessage, { type: "view.mount" | "view.patch" | "view.unmount" }>) {
    for (const c of this.connections) if (c.caps.includes("view")) this.write(c, message)
  }

  private mountSegment(c: Connection, name: string, segment: MockSegment) {
    if (!c.caps.includes("view")) return
    const view = `${name}#w${c.id}`
    const mount = { type: "view.mount" as const, view, window: c.id, surface: { kind: "segment" as const, bar: segment.bar, order: segment.order }, rev: 1, tree: segment.tree }
    ;(c.views ??= new Map()).set(view, mount)
    this.write(c, mount)
  }

  /** Tells every window that reads `update_ready`. */
  private updateReady(version: string | undefined) {
    for (const c of this.connections) {
      if (c.caps.includes("update")) this.write(c, { type: "update_ready", ...(version ? { version } : {}) })
    }
  }

  private write(c: Connection, message: ServerMessage) {
    this.deliver(c, [this.viewed(message)])
  }

  /** `message` with the views the server puts on tool calls and approvals. */
  private viewed(message: ServerMessage): ServerMessage {
    const cwd = (id?: string) => (id ? this.sessions.get(id)?.info.cwd : undefined) ?? ""
    switch (message.type) {
      case "event":
        return { ...message, event: withView(message.event, cwd(message.session_id)) }
      case "transcript":
        return { ...message, events: message.events.map((e) => withView(e, cwd(message.session_id))) }
      case "ok": {
        const result = message.result as { session?: SessionInfo; transcript?: Event[]; events?: Event[] } | undefined
        if (!result || typeof result !== "object" || (!Array.isArray(result.transcript) && !Array.isArray(result.events))) return message
        const at = cwd(result.session?.session_id)
        return {
          ...message,
          result: {
            ...result,
            ...(Array.isArray(result.transcript) ? { transcript: result.transcript.map((e) => withView(e, at)) } : {}),
            ...(Array.isArray(result.events) ? { events: result.events.map((e) => withView(e, at)) } : {}),
          },
        }
      }
      default:
        return message
    }
  }

  private ok(c: Connection, id: number, result: unknown = {}) {
    this.write(c, { type: "ok", id, result })
  }

  private error(c: Connection, id: number, code: ErrorCode, message: string) {
    this.write(c, { type: "error", id, code, message })
  }

  /** Changes the session's record and sends it whole, with a higher rev: to its clients, and to every client as news. */
  update(session: Session, change: Partial<SessionInfo>) {
    session.info = { ...session.info, ...change, rev: (session.info.rev ?? 0) + 1 }
    const event: Event = { kind: "session_updated", session: session.info }
    for (const c of session.clients) this.write(c, { type: "event", session_id: session.info.session_id, seq: session.seq, event })
    this.tell([session.info])
  }

  /** Lists the queue in the record as the server does: a long text by its start (UTF-8 bytes, within a budget for the thread), and none at all when it is empty. */
  private listQueue(s: Session) {
    s.info = { ...s.info }
    delete s.info.queued
    let left = QUEUED_BUDGET
    const queued = s.queued.map(({ attachments: _, withChips: __, sendId: ___, ...q }): Queued => {
      const [start, bytes] = utf8Start(q.text, Math.min(left, QUEUED_PREVIEW))
      left -= bytes
      return start.length < q.text.length ? { ...q, text: start, cut: true } : q
    })
    this.update(s, queued.length > 0 ? { queued } : {})
  }

  /** Tells every client of sessions changed or removed, as the server does. */
  private tell(sessions: SessionInfo[], removed: string[] = []) {
    for (const c of this.connections) this.write(c, { type: "sessions_changed", sessions, removed })
  }

  /** As a plugin's `Prompt:Attach`: a chip on thread `sessionId`, which every window on it shows. Its id. */
  attachChip(sessionId: string, chip: Omit<Chip, "id">): number {
    const s = this.sessions.get(sessionId)
    if (!s) throw new Error(`no session ${sessionId}`)
    const id = ++this.chipIds
    s.chips.push({ ...chip, id })
    this.showChips(s)
    return id
  }

  /** As the server does: the message takes the chips, and all but the sticky ones go. */
  private takeChips(s: Session, text: string, withChips: boolean): string {
    if (!withChips || s.chips.length === 0) return text
    const sent = s.chips
    s.chips = sent.filter((chip) => chip.sticky)
    this.showChips(s)
    const full = withContext(sent, text)
    s.contexts.set(full, sent.map((chip) => `${chip.plugin}: ${chip.title}`))
    return full
  }

  /** The thread's chips, to each window on it that shows them. */
  private showChips(s: Session) {
    for (const c of s.clients) if (c.caps.includes("chips")) this.write(c, { type: "chips", session_id: s.info.session_id, chips: s.chips })
  }

  private emit(session: Session, event: Event) {
    session.seq++
    session.transcript.push(event)
    for (const c of session.clients) this.write(c, { type: "event", session_id: session.info.session_id, seq: session.seq, event })
  }

  private chats(cwd: string): (Chat & { transcript?: Event[] })[] {
    return (this.script.chats ?? []).map((chat) => ({ ...chat, cwd: chat.cwd.replace("$CWD", cwd) }))
  }

  private async handle(c: Connection, m: ClientMessage) {
    this.received.push(m)
    const late = this.slow.get(m.type)
    if (late) await sleep(late)
    if ((m.type as string).startsWith("debug.")) return this.error(c, m.id, "forbidden", "needs the debug capability")
    const refusal = this.refuse.get(m.type)
    if (refusal !== undefined) return this.error(c, m.id, this.refuseCode.get(m.type) ?? "internal", refusal)
    const session = "session_id" in m && m.session_id ? this.sessions.get(m.session_id) : undefined
    const needSession = () => {
      if (!session) this.error(c, m.id, "not_found", "no such session")
      return session
    }
    switch (m.type) {
      case "chats.list": {
        const chats = this.chats(m.cwd)
          .filter((chat) => m.scope === "all" || chat.cwd === m.cwd)
          .map(({ transcript: _, ...chat }) => chat)
        return this.ok(c, m.id, { chats })
      }
      case "session.open": {
        // As the server does: the thread by id, else the chat's, else a new one.
        if (session) return this.attach(c, m.id, session, m.full)
        const held = m.chat_id ? [...this.sessions.values()].find((x) => x.info.chat_id === m.chat_id) : undefined
        if (held) return this.attach(c, m.id, held)
        const stored = m.chat_id ? this.chats(m.cwd).find((chat) => chat.id === m.chat_id) : undefined
        if (m.chat_id && !stored) return this.error(c, m.id, "not_found", `no chat ${m.chat_id}`)
        if (this.missing.has(stored?.cwd ?? m.cwd)) return this.error(c, m.id, "bad_request", `${m.cwd} is not a folder`)
        // A thread's address, as a 0.6 server names it: the catalog's selection is under it.
        const id = threadAt(`s${this.epoch}-${this.nextId++}`)
        this.catalog.opened(id)
        const s: Session = {
          info: {
            session_id: id,
            rev: 0,
            title: stored?.name || stored?.title || "",
            pinned: stored?.pinned ?? false,
            ...(stored ? { chat_id: stored.id } : {}),
            cwd: stored?.cwd ?? m.cwd,
            model: this.script.model,
            mode: "default",
            busy: false,
            waiting: false,
            attached_clients: 0,
          },
          seq: 0,
          transcript: [...(stored?.transcript ?? [])],
          clients: new Set(),
          started: false,
          turn: 0,
          waiting: new Map(),
          queued: [],
          sends: new Map(),
          nextQueued: 1,
          chips: [],
          contexts: new Map(),
          held: false,
          pieces: new Map(this.startPieces.map((piece) => [`${piece.kind}:${piece.key}`, piece])),
          // As the server does: a new thread keeps the opening shell's variables; a held one keeps its own.
          ...(m.env ? { env: m.env } : {}),
        }
        this.sessions.set(id, s)
        return this.attach(c, m.id, s)
      }
      case "session.detach":
        if (!needSession()) return
        if (c.on === m.session_id) this.leave(c)
        return this.ok(c, m.id)
      case "session.close": {
        if (!needSession()) return
        const s = session!
        // Its turn ends with it: nothing more of it is sent, and nothing queued starts.
        s.turn++
        s.queued = []
        this.sessions.delete(m.session_id)
        for (const x of this.connections) if (x.on === m.session_id) x.on = undefined
        this.ok(c, m.id)
        // As the server does: the windows still on it hear it ended.
        s.seq++
        const ended: Event = { kind: "ended", reason: "the thread was closed" }
        for (const x of s.clients) if (x !== c) this.write(x, { type: "event", session_id: m.session_id, seq: s.seq, event: ended })
        return this.tell([], [m.session_id])
      }
      case "session.send": {
        if (!needSession()) return
        if (this.refuseSends > 0) {
          this.refuseSends--
          return this.error(c, m.id, "claude_failed", "the send was cut off")
        }
        const text = m.text
        if (this.script.refuseSend?.includes(m.text)) return this.error(c, m.id, "bad_request", "refused")
        const sendId = m.send_id
        if (sendId !== undefined) {
          // As the server does: an id (1 to 128 bytes) is sent at most once.
          const bytes = new TextEncoder().encode(sendId).length
          if (bytes === 0 || bytes > 128) return this.error(c, m.id, "bad_request", "a send_id is 1 to 128 bytes")
          const had = session!.sends.get(sendId)
          if (had) return this.ok(c, m.id, { send_id: sendId, state: had, duplicate: true })
        }
        if (session!.info.busy && session!.queued.length >= MAX_QUEUED) return this.error(c, m.id, "busy", `${MAX_QUEUED} messages wait already: send or withdraw one first`)
        if (session!.info.busy && queuedSize(m.text, (m.attachments ?? []).filter((a) => a.kind === "image")) > MAX_ITEM) {
          return this.error(c, m.id, "too_large", "the message is too long to queue (over 15 MiB with its images)")
        }
        if (sendId !== undefined && this.holdSends > 0) {
          this.holdSends--
          session!.sends.set(sendId, "sending")
          const reply: ServerMessage = { type: "ok", id: m.id, result: { send_id: sendId, state: "sending" } }
          const after = this.withReply.splice(0).map((event) => this.played(session!, event, c))
          this.deliver(c, [reply, ...after])
          return
        }
        const state: SendState = session!.info.busy ? "queued" : "accepted"
        if (sendId !== undefined) {
          session!.sends.set(sendId, state)
          if (state === "accepted") session!.turnSend = sendId
          // As the server does: the last 32 ids, but never a queued one or the running turn's.
          for (const [old, had] of [...session!.sends]) {
            if (session!.sends.size <= 32) break
            if (had !== "queued" && old !== session!.turnSend) session!.sends.delete(old)
          }
        } else if (!session!.info.busy) session!.turnSend = undefined
        this.ok(c, m.id, sendId === undefined ? {} : { send_id: sendId, state })
        // As the server does: the chips go with a message from a window
        // that shows them, not with a slash command.
        const withChips = (c.caps.includes("chips") ?? false) && !text.startsWith("/")
        // As the server does: a message sent during a turn waits for it to
        // end, and takes the chips only when it goes.
        if (session!.info.busy) {
          const attachments = (m.attachments ?? []).filter((a) => a.kind === "image")
          const images = attachments.length
          // As the server does: it goes ahead of the messages that wait.
          const waiting = session!.queued.findIndex((q) => q.waits)
          const item = { id: `q${session!.nextQueued++}`, rev: 1, text, ...(images > 0 ? { images } : {}), attachments, withChips, ...(sendId !== undefined ? { sendId } : {}) }
          session!.queued.splice(waiting < 0 ? session!.queued.length : waiting, 0, item)
          this.listQueue(session!)
          this.emit(session!, { kind: "notice", text: "Queued: this message is sent when the current turn ends.", level: "info" })
          return
        }
        return this.runTurn(session!, this.takeChips(session!, text, withChips), sendId)
      }
      case "session.queue": {
        if (!needSession()) return
        // As the server does: a change names the rev it saw.
        const s = session!
        const at = s.queued.findIndex((q) => q.id === m.item)
        if (at < 0) return this.error(c, m.id, "not_found", `no queued message ${m.item}: it was sent or withdrawn`)
        const item = s.queued[at]!
        if (item.rev !== m.rev) return this.error(c, m.id, "bad_request", `queued message ${m.item} changed (rev ${item.rev}, not ${m.rev}): look again`)
        const op = m.op
        if (op.kind === "get") return this.ok(c, m.id, { rev: item.rev, text: item.text, ...(item.attachments.length > 0 ? { attachments: item.attachments } : {}) })
        if (op.kind === "edit" && queuedSize(op.text, item.attachments) > MAX_ITEM) {
          return this.error(c, m.id, "too_large", "the message is too long to queue (over 15 MiB with its images)")
        }
        if (op.kind === "edit") s.queued[at] = { ...item, rev: item.rev + 1, text: op.text }
        else s.queued.splice(at, 1)
        // As the server does: a message taken back never went.
        if (op.kind === "withdraw" && item.sendId !== undefined && s.sends.has(item.sendId)) s.sends.set(item.sendId, "withdrawn")
        if (op.kind === "move") s.queued.splice(Math.min(op.to, s.queued.length), 0, item)
        if (op.kind === "send_now") {
          // As the server does: "send now" goes on with a paused queue.
          for (const q of s.queued) delete q.waits
          delete item.waits
          if (s.info.busy) {
            s.queued.unshift(item)
            this.emit(s, { kind: "notice", text: "It goes next: this CLI cannot take a message in the middle of a turn, so it is sent when this turn ends.", level: "info" })
          }
        }
        this.ok(c, m.id)
        this.listQueue(s)
        if (op.kind === "send_now" && !s.info.busy) {
          s.turnSend = item.sendId
          if (item.sendId !== undefined && s.sends.has(item.sendId)) s.sends.set(item.sendId, "accepted")
          void this.runTurn(s, this.takeChips(s, item.text, item.withChips), item.sendId)
        }
        return
      }
      case "session.seen": {
        if (!c.caps.includes("approvals.seen")) return this.error(c, m.id, "bad_request", "session.seen needs the approvals.seen capability")
        if (!needSession()) return
        return this.ok(c, m.id)
      }
      case "session.chip_remove": {
        if (!c.caps.includes("chips")) return this.error(c, m.id, "bad_request", "session.chip_remove needs the chips capability")
        if (!needSession()) return
        const s = session!
        if (!s.chips.some((chip) => chip.id === m.chip)) return this.error(c, m.id, "not_found", `no chip ${m.chip}`)
        s.chips = s.chips.filter((chip) => chip.id !== m.chip)
        this.ok(c, m.id)
        return this.showChips(s)
      }
      case "session.approve":
      case "session.answer": {
        if (!needSession()) return
        const waiter = session!.waiting.get(m.request_id)
        if (!waiter) return this.error(c, m.id, "not_found", "nothing waits for that")
        session!.waiting.delete(m.request_id)
        this.ok(c, m.id)
        // As the server does: an answered ask leaves the transcript, and every window hears it.
        session!.transcript = session!.transcript.filter(
          (e) => !((e.kind === "approval_needed" || e.kind === "question") && e.request_id === m.request_id),
        )
        this.emit(session!, { kind: "approval_resolved", request_id: m.request_id })
        waiter(m)
        // As the server does: the held interrupt goes at its next look
        // (ASK_POLL), after the answer, so the approved tool may run first.
        if (session!.held && session!.waiting.size === 0) {
          const s = session!
          const turn = s.turn
          setTimeout(() => {
            if (s.turn === turn && s.held && s.waiting.size === 0 && s.info.busy) this.endTurn(s, true)
          }, ASK_POLL_MS)
        }
        return
      }
      case "session.interrupt":
        if (!needSession()) return
        this.ok(c, m.id)
        if (session!.waiting.size > 0) {
          session!.held = true
          this.emit(session!, { kind: "notice", text: "The interrupt waits for the open approval or question: it goes once that is answered.", level: "info" })
        } else if (session!.info.busy) {
          // As the server does: Esc means stop, so the queued messages wait.
          if (session!.queued.length > 0) {
            for (const q of session!.queued) q.waits = true
            this.listQueue(session!)
            this.emit(session!, { kind: "notice", text: "Stopped: the queued messages wait. Send one now to go on.", level: "info" })
          }
          this.endTurn(session!, true)
        }
        return
      case "session.set_model":
      case "session.set_mode":
        if (!needSession()) return
        if (m.type === "session.set_model") session!.info.model = m.model
        else session!.info.mode = m.mode
        this.ok(c, m.id)
        return this.status(session!)
      case "session.agent": {
        if (!needSession()) return
        const agent = [...session!.transcript].reverse().find((e) => e.kind === "agent" && e.agent.id === m.agent_id)
        if (!agent || agent.kind !== "agent") return this.error(c, m.id, "not_found", "no such agent")
        const events = session!.transcript.flatMap((e) => (e.kind === "agent_event" && e.agent_id === m.agent_id ? [e.event] : []))
        return this.ok(c, m.id, { agent: agent.agent, events, next: events.length })
      }
      case "sessions.list":
        return this.ok(c, m.id, { sessions: [...this.sessions.values()].map((s) => s.info) })
      case "commands.list": {
        if (this.script.busyLists) {
          this.script.busyLists--
          return this.error(c, m.id, "busy", "the plugins did not list their commands in time")
        }
        const commands = [...BUILTINS, ...(this.script.commands ?? [])]
        // As h7-server for a client without commands.claude (this TUI): Claude's row keeps its own name and does not run.
        return this.ok(c, m.id, { commands: commands.map(({ sends, ...row }) => (sends === undefined ? row : { ...row, name: sends, runs: false })) })
      }
      case "command.run":
        if (this.refuseCommands > 0) {
          this.refuseCommands--
          return this.error(c, m.id, "busy", `/${m.name} got no answer from the plugins in time; try again`)
        }
        if (this.script.runDelay) await sleep(this.script.runDelay)
        if (this.script.busy?.includes(m.name)) return this.error(c, m.id, "busy", `/${m.name} got no answer from the plugins in time; try again`)
        return this.ok(c, m.id, { handled: await this.command(c, m.name, m.args, session) })
      case "ui.reply": {
        const resolve = this.picks.get(m.ui_id)
        this.picks.delete(m.ui_id)
        this.ok(c, m.id)
        return resolve?.(m.value)
      }
      case "ui.form.reply":
        return this.ok(c, m.id)
      case "ui.load":
        return this.ok(c, m.id, { pieces: (this.script.ui ?? []).map((piece, i) => ({ ui_id: `l${i}`, piece })) })
      case "ui.key": {
        this.keys.push(m)
        const shown = this.script.keys?.[m.view ? `${m.view}:${m.key}` : m.key]
        for (const piece of shown ?? []) {
          this.write(c, { type: "ui", ui_id: `k${this.keys.length}`, ...(m.session_id ? { session_id: m.session_id } : {}), piece })
        }
        return this.ok(c, m.id, { handled: shown !== undefined })
      }
      case "view.event":
      case "view.resync":
      case "view.size": {
        // As the server does: a view request needs the capability.
        if (!c.caps.includes("view")) return this.error(c, m.id, "bad_request", "needs the view capability")
        // A window is its connection: `hello_ok.conn`.
        if (m.type === "view.size") return m.window === c.id ? this.ok(c, m.id, {}) : this.error(c, m.id, "not_found", `no window ${m.window}`)
        const shown = c.views?.get(m.view)
        if (!shown) return this.error(c, m.id, "not_found", `no view ${m.view}`)
        // As h7-server: the `ok`, then the view mounted again at its rev; an event does nothing on a segment.
        this.ok(c, m.id, {})
        if (m.type === "view.resync") this.write(c, shown)
        return
      }
      case "window.state":
        if (!c.caps.includes("window.state")) return this.error(c, m.id, "bad_request", "needs the window.state capability")
        // A window is its connection: `hello_ok.conn`, as for `view.size`.
        if (m.window !== c.id) return this.error(c, m.id, "not_found", `no window ${m.window}`)
        return this.ok(c, m.id)
      case "clipboard.reply":
        if (!c.caps.includes("clipboard")) return this.error(c, m.id, "bad_request", "needs the clipboard capability")
        // As the server does: only the window asked answers, once.
        if (this.clipboardAsked.get(m.req) !== c) return this.error(c, m.id, "not_found", `no clipboard request ${m.req}`)
        this.clipboardAsked.delete(m.req)
        return this.ok(c, m.id)
      case "backends.list":
        return this.ok(c, m.id, { backends: [{ id: "claude", name: "Claude Code", enabled: true, experimental: false }] })
      case "server.update_ready":
        this.updateWaits = { by: c, version: m.version }
        this.updateReady(m.version)
        return this.ok(c, m.id)
      case "server.stop":
        // As the server does: every window hears it stops on purpose.
        for (const x of this.connections) this.write(x, { type: "server_stopping" })
        this.ok(c, m.id)
        await this.close()
        return this.onStop?.()
    }
  }

  /**
   * Puts `c` on `s`, as the server does: it leaves the thread it was on
   * (which ends if nobody used it), then gets the reply and the thread's
   * status and panel pieces. On it already: the reply alone, with no
   * transcript, unless `full`. `after`, given before the reply goes, is
   * written in the same chunk right after it (a test's live events).
   */
  private attach(c: Connection, id: number, s: Session, full = false) {
    const on = c.on === s.info.session_id
    const again = on && !full
    const left = on ? undefined : c.on
    if (!on) {
      c.on = s.info.session_id
      s.clients.add(c)
      s.info = { ...s.info, attached_clients: s.clients.size, rev: (s.info.rev ?? 0) + 1 }
    }
    // As the server does: the reply and the session's pieces leave together,
    // so a client reads them in one chunk.
    const transcript = again ? [] : [...s.transcript]
    const lines: ServerMessage[] = [{ type: "ok", id, result: { session: s.info, transcript, more: false, seq: s.seq } }]
    if (!again) {
      for (const piece of s.pieces.values()) {
        lines.push({ type: "ui", ui_id: `ui-${this.nextId++}`, session_id: s.info.session_id, piece })
      }
    }
    if (c.caps.includes("chips")) lines.push({ type: "chips", session_id: s.info.session_id, chips: s.chips })
    lines.push(...(this.after.shift() ?? []).map((event) => this.played(s, event, c)))
    this.deliver(c, lines.map((line) => this.viewed(line)))
    if (!on) this.tell([s.info])
    // After the reply, as the server does.
    if (left !== undefined) this.leave(c, left)
  }

  /** Takes `c` off its thread (or `from`); the thread ends if it was its last window and nobody used it. True if it ended. */
  private leave(c: Connection, from = c.on): boolean {
    const s = from === undefined ? undefined : this.sessions.get(from)
    if (c.on === from) c.on = undefined
    if (!s || !s.clients.delete(c)) return false
    const used = s.info.chat_id !== undefined || s.info.busy || s.info.waiting || s.transcript.some((e) => e.kind === "user")
    if (s.clients.size === 0 && !used) {
      this.sessions.delete(s.info.session_id)
      this.tell([], [s.info.session_id])
      return true
    }
    this.update(s, { attached_clients: s.clients.size })
    return false
  }

  /** Plays `event` in `s` for its transcript and its clients but `to`; the message, for `to`. */
  private played(s: Session, event: Event, to: Connection): ServerMessage {
    s.seq++
    s.transcript.push(event)
    const message: ServerMessage = { type: "event", session_id: s.info.session_id, seq: s.seq, event }
    for (const x of s.clients) if (x !== to) this.write(x, message)
    return message
  }

  /** A status or panel piece: kept for later clients and sent to all the session's clients. */
  private sessionPiece(s: Session, piece: Extract<UiPiece, { kind: "status" | "panel" }>) {
    s.pieces.set(`${piece.kind}:${piece.key}`, piece)
    const message: ServerMessage = { type: "ui", ui_id: `ui-${this.nextId++}`, session_id: s.info.session_id, piece }
    for (const client of s.clients) this.write(client, message)
  }

  private status(s: Session) {
    this.emit(s, { kind: "status", model: s.info.model, mode: s.info.mode, busy: s.info.busy })
  }

  /** What `builtin.luau` and the demo scripts would do. */
  private async command(c: Connection, name: string, args: string, session: Session | undefined): Promise<boolean> {
    const notice = (text: string) => this.ui({ kind: "notice", text, level: "info" })
    const action = (name: "resume" | "help" | "quit" | "clear_screen") => this.ui({ kind: "action", name })
    switch (name) {
      case "clear":
        action("clear_screen")
        return true
      case "resume":
      case "help":
      case "quit":
        action(name)
        return true
      case "version":
        notice("h7 0.1.0-mock")
        return true
      case "plugin":
        notice(args ? `/plugin ${args}: not in the mock` : "no plugins installed")
        return true
      case "model":
      case "mode":
        if (!session) return true
        if (!args) notice(name === "model" ? `model: ${session.info.model ?? "the default"}` : `permission mode: ${session.info.mode}`)
        else {
          if (name === "model") session.info.model = args
          else session.info.mode = args
          this.status(session)
        }
        return true
      case "rename":
      case "pin":
      case "unpin":
        notice(session?.info.chat_id ? `${name}: done` : "send a message first: the chat has no id yet")
        return true
      case "hello":
        notice("Hello from hello.luau")
        return true
      case "info": {
        // As the server's /info, in short: the thread, its folder, then what it kept.
        if (!session) {
          notice("/info: no thread yet")
          return true
        }
        notice(`thread ${session.info.session_id} · chat ${session.info.chat_id ?? "none yet"}`)
        notice(`folder: ${session.info.cwd}`)
        const kept = Object.keys(session.env ?? {}).filter((k) => k.toUpperCase() !== "PATH")
        if (!session.env) notice("environment: the server's (no shell's was kept)")
        else if (kept.length > 0) notice(`kept: ${kept.join(", ")}`)
        return true
      }
      case "pick": {
        const options = [{ label: "Apple", description: "crisp" }, { label: "Banana" }, { label: "Cherry", description: "small", current: true }]
        const id = this.ui({ kind: "pick", title: "Pick a fruit", options })
        this.picks.set(id, (value) => {
          const label = typeof value === "number" ? options[value]?.label : undefined
          notice(label ? `you picked ${label}` : "nothing picked")
        })
        return true
      }
      case "status": {
        const on = !this.segments.delete("demo")
        if (on) this.segments.add("demo")
        const piece = { kind: "status" as const, key: "demo", text: on ? "demo on" : "", style: { fg: "green" as const } }
        if (session) this.sessionPiece(session, piece)
        else this.ui(piece)
        return true
      }
      case "panel": {
        const on = !this.segments.delete("panel")
        if (on) this.segments.add("panel")
        const lines = on ? [[{ text: "build " }, { text: "passing", style: { fg: "green" as const, bold: true } }], [{ text: "3 tests", style: { dim: true } }]] : []
        const piece = { kind: "panel" as const, key: "demo", title: "CI", lines }
        if (session) this.sessionPiece(session, piece)
        else this.ui(piece)
        return true
      }
      default:
        return false
    }
  }

  private turnFor(text: string): Turn | undefined {
    const turns = this.script.turns
    return turns.find((t) => t.match !== undefined && new RegExp(t.match, "i").test(text)) ?? turns.find((t) => t.match === undefined)
  }

  private async runTurn(s: Session, text: string, sendId?: string) {
    const turn = ++s.turn
    const wasBusy = s.info.busy
    s.info.busy = true
    const context = s.contexts.get(text)
    s.contexts.delete(text)
    this.emit(s, { kind: "user", text, ...(sendId !== undefined ? { send_id: sendId } : {}), ...(context ? { context } : {}) })
    // As the server does: a turn ran, so the one a crash cut short is behind it.
    if (s.info.interrupted) this.update(s, { interrupted: undefined })
    // As the server does: before a name, the first message is the title.
    // Busy is in a record of its own rev: one that said idle is not left standing.
    const typed = userItem(text, context ?? []).text
    if (!s.info.title) this.update(s, { title: typed.split("\n").find((l) => l.trim())?.trim() ?? "" })
    else if (!wasBusy) this.update(s, {})
    this.status(s)
    if (!s.started) {
      s.started = true
      s.info.chat_id ??= `chat-${s.info.session_id}`
      this.emit(s, {
        kind: "started",
        session_id: s.info.chat_id,
        model: s.info.model ?? "claude",
        cwd: s.info.cwd,
        tools: [],
        mcp_servers: [],
        slash_commands: [],
      })
    }
    const started = Date.now()
    const play = async (steps: Step[]): Promise<boolean> => {
      for (const step of steps) {
        if (s.turn !== turn) return false
        if ("delay" in step) {
          await sleep(step.delay)
          continue
        }
        await sleep(this.options.stepDelay ?? 0)
        if (s.turn !== turn) return false
        let event = step.event
        // Agent times in a script count from the turn's start.
        if (event.kind === "agent" && event.agent.started_at < 1e12) {
          const at = (ms: number) => started + ms
          event = { ...event, agent: { ...event.agent, started_at: at(event.agent.started_at), ended_at: event.agent.ended_at === undefined ? undefined : at(event.agent.ended_at) } }
        }
        this.emit(s, event)
        if (event.kind === "approval_needed" || event.kind === "question") {
          const asked = new Promise<ClientMessage>((resolve) => s.waiting.set(event.request_id, resolve))
          // What it asks, as the server says it: `Tool arg`, or the first question.
          const asks = event.kind === "question" ? event.questions[0]?.question : `${event.tool} ${mockArg(event.input)}`.trim()
          this.update(s, { waiting: true, asks: asks?.slice(0, 80) })
          const reply = await asked
          this.update(s, { waiting: s.waiting.size > 0, asks: s.waiting.size > 0 ? s.info.asks : undefined })
          if (s.turn !== turn) return false
          if (reply.type === "session.approve" && reply.decision === "deny") {
            await play(step.denied ?? [{ event: { kind: "text", text: "OK, I won't." } }])
            return false
          }
        }
      }
      return true
    }
    const steps = this.turnFor(text)?.steps ?? [{ event: { kind: "text", text: "(no scripted reply)" } }]
    const cwd = JSON.stringify(s.info.cwd).slice(1, -1)
    await play(JSON.parse(JSON.stringify(steps).replaceAll("$CWD", cwd)) as Step[])
    if (s.turn === turn) this.endTurn(s, false)
  }

  private endTurn(s: Session, interrupted: boolean) {
    s.turn++
    s.held = false
    for (const request_id of s.waiting.keys()) this.emit(s, { kind: "approval_cancelled", request_id })
    if (s.waiting.size > 0) {
      s.waiting.clear()
      this.update(s, { waiting: false })
    }
    if (interrupted) this.emit(s, { kind: "notice", text: "interrupted", level: "info" })
    this.emit(s, { kind: "turn_ended", usage: {}, cost_usd: 0.01, duration_ms: 1200, context_used: 8000, context_window: 200000 })
    s.info.busy = false
    this.status(s)
    // The next queued message, as the server sends it once a turn ends.
    const next = s.queued[0]?.waits ? undefined : s.queued.shift()
    s.turnSend = next?.sendId
    if (next !== undefined) {
      // As the server does: a queued message the queue sends is accepted.
      if (next.sendId !== undefined && s.sends.has(next.sendId)) s.sends.set(next.sendId, "accepted")
      // Busy again in the record that drops it from the queue: no rev says both.
      s.info.busy = true
      this.listQueue(s)
      void this.runTurn(s, this.takeChips(s, next.text, next.withChips), next.sendId)
    } else {
      // Idle, at a higher rev than any that said busy.
      this.update(s, { busy: false })
    }
  }
}

/** A tool input's main argument, roughly as the server's `action` gives it. */
function mockArg(input: unknown): string {
  if (typeof input !== "object" || input === null) return ""
  const fields = input as Record<string, unknown>
  const arg = fields.command ?? fields.file_path ?? fields.pattern ?? fields.path ?? ""
  return typeof arg === "string" ? arg.split("\n")[0]! : ""
}
