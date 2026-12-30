// The thread the window shows: opening, following, leaving it, and opening
// it again after a drop. It is the TUI App's `attach`, `show` and `follow`
// (clients/tui/src/state/app.ts) without the input, the picks and the keys.
//
// Every open asks for the whole transcript (`full`), so an open that
// another overtook needs nothing kept: the last one asked for brings all
// of its thread. The reply is taken in the request's `attached` callback,
// never after an `await`: the events that follow it on the wire are read
// right after.

import { isStored } from "../connection/read_only"
import type { EventMessage, SessionsChangedMessage, UiMessage } from "../connection/client"
import type { ServerLink as Link } from "../connection/link"
import type { Agent, Event, Level, SessionInfo, Todo } from "../protocol"
import { Transcript } from "../view/transcript"
import { AgentTranscripts } from "./agents"
import type { Card } from "./cards"
import { keepModel, keptModel } from "./new_model"
import { atOnce, type Pace } from "./pace"
import { Page } from "./page"
import { label, sameFolder, type Threads } from "./threads"
import { Watch } from "./watch"

/**
 * A thread or stored chat to open. It names at least one of the two ids:
 * an open with neither makes a new chat. Give both when both are known: a
 * session id the server no longer has, alone, makes a new chat too.
 */
export type Target = { cwd: string; title: string } & ({ session_id: string; chat_id?: string } | { session_id?: undefined; chat_id: string })

/** The turn, for the working line. */
export interface Turn {
  /** When it started; none while no turn runs. */
  started?: number
  /** Output tokens so far, or of the last turn. */
  tokens: number
  /** How long the last turn took, once one ended here; none for one over within a second. */
  worked?: number
}

/** Something said to the user. */
export interface Notice {
  text: string
  level: Level
  /** The server's, by which it takes it back. */
  id?: string
}

/** Whether it works no more. */
const over = (agent: Agent) => agent.state === "done" || agent.state === "failed"

/** Events that come many times a second, or a frame with many subagents. */
const OFTEN = new Set<Event["kind"]>(["agent", "usage"])

/** What Claude Code says of a turn it could not run for want of an account; its `/login` runs in a terminal only. */
const NOT_SIGNED_IN = /^the turn failed: .*Please run \/login/s
const SIGN_IN = "Claude Code is not signed in. Run claude in a terminal and sign in there, then send your message again."

/** The most notices kept while no thread shows. */
const MOST_NOTICES = 20

export class Session {
  /**
   * Any field below changed. Each is replaced, never changed in place. What
   * a word that streams in changes is not here: it is in the item.
   */
  readonly watch = new Watch()
  /** When what draws hears of what comes often; the drawing sets it. */
  pace: Pace = atOnce
  /** The thread shown, its newest record; none on the home screen. */
  info: SessionInfo | undefined
  /** Its chat; there whenever `info` is. Another object each time the thread is opened. */
  page: Page | undefined
  /** What is being opened, until its reply: the page shown stays until then. */
  opening: Target | undefined
  /** The folder a new thread is being started in, until its reply. */
  starting: string | undefined
  /** Why the last open failed, or why the thread shown went; until the next open. */
  problem: string | undefined
  /** Approvals and questions Claude waits for, oldest first; subagents' too. */
  cards: readonly Card[] = []
  /** The thread's subagents, by their number. */
  agents: readonly Agent[] = []
  /** The subagents that had ended when the user last sent a message, by id. */
  past: ReadonlySet<string> = new Set()
  /** Claude's todo list of the main chat, the latest. */
  todos: readonly Todo[] = []
  /** The subagent whose page is shown in place of the chat. */
  viewing: string | undefined
  turn: Turn = { tokens: 0 }
  /** What the server said to every window while none showed a thread, for the home screen; the next thread shown takes them. */
  notices: readonly Notice[] = []
  /** Tokens in the context and how many fit; `window` 0: not known. */
  context: { used: number; window: number } = { used: 0, window: 0 }
  /** The chat's cost so far, in US dollars. */
  cost = 0

  /**
   * A thread shows, from its whole transcript; `before`: the same chat's
   * thread shown until now, as after a drop. Set by the app.
   */
  onShown: ((session: SessionInfo, transcript: readonly Event[], before: SessionInfo | undefined) => void) | undefined
  /** No thread shows any more. Set by the app. */
  onLeft: (() => void) | undefined

  /**
   * The thread `startNew` made last, its agent then (empty: Claude Code),
   * and whether its model was set before the agent ran: by the user, as an
   * agent names its own only together with the chat's id.
   */
  private made: { id: string; backend: string; set: boolean } | undefined
  /** How often a thread, or the home screen, was asked for: only the last shows. */
  private asks = 0
  /** Opens without a reply yet. */
  private inFlight = 0
  /** The last thread asked for, until it shows or fails: asking again gets this. */
  private pending: Promise<void> = Promise.resolve()
  /** The thread the connection is on, as the last reply said: its events come. */
  private on: string | undefined
  /**
   * The thread shown missed events: the connection left it for an open
   * that a later one overtook. Its page is made anew before it is followed again.
   */
  private behind = false
  /** The thread shown was closed while another opens: it cannot be gone back to. */
  private closed = false
  /** Between a drop and `rejoin`: nothing is asked for, and no thread counts as closed. */
  private away = false
  /** How often the link dropped: work begun before a drop stops after it. */
  private drops = 0
  private readonly agentTranscripts: AgentTranscripts
  private readonly agentPages = new Map<string, Page>()
  /** Why the last fetch of a subagent's transcript failed, by its id. */
  private readonly agentFailures = new Map<string, string>()

  constructor(
    private readonly link: Link,
    private readonly threads: Threads,
    private readonly now: () => number = Date.now,
  ) {
    this.agentTranscripts = new AgentTranscripts(() => this.newTranscript())
  }

  /** The thread that will take the place of what is shown; none while the one shown opens again, as after a drop. */
  get switching(): Target | undefined {
    const { info, opening } = this
    return opening && info && same(targetOf(info), opening) ? undefined : opening
  }

  /**
   * The connection is not on the thread shown, or leaves it: one opens, or
   * the one shown opens again, as after a drop. The server takes no message
   * for it now. False on the home screen once nothing opens.
   */
  get unsettled(): boolean {
    const { info } = this
    return this.away || this.opening !== undefined || this.starting !== undefined || (info !== undefined && (this.behind || this.on !== info.session_id))
  }

  /**
   * Shows `target`. Only the last one asked for shows; asking again for the
   * one being opened, or the one shown, sends nothing. It never rejects: a
   * failure is in `problem`, the thread shown stays, and the connection
   * goes back to it if an overtaken open had moved it.
   */
  open(target: Target): Promise<void> {
    // The thread shown, asked for by name: its chat, not the subagent's page it is on.
    if (this.viewing !== undefined && this.info && same(targetOf(this.info), target)) this.view(undefined)
    if (this.opening && same(this.opening, target)) return this.pending
    if (!this.opening && this.info && !this.behind && same(targetOf(this.info), target)) {
      this.problem = undefined
      this.watch.changed()
      return Promise.resolve()
    }
    this.problem = undefined
    return this.start(target)
  }

  /**
   * Starts a new thread in `cwd`, a folder the server named or the user
   * picked, and shows it. False if none came, with the reason in `problem`,
   * or if something else was asked for meanwhile. The server ends a thread
   * nobody wrote in once the window leaves it.
   */
  async startNew(cwd: string): Promise<boolean> {
    const n = ++this.asks
    const drop = this.drops
    this.opening = undefined
    this.problem = undefined
    this.starting = cwd
    this.watch.changed()
    // After a reconnect the core knows a stored chat's folder only once the chats are listed again.
    const { chats, chatsListed, sessions } = this.threads
    const from = (one: { cwd: string }) => sameFolder(one.cwd, cwd)
    // As the thread writes it: the core tells `C:\\Work` from `c:\\work`.
    if (!chatsListed && chats?.some(from) && !sessions.some((one) => one.cwd === cwd)) {
      await this.threads.loadChats()
      if (n !== this.asks) return false
    }
    let shown = false
    this.inFlight++
    try {
      await this.link.request({ type: "session.open", cwd, full: true }, (reply) => {
        this.on = reply.session.session_id
        if (n !== this.asks) return void (this.behind = true)
        this.made = { id: reply.session.session_id, backend: reply.session.backend?.id ?? "", set: false }
        // The user's config.toml names one.
        if (reply.session.model) keepModel({ model: reply.session.model, backend: this.made.backend })
        this.show(reply.session, reply.transcript)
        shown = true
      })
    } catch (error) {
      if (n === this.asks) {
        this.starting = undefined
        this.problem = `Could not start a thread: ${(error as Error).message}`
        this.watch.changed()
      }
    } finally {
      this.inFlight--
    }
    if (drop === this.drops) await this.settle()
    return shown && n === this.asks
  }

  /** The model the thread shown runs on, or for a new one, there or yet to come, the one it is to get, if known. */
  get model(): string | undefined {
    const { info, made } = this
    if (info && (info.model || made?.id !== info.session_id)) return info.model
    const kept = keptModel()
    return !info || kept?.backend === (info.backend?.id ?? "") ? kept?.model : undefined
  }

  /** Leaves the thread (`session.detach`) and shows the home screen; an open on its way does not show. */
  home() {
    this.asks++
    this.opening = undefined
    this.starting = undefined
    this.leave(undefined)
    // With an open on its way, its reply says which thread to leave.
    void this.settle()
  }

  /** Shows subagent `id`'s page, and fetches its transcript when it did not all come live; none: back to the chat. */
  view(id: string | undefined) {
    if (id !== undefined && !this.agents.some((agent) => agent.id === id)) return
    this.viewing = id
    this.watch.changed()
    // While `behind` the connection is not on the thread: `show` fetches it.
    if (id === undefined || this.behind) return
    // What it was asked stands in the transcript of the one that started it.
    const parent = this.starterOf(id)?.id
    for (const one of parent === undefined ? [id] : [id, parent]) if (!this.agentTranscripts.isComplete(one)) this.fetchAgent(one)
  }

  /** The subagent that started subagent `id`; none for one of the main agent's. */
  starterOf(id: string): Agent | undefined {
    const parent = this.agents.find((agent) => agent.id === id)?.parent
    return parent === undefined || parent === id ? undefined : this.agents.find((agent) => agent.id === parent)
  }

  /** The user read `problem`. */
  dismiss() {
    this.problem = undefined
    this.watch.changed()
  }

  /** Nothing was said in the thread shown yet: the next message starts its chat, and may as well start it in another folder. */
  get unsaid(): boolean {
    const { info, page, turn } = this
    if (!info || info.chat_id || info.busy || turn.started !== undefined) return false
    return page?.transcript.blocks().every(({ items }) => items.every(({ kind }) => kind === "notice")) !== false
  }

  /**
   * Whether the connection is on the thread shown. Not between a drop and
   * its next open, nor while the way back to it from another is under way:
   * the Rust core then knows none of its asks.
   */
  get followed(): boolean {
    return this.info !== undefined && !this.behind && this.on === this.info.session_id
  }

  /** The server says nothing waits for an answer to `requestId`: its card goes, as when it was answered. */
  drop(requestId: string) {
    this.cards = this.cards.filter((card) => card.requestId !== requestId)
    this.watch.changed()
  }

  /** The page of subagent `id`; the same object until its whole transcript came. */
  agentPage(id: string): Page | undefined {
    if (!this.info) return undefined
    const transcript = this.agentTranscripts.of(id)
    const known = this.agentPages.get(id)
    if (known?.transcript === transcript) return known
    const page = known ? Page.after(known, transcript) : new Page(transcript)
    this.agentPages.set(id, page)
    return page
  }

  /** What of subagent `id`'s page could not be loaded, and why; `view(id)` tries again. */
  agentProblem(id: string): string | undefined {
    const own = this.agentFailures.get(id)
    if (own !== undefined) return `Could not load this agent's messages: ${own}`
    const task = this.agentFailures.get(this.starterOf(id)?.id ?? "")
    return task === undefined ? undefined : `Could not load what this agent was asked: ${task}`
  }

  /** What subagent `id` was asked to do: the prompt of the call that started it, in the main chat or in another subagent. */
  agentBrief(id: string): string {
    const starter = this.starterOf(id)
    const from = starter ? this.agentTranscripts.of(starter.id) : this.page?.transcript
    const input = from?.tool(id)?.input as Record<string, unknown> | null | undefined
    return typeof input?.prompt === "string" ? input.prompt : ""
  }

  /** An event of any thread; only the one shown is followed. */
  event(message: EventMessage) {
    // While `behind`, the whole thread is on its way again, this event with it.
    if (message.session_id !== this.info?.session_id || this.behind) return
    const { event } = message
    const changed = this.follow(event, true)
    if (event.kind === "notice" && NOT_SIGNED_IN.test(event.text)) this.page?.transcript.notice(SIGN_IN, "warn")
    if (!changed) return
    if (OFTEN.has(message.event.kind)) this.pace(this.late)
    else this.watch.changed()
  }

  private readonly late = () => this.watch.changed()

  /**
   * A piece of the `ui` channel: a notice for this thread shows in its chat;
   * ./asks.ts takes the questions whether to trust a folder, and the rest
   * has no place in the window yet. One for every window waits for a thread
   * to show in: the server says what it could not reopen only once, to the
   * first window, right after hello.
   */
  ui(message: UiMessage) {
    if (message.session_id !== undefined && message.session_id !== this.info?.session_id) return
    if (message.piece.kind === "answered") return this.unsay(message.piece.ui_id)
    if (message.piece.kind !== "notice") return
    const { text, level } = message.piece
    const id = message.ui_id
    if (this.page) return this.page.transcript.notice(text, level, id)
    if (this.notices.some((notice) => notice.text === text)) return
    this.notices = [...this.notices, { text, level, id }].slice(-MOST_NOTICES)
    this.watch.changed()
  }

  /** The server took notice `id` back: it was cleared, or what it was about is over. */
  private unsay(id: string) {
    this.page?.transcript.dropNotice(id)
    if (!this.notices.some((notice) => notice.id === id)) return
    this.notices = this.notices.filter((notice) => notice.id !== id)
    this.watch.changed()
  }

  /**
   * The thread list changed: the shown thread takes its newer record; one
   * that was closed shows the home screen, with the reason. Not between a
   * drop and `rejoin`: the list comes right after hello, and a thread
   * missing from it may still be opened by its chat.
   */
  threadsChanged(message: SessionsChangedMessage) {
    if (this.away) return
    // By what the message says went, not by what the list lacks: a thread
    // just opened comes in the list only a moment later.
    // Nor a chat made outside H7: it is in no list of threads.
    const went = (id: string) => !(this.info?.session_id === id && isStored(this.info)) && (message.removed?.includes(id) || (message.full && !message.sessions.some((s) => s.session_id === id)))
    if (this.on !== undefined && went(this.on)) this.on = undefined
    const info = this.info
    if (!info) return
    if (went(info.session_id)) {
      // Another one is on its way and shows in its place.
      if (this.opening) return void (this.closed = true)
      this.leave(`${label(info)} was closed.`)
      return void this.settle()
    }
    const newest = this.threads.get(info.session_id)
    if (newest && newer(newest, info)) {
      this.info = newest
      // The working line and Stop follow the record too: H7 0.6 sends no `status` event.
      this.setBusy(newest.busy)
      this.watch.changed()
    }
  }

  /** The connection dropped: what is shown stays. */
  lost() {
    this.drops++
    this.away = true
    this.on = undefined
    this.behind = true
  }

  /**
   * Takes the place of `old`, whose connection is gone for good: what it
   * showed stays, and `rejoin` opens it again, as after a drop.
   */
  takeOver(old: Session) {
    this.info = old.info
    this.page = old.page
    this.opening = old.opening
    this.problem = old.problem
    this.cards = old.cards
    this.agents = old.agents
    this.past = old.past
    this.todos = old.todos
    this.viewing = old.viewing
    this.turn = old.turn
    this.context = old.context
    this.cost = old.cost
    this.notices = [...old.notices, ...this.notices]
    this.agentTranscripts.takeOver(old.agentTranscripts)
    for (const [id, page] of old.agentPages) this.agentPages.set(id, page)
    this.threads.folder = old.threads.folder
    this.lost()
  }

  /**
   * The connection is back and its threads are known: opens the thread
   * shown (or being opened) again, with what the user did to its page
   * kept. The Rust core lets through only ids this connection named: a
   * thread no longer listed is opened by its chat, after `loadChats`; when
   * neither is named, the home screen shows, with the reason, and no new
   * chat is made.
   */
  async rejoin(): Promise<void> {
    this.away = false
    const target = this.opening ?? (this.info && targetOf(this.info))
    if (target) await this.start(target)
  }

  /** Asks for `target`, in place of whatever was asked for before. */
  private start(target: Target): Promise<void> {
    const n = ++this.asks
    this.opening = target
    this.starting = undefined
    // Without a connection `rejoin` asks for it.
    this.pending = this.away ? Promise.resolve() : this.attach(n, target)
    this.watch.changed()
    return this.pending
  }

  private async attach(n: number, target: Target): Promise<void> {
    const drop = this.drops
    let named: Named | undefined = this.held(target)
    if (!named && target.chat_id !== undefined) {
      if (!this.threads.chatsListed) {
        await this.threads.loadChats()
        // Overtaken before anything was sent: whoever did it sees to the connection.
        if (drop !== this.drops || n !== this.asks) return
        named = this.held(target)
        // The Rust core would refuse it, in words for a programmer.
        const { chatsListed, chatsProblem, chats } = this.threads
        if (!named && !chatsListed) return this.failed(n, target, chatsProblem ?? "h7-server did not list its chats")
        if (!named && !chats?.some((chat) => chat.id === target.chat_id)) return this.failed(n, target, "h7-server no longer has it")
      }
      const chat = this.threads.chats?.find((chat) => chat.id === target.chat_id)
      named ??= { chat_id: target.chat_id, cwd: chat?.cwd ?? target.cwd }
    }
    if (!named) return this.failed(n, target, "it was closed")
    const { session_id, chat_id } = named
    let error: Error | undefined
    this.inFlight++
    try {
      await this.link.request({ type: "session.open", ...named, full: true }, (reply) => {
        const id = reply.session.session_id
        this.on = id
        // The thread went as it was asked for, and the server made a new chat, which nobody asked for.
        if (session_id !== undefined && chat_id === undefined && id !== session_id) error = new Error("it was closed")
        if (n !== this.asks || error) this.behind = true
        else this.show(reply.session, reply.transcript)
      })
    } catch (e) {
      error = e as Error
    } finally {
      this.inFlight--
    }
    // `rejoin` opens it again.
    if (drop !== this.drops) return
    if (error) await this.failed(n, target, error.message)
    else await this.settle()
  }

  /**
   * What to open `target` by when the server holds its thread: the ids and
   * the folder of its record, as the server named them. By its chat too:
   * after a restart the chat may be in another thread.
   */
  private held(target: Target): Named | undefined {
    const info =
      (target.session_id !== undefined ? this.threads.get(target.session_id) : undefined) ??
      this.threads.sessions.find((s) => same(targetOf(s), target) || (target.chat_id !== undefined && s.aliases?.includes(target.chat_id)))
    return info && { session_id: info.session_id, ...(info.chat_id !== undefined ? { chat_id: info.chat_id } : {}), cwd: info.cwd }
  }

  /** Open `n` failed: the thread shown stays, unless it was that one. */
  private async failed(n: number, target: Target, why: string) {
    if (n === this.asks) {
      this.opening = undefined
      const problem = `Could not open ${target.title || "the chat"}: ${why}`
      if (this.info && same(targetOf(this.info), target)) this.leave(problem)
      else {
        this.problem = problem
        this.watch.changed()
      }
    }
    await this.settle()
  }

  /**
   * Once no open is on its way, the connection goes where the window is:
   * back to the thread shown when an open overtaken or refused moved it
   * away, off every thread on the home screen. A thread that cannot be
   * gone back to gives way to the home screen (see `failed`), so this ends.
   */
  private async settle(): Promise<void> {
    if (this.inFlight > 0 || this.opening || this.away) return
    const info = this.info
    if (!info) {
      const on = this.on
      if (on === undefined) return
      this.on = undefined
      // A failure means the thread is gone, or the connection is.
      await this.link.request({ type: "session.detach", session_id: on }).catch(() => {})
      return
    }
    if (this.closed) {
      this.leave(this.problem ?? `${label(info)} was closed.`)
      return this.settle()
    }
    // `problem` stays: it says why the other one did not open.
    if (this.behind || this.on !== info.session_id) await this.start(targetOf(info))
  }

  /** Shows no thread; `problem`: why. */
  private leave(problem: string | undefined) {
    this.info = undefined
    this.page = undefined
    this.problem = problem
    this.closed = false
    this.behind = false
    this.viewing = undefined
    this.turn = { tokens: 0 }
    this.empty()
    this.agentPages.clear()
    this.onLeft?.()
    this.watch.changed()
  }

  /** What a replay brings again. */
  private empty() {
    this.cards = []
    this.agents = []
    this.past = new Set()
    this.todos = []
    this.context = { used: 0, window: 0 }
    this.cost = 0
    this.agentTranscripts.clear()
    this.agentFailures.clear()
  }

  /** Shows an opened thread from its whole transcript. */
  private show(session: SessionInfo, transcript: Event[]) {
    // The same chat again: what the user did to its pages stays.
    const before = this.info !== undefined && same(targetOf(this.info), targetOf(session)) ? this.info : undefined
    const again = before !== undefined
    const old = again ? this.page : undefined
    const cards = again ? this.cards : []
    this.info = session
    const elsewhere = !sameFolder(session.cwd, this.threads.folder)
    this.threads.folder = session.cwd
    this.opening = undefined
    this.starting = undefined
    this.closed = false
    this.behind = false
    this.empty()
    if (!again) {
      this.viewing = undefined
      this.agentPages.clear()
      // Another thread's turn has its own clock.
      this.turn = { tokens: 0 }
    }
    const fresh = this.newTranscript()
    this.page = old ? Page.after(old, fresh) : new Page(fresh)
    for (const event of transcript) this.follow(event, false)
    // The window's own notices: the replay lacks them.
    if (old) fresh.putOwn(old.transcript.ownItems())
    for (const { text, level, id } of this.notices) fresh.notice(text, level, id)
    this.notices = []
    if (!session.busy) {
      // A subagent may still ask after the main turn ends, as on
      // `turn_ended`: its cards stay, and all of them while the server says
      // the thread waits for an answer.
      if (!session.waiting) this.cards = this.cards.filter((card) => card.agentId !== undefined)
      fresh.close()
    }
    // The same request is the same card: it came when it first did.
    this.cards = this.cards.map((card) => cards.find((c) => asks(c) === asks(card)) ?? card)
    this.setBusy(session.busy)
    // How long a turn took is said only of one that ended in sight.
    this.turn = { tokens: this.turn.tokens, ...(this.turn.started !== undefined ? { started: this.turn.started } : {}) }
    if (!this.agents.some((agent) => agent.id === this.viewing)) this.viewing = undefined
    this.onShown?.(session, transcript, before)
    this.watch.changed()
    // The sidebar may show the threads of this folder only.
    if (elsewhere) this.threads.watch.changed()
    if (this.viewing !== undefined && !this.agentTranscripts.isComplete(this.viewing)) this.fetchAgent(this.viewing)
  }

  /** Takes in an event of the thread shown, from a replay unless `live`. True if a field of this class changed. */
  private follow(event: Event, live: boolean): boolean {
    const changed = this.take(event, live)
    this.page?.transcript.apply(event, live ? this.now() : undefined)
    return changed
  }

  private take(event: Event, live: boolean): boolean {
    const info = this.info
    switch (event.kind) {
      case "approval_needed":
        this.addCard({ kind: "approval", ...asked(event, live ? this.now() : undefined), tool: event.tool, input: event.input, view: event.view, always: event.always, scopes: event.always_scopes })
        return true
      case "question":
        this.addCard({ kind: "question", ...asked(event, live ? this.now() : undefined), questions: event.questions })
        return true
      // Withdrawn by Claude, or answered in some window.
      case "approval_cancelled":
      case "approval_resolved":
        this.cards = this.cards.filter((card) => card.requestId !== event.request_id)
        return true
      case "usage":
        this.turn = { ...this.turn, tokens: event.output_tokens }
        return true
      case "user":
        // A replay has each agent where it last changed: those before this one had ended.
        this.past = new Set(this.agents.filter(over).map((agent) => agent.id))
        return true
      case "agent":
        this.keepAgent(event.agent)
        // It works again.
        if (!over(event.agent) && this.past.has(event.agent.id)) this.past = new Set([...this.past].filter((id) => id !== event.agent.id))
        return true
      case "todos":
        this.todos = event.todos
        return true
      case "agent_event":
        // Its page hears of it by itself.
        this.agentTranscripts.add(event, live ? this.now() : undefined)
        return false
      case "turn_ended":
        // A subagent may still ask after the main turn ends.
        this.cards = this.cards.filter((card) => card.agentId !== undefined)
        this.context = { used: event.context_used, window: event.context_window }
        this.cost = event.cost_usd
        return true
      case "ended":
        this.cards = []
        if (live) this.setBusy(false)
        return true
      // The reply's record is the newest: a replay's older ones say nothing.
      case "status":
        if (!live || !info) return false
        this.info = { ...info, model: event.model, mode: event.mode, effort: event.effort, busy: event.busy }
        this.noteSet(this.info)
        this.setBusy(event.busy)
        return true
      case "session_updated":
        if (!info || !newer(event.session, info)) return false
        this.info = event.session
        this.noteSet(this.info)
        return true
      case "started":
        if (!live || !info) return false
        // Nobody chose it, so the next new thread gets it too.
        if (this.made?.id === info.session_id && !this.made.set && this.made.backend === (info.backend?.id ?? "")) keepModel({ model: event.model, backend: this.made.backend })
        // Claude may resume a chat under a new id: this is the one now.
        this.info = { ...info, model: event.model, chat_id: event.session_id }
        return true
      default:
        return false
    }
  }

  /**
   * A card for a request. One with the id of a card still waiting replaces
   * it in its place, as the server replaced the request.
   */
  private addCard(card: Card) {
    const known = this.cards.some((c) => c.requestId === card.requestId)
    this.cards = known ? this.cards.map((c) => (c.requestId === card.requestId ? card : c)) : [...this.cards, card]
  }

  private noteSet({ session_id, model, chat_id }: SessionInfo) {
    if (this.made?.id === session_id && model && !chat_id) this.made.set = true
  }

  private keepAgent(agent: Agent) {
    const at = this.agents.findIndex((a) => a.id === agent.id)
    this.agents = at >= 0 && this.agents[at]!.n === agent.n ? this.agents.with(at, agent) : [...this.agents.filter((a) => a.id !== agent.id), agent].sort((a, b) => a.n - b.n)
  }

  private setBusy(busy: boolean) {
    const { started, tokens } = this.turn
    if (busy && started === undefined) this.turn = { started: this.now(), tokens: 0 }
    if (busy || started === undefined) return
    const worked = this.now() - started
    this.turn = { tokens, ...(worked >= 1000 ? { worked } : {}) }
  }

  /** A transcript: tool output as deltas only from a server that grants `output.delta`, asked on each event (a reconnect may reach another server). */
  private newTranscript(): Transcript {
    return new Transcript(
      () => this.link.caps.includes("output.delta"),
      (run) => this.pace(run),
    )
  }

  /** Fetches subagent `id`'s whole transcript. */
  private fetchAgent(id: string) {
    const { info, page } = this
    if (!info || !page) return
    const drop = this.drops
    const done = this.agentTranscripts.fetching(id)
    if (this.agentFailures.delete(id)) this.watch.changed()
    const before = this.agents.find((agent) => agent.id === id)
    // Said on its page, not in the main chat: that is not what the user looks at.
    const fail = (error: Error) => void this.agentFailures.set(id, error.message)
    this.link.request({ type: "session.agent", session_id: info.session_id, agent_id: id }).then(
      (result) => {
        // One a switch, or the thread opened again, overtook changes nothing.
        if (this.page !== page) return
        try {
          const record = () => {
            // An `agent` event that came during the fetch is newer than the reply.
            if (this.agents.find((agent) => agent.id === id) === before && result.agent) this.keepAgent(result.agent)
          }
          if (!done(result, record)) return
        } catch (error) {
          // A bad reply: what came live shows. A held event that cannot be shown: the rest does.
          this.letGo(done)
          fail(error as Error)
        }
        this.watch.changed()
      },
      (error: Error) => {
        if (this.page !== page) return
        // After a drop the thread opens again, and this is asked for then.
        if (this.letGo(done) && drop === this.drops) fail(error)
        this.watch.changed()
      },
    )
  }

  /** A fetch that failed: the events held for it show. False if a later fetch took its place. */
  private letGo(done: () => boolean): boolean {
    try {
      return done()
    } catch {
      // A held event that cannot be shown: the failure told says enough.
      return true
    }
  }
}

/**
 * What an open names a thread by, all of it as this connection named it: the
 * Rust core refuses the folder too when it is written another way, and a
 * thread's and its chat's may be (one of them with its links followed).
 */
type Named = { session_id?: string; chat_id?: string; cwd: string }

/** The target that opens thread `info` again. */
export function targetOf(info: SessionInfo): Target {
  return { cwd: info.cwd, title: label(info), session_id: info.session_id, ...(info.chat_id !== undefined ? { chat_id: info.chat_id } : {}) }
}

/** Whether both name one thread, or one chat. */
export function same(a: Target, b: Target): boolean {
  return (a.session_id !== undefined && a.session_id === b.session_id) || (a.chat_id !== undefined && a.chat_id === b.chat_id)
}

const newer = (a: SessionInfo, b: SessionInfo) => (a.rev ?? 0) > (b.rev ?? 0)

/** What every card has of the request it is for. */
function asked(event: Extract<Event, { kind: "approval_needed" | "question" }>, at: number | undefined) {
  return { requestId: event.request_id, agentId: event.agent_id, toolUseId: event.tool_use_id, cut: event.cut, at }
}

/** What a card asks, to tell a request from another with its id. */
const asks = (card: Card) => JSON.stringify({ ...card, at: undefined })
