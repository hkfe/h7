// The App's Server port over H7 0.6.0 (spec 9.4): the gateway's replica
// and logs through @h7/sdk, other requests through the service ports.

import type { Changes, H7Client, LinkStatus, LogSub, ReplicaNode, TreeSub } from "@h7/sdk"

import type { Event, SessionInfo, SessionResult } from "../../protocol"
import type { Attached, EventMessage, LinkedServer, Request, Results, SessionsChangedMessage, UiMessage, ViewMessage } from "../port"
import { ServerError } from "../port"
import { toServerError } from "./errors"
import { agentInfo, noticePiece, promptPiece, sessionInfo, threadOf, toRecord, viewMount } from "./model"
import type { Decoders, Ports } from "./types"

/** Where the window's nodes live (Plan 8 tree.toml, Plan 10 plugin nodes). */
export const TREE_PATTERNS: readonly string[] = ["thread/**", "client/**", "plugin/**", "notice/**"]
export const OPEN_TIMEOUT_MS = 10_000
export const WAITING_UI = "h7:waiting"
const TYPING_MS = 2_000

/** Requests that only inform the server: nothing in 0.6.0 needs them yet. */
const INFORMS = new Set(["view.size", "view.resync", "clipboard.reply"])

/**
 * What the App may use: presence reports (`window.state`, `view`), tool
 * output as appended text (`output.delta`, what ports.onDelta gives) and
 * `session.seen` (`approvals.seen`).
 */
const CAPS = ["window.state", "view", "output.delta", "approvals.seen"]

interface Open {
  log: LogSub
  seq: number
  stop: () => void
}

export class SdkServer implements LinkedServer {
  readonly caps: string[] = [...CAPS]
  /** This window's id: views mount in window 0. */
  readonly conn = 0
  private readonly trees: TreeSub[]
  private readonly events = new Set<(m: EventMessage) => void>()
  private readonly uis = new Set<(m: UiMessage) => void>()
  private readonly sessionsFns = new Set<(m: SessionsChangedMessage) => void>()
  private readonly viewFns = new Set<(m: ViewMessage) => void>()
  private readonly lostFns = new Set<(stopped: boolean) => void>()
  private readonly backFns = new Set<() => void>()
  private readonly goneFns = new Set<(e: Error) => void>()
  private readonly open = new Map<string, Open>()
  private readonly revs = new Map<string, number>()
  private readonly prompts = new Set<string>()
  private readonly notices = new Set<string>()
  private readonly views = new Map<string, number>()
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

  constructor(
    private readonly client: H7Client,
    private readonly ports: Ports,
    private readonly decoders: Decoders,
  ) {
    this.trees = TREE_PATTERNS.map((p) => client.tree(p))
    for (const t of this.trees) this.stops.push(t.replica.changed.connect((c) => this.treeChanged(c)))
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

  onView(handler: (message: ViewMessage) => void): void {
    this.viewFns.add(handler)
  }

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
    for (const s of this.stops.splice(0)) s()
    for (const o of this.open.values()) o.stop()
    this.open.clear()
    for (const t of this.trees) t.close()
    void this.client.close()
  }

  async request<R extends Request>(request: R, attached?: Attached): Promise<Results[R["type"]]> {
    try {
      return (await this.handle(request, attached)) as Results[R["type"]]
    } catch (e) {
      throw toServerError(e)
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
        this.open.get(r.session_id)?.stop()
        this.open.delete(r.session_id)
        await (r.type === "session.detach" ? p.detach(r.session_id) : p.close(r.session_id))
        return {}
      }
      case "session.send":
        return p.send({ thread: r.session_id, text: r.text, attachments: r.attachments ?? [], ...(r.send_id ? { sendId: r.send_id } : {}), ...(r.steer ? { steer: true } : {}) })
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
      case "session.set_model":
        return p.setModel(r.session_id, r.model).then(() => ({}))
      case "session.set_mode":
        return p.setMode(r.session_id, r.mode).then(() => ({}))
      case "session.agent": {
        const node = this.node(`${r.session_id}/agent/${r.agent_id}`)
        if (!node) throw new ServerError("not_found", `no agent ${r.agent_id}`)
        return { agent: agentInfo(node, 1), events: [], more: false, next: 0 }
      }
      case "sessions.list":
        return { sessions: this.sessions() }
      case "commands.list":
        return { commands: await p.commands(r.cwd, r.session_id) }
      case "command.run":
        return p.runCommand({ cwd: r.cwd, name: r.name, args: r.args, ...(r.session_id ? { thread: r.session_id } : {}) })
      case "ui.reply": {
        if (r.value === null) return {}
        const node = this.node(r.ui_id)
        const choices = node?.props.get("choices")
        const answer = Array.isArray(choices) ? choices[r.value] : undefined
        if (typeof answer !== "string") throw new ServerError("not_found", "that prompt is closed")
        // First answer wins (spec 9.3): answerPrompt is false when another window won, which is nothing to report.
        await this.client.answerPrompt(r.ui_id, answer)
        return {}
      }
      case "server.stop":
        this.stopping = true
        await p.stop()
        return {}
      case "backends.list":
        return { backends: await p.backends() }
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

  /** The thread this window shows: the one it opened last. */
  private focus(): string | undefined {
    return [...this.open.keys()].at(-1)
  }

  private async openSession(r: Extract<Request, { type: "session.open" }>, attached?: Attached): Promise<SessionResult> {
    const { thread } = await this.ports.open({
      cwd: r.cwd,
      ...(r.session_id ? { thread: r.session_id } : {}),
      ...(r.chat_id ? { chatId: r.chat_id } : {}),
      ...(r.env ? { env: r.env } : {}),
    })
    this.open.get(thread)?.stop()
    this.open.delete(thread)
    await Promise.all(this.trees.map((t) => t.ready))
    const log = this.client.log(thread)
    const entry: Open = { log, seq: 0, stop: () => log.close() }
    this.open.set(thread, entry)
    const transcript: Event[] = []
    let answered = false
    return new Promise<SessionResult>((resolve, reject) => {
      const timer = setTimeout(() => {
        if (answered) return
        answered = true
        entry.stop()
        if (this.open.get(thread) === entry) this.open.delete(thread)
        reject(new ServerError("deadline_exceeded", `the log of ${thread} did not catch up in ${OPEN_TIMEOUT_MS / 1000} s`))
      }, OPEN_TIMEOUT_MS)
      const stop = log.batches.connect((b) => {
        if (b.reset) transcript.length = 0
        for (const e of b.entries) {
          entry.seq = Number(e.seq)
          const events = this.decoders.decode(toRecord(thread, e))
          if (answered) for (const event of events) this.emit({ type: "event", session_id: thread, seq: entry.seq, event })
          else transcript.push(...events)
        }
        if (!answered && b.live) {
          answered = true
          clearTimeout(timer)
          const res: SessionResult = { session: this.session(thread), transcript: [...transcript], more: false, seq: entry.seq }
          attached?.(res)
          resolve(res)
        }
      })
      entry.stop = () => {
        clearTimeout(timer)
        stop()
        log.close()
      }
    })
  }

  private session(thread: string): SessionInfo {
    const node = this.node(thread)
    if (!node) return { session_id: thread, rev: 0, title: "", pinned: false, cwd: "", mode: "default", busy: false, waiting: false, attached_clients: 1 }
    return sessionInfo(node, this.revs.get(thread) ?? 0, this.attachedTo(thread))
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
    return others + (this.open.has(thread) ? 1 : 0)
  }

  private sessions(): SessionInfo[] {
    return this.ofType("Thread").map((n) => sessionInfo(n, this.revs.get(n.address) ?? 0, this.attachedTo(n.address)))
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
        changedSessions.push(sessionInfo(node, rev, this.attachedTo(address)))
      } else if (node.type === "Prompt") this.promptChanged(node)
      else if (node.type === "Notice") this.noticeChanged(node)
      else if (node.type === "View") this.viewChanged(node)
    }
    for (const address of c.removed) {
      if (this.revs.delete(address)) removed.push(address)
      if (this.prompts.delete(address)) this.ui({ type: "ui", ui_id: address, piece: { kind: "answered", ui_id: address } })
      this.notices.delete(address)
      if (this.views.delete(address)) for (const fn of this.viewFns) fn({ type: "view.unmount", view: address })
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

  private viewChanged(node: ReplicaNode): void {
    const rev = (this.views.get(node.address) ?? 0) + 1
    const mount = viewMount(node, rev)
    if (!mount) return
    this.views.set(node.address, rev)
    for (const fn of this.viewFns) fn(mount)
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
