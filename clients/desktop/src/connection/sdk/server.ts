// The page's link over H7 0.6.0 (spec 9.4): the gateway's replica and logs
// through @h7/client, other requests through the service ports. It serves
// the app the same requests and messages as the 0.5 link (src/protocol.ts),
// as the TUI's SdkServer does (clients/tui/src/connection/sdk/server.ts,
// whose rules these are).

import {
  type AnswerResult,
  answerPrompt,
  type Changes,
  type ClientWarning,
  H7Error,
  type H7Client,
  type LinkStatus,
  type LogSub,
  PROTOWIRE_VERSION,
  type ReplicaNode,
  serverText,
  type TreeSub,
} from "@h7/client"

import type { Command, Event, SessionInfo, SessionResult, Source } from "../../protocol"
import type { Attached, ChatsChangedMessage, EventMessage, Request, Results, SessionsChangedMessage, UiMessage, ViewMessage } from "../client"
import { ServerError } from "../client"
import type { ServerLink } from "../link"
import { PageCatalog } from "./catalog"
import { toServerError } from "./errors"
import { agentInfo, type Known, noticePiece, promptPiece, sessionInfo, threadOf, toRecord } from "./model"
import type { CatalogPick, Decoders, Ports } from "./types"

/** Where the window's nodes live (Plan 8 tree.toml, Plan 10 plugin nodes). */
export const TREE_PATTERNS: readonly string[] = ["thread/**", "client/**", "plugin/**", "notice/**"]
/**
 * The catalog's tree: the SDK Catalog reads `catalog/**` and each thread's
 * `selection/current` from one replica, so it takes the node's whole tree.
 */
export const CATALOG_PATTERN = "**"
export const OPEN_TIMEOUT_MS = 10_000
export const WAITING_UI = "h7:waiting"
const TYPING_MS = 2_000
/**
 * How long a request that was on its way when the connection dropped waits
 * for its answer once the connection is back. An unacked call goes again
 * and is answered at once; one the server took and then lost (it stopped,
 * or crashed) is never answered, so it fails here instead of hanging.
 */
export const ANSWER_AFTER_BACK_MS = 15_000

/** `/model`: no server command, the page's; typed, it opens the model list as the button does. */
const MODEL_COMMAND: Command = { name: "model", description: "Choose the thread's model and effort", source: "h7", runs: true }

/**
 * Requests that only inform the server: nothing in 0.6.0 needs them yet.
 * 0.6.0 has no plugin views (the parity design draws the catalog
 * instead), so `view.size` and `view.resync` have nothing to change.
 */
const INFORMS = new Set(["view.size", "view.resync", "clipboard.reply"])

/**
 * What the App may use: presence reports (`window.state`, `view`), tool
 * output as appended text (`output.delta`, what ports.onDelta gives) and
 * `session.seen` (`approvals.seen`).
 */
const CAPS = ["window.state", "view", "output.delta", "approvals.seen"]

/** A thread's log this window follows. */
interface Open {
  log: LogSub
  seq: number
  /** The open answered (the log went live). */
  answered: boolean
  /** Another `session.open` of the thread while this one waits: the same answer. */
  join: (attached?: Attached) => Promise<SessionResult>
  /** Closes the log; an open still waiting fails with `why`. */
  stop: (why: string) => void
}

export interface SdkServerOptions {
  /** How long `session.open` waits for the thread's log to go live (default OPEN_TIMEOUT_MS). */
  openTimeoutMs?: number
  /** How long a request on its way at a loss waits once the connection is back (default ANSWER_AFTER_BACK_MS). */
  answerAfterBackMs?: number
}

/** A catalog command's source as the page's `/` menu tells them apart: H7's own run on the server. */
function sourceOf(source: string): Source {
  if (source === "builtin") return "h7"
  if (source === "skill" || source.startsWith("skill:")) return "skill"
  if (source === "plugin" || source.startsWith("plugin:")) return "plugin"
  return "claude"
}

export class SdkServer implements ServerLink {
  readonly caps: string[] = [...CAPS]
  /** The core asks in a system dialog before what lasts (src-tauri/src/wire/lasting.rs), as on 0.5. */
  readonly dialogs = true
  /** The server's prompts that are not a thread's ask are drawn as they are. */
  readonly serverPrompts = true
  /** This window's id: views mount in window 0. */
  readonly conn = 0
  /** ProtoWire's version: the app shows it with the server's. */
  readonly protocol = PROTOWIRE_VERSION
  /** Counts the connections: each one back is a new one. */
  epoch = 1
  private readonly trees: TreeSub[]
  private readonly catalogTree: TreeSub
  /** The server's lists (models, options, commands, settings) and the threads' selections. */
  readonly catalog: PageCatalog
  private readonly events = new Set<(m: EventMessage) => void>()
  private readonly uis = new Set<(m: UiMessage) => void>()
  private readonly sessionsFns = new Set<(m: SessionsChangedMessage) => void>()
  private readonly lostFns = new Set<(stopped: boolean) => void>()
  private readonly backFns = new Set<() => void>()
  private readonly goneFns = new Set<(e: Error) => void>()
  private readonly open = new Map<string, Open>()
  /** The thread whose open answered last: the one this window shows. */
  private shown: string | undefined
  /** close() was called. */
  private closed = false
  /** Counts `session.detach` and `session.close`; closedAt keeps the count at each thread's last one. */
  private closes = 0
  private readonly closedAt = new Map<string, number>()
  /** Subscriptions whose refusal was told once already. */
  private readonly treeFailed = new Set<string>()
  /** The catalog warnings shown, by notice id: each once. */
  private readonly catalogWarnings = new Set<string>()
  private readonly openTimeoutMs: number
  private readonly answerAfterBackMs: number
  private readonly revs = new Map<string, number>()
  private readonly prompts = new Set<string>()
  private readonly notices = new Set<string>()
  private readonly stops: (() => void)[] = []
  /** connect() resolved, so the link is up when this is made. */
  private status: LinkStatus = "up"
  private wasDown = false
  /** This window asked `server.stop`: the next loss is a stop. */
  private stopping = false
  /** The waiting count last shown; 0 when none is. */
  private waitingShown = 0
  /** The terminal's focus as last reported; a report with only `idle_ms` keeps it. */
  private focused = true
  /** Each thread's folder, which its Thread node does not carry: from threads this window made, else read once from the thread's first entry. */
  private readonly folders = new Map<string, string>()
  private readonly asked = new Set<string>()
  /** Sends whose user row has not come back yet, oldest first, by thread: the row takes the send's id, so the page drops its dimmed copy. */
  private readonly sent = new Map<string, { text: string; sendId: string }[]>()
  /** Requests on their way: a loss gives each a deadline once the connection is back. */
  private readonly pending = new Set<{ fail: (e: Error) => void; timer?: ReturnType<typeof setTimeout> }>()

  constructor(
    private readonly client: H7Client,
    private readonly ports: Ports,
    private readonly decoders: Decoders,
    options: SdkServerOptions = {},
  ) {
    this.openTimeoutMs = options.openTimeoutMs ?? OPEN_TIMEOUT_MS
    this.answerAfterBackMs = options.answerAfterBackMs ?? ANSWER_AFTER_BACK_MS
    this.trees = TREE_PATTERNS.map((p) => client.tree(p))
    this.catalogTree = client.tree(CATALOG_PATTERN)
    // The catalog warns, in its tree's Warnings, of an Option kind, a choice
    // or a node this client does not know (design section 4): each shows once.
    this.catalog = new PageCatalog(this.catalogTree.replica, this.catalogTree.warnings)
    for (const t of this.trees) {
      this.stops.push(t.replica.changed.connect((c) => this.treeChanged(c)))
      this.stops.push(t.failed.connect((e) => this.treeRefused(t.pattern, e)))
    }
    // A refused catalog leaves the pickers and the `/` menu empty: it says so, as the other trees do.
    this.stops.push(this.catalogTree.failed.connect((e) => this.treeRefused(CATALOG_PATTERN, e)))
    this.stops.push(this.catalogTree.warnings.connect((w) => this.catalogWarned(w)))
    // A thread's mode is its catalog selection: the thread's record changes with it.
    this.stops.push(this.catalogTree.replica.changed.connect((c) => this.selectionChanged(c)))
    this.stops.push(client.waiting.connect((n) => this.waitingChanged(n)))
    this.stops.push(
      ports.onDelta((d) => {
        const event: Event =
          d.kind === "tool_output" ? { kind: "tool_output", id: d.id ?? "", text: d.text } : { kind: d.kind === "text" ? "text_delta" : "thinking_delta", text: d.text }
        this.emit({ type: "event", session_id: d.thread, seq: this.open.get(d.thread)?.seq ?? 0, event })
      }),
    )
    this.stops.push(client.status.connect((s) => this.statusChanged(s)))
    this.stops.push(
      client.gone.connect((e) => {
        for (const fn of this.goneFns) fn(e)
      }),
    )
  }

  /** The catalog changed: a list or a thread's selection. */
  onCatalog(handler: () => void): void {
    this.stops.push(this.catalogTree.replica.changed.connect(() => handler()))
  }

  /** catalog.select: a pick from the catalog's lists for `thread`. */
  select(thread: string, pick: CatalogPick): Promise<void> {
    return this.ports.select({ thread, ...this.catalog.named(thread, pick) })
  }

  /** catalog.set: a setting's value. */
  set(id: string, value: string): Promise<void> {
    return this.ports.set(id, value)
  }

  get up(): boolean {
    return this.status === "up"
  }

  get serverVersion(): string {
    return this.client.info.serverVersion
  }

  onEvent(handler: (message: EventMessage) => void): void {
    this.events.add(handler)
  }

  onUi(handler: (message: UiMessage) => void): void {
    this.uis.add(handler)
  }

  onSessions(handler: (message: SessionsChangedMessage) => void): void {
    this.sessionsFns.add(handler)
  }

  /** 0.6.0 keeps no chats apart from threads: nothing is said of them. */
  onChats(_handler: (message: ChatsChangedMessage) => void): void {}

  /** A plugin does not describe UI in 0.6.0 (spec 9.3): no views come. */
  onView(_handler: (message: ViewMessage) => void): void {}

  onLost(handler: (stopped: boolean) => void): void {
    this.lostFns.add(handler)
  }

  onBack(handler: () => void): void {
    this.backFns.add(handler)
  }

  onGone(handler: (error: Error) => void): void {
    this.goneFns.add(handler)
  }

  close(): void {
    this.closed = true
    for (const s of this.stops.splice(0)) s()
    for (const o of this.open.values()) o.stop("the window closed")
    this.open.clear()
    this.shown = undefined
    for (const t of this.trees) t.close()
    this.catalog.dispose()
    this.catalogTree.close()
    void this.client.close()
  }

  async request<R extends Request>(request: R, attached?: Attached): Promise<Results[R["type"]]> {
    // Settled by the answer, or failed by the deadline after a loss (see ANSWER_AFTER_BACK_MS).
    let entry!: { fail: (e: Error) => void; timer?: ReturnType<typeof setTimeout> }
    const lost = new Promise<never>((_, reject) => {
      entry = { fail: reject }
    })
    this.pending.add(entry)
    try {
      return (await Promise.race([this.handle(request, attached), lost])) as Results[R["type"]]
    } catch (e) {
      throw toServerError(e)
    } finally {
      if (entry.timer !== undefined) clearTimeout(entry.timer)
      this.pending.delete(entry)
    }
  }

  private async handle(r: Request, attached?: Attached): Promise<unknown> {
    const p = this.ports
    switch (r.type) {
      case "chats.list":
        return { chats: await p.listChats(r.cwd, r.scope) }
      case "session.open":
        return this.openSession(r, attached)
      case "session.detach":
      case "session.close": {
        // An open of the thread still on its way fails (see openSession).
        this.closedAt.set(r.session_id, ++this.closes)
        this.drop(r.session_id, `${r.session_id} was closed while it opened`)
        await (r.type === "session.detach" ? p.detach(r.session_id) : p.close(r.session_id))
        return {}
      }
      case "session.send":
        return this.send(r)
      case "session.chip_remove":
        return p.chipRemove(r.session_id, r.chip).then(() => ({}))
      case "session.approve":
        return p
          .approve({
            thread: r.session_id,
            requestId: r.request_id,
            decision: r.decision,
            ...(r.input === undefined ? {} : { input: r.input }),
            ...(r.reason ? { reason: r.reason } : {}),
            ...(r.scope ? { scope: r.scope } : {}),
          })
          .then(() => ({}))
      case "session.seen":
        return p.seen(r.session_id, r.request_id).then(() => ({}))
      case "session.answer":
        return p.answer(r.session_id, r.request_id, r.answers).then(() => ({}))
      case "session.interrupt":
        return p.interrupt(r.session_id).then(() => ({}))
      case "session.queue":
        return p.queue(r.session_id, r.item, r.rev, r.op)
      case "session.agent": {
        const node = this.node(`${r.session_id}/agent/${r.agent_id}`)
        if (!node) throw new ServerError("not_found", `no agent ${r.agent_id}`)
        return { agent: agentInfo(node, 1), events: [], more: false, next: 0 }
      }
      case "sessions.list":
        return { sessions: this.sessions() }
      case "commands.list":
        return { commands: this.commands(r.session_id) }
      case "command.run":
        return p.runCommand({ cwd: r.cwd, name: r.name, args: r.args, ...(r.session_id ? { thread: r.session_id } : {}) })
      case "ui.reply": {
        if (r.value === null) return {}
        return this.replyPrompt(r.ui_id, r.value)
      }
      case "server.stop":
        this.stopping = true
        try {
          await p.stop()
        } catch (e) {
          // Not stopped: the next loss is not one this window asked for.
          this.stopping = false
          throw e
        }
        return {}
      case "view.event":
        return p.viewEvent({ view: r.view, node: r.node, event: r.event, rev: r.rev, ...(r.value === undefined ? {} : { value: r.value }) })
      case "window.state": {
        this.focused = r.focused ?? this.focused
        const focus = this.focused ? this.focus() : undefined
        const typing = this.focused && r.idle_ms !== undefined && r.idle_ms < TYPING_MS
        this.client.presence({ typing, name: this.client.address.id ?? "", ...(focus ? { focus } : {}) })
        return {}
      }
      default:
        if (INFORMS.has(r.type)) return {}
        throw new ServerError("unavailable", `${r.type} is not in H7 0.6.0`)
    }
  }

  /**
   * The catalog's commands, in its order, as the `/` menu lists them. One
   * entry of each name runs (the others are shadowed): a built-in, which
   * the server runs (commands.run takes it first), else the first listed.
   */
  private commands(thread: string | undefined): Command[] {
    const listed = this.catalog.commands(thread ? { where: thread } : {})
    const winner = new Map<string, (typeof listed)[number]>()
    for (const c of listed) {
      const had = winner.get(c.name)
      if (!had || (c.source === "builtin" && had.source !== "builtin")) winner.set(c.name, c)
    }
    const out: Command[] = listed.map((c) => ({
      name: c.name,
      description: c.description,
      source: sourceOf(c.source),
      ...(c.argsHint ? { detail: c.argsHint } : {}),
      runs: winner.get(c.name) === c,
    }))
    // The page's own: it opens the catalog's model list, as the button does (src/state/sends.ts).
    if (!winner.has(MODEL_COMMAND.name)) out.push({ ...MODEL_COMMAND })
    return out
  }

  /** What a thread's node does not say: its folder (asked for once when not known) and its mode. */
  private known(thread: string): Known {
    const cwd = this.folders.get(thread)
    if (cwd === undefined) this.learnFolder(thread)
    const mode = this.modeOf(thread)
    return { ...(cwd === undefined ? {} : { cwd }), ...(mode === undefined ? {} : { mode }) }
  }

  /** The thread's mode, as its catalog selection has it (else the mode Option's default). */
  private modeOf(thread: string): string | undefined {
    const option = this.catalog.effortOptions(thread).find((o) => o.id === "mode")
    const value = option?.value ?? option?.default
    return typeof value === "string" && value !== "" ? value : undefined
  }

  /** Reads a thread's folder from its first entry, once; the thread's record then says it. */
  private learnFolder(thread: string): void {
    if (this.asked.has(thread) || !this.ports.folder) return
    this.asked.add(thread)
    void this.ports.folder(thread).then(
      (cwd) => {
        if (cwd === undefined || this.closed) return
        this.folders.set(thread, cwd)
        this.threadChanged(thread)
      },
      // Unreadable now: asked again the next time its record is made.
      () => this.asked.delete(thread),
    )
  }

  /** Tells the App a thread's record changed, when its node is known. */
  private threadChanged(thread: string): void {
    const node = this.node(thread)
    if (!node || node.type !== "Thread") return
    const rev = (this.revs.get(thread) ?? 0) + 1
    this.revs.set(thread, rev)
    const msg: SessionsChangedMessage = { type: "sessions_changed", sessions: [sessionInfo(node, rev, this.attachedTo(thread), this.known(thread))] }
    for (const fn of this.sessionsFns) fn(msg)
  }

  /** A selection changed in the catalog: its thread's mode may have. */
  private selectionChanged(c: Changes): void {
    const threads = new Set<string>()
    for (const address of c.changed) {
      const thread = threadOf(address)
      if (thread && address !== thread) threads.add(thread)
    }
    for (const thread of threads) this.threadChanged(thread)
  }

  /** Sends a message. Its id waits for its user row; a send that failed has none coming, so a later one with the same words must not get its id. */
  private async send(r: Extract<Request, { type: "session.send" }>): Promise<Results["session.send"]> {
    const { session_id: thread, text, send_id: sendId } = r
    const mine = sendId ? { text, sendId } : undefined
    if (mine) this.sent.set(thread, [...(this.sent.get(thread) ?? []), mine])
    try {
      return await this.ports.send({ thread, text, attachments: r.attachments ?? [], ...(sendId ? { sendId } : {}), ...(r.steer ? { steer: true } : {}) })
    } catch (e) {
      const left = (this.sent.get(thread) ?? []).filter((s) => s !== mine)
      if (left.length > 0) this.sent.set(thread, left)
      else this.sent.delete(thread)
      throw e
    }
  }

  /** A user row of a send of this window's carries the send's id: the page then drops its dimmed copy. */
  private stamp(thread: string, event: Event): Event {
    if (event.kind !== "user" || event.send_id !== undefined) return event
    const sends = this.sent.get(thread)
    const at = sends?.findIndex((s) => s.text === event.text) ?? -1
    if (!sends || at < 0) return event
    const [{ sendId }] = sends.splice(at, 1) as [{ text: string; sendId: string }]
    if (sends.length === 0) this.sent.delete(thread)
    return { ...event, send_id: sendId }
  }

  /** The thread this window shows: the one whose open answered last. */
  private focus(): string | undefined {
    return this.shown
  }

  /** Stops following a thread's log; an open of it still waiting fails with `why`. */
  private drop(thread: string, why: string): void {
    this.open.get(thread)?.stop(why)
    this.open.delete(thread)
    if (this.shown === thread) this.shown = undefined
  }

  /**
   * `full` is not needed: every answer carries the whole transcript, as
   * the log comes again from #1 on each open.
   */
  private async openSession(r: Extract<Request, { type: "session.open" }>, attached?: Attached): Promise<SessionResult> {
    const start = this.closes
    const { thread } = await this.ports.open({
      cwd: r.cwd,
      ...(r.session_id ? { thread: r.session_id } : {}),
      ...(r.chat_id ? { chatId: r.chat_id } : {}),
      ...(r.env ? { env: r.env } : {}),
    })
    // A thread made just now is in the folder it was made in.
    if (!r.session_id && !r.chat_id && r.cwd) this.folders.set(thread, r.cwd)
    // Closed while the open was on its way: nothing is followed.
    if (this.closed) throw new ServerError("unavailable", "the window closed")
    if ((this.closedAt.get(thread) ?? 0) > start) throw new ServerError("unavailable", `${thread} was closed while it opened`)
    const before = this.open.get(thread)
    // The same thread asked for again before it answered: one log, one answer for both.
    if (before && !before.answered) return before.join(attached)
    // Opened again after it answered: the log comes again from #1 for the new transcript.
    before?.stop(`the open of ${thread} was replaced`)
    this.open.delete(thread)
    return this.follow(thread, attached)
  }

  /**
   * Opens the thread's log and answers once it is live and the thread's
   * node is known (or its subscription failed: session() then falls back).
   * Only `thread/**` is waited for: the other subscriptions are told
   * through treeRefused and never block an open.
   */
  private follow(thread: string, attached?: Attached): Promise<SessionResult> {
    const log = this.client.log(thread)
    const waiters: { resolve: (r: SessionResult) => void; reject: (e: Error) => void; attached?: Attached }[] = []
    const entry: Open = {
      log,
      seq: 0,
      answered: false,
      join: (a) => new Promise<SessionResult>((resolve, reject) => waiters.push({ resolve, reject, ...(a ? { attached: a } : {}) })),
      stop: () => {},
    }
    this.open.set(thread, entry)
    const transcript: Event[] = []
    let live = false
    let treeReady = false
    let settled = false
    const fail = (e: ServerError) => {
      if (settled) return
      settled = true
      for (const w of waiters.splice(0)) w.reject(e)
    }
    const answer = () => {
      if (settled || !live || !treeReady) return
      settled = true
      entry.answered = true
      clearTimeout(timer)
      // One log per window, as a 0.5 connection was on one thread: the
      // one whose open answered last. Opens still waiting go on; the
      // last to answer wins, as the App expects.
      for (const [t, o] of this.open) {
        if (t !== thread && o.answered) {
          o.stop(`the open of ${t} was replaced`)
          this.open.delete(t)
        }
      }
      this.shown = thread
      const session = this.session(thread)
      for (const w of waiters.splice(0)) {
        const res: SessionResult = { session, transcript: [...transcript], more: false, seq: entry.seq }
        w.attached?.(res)
        w.resolve(res)
      }
    }
    const timer = setTimeout(() => {
      fail(new ServerError("deadline_exceeded", `the log of ${thread} did not catch up in ${this.openTimeoutMs / 1000} s`))
      if (this.open.get(thread) === entry) this.drop(thread, "")
      else entry.stop("")
    }, this.openTimeoutMs)
    this.threadTree.ready.then(
      () => {
        treeReady = true
        answer()
      },
      () => {
        treeReady = true
        answer()
      },
    )
    const stop = log.batches.connect((b) => {
      // A reset after the answer is not handled: the 0.6.0 gateway sends
      // none (its log subscriptions only resume). Before it, the transcript starts again.
      if (b.reset && !entry.answered) transcript.length = 0
      for (const e of b.entries) {
        entry.seq = Number(e.seq)
        const events = this.decoders.decode(toRecord(thread, e))
        if (entry.answered) for (const event of events) this.emit({ type: "event", session_id: thread, seq: entry.seq, event: this.stamp(thread, event) })
        else transcript.push(...events)
      }
      if (b.live) {
        live = true
        answer()
      }
    })
    entry.stop = (why) => {
      clearTimeout(timer)
      stop()
      log.close()
      fail(new ServerError("unavailable", why))
    }
    return entry.join(attached)
  }

  /**
   * Answers a prompt this window drew; the first answer wins (spec 9.3) and
   * the server decides. The words are the server's: a lost answer or an error
   * shows them once, in this window whatever thread it shows, as the answer
   * was this window's. A prompt that is no longer open, or whose node or
   * choice is gone, closes with no words, as the server sent none.
   */
  private async replyPrompt(address: string, value: number): Promise<object> {
    const replica = this.trees.find((t) => t.replica.node(address))?.replica
    const choices = replica?.node(address)?.props.get("choices")
    const answer = Array.isArray(choices) ? choices[value] : undefined
    let out: AnswerResult = { kind: "not_open", status: "" }
    if (replica && typeof answer === "string") {
      try {
        out = await answerPrompt(this.client, replica, address, answer)
      } catch (e) {
        if (!(e instanceof H7Error)) throw e
        this.say(address, serverText(e), "error")
        return {}
      }
    }
    if (out.kind === "answered") return {}
    if (out.kind === "lost") this.say(address, serverText(out), "warn")
    // Lost or no longer open: the prompt is closed for every client.
    this.prompts.delete(address)
    const thread = threadOf(address)
    this.ui({ type: "ui", ui_id: address, piece: { kind: "answered", ui_id: address }, ...(thread ? { session_id: thread } : {}) })
    return {}
  }

  /** The server's words as a notice in this window, with no thread: nothing when it sent none. */
  private say(ui_id: string, text: string, level: "warn" | "error"): void {
    if (text) this.ui({ type: "ui", ui_id, piece: { kind: "notice", text, level } })
  }

  private get threadTree(): TreeSub {
    // TREE_PATTERNS[0] is thread/**.
    return this.trees[0] as TreeSub
  }

  /** A subscription the gateway refused: told once per window, never failing an open. */
  private treeRefused(pattern: string, e: { code: string; message: string }): void {
    if (this.treeFailed.has(pattern)) return
    this.treeFailed.add(pattern)
    const ui_id = `h7:tree:${pattern}`
    this.ui({ type: "ui", ui_id, piece: { kind: "notice", text: `cannot follow ${pattern}: ${e.message} [${e.code}]`, level: "warn" } })
  }

  /**
   * Something in the catalog this client does not know (design section 4):
   * an Option kind, a choice, a node type the schema this client was built
   * with does not have (a newer server), or an entry it cannot read. A
   * notice, once per warning for the window's life.
   */
  private catalogWarned(w: ClientWarning): void {
    const ui_id = `h7:catalog:${w.kind}:${w.address ?? ""}:${w.detail}`
    // A full resync raises the same warnings again: the window still shows each once.
    if (this.catalogWarnings.has(ui_id)) return
    this.catalogWarnings.add(ui_id)
    const what = w.kind === "unknown_option_kind" ? "an option kind" : w.kind === "unknown_choice" ? "a choice" : w.kind === "unknown_node" ? "a node type" : "an entry"
    this.ui({ type: "ui", ui_id, piece: { kind: "notice", text: `the server sent ${what} this window does not know (${w.detail}${w.address ? ` at ${w.address}` : ""})`, level: "warn" } })
  }

  private session(thread: string): SessionInfo {
    const node = this.node(thread)
    if (!node) return { session_id: thread, rev: 0, title: "", pinned: false, cwd: this.folders.get(thread) ?? "", mode: "default", busy: false, waiting: false, attached_clients: 1, chat_id: thread }
    return sessionInfo(node, this.revs.get(thread) ?? 0, this.attachedTo(thread), this.known(thread))
  }

  /** A node from whichever subscription holds it. */
  private node(address: string): ReplicaNode | undefined {
    for (const t of this.trees) {
      const n = t.replica.node(address)
      if (n) return n
    }
    return undefined
  }

  private ofType(type: string): ReplicaNode[] {
    return this.trees.flatMap((t) => t.replica.ofType(type))
  }

  /** Other clients focused on the thread (their Presence nodes at client/{id}), plus this window when it shows it. */
  private attachedTo(thread: string): number {
    const me = this.client.address.toString()
    const others = this.ofType("Presence").filter((n) => n.address !== me && n.props.get("focus") === thread).length
    return others + (this.shown === thread ? 1 : 0)
  }

  private sessions(): SessionInfo[] {
    return this.ofType("Thread").map((n) => sessionInfo(n, this.revs.get(n.address) ?? 0, this.attachedTo(n.address), this.known(n.address)))
  }

  private treeChanged(c: Changes): void {
    const changedSessions: SessionInfo[] = []
    const removed: string[] = []
    for (const address of c.changed) {
      const node = this.node(address)
      if (!node) continue
      if (node.type === "Thread") {
        const rev = (this.revs.get(address) ?? 0) + 1
        this.revs.set(address, rev)
        changedSessions.push(sessionInfo(node, rev, this.attachedTo(address), this.known(address)))
      } else if (node.type === "Prompt") this.promptChanged(node)
      else if (node.type === "Notice") this.noticeChanged(node)
    }
    for (const address of c.removed) {
      if (this.revs.delete(address)) removed.push(address)
      if (this.prompts.delete(address)) this.ui({ type: "ui", ui_id: address, piece: { kind: "answered", ui_id: address } })
      this.notices.delete(address)
    }
    if (changedSessions.length > 0 || removed.length > 0 || c.full) {
      const msg: SessionsChangedMessage = {
        type: "sessions_changed",
        sessions: c.full ? this.sessions() : changedSessions,
        ...(removed.length ? { removed } : {}),
        ...(c.full ? { full: true } : {}),
      }
      for (const fn of this.sessionsFns) fn(msg)
    }
  }

  /**
   * A prompt shows once, when it is open and has its choices: the App
   * takes a second pick with the same ui_id as a replay, so a pick shown
   * before its choices came would stay empty.
   */
  private promptChanged(node: ReplicaNode): void {
    const piece = promptPiece(node)
    const thread = threadOf(node.address)
    if (piece) {
      if (this.prompts.has(node.address) || piece.options.length === 0) return
      this.prompts.add(node.address)
      this.ui({ type: "ui", ui_id: node.address, piece, ...(thread ? { session_id: thread } : {}) })
    } else if (this.prompts.delete(node.address)) {
      this.ui({ type: "ui", ui_id: node.address, piece: { kind: "answered", ui_id: node.address }, ...(thread ? { session_id: thread } : {}) })
    }
  }

  /** A notice shows once, on the first change that has its message: the App keeps notices in the transcript. */
  private noticeChanged(node: ReplicaNode): void {
    if (this.notices.has(node.address) || !node.props.get("message")) return
    this.notices.add(node.address)
    const thread = threadOf(node.address)
    this.ui({ type: "ui", ui_id: node.address, piece: noticePiece(node), ...(thread ? { session_id: thread } : {}) })
  }

  /**
   * Spec 10.1 "3 waiting". The App adds each notice to the transcript, so
   * a notice goes only when the count rises past the one shown (never on a
   * fall), and an `answered` piece closes it at 0.
   */
  private waitingChanged(n: number): void {
    if (n > this.waitingShown) {
      this.waitingShown = n
      this.ui({ type: "ui", ui_id: WAITING_UI, piece: { kind: "notice", text: `${n} waiting (a rate limit or a busy server; nothing was refused)`, level: "info" } })
    } else if (n === 0 && this.waitingShown > 0) {
      this.waitingShown = 0
      this.ui({ type: "ui", ui_id: WAITING_UI, piece: { kind: "answered", ui_id: WAITING_UI } })
    }
  }

  /** `down` after `up` is a loss; the first `up` after it is back. `gone` comes from client.gone. */
  private statusChanged(s: LinkStatus): void {
    const was = this.status
    this.status = s
    if (was === "up" && (s === "down" || s === "connecting")) {
      this.wasDown = true
      for (const fn of this.lostFns) fn(this.stopping)
    } else if (s === "up" && this.wasDown) {
      this.wasDown = false
      this.epoch++
      // What was on its way when the connection dropped gets its answer soon, or fails.
      for (const p of this.pending) {
        if (p.timer !== undefined) continue
        p.timer = setTimeout(() => p.fail(new ServerError("unavailable", "the server did not answer: it may have stopped before it did")), this.answerAfterBackMs)
      }
      // A server that came back is a new run, whatever this window asked before.
      this.stopping = false
      for (const fn of this.backFns) fn()
    }
  }

  private emit(m: EventMessage): void {
    for (const fn of this.events) fn(m)
  }

  private ui(m: UiMessage): void {
    for (const fn of this.uis) fn(m)
  }
}
