// The TUI's state and what keys do. Everything it shows comes from the
// server; it decides nothing but what to draw and which request to send.
// The parts it holds have their own modules here (cards, views, agents,
// keys, lists, forms); `ui/*` draws them and nothing here draws.

import type { Attached, ChatsChangedMessage, EventMessage, Request, Results, SessionsChangedMessage, UiMessage } from "../connection/client"
import { clipboardImage, filesIn, fuzzy, imageOf, mention, mentionAt, messageTooBig, pastedPath, readImage } from "../input/attach"
import { Burst, type Input } from "../input/burst"
import { Composer, type Draft } from "../input/composer"
import type { Key } from "../input/key"
import type { Agent, ApproveScope, Chat, Command, Decision, Event, KeyBinding, SessionInfo, Transition, UiPiece } from "../protocol"
import { Blends } from "../view/blend"
import { Animator, FALLBACK_MOTION, type Motion, motionFrom, spinAt } from "../view/motion"
import { FALLBACK, type Palette, themeColors } from "../view/palette"
import { type Line, type Style, pluginStyle } from "../view/text"
import { toolVerb } from "../view/tools"
import { folds, type Item, Transcript } from "../view/transcript"
import { activityOf } from "./activity"
import { AgentTranscripts } from "./agents"
import { type Approval, type ApprovalAnswer, type Card, answers, approvalOptions, cardId } from "./cards"
import { type FormView, formKey, formPaste } from "./form"
import { helpLines, keyName, keyReserved } from "./keys"
import { type ListView, move as moveList } from "./list"
import { exactAt, filter, grouped, parseCommand, query, toClaude } from "./menu"
import { Picker, chatPicker } from "./picker"
import { Questions, type Step } from "./questions"
import { Reveal } from "./reveal"
import { Scroll } from "./scroll"
import { type Panel, type PluginPopup, type PluginScreen, PluginViews, type Segment } from "./views"

/** Recent chats the start screen lists. */
const RECENT = 4

/** How long a toast shows. */
export const TOAST_MS = 2500

/** A second Ctrl+C within this long of the first quits. */
export const QUIT_MS = 1500

/**
 * How long a card ignores its answer keys after it shows, and after any
 * typed character: a key meant for the input never answers it.
 */
export const GUARD_MS = 1000

/** The chat text the mouse selected, as the window has it. */
export interface Selection {
  /** The selected text; empty when nothing is selected. */
  text(): string
  clear(): void
  /** Puts text on the clipboard (OSC 52 and the system's). False if neither took it. */
  copy(text: string): boolean
}

/** What the app needs of the server connection. */
export interface Server {
  /** `attached` takes a session reply as soon as it is read, before what follows it on the wire. */
  request<R extends Request>(request: R, attached?: Attached): Promise<Results[R["type"]]>
  onEvent(handler: (message: EventMessage) => void): void
  onUi(handler: (message: UiMessage) => void): void
  /** Renames and pins of any chat; older or fake servers may not have it. */
  onChats?(handler: (message: ChatsChangedMessage) => void): void
  /** Every session the server holds, as they come, change and go. */
  onSessions?(handler: (message: SessionsChangedMessage) => void): void
}

/** Pinned chats first, then the newest. */
const byPin = (chats: Chat[]) => [...chats].sort((a, b) => Number(b.pinned) - Number(a.pinned) || b.updated_at - a.updated_at)

/** A card, a popup or a script's pick-list in front waits out the guard before it takes its keys. */
const guardedFront = (front: string) => front.startsWith("card:") || front.startsWith("popup:") || front.startsWith("pick:")

type PickOption = Extract<UiPiece, { kind: "pick" }>["options"][number]
export type PickerState =
  | { kind: "chats"; picker: Picker<Chat> }
  | { kind: "pick"; uiId: string; title: string; picker: Picker<PickOption>; sessionId?: string; asked?: string }

export interface AppOptions {
  cwd: string
  version: string
  /** The user's home folder, shown as `~`. */
  home?: string
  now?: () => number
  /** The image on the clipboard, as bytes (tests give a fake). */
  clipboard?: () => Promise<Uint8Array | undefined>
}

export class App {
  readonly cwd: string
  readonly version: string
  readonly home: string
  session: SessionInfo | undefined
  /** Every session the server holds, any window's, by id: the newest record of each. */
  threads = new Map<string, SessionInfo>()
  transcript: Transcript
  composer = new Composer()
  burst = new Burst()
  /** Approvals and questions Claude waits for; the first is shown. */
  cards: Card[] = []
  /** The highlighted option of an approval card. */
  cardChoice = 0
  /** The input holds an approval's input being edited (its request id). */
  editing: string | undefined
  /** What the input held before `e` put the approval's input in it; it comes back after. */
  private editDraft: Draft | undefined
  picker: PickerState | undefined
  /** Plugin pick-lists that came while another was open, oldest first: each opens when the one before it closes. */
  picks: Extract<PickerState, { kind: "pick" }>[] = []
  /** The highlighted `/` menu entry. */
  menuSelected = 0
  /** A Claude command picked in the `/` menu over a plugin's of the same name: sent to Claude as typed. */
  private pickedForClaude: string | undefined
  /** The text before the cursor when Esc closed the `@` list: it stays closed until that changes. */
  private mentionClosed: string | undefined
  private readonly clipboard: () => Promise<Uint8Array | undefined>
  /** The first row the menu shows. */
  menuTop = 0
  commands: Command[] = []
  /** What scripts put on the window: segments, panels, screens and popups. */
  readonly views = new PluginViews()
  context = { used: 0, window: 0 }
  /** The chat's cost so far, in US dollars, as the CLI counts it. */
  cost = 0
  /** The chat area's scroll position. */
  scroll = new Scroll()
  /** Unfolded tools and thinking, by item index. */
  expanded = new Set<number>()
  /** A brief message under the input, until `until`. */
  toast: { text: string; until: number } | undefined
  /** The mouse selection, once a window is drawn. */
  selection: Selection | undefined
  /** Until when a second Ctrl+C quits. */
  private quitArmed: number | undefined
  /** This folder's latest chats, for the home screen, newest first. */
  recent: Chat[] = []
  /** The highlighted recent chat, once Up or Down picked one. */
  recentSelected: number | undefined
  /** How much of each streamed answer shows. */
  reveal = new Reveal()
  /** `?` on an empty input: the shortcuts show under it. */
  shortcuts = false
  /** The colours, from the server's theme; the built-in ember until it comes. */
  palette: Palette = FALLBACK
  /** How things move, from the server's motion plugin; the same built-in values until it comes. */
  motion: Motion = FALLBACK_MOTION
  /** Draws what moves each frame, and knows when the frame next changes. */
  animator = new Animator()
  /** Screens and popups blending into their new lines. */
  blends = new Blends()
  /** When a script's timer (a screen's tick, an idle key) is next due. */
  private timerAt: number | undefined
  /** Keys scripts bound: sent to the server when the TUI does not use them. */
  bindings: KeyBinding[] = []
  /** The window's size, for scripts that draw to it. */
  size = { columns: 80, rows: 24 }
  /** When the last key or wheel turn came; which `after_ms` keys went since. */
  private lastInput = 0
  private idleSent = new Set<string>()
  private uiLoaded = false
  quit = false
  /** What takes the keys (see `front`), and the card on top, as last seen. */
  private frontKey = ""
  private topCard: string | undefined
  /** When the card or popup in front was drawn; when the user last typed. */
  private guardFrom = 0
  private typedAt = Number.NEGATIVE_INFINITY
  /** When the composer came back in front after a card or a popup. */
  private inputFrom = Number.NEGATIVE_INFINITY
  /** The key being handled came while the guard held. */
  private held = false
  /** A clipboard image is being read; messages taken from the input so far. */
  private readingClipboard = false
  private sends = 0
  /** The session's subagents, by id. */
  agents = new Map<string, Agent>()
  /** Each subagent's own transcript. */
  private agentTranscripts = new AgentTranscripts(() => this.transcript.cwd)
  /** The subagent shown full-screen, if one is. */
  viewing: string | undefined
  /** The key Esc sends the scripts when it closes the subagent view (an `open_agent` action's `back`). */
  private viewBack: string | undefined
  /** Where the subagent view is scrolled, and which of its items are open. */
  agentScroll = new Scroll()
  agentExpanded = new Set<number>()
  /** How long the last turn took and what it wrote, until the next one. */
  worked: { ms: number; tokens: number } | undefined
  /** Output tokens of the running turn so far. */
  turnTokens = 0
  /** A plugin's words for the working line while Claude thinks (`words`
   * piece); none: `Thinking`. */
  words: { words: string[]; everyMs?: number; style?: Style } | undefined
  /** Where the running turn starts in `words`. */
  private wordAt = 0
  private turnStarted: number | undefined
  /** A message was sent and the server has not said the turn started yet. */
  private sentAt: number | undefined
  /** Goes up with each attach: only the latest one's reply is shown. */
  private attaches = 0
  /** The latest attach while its reply is on its way: the thread it moves the window to, and its end. */
  private heading: { sessionId: string | undefined; n: number; done: Promise<unknown> } | undefined
  /** Goes up each time a thread shows (another, or the same one again): its subagents start over. */
  private visits = 0
  /** Goes up each time the user or a script opens or closes an agent's view: a lookup on its way is then old. */
  private navs = 0
  /** Goes up each time a move to a thread is asked for, before it waits its turn: an older one waiting then gives way. */
  private asks = 0
  /**
   * Moves that waited behind another and are not done: the thread showing
   * meanwhile is only on the way, so the chat takes no keys (a draft sent
   * there would go to the wrong thread).
   */
  private transit = 0
  /** When `transit` last went up from 0. */
  private transitFrom = 0
  /**
   * The thread a move left while threads only on the way show, with its
   * cards: what the user did on them (an approval's input being edited)
   * is kept if the move comes back to it.
   */
  private away: { sessionId: string; cards: Card[] } | undefined
  /** Attaches waiting for the one on its way (see `attach`). */
  private queued = 0
  /** `open_agent` moves waiting for the attaches before them (see `openAgentIn`). */
  private agentsQueued = 0
  /** The end of the latest attach sent. */
  private lastSent: Promise<unknown> = Promise.resolve()
  /** The thread the server has this connection on, from its last attach reply. */
  private on: string | undefined
  /** The connection dropped and is not back, or the thread is not open again yet. */
  reconnecting = false
  /** It dropped because the server was stopped on purpose (`h7 stop`): the window waits for one to appear. */
  serverStopped = false
  /** Sessions the server said are gone: a late record of one does not bring it back. */
  private gone = new Set<string>()
  /** How many times the connection dropped. */
  private drops = 0
  /** The shown thread went (closed elsewhere): a new chat is being opened. */
  private movingOn = false
  /** The shown thread was closed while a move was on its way: the window waits for it before moving on. */
  private leaving = false
  private listeners: (() => void)[] = []
  readonly now: () => number

  constructor(
    readonly server: Server,
    options: AppOptions,
  ) {
    this.cwd = options.cwd
    this.version = options.version
    this.home = options.home ?? ""
    this.now = options.now ?? Date.now
    this.clipboard = options.clipboard ?? clipboardImage
    this.transcript = new Transcript(this.cwd)
    server.onEvent((message) => this.event(message))
    server.onUi((message) => this.ui(message))
    server.onChats?.((message) => this.chatChanged(message.chat))
    server.onSessions?.((message) => this.sessionsChanged(message))
  }

  /** Status segments from plugins, by key: on the right of the status line. */
  get segments(): Map<string, Segment> {
    return this.views.segments
  }

  /** Segments for the top line's right end (`slot: "top"`), by key. */
  get corner(): Map<string, Segment> {
    return this.views.corner
  }

  /** Panels from plugins, by key. */
  get panels(): Map<string, Panel> {
    return this.views.panels
  }

  /** Scripts' full-window screens, by key; the last opened is on top. */
  get screens(): Map<string, PluginScreen> {
    return this.views.screens
  }

  /** Scripts' popups, by key; the last opened is on top. */
  get popups(): Map<string, PluginPopup> {
    return this.views.popups
  }

  /** Called after every change. */
  onChange(listener: () => void) {
    this.listeners.push(listener)
  }

  changed() {
    this.noteFront()
    this.listeners.forEach((listener) => listener())
  }

  /**
   * What is drawn in front and takes the keys, in the order `key` hands
   * them on: a script's screen, its popup, a subagent's view, the picker,
   * the composer editing an approval, the card on top, or the composer.
   */
  private front(): string {
    const screen = this.views.topScreen()
    if (screen !== undefined) return `screen:${screen}`
    const popup = this.popupOnTop()
    if (popup !== undefined) return `popup:${popup}`
    if (this.viewing !== undefined) return "view"
    if (this.picker) return this.picker.kind === "pick" ? `pick:${this.picker.uiId}` : "picker"
    if (this.editing !== undefined) return "edit"
    const card = this.cards[0]
    return card ? `card:${cardId(card)}` : "input"
  }

  /**
   * Starts the guard when what is in front changes: a card or a popup
   * that comes into sight (new, or no longer hidden by a screen, a view,
   * the picker, the `/` menu or editing) waits `GUARD_MS` before it takes
   * its keys, and the composer coming back after one waits as long before
   * Enter sends. A new card on top starts with its first option.
   */
  private noteFront() {
    const top = this.cards[0]
    const id = top ? cardId(top) : undefined
    if (id !== this.topCard) {
      this.topCard = id
      this.cardChoice = 0
    }
    const front = this.front()
    if (front === this.frontKey) return
    const before = this.frontKey
    this.frontKey = front
    if (guardedFront(front)) this.guardFrom = this.now()
    else if ((front === "input" || front === "edit") && (guardedFront(before) || before === "edit")) this.inputFrom = this.now()
  }

  /**
   * How long what is in front still ignores its answer keys: a card or a
   * popup for `GUARD_MS` after it came into sight and after the user last
   * typed; the composer's Enter for `GUARD_MS` after a card or popup left.
   * 0 when it takes them.
   */
  guardLeft(now = this.now()): number {
    this.noteFront()
    const front = this.frontKey
    if (guardedFront(front)) return Math.max(0, Math.max(this.guardFrom, this.typedAt) + GUARD_MS - now)
    if (front === "input" || front === "edit") return Math.max(0, this.inputFrom + GUARD_MS - now)
    return 0
  }

  /** The user typed: a change to the composer, or a character no card answers to. */
  private typed() {
    this.typedAt = this.now()
  }

  /** The chat's folder, with the home folder as `~`. */
  folder(): string {
    const folder = this.session?.cwd || this.cwd
    const home = this.home.replace(/[\\/]+$/, "")
    if (!home || !folder.toLowerCase().startsWith(home.toLowerCase())) return folder
    // Only the home folder itself or one inside it: not a sibling whose name starts the same.
    const rest = folder.slice(home.length)
    return rest === "" || rest[0] === "/" || rest[0] === "\\" ? `~${rest}` : folder
  }

  /** The toast's text while it shows. */
  toastText(): string | undefined {
    return this.toast && this.now() < this.toast.until ? this.toast.text : undefined
  }

  showToast(text: string, ms = TOAST_MS) {
    this.toast = { text, until: this.now() + ms }
    this.changed()
  }

  /** True if item `index` is unfolded. */
  isExpanded(index: number): boolean {
    return this.expanded.has(index)
  }

  /** Folds or unfolds one tool or thought, or a folded batch (`batchKey`). */
  toggle(index: number) {
    if (this.viewing !== undefined) {
      if (!this.agentExpanded.delete(index)) this.agentExpanded.add(index)
      return this.changed()
    }
    if (index >= 0 && !folds(this.transcript.items[index])) return
    if (!this.expanded.delete(index)) this.expanded.add(index)
    this.changed()
  }

  /** Ctrl+O: unfolds every tool and thought, or folds them all if all are open. */
  toggleAll() {
    // In a subagent's view: its transcript, not the main chat hidden under it.
    const agent = this.viewing
    const transcript = agent !== undefined ? this.agentTranscript(agent) : this.transcript
    const expanded = agent !== undefined ? this.agentExpanded : this.expanded
    const foldable = [...transcript.foldedBatches(), ...transcript.items.flatMap((item, i) => (folds(item) ? [i] : []))]
    const allOpen = foldable.length > 0 && foldable.every((i) => expanded.has(i))
    const next = allOpen ? new Set<number>() : new Set(foldable)
    if (agent !== undefined) this.agentExpanded = next
    else this.expanded = next
  }

  /** The mouse wheel over the chat: it eases over a few frames. */
  wheel(direction: "up" | "down") {
    // Reading with the wheel is not idle.
    this.lastInput = this.now()
    this.idleSent.clear()
    ;(this.viewing !== undefined ? this.agentScroll : this.scroll).ease(direction === "up" ? -3 : 3)
    this.changed()
  }

  /** How long the running turn has taken, from the moment it was sent, while one runs. */
  workingFor(now = this.now()): number | undefined {
    const start = this.turnStarted ?? this.sentAt
    return start === undefined ? undefined : Math.max(0, now - start)
  }

  /** True while the chat is empty: the home screen shows. */
  isHome(): boolean {
    return this.transcript.items.length === 0 && this.workingFor() === undefined
  }

  /** What the turn does now, for the working line: `Thinking`, `Running pytest`. */
  activity(): string {
    return activityOf(this.transcript.items[this.transcript.items.length - 1])
  }

  /**
   * The word for the working line while Claude thinks, `elapsed` into the
   * turn: a plugin's, one at random each turn and the next every
   * `everyMs`; without one, `Thinking`.
   */
  thinkingWord(elapsed: number): string {
    const words = this.words?.words
    if (!words || words.length === 0) return "Thinking"
    const every = this.words?.everyMs
    const step = every && every > 0 ? Math.floor(Math.max(0, elapsed) / every) : 0
    return words[(this.wordAt + step) % words.length]!
  }

  /** How long the box over the composer has waited on the user: since it came, not the first before it. */
  waitingFor(now = this.now()): number {
    const at = this.cards[0]?.at
    return at === undefined ? 0 : Math.max(0, now - at)
  }

  /** The chat's title, as the server has it (its name, Claude's title or
   * its first message). An older server sends none: the first message. */
  title(): string {
    if (this.session?.title !== undefined) return this.session.title
    const first = this.transcript.items.find((item) => item.kind === "user")
    return first?.kind === "user" ? first.text.split("\n")[0]!.trim() : ""
  }

  /** A chat was renamed or (un)pinned: the lists show it at once. */
  private chatChanged(chat: Chat) {
    const swap = (list: Chat[]) => {
      const at = list.findIndex((c) => c.id === chat.id)
      if (at >= 0) list[at] = chat
    }
    swap(this.recent)
    this.recent = byPin(this.recent)
    if (this.picker?.kind === "chats") swap(this.picker.picker.items)
    this.changed()
  }

  /** Sessions came, changed or went: the store keeps the newest record of each. */
  private sessionsChanged(message: SessionsChangedMessage) {
    if (message.full) {
      this.threads.clear()
      this.gone.clear()
    }
    for (const info of message.sessions) this.keepRecord(info)
    for (const id of message.removed ?? []) {
      this.threads.delete(id)
      this.gone.add(id)
    }
    // The shown thread was closed (from another window, or a plugin). Not
    // one the window already left for a thread it is about to show.
    const shown = this.session?.session_id
    if (shown !== undefined && shown === this.on && (message.removed ?? []).includes(shown)) void this.moveOn(shown)
    this.changed()
  }

  /**
   * The shown thread is gone from the server: rather than fail every send,
   * the window opens a new chat in its folder and says why.
   */
  private async moveOn(sessionId: string) {
    if (this.session?.session_id !== sessionId || this.reconnecting || this.movingOn || this.leaving) return
    // A move on its way decides first: the window leaves only if it is still on the closed thread after it.
    if (this.heading || this.queued > 0 || this.agentsQueued > 0) {
      this.leaving = true
      try {
        // An open_agent move waiting too: it sends in the step it wakes in, so `heading` covers it from then on.
        while (this.heading || this.queued > 0 || this.agentsQueued > 0) await (this.heading?.done ?? this.lastSent).catch(() => undefined)
      } finally {
        this.leaving = false
      }
    }
    const session = this.session
    if (!session || this.reconnecting || this.movingOn) return
    // The move it waited for showed a thread that was closed too (its notice,
    // read meanwhile, found this one waiting): the window moves on from that one.
    const shown = session.session_id
    if (shown !== sessionId && !(shown === this.on && this.gone.has(shown))) return
    this.movingOn = true
    try {
      await this.open(undefined, session.cwd || this.cwd)
      this.notice("The thread this window showed was closed. This is a new chat in its folder; ctrl+r opens another.", "warn")
    } catch (error) {
      this.fail("could not start a new chat", error)
    } finally {
      this.movingOn = false
    }
  }

  /**
   * A request about session `sessionId` failed: if the server no longer
   * has the session, the window moves on to a new chat (true); otherwise
   * it says what failed (false).
   */
  private async failed(what: string, error: unknown, sessionId: string): Promise<boolean> {
    if ((error as { code?: string }).code === "not_found") {
      const gone = await this.server
        .request({ type: "sessions.list" })
        .then(({ sessions }) => !sessions.some((s) => s.session_id === sessionId))
        .catch(() => false)
      if (gone) {
        await this.moveOn(sessionId)
        return true
      }
    }
    this.fail(what, error)
    return false
  }

  /** Keeps `info` if it is newer than what the store has; the shown session takes it too. */
  private keepRecord(info: SessionInfo) {
    if (this.gone.has(info.session_id)) return
    const known = this.threads.get(info.session_id)
    if (known && (known.rev ?? 0) > (info.rev ?? 0)) return
    this.threads.set(info.session_id, info)
    const session = this.session
    if (session?.session_id === info.session_id && (info.rev ?? 0) > (session.rev ?? -1)) this.session = { ...info }
  }

  /**
   * Threads whose approval or question waits for an answer and that no
   * window shows (another window's are its to answer), oldest first: one
   * whose window quit while it waited stays here until someone answers.
   */
  needingYou(): SessionInfo[] {
    const shown = this.session?.session_id
    return [...this.threads.values()]
      .filter((info) => info.waiting && !info.dormant && info.session_id !== shown && (info.attached_clients ?? 0) === 0)
      .sort((a, b) => (a.since_ms ?? 0) - (b.since_ms ?? 0))
  }

  /** How many threads need you (see `needingYou`). */
  needYou(): number {
    return this.needingYou().length
  }

  /** Opens the thread that has needed you longest, if any (ctrl+n). */
  async nextNeedingYou() {
    const next = this.needingYou()[0]
    if (!next) return this.showToast("No other thread is waiting for you")
    try {
      await this.openSession(next.session_id)
    } catch (error) {
      this.fail("could not open that thread", error)
    }
  }

  /** True while a subagent runs. */
  agentsRunning(): boolean {
    for (const agent of this.agents.values()) if (agent.state === "running" || agent.state === "waiting") return true
    return false
  }

  /** The subagent `id`, when known. */
  agentOf(id: string | undefined): Agent | undefined {
    return id === undefined ? undefined : this.agents.get(id)
  }

  /** Subagent `id`'s own transcript. */
  agentTranscript(id: string): Transcript {
    return this.agentTranscripts.of(id)
  }

  /** What h7 asked subagent `id` to do: its Task call's prompt. */
  agentBrief(id: string): string {
    for (const item of this.transcript.items) {
      if (item.kind === "tool" && item.tool.id === id) {
        const prompt = (item.tool.input as Record<string, unknown> | null)?.prompt
        return typeof prompt === "string" ? prompt : ""
      }
    }
    return ""
  }

  /** The subagents in their order. */
  agentList(): Agent[] {
    return [...this.agents.values()].sort((a, b) => a.n - b.n)
  }

  /** Shows subagent `id` full-screen; fetches its transcript when it did not all come live. */
  openAgent(id: string) {
    // Even an agent not known here is the newer choice: a lookup on its way is old.
    this.navs++
    if (!this.agents.has(id)) return
    if (this.viewing !== id) {
      this.agentScroll = new Scroll()
      this.agentExpanded.clear()
    }
    this.viewing = id
    this.changed()
    if (!this.agentTranscripts.isComplete(id)) this.fetchAgent(id)
  }

  /** Moves the window to thread `sessionId`, then shows its subagent `id`. */
  private async openAgentIn(sessionId: string, id: string, back?: string) {
    // One attach at a time (see `attach`): a move already on its way lands
    // first, so the window shows the thread the connection is on (a failed
    // move after it leaves both there), and a second attach to the same
    // thread is not sent (its reply has no transcript). Then the window
    // moves, if it is not on the thread yet, and an agent not known yet is
    // fetched whole. An agent opened or closed meanwhile (by the user, or a
    // later open_agent) is the newer choice, and so is a move asked for
    // meanwhile: this one stops, and a failure says nothing; a move asked
    // for once this one went decides first, and the agent opens only if
    // the window is still on its thread after it. The lookup
    // belongs to this visit of the thread; its failure shows while its
    // agent does.
    const nav = ++this.navs
    // A move asked for: an older one still waiting gives way to it.
    const asked = ++this.asks
    let ask: number | undefined
    let visit: number | undefined
    const same = () => this.visits === visit && this.session?.session_id === sessionId
    // True if the window is still on the thread after any move asked for since (one may still wait its turn).
    let seen: number | undefined
    const stays = async () => {
      seen ??= ask ?? asked
      while (this.asks !== seen) {
        seen = this.asks
        await this.settle()
      }
      return this.session?.session_id === sessionId && this.navs === nav
    }
    // A thread shown on the way here takes no keys until this move is done.
    const waits = this.heading !== undefined || this.queued > 0
    if (waits) this.intransit()
    try {
      try {
        if (waits) {
          // Its failure is its sender's to report. A thread closed meanwhile waits for it (see `moveOn`).
          this.agentsQueued++
          try {
            await this.settle()
          } finally {
            this.agentsQueued--
          }
          if (this.navs !== nav || this.asks !== asked) return
        }
        // A thread closed meanwhile: opening it would start a new chat.
        if (this.gone.has(sessionId)) throw new Error("that thread was closed")
        if (this.session?.session_id !== sessionId) {
          ask = this.asks + 1
          await this.openSession(sessionId)
        }
      } finally {
        if (waits) this.untransit()
      }
      if (this.session?.session_id !== sessionId || this.navs !== nav || !(await stays())) return
      if (!this.agents.has(id)) {
        visit = this.visits
        const whole = await this.fetchWhole(id, sessionId)
        if (!whole || !(await stays()) || !same()) return
      }
      // `stays` decided before its await gave way: a choice made since is newer.
      if (this.navs !== nav || this.session?.session_id !== sessionId) return
      this.openAgent(id)
      this.viewBack = this.viewing === id ? back : undefined
    } catch (error) {
      if (visit !== undefined) {
        if (same() && (this.navs === nav || this.viewing === id)) this.fail("could not open that agent", error)
        return
      }
      if (this.navs === nav && this.asks === (ask ?? asked)) this.fail("could not open that agent", error)
    }
  }

  /** Waits until no attach is on its way or waiting to go. */
  private async settle() {
    // Its reply clears `heading` before its end: waiters still wake on that end.
    while (this.heading || this.queued > 0) await (this.heading?.done ?? this.lastSent).catch(() => undefined)
  }

  /** A move waits behind another: the shown thread takes no keys until it is done. */
  private intransit() {
    if (this.transit++ === 0) this.transitFrom = this.now()
  }

  /**
   * A move that waited is done: the shown thread takes keys again once
   * none is left. Characters typed meanwhile that paste detection still
   * holds are dropped too, like the keys handled in it; not those for a
   * script's screen or a subagent's view, which take keys on the way.
   */
  private untransit() {
    this.transit--
    if (this.transit === 0 && this.away) {
      // The move ended on another thread: the edit kept for the one it left is over.
      if (this.away.sessionId !== this.session?.session_id) this.endEdit()
      this.away = undefined
    }
    const chat = this.pluginOnTop() === undefined && this.viewing === undefined
    if (this.transit === 0 && chat && (this.burst.heldAt() ?? -1) >= this.transitFrom) {
      this.burst.drop(this.now())
      this.typed()
    }
    this.changed()
  }

  /**
   * True while a move to a named thread is on its way and the window did
   * not lose its thread: an agent picked on the shown thread then waits
   * for it, and the window comes back if it moved. A new chat, a chat
   * opened by id or the move on from a closed thread are not contested.
   */
  private contested(): boolean {
    return this.heading?.sessionId !== undefined && !this.movingOn
  }

  /** Fetches subagent `id`'s whole transcript; a failure shows. */
  private fetchAgent(id: string) {
    const session = this.session
    if (!session) return
    this.fetchWhole(id, session.session_id).catch((error) => this.fail("could not open the agent", error))
  }

  /**
   * Fetches subagent `id`'s whole transcript, and its record unless an
   * `agent` event came meanwhile. False if a switch or a later fetch
   * overtook it; throws if it failed.
   */
  private async fetchWhole(id: string, sessionId: string): Promise<boolean> {
    const done = this.agentTranscripts.fetching(id)
    const before = this.agents.get(id)
    try {
      const result = await this.server.request({ type: "session.agent", session_id: sessionId, agent_id: id })
      // A reply after a switch belongs to the chat left.
      if (this.session?.session_id !== sessionId) return false
      // A reply with no agent is not kept: its transcript would pass for complete.
      if (!result.agent) throw new Error(`the server sent no agent ${id}`)
      // One a later fetch or a switch away and back overtook changes nothing.
      // The agent's record goes in once the transcript is built: a held
      // event that cannot be shown throws after that, a bad reply before.
      let failed: { error: unknown } | undefined
      try {
        const record = () => {
          // An `agent` event that came during the fetch is newer than the reply.
          if (this.agents.get(id) === before) this.agents.set(id, result.agent)
        }
        if (!done(result, record)) return false
      } catch (error) {
        failed = { error }
      }
      this.changed()
      if (failed) throw failed.error
      return true
    } catch (error) {
      if (this.session?.session_id !== sessionId) return false
      try {
        if (!done()) return false
      } catch {
        // A held event that cannot be shown: the error thrown says enough.
      }
      throw error
    }
  }

  /**
   * The user picked agent `id` of the shown thread. A move elsewhere on its
   * way would show another thread over it: the window comes back for it.
   */
  private pickAgent(id: string) {
    const back = this.viewBack
    const sessionId = this.session?.session_id
    this.openAgent(id)
    if (sessionId !== undefined && this.contested()) void this.openAgentIn(sessionId, id, back)
  }

  /** Keys inside a subagent: [ and ] step between agents, Esc goes back; it is read-only. */
  private viewKey(key: Key) {
    const list = this.agentList()
    const at = list.findIndex((a) => a.id === this.viewing)
    if (key.name === "escape" || (key.ctrl && key.name === "char" && key.char === "c")) {
      this.navs++
      this.viewing = undefined
      const back = this.viewBack
      this.viewBack = undefined
      // Back where it was opened from: the script draws its list again.
      // Not on a thread shown on the way: the key would go to that thread.
      if (back !== undefined && key.name === "escape" && this.transit === 0) this.sendKey(back)
      return
    }
    // A key a script bound, which the view does not use (ctrl+b, ctrl+t); none on the way (see `key`).
    const name = keyName(key)
    const bound = this.bindings.some((b) => b.key === name && b.after_ms === undefined)
    if (this.transit === 0 && (key.ctrl || key.alt) && !keyReserved(name) && bound) {
      this.navs++
      this.viewing = undefined
      this.viewBack = undefined
      return this.sendKey(name)
    }
    if (key.name === "char" && key.char === "[" && at > 0) this.pickAgent(list[at - 1]!.id)
    else if (key.name === "char" && key.char === "]" && at < list.length - 1) this.pickAgent(list[at + 1]!.id)
    else if (key.name === "up") this.agentScroll.by(-1)
    else if (key.name === "down") this.agentScroll.by(1)
  }

  /** The spinner's frame at `now` while a turn runs; running tools show it. */
  spinner(now = this.now()): string | undefined {
    const elapsed = this.workingFor(now)
    return elapsed === undefined ? undefined : this.spin(elapsed)
  }

  /** The spinner's frame `t` ms in (the `spinner` preset); the frame clock comes back for the next. */
  spin(t: number): string {
    const { frame, next } = spinAt(this.motion, t)
    if (next !== undefined) this.animator.need(next)
    return frame
  }

  /** What `slot` shows: `lines`, or a blend into them while its `transition` runs. */
  blend(slot: string, lines: Line[], transition: Transition | undefined, now = this.now()): Line[] {
    return this.blends.show(slot, lines, transition, now, this.motion, this.palette, (ms) => this.animator.need(ms))
  }

  /** The part of a streamed answer that shows at `now`; `undefined` once all of it does. */
  shownText(item: Extract<Item, { kind: "assistant" }>, now = this.now()): string | undefined {
    if (this.motion.reduced) return undefined
    const shown = this.reveal.shown(item, item.text, now)
    if (shown.length >= item.text.length) return undefined
    this.animator.need(0)
    return shown
  }

  /**
   * Before a frame: eases the wheel a step, and sends the scripts' timed
   * keys that are due (a screen's `tick`, an idle key).
   */
  animate(now = this.now()) {
    if (this.motion.reduced) {
      while (this.scroll.step());
      while (this.agentScroll.step());
    } else {
      this.scroll.step()
      this.agentScroll.step()
    }
    const wait = this.timers(now)
    this.timerAt = wait === undefined ? undefined : now + wait
  }

  /** In a frame, after `animator.begin`: what of the app's own will move. */
  moves(now: number) {
    if (this.scroll.easing || this.agentScroll.easing) this.animator.need(0)
    if (this.timerAt !== undefined) this.animator.need(this.timerAt - now)
  }

  // Sessions.

  /** The folder's theme and keys from the server's scripts. */
  async loadUi() {
    this.uiLoaded = true
    try {
      const { pieces } = await this.server.request({ type: "ui.load", cwd: this.cwd })
      for (const item of pieces) this.piece({ type: "ui", ui_id: item.ui_id, piece: item.piece })
      this.changed()
    } catch {
      // An older server, or none: the built-in look.
    }
  }

  /** Opens a chat, or a new one without `chatId`. */
  async open(chatId?: string, cwd = this.cwd) {
    if (!this.uiLoaded) await this.loadUi()
    await this.attach({ type: "session.open", cwd, ...(chatId ? { chat_id: chatId } : {}) })
  }

  /** Switches to a session the server already holds (another window's, a background one). */
  async openSession(sessionId: string) {
    await this.attach({ type: "session.open", session_id: sessionId, cwd: this.session?.cwd || this.cwd })
  }

  /**
   * Puts the window on the thread `request` names. The server moves this
   * connection there (it leaves the thread it was on) and replies with
   * the thread's transcript; everything after the reply on the wire is
   * new, in order, and nothing of the old thread follows it. The reply is
   * taken in as soon as it is read, so nothing needs holding back or
   * dropping twice. Only the latest attach shows its thread: one a later
   * attach overtook is not shown, and neither are its events.
   *
   * A second attach to the thread the connection is on gets no
   * transcript, so one that may go to the thread the attach on its way
   * goes to (the same session, or a chat or session not known to differ)
   * waits for it, and that one's reply shows: the thread it shows is only
   * on the way, and takes no keys until the later one is done. A new chat,
   * or another named thread, goes at once, unless one waits already; one
   * that goes while the shown thread is only on the way keeps it so until
   * it is done. If it fails after the one it overtook landed, the
   * connection goes back to the shown thread (see `send`).
   *
   * The latest move asked for decides: a waiting one that a newer one
   * overtook (it went at once, or waits too) is not sent. Waiters wake
   * together, so each checks, in the step it sends in, that nothing is on
   * its way: one attach is on its way at a time.
   */
  private async attach(request: Extract<Request, { type: "session.open" }>) {
    const ask = ++this.asks
    const heading = this.heading
    const fresh = request.session_id === undefined && request.chat_id === undefined
    const other = heading?.sessionId !== undefined && request.session_id !== undefined && heading.sessionId !== request.session_id
    if (!heading || (this.queued === 0 && (fresh || other))) {
      if (this.transit === 0) return this.send(request)
      // The shown thread is only on the way (a move that waited is not done): it stays so until this one is done.
      this.intransit()
      try {
        return await this.send(request)
      } finally {
        this.untransit()
      }
    }
    this.queued++
    this.intransit()
    let waiting = true
    try {
      while (this.heading) await this.heading.done.catch(() => undefined)
      waiting = false
      this.queued--
      if (this.asks !== ask) return
      // A thread closed meanwhile: the server would open a new chat for its id.
      const id = request.session_id
      if (id !== undefined && request.chat_id === undefined && this.gone.has(id)) throw new Error("that thread was closed")
      await this.send(request)
    } finally {
      if (waiting) this.queued--
      this.untransit()
    }
  }

  /** Sends one attach (see `attach`). */
  private async send(request: Extract<Request, { type: "session.open" }>) {
    const n = ++this.attaches
    const done = this.server.request(request, (reply) => {
      const id = reply.session.session_id
      const again = id === this.on
      this.on = id
      if (this.heading?.n === n) this.heading = undefined
      if (n !== this.attaches) return
      // The thread it is on already (opened again): nothing it shows changes.
      if (again && id === this.session?.session_id) return this.kept(reply.session)
      this.show(reply.session, reply.transcript)
    })
    this.heading = { sessionId: request.session_id, n, done }
    this.lastSent = done
    try {
      await done
    } catch (error) {
      // The latest move failed after one it overtook landed: the connection
      // is on a thread the window does not show, and opening that one would
      // get no transcript. It goes back to the shown thread, before any
      // move waiting for this one wakes (they then wait for it).
      const shown = this.session?.session_id
      const back = shown !== undefined && this.on !== undefined && this.on !== shown && request.session_id !== shown
      if (back && n === this.attaches && !this.reconnecting) {
        void this.send({ type: "session.open", session_id: shown, cwd: this.session?.cwd || this.cwd }).catch(() => undefined)
      }
      throw error
    } finally {
      if (this.heading?.n === n) this.heading = undefined
    }
  }

  /** The connection dropped: the window says so and waits for it to come back; `stopped`: on purpose. */
  lost(stopped = false) {
    this.drops++
    this.reconnecting = true
    this.serverStopped = stopped
    this.on = undefined
    this.changed()
  }

  /**
   * The connection is back (the same server, or a new one after a
   * restart): the window opens its thread again, in one request. The
   * server finds the thread it was on, if it holds it (an id names one
   * thread across restarts); else its chat (reopened, with `--resume` once
   * it runs); else, for a chat nobody wrote in yet, a new one in its folder.
   * What the window missed meanwhile comes with the transcript. A chat
   * that cannot be opened again leaves a new one, with a notice.
   */
  async reconnected() {
    const drop = this.drops
    const before = this.session
    const cwd = before?.cwd || this.cwd
    try {
      await this.loadUi()
      const chat = before?.chat_id
      try {
        await this.attach({
          type: "session.open",
          cwd,
          ...(before ? { session_id: before.session_id } : {}),
          ...(chat ? { chat_id: chat } : {}),
        })
      } catch (error) {
        if (drop !== this.drops) return
        await this.attach({ type: "session.open", cwd })
        this.notice(`could not open the chat again (${(error as Error).message}): this is a new chat`, "warn")
      }
      // The scripts' views did not come back with it.
      if (drop === this.drops && this.session) this.dropViews(this.session.session_id)
    } catch (error) {
      // Dropped again: the next connection tries again.
      if (drop !== this.drops) return
      this.fail("could not open a chat on h7-server", error)
    }
    if (drop !== this.drops) return
    this.reconnecting = false
    this.serverStopped = false
    this.changed()
  }

  /** The shown session, opened again: its newer record, and nothing else changes. */
  private kept(session: SessionInfo) {
    this.keepRecord(session)
    this.changed()
  }

  /**
   * After the connection came back: the scripts' screens and popups go
   * (a server that restarted no longer has them), and the scripts on
   * `sessionId` hear they closed.
   */
  private dropViews(sessionId: string) {
    for (const key of new Set([...this.screens.keys(), ...this.popups.keys()])) {
      this.dropView(key)
      this.sendKey("close", key, sessionId)
    }
  }

  /** Shows an opened session: its transcript goes to history once. */
  private show(session: SessionInfo, transcript: Event[]) {
    // Popups belong to the chat they were opened on: a box left open would
    // act for that chat from this one. They close, and their scripts hear it.
    const before = this.session
    if (before && before.session_id !== session.session_id) {
      for (const key of [...this.popups.keys()]) {
        this.dropView(key)
        this.sendKey("close", key, before.session_id)
      }
    }
    // The same thread again (back after a drop): its cards still waiting
    // keep what the user did on them (an answer half given, an input
    // being edited), as the server still waits on the same requests.
    // Back to the thread a move left, after threads shown only on the way: the same.
    const same = before?.session_id === session.session_id
    const back = !same && this.away?.sessionId === session.session_id ? this.away : undefined
    const rejoin = same || back !== undefined
    const kept = new Map<string, Card>((same ? this.cards : (back?.cards ?? [])).map((card) => [cardId(card), card] as const))
    if (back) this.away = undefined
    // Left for a thread only on the way (a move waits behind this one): its cards wait for the move's end.
    else if (!same && before && this.transit > 0) this.away ??= { sessionId: before.session_id, cards: this.cards }
    // An edit kept for the thread left stays open until the move ends.
    const holds = this.away !== undefined
    this.session = session
    this.gone.delete(session.session_id)
    this.keepRecord(session)
    this.cards = []
    if (!rejoin && !holds) this.endEdit()
    // The server replays the session's status and panel pieces after the reply.
    this.views.clearBars()
    this.expanded.clear()
    this.scroll.toBottom()
    this.cost = 0
    this.context = { used: 0, window: 0 }
    this.agents.clear()
    this.agentTranscripts.clear()
    this.visits++
    this.viewing = undefined
    this.transcript = new Transcript(session.cwd || this.cwd)
    this.recent = []
    this.recentSelected = undefined
    for (const event of transcript) this.follow(event, false)
    if (!session.busy) {
      // A subagent may still ask after the main turn ends, as on
      // `turn_ended`: its cards stay, and all of them while the server
      // says the session waits for an answer.
      if (!session.waiting) this.cards = this.cards.filter((card) => card.agentId !== undefined)
      this.transcript.close()
    }
    this.cards = this.cards.map((card) => kept.get(cardId(card)) ?? card)
    // The approval being edited is gone: the composer gets its draft back.
    if (!holds && this.editing !== undefined && !this.cards.some((card) => cardId(card) === this.editing)) this.endEdit()
    // Another thread's turn has its own clock: a busy one starts a fresh one.
    if (before?.session_id !== session.session_id) {
      this.turnStarted = undefined
      this.turnTokens = 0
      this.sentAt = undefined
    }
    this.setBusy(session.busy)
    this.worked = undefined
    this.refreshCommands()
    if (this.transcript.items.length === 0) void this.loadRecent()
    this.changed()
  }

  /** This folder's latest chats, for the home screen. */
  async loadRecent() {
    try {
      const { chats } = await this.server.request({ type: "chats.list", cwd: this.cwd, scope: "here" })
      const current = this.session?.chat_id
      this.recent = byPin(chats.filter((chat) => chat.id !== current)).slice(0, RECENT)
      this.recentSelected = undefined
      this.changed()
    } catch {
      // No list: the home screen shows none.
    }
  }

  async refreshCommands() {
    const sessionId = this.session?.session_id
    try {
      const { commands } = await this.server.request({
        type: "commands.list",
        cwd: this.cwd,
        ...(sessionId ? { session_id: sessionId } : {}),
      })
      // A reply after a switch lists the chat left's commands.
      if (this.session?.session_id !== sessionId) return
      this.commands = commands
      this.changed()
    } catch (error) {
      // Lost with the connection: the list comes again once it is back.
      if (!this.reconnecting) this.fail("could not list commands", error)
    }
  }

  private event(message: EventMessage) {
    // Another thread's: one this window left, or one an attach overtaken
    // by a later one opened.
    if (message.session_id !== this.session?.session_id) return
    this.follow(message.event)
    this.changed()
  }

  private follow(event: Event, live = true) {
    const session = this.session
    switch (event.kind) {
      case "approval_needed":
        if (live) this.closeIdleScreen()
        this.cards.push({
          kind: "approval",
          at: this.now(),
          requestId: event.request_id,
          tool: event.tool,
          input: event.input,
          always: event.always,
          scopes: event.always_scopes,
          agentId: event.agent_id,
          toolUseId: event.tool_use_id,
          cut: event.cut,
        })
        break
      case "question":
        if (live) this.closeIdleScreen()
        this.cards.push({
          kind: "questions",
          at: this.now(),
          questions: new Questions(event.request_id, event.questions, event.cut === true),
          agentId: event.agent_id,
          toolUseId: event.tool_use_id,
        })
        break
      // Withdrawn by Claude, or answered (here or in another window).
      case "approval_cancelled":
      case "approval_resolved":
        this.cards = this.cards.filter((c) => cardId(c) !== event.request_id)
        if (this.editing === event.request_id) this.endEdit()
        break
      case "usage":
        this.turnTokens = event.output_tokens
        break
      case "agent":
        this.agents.set(event.agent.id, event.agent)
        break
      case "agent_event":
        this.agentTranscripts.add(event, live ? this.now() : undefined)
        break
      case "turn_ended":
        // A subagent may still ask after the main turn ends.
        this.cards = this.cards.filter((card) => card.agentId !== undefined)
        // An edit of a subagent's card that still waits goes on, and one kept for the thread a move left.
        if (!this.away && this.editing !== undefined && !this.cards.some((c) => cardId(c) === this.editing)) this.endEdit()
        this.context = { used: event.context_used, window: event.context_window }
        this.cost = event.cost_usd
        break
      case "ended":
        this.cards = []
        if (!this.away) this.endEdit()
        this.setBusy(false)
        break
      case "status":
        if (session) {
          session.model = event.model
          session.mode = event.mode
          session.busy = event.busy
        }
        this.setBusy(event.busy)
        break
      case "session_updated":
        // The server's record wins, by its version: the top line, the mode
        // line and the lists draw from it.
        this.keepRecord(event.session)
        break
      case "started":
        if (session) {
          session.model = event.model
          // Claude may resume a chat under a new id: this is the one now.
          session.chat_id = event.session_id
        }
        if (live) this.refreshCommands()
        break
      default:
        break
    }
    this.transcript.apply(event, live ? this.now() : undefined)
    // A live answer comes out at an even pace.
    if (live && (event.kind === "text_delta" || event.kind === "text")) {
      const last = this.transcript.items[this.transcript.items.length - 1]
      if (last?.kind === "assistant") this.reveal.start(last, this.now())
    }
  }

  private setBusy(busy: boolean) {
    if (busy && this.turnStarted === undefined) {
      this.turnStarted = this.sentAt ?? this.now()
      this.turnTokens = 0
      this.worked = undefined
      this.wordAt = Math.floor(Math.random() * 1_000_000)
    }
    if (!busy && this.turnStarted !== undefined) this.worked = { ms: this.now() - this.turnStarted, tokens: this.turnTokens }
    if (!busy) this.turnStarted = undefined
    this.sentAt = undefined
  }

  private ui(message: UiMessage) {
    const id = message.session_id
    const piece = message.piece
    // A pick answered anywhere closes here; one about another thread
    // shows here too, named after that thread.
    const elsewhere = id !== undefined && id !== this.session?.session_id
    if (piece.kind === "answered" || (piece.kind === "pick" && elsewhere)) {
      this.piece(message)
      return this.changed()
    }
    // Pieces of a thread this window is not on.
    if (id && id !== this.session?.session_id) return
    this.piece(message)
    this.changed()
  }

  private piece(message: UiMessage) {
    const piece = message.piece
    if (this.views.take(piece, message.ui_id)) {
      // A screen that shows a subagent: its transcript comes whole.
      if (piece.kind === "screen" && piece.view && !this.agentTranscripts.isComplete(piece.view.agent_id)) this.fetchAgent(piece.view.agent_id)
      return
    }
    switch (piece.kind) {
      case "notice":
        this.transcript.notice(piece.text, piece.level)
        break
      case "pick": {
        const uiId = message.ui_id
        // The same pick again (a replay) is not a second one.
        if (this.picker?.kind === "pick" && this.picker.uiId === uiId) break
        if (this.picks.some((p) => p.uiId === uiId)) break
        const picker = new Picker(piece.options, (o, f) => o.label.toLowerCase().includes(f))
        // What is set now is chosen when the list opens.
        picker.selected = Math.max(0, piece.options.findIndex((o) => o.current))
        const state = { kind: "pick" as const, uiId, title: piece.title, picker, sessionId: message.session_id }
        // One open pick is not replaced by the next: that one waits.
        if (this.picker?.kind === "pick") this.picks.push(state)
        else this.picker = this.titled(state)
        break
      }
      case "answered":
        this.answered(piece.ui_id)
        break
      case "action":
        this.action(piece.name, piece.arg, piece.session_id, piece.back)
        break
      case "theme": {
        const { palette, bad } = themeColors(piece.colors)
        this.palette = palette
        if (bad.length > 0) this.showToast(`Theme ${piece.name}: not a colour, the built-in one is used: ${bad.join(", ")}`)
        break
      }
      case "keys":
        this.bindings = piece.bindings
        // The server sends the keys each time the scripts load or reload:
        // their commands may have changed too (#290).
        void this.refreshCommands()
        break
      case "close":
        this.dropView(piece.key)
        break
      case "label":
        this.transcript.label(piece.target, piece.text, pluginStyle(piece.style))
        break
      case "motion":
        this.motion = motionFrom(piece)
        break
      case "words":
        this.words = piece.words.length > 0 ? { words: piece.words, everyMs: piece.every_ms, style: pluginStyle(piece.style) } : undefined
        break
      default:
        break
    }
  }

  /** A pick about another thread than the shown one has that thread's title after its own. */
  private titled(state: Extract<PickerState, { kind: "pick" }>): PickerState {
    // `asked` is the script's own title, so a pick shown again is not named twice.
    const asked = state.asked ?? state.title
    const id = state.sessionId
    if (id === undefined || id === this.session?.session_id) return { ...state, title: asked, asked }
    const about = this.threads.get(id)?.title || "another chat"
    return { ...state, title: `${asked} · ${about}`, asked }
  }

  /** A pick was answered (in any window) or withdrawn: it closes, shown or waiting, without a reply. */
  private answered(uiId: string) {
    this.picks = this.picks.filter((p) => p.uiId !== uiId)
    if (this.picker?.kind === "pick" && this.picker.uiId === uiId) this.closePicker()
  }

  /** Closes the picker; the next waiting pick, if any, opens. */
  private closePicker() {
    const next = this.picks.shift()
    this.picker = next ? this.titled(next) : undefined
  }

  private action(name: Extract<UiPiece, { kind: "action" }>["name"], arg?: string, sessionId?: string, back?: string) {
    switch (name) {
      case "open_agent": {
        if (!arg) return
        // The latest choice wins. One that names a thread moves there, after
        // any move on its way. One for the shown thread waits for a move to
        // a named thread, and comes back (see `contested`); with no move on
        // its way, an agent not known yet is looked up.
        const shown = this.session?.session_id
        const target = sessionId ?? shown
        // A move waiting its turn may go elsewhere: this one goes after it, and it gives way.
        const move = sessionId !== undefined ? this.heading !== undefined || this.queued > 0 || sessionId !== shown : this.contested() || this.queued > 0
        if (target !== undefined && (move || (!this.heading && !this.agents.has(arg)))) {
          void this.openAgentIn(target, arg, back)
          return
        }
        this.openAgent(arg)
        this.viewBack = this.viewing === arg ? back : undefined
        return
      }
      case "compose":
        this.composer.set(arg ?? "")
        return this.changed()
      case "toast":
        if (arg) this.showToast(arg)
        return
      case "open_session":
        if (arg) void this.openSession(arg).catch((error) => this.fail("could not open that session", error))
        return
      case "open_chat":
        if (arg) void this.open(arg, this.cwd).catch((error) => this.fail("could not open the chat", error))
        return
      case "resume":
        return void this.openChatPicker()
      case "help":
        return this.help()
      case "quit":
        this.quit = true
        return this.changed()
      case "clear_screen":
        return void this.open().catch((error) => this.fail("could not start a new chat", error))
    }
  }

  async openChatPicker() {
    try {
      const { chats } = await this.server.request({ type: "chats.list", cwd: this.cwd, scope: "all" })
      // An open pick-list is not dropped unanswered: it waits, first, until the chat picker closes.
      if (this.picker?.kind === "pick") this.picks.unshift(this.picker)
      this.picker = { kind: "chats", picker: chatPicker(chats) }
    } catch (error) {
      this.fail("could not list chats", error)
    }
    this.changed()
  }

  /** `/help`: the keys, then the commands grouped by where they come from. */
  help() {
    this.transcript.info(helpLines(this.commands))
    this.changed()
  }

  notice(text: string, level: "info" | "warn" | "error" = "info") {
    this.transcript.notice(text, level)
    this.changed()
  }

  private fail(what: string, error: unknown) {
    this.sentAt = undefined
    this.notice(`${what}: ${(error as Error).message ?? error}`, "error")
  }

  // Input.

  /** The `/` menu entries for what is typed, if the menu is open. */
  menu(): Command[] | undefined {
    if (this.editing !== undefined || this.cards.length > 0) return undefined
    // A recalled `/command` opens no menu: Up and Down keep going through history.
    if (this.composer.recalling()) return undefined
    const q = query(this.composer.text())
    if (q === undefined) return undefined
    const shown = grouped(filter(this.commands, q), q)
    return shown.length > 0 ? shown : undefined
  }

  /** A key from the terminal, through paste detection, at `now`. */
  input(key: Key) {
    this.give(this.burst.key(key, this.now()))
  }

  /** A bracketed paste from the terminal. */
  pasted(text: string) {
    this.give([...this.burst.flush(), { paste: text }])
  }

  /** Hands on keys held back by paste detection, once due. */
  tick() {
    this.give(this.burst.tick(this.now()))
  }

  /** Hands on inputs; also tells the screen when keys are held, so it ticks them in when due. */
  private give(inputs: Input[]) {
    for (const input of inputs) {
      if ("key" in input) this.key(input.key)
      else this.paste(input.paste)
    }
    if (inputs.length > 0 || this.burst.deadline() !== undefined) this.changed()
  }

  paste(text: string) {
    // A paste goes where keys go. A script's screen or popup and a
    // subagent's view have no text field: it is dropped.
    // A settings form takes it into the field being typed in.
    const top = this.pluginOnTop()
    const form = top === undefined ? undefined : this.screens.get(top)?.form
    if (form && formPaste(form, text)) return this.changed()
    if (top !== undefined || this.viewing !== undefined) return
    // A thread shown on the way to another takes no paste either (see `key`); it holds a guard like typing.
    if (this.transit > 0) return this.typed()
    // Fast typing comes as a paste: a pick-list in its guard takes none of it.
    if (this.picker?.kind === "pick" && this.guardLeft() > 0) return this.typed()
    if (this.picker) {
      for (const c of text) if (!/\p{Cc}/u.test(c)) this.picker.picker.typeChar(c)
      return
    }
    this.typed()
    if (this.composer.isEmpty()) this.pickedForClaude = undefined
    // A card hides the composer: a paste goes into an `Other` answer being
    // typed, as one line, and is dropped otherwise.
    const card = this.cards[0]
    if (this.editing === undefined && card) {
      if (card.kind === "questions" && card.questions.typing !== undefined) {
        card.questions.typing += text.replace(/\r\n?|\n/g, " ").replace(/\p{Cc}/gu, "")
      }
      return
    }
    this.menuSelected = 0
    // A pasted or dropped file: an image becomes a chip, another file `@path`.
    const file = pastedPath(text)
    if (file?.kind === "image") {
      const image = readImage(file.path)
      if (typeof image === "string") this.showToast(image)
      else this.composer.attach(image)
      return
    }
    if (file) return this.composer.insert(`${mention(file.path, this.session?.cwd || this.cwd)} `)
    this.composer.paste(text)
  }

  /** Ctrl+V or Alt+V: the clipboard's image, as a chip. */
  private pasteImage() {
    // One read at a time: each would attach its own copy.
    if (this.readingClipboard) return this.showToast("Reading the clipboard…")
    this.readingClipboard = true
    // The image goes into the input it was asked for, not one sent or switched since.
    const sessionId = this.session?.session_id
    const editing = this.editing
    const sends = this.sends
    void this.clipboard()
      .then((bytes) => {
        this.readingClipboard = false
        if (this.session?.session_id !== sessionId || this.editing !== editing || this.sends !== sends) {
          this.showToast("The input changed before the clipboard's image came: paste it again")
          return this.changed()
        }
        if (!bytes || bytes.length === 0) return this.showToast("No image on the clipboard")
        const image = imageOf(bytes)
        if (typeof image === "string") this.showToast(image)
        else this.composer.attach(image)
        this.changed()
      })
      .catch((error) => {
        this.readingClipboard = false
        this.fail("could not read the clipboard", error)
      })
  }

  /** The files `@` completes to, while the cursor ends an `@query`. */
  mentions(): string[] | undefined {
    if (this.picker || this.editing !== undefined || this.cards.length > 0 || this.composer.recalling()) return undefined
    const before = this.composer.beforeCursor()
    const q = mentionAt(before)
    if (q === undefined || this.mentionClosed === before) return undefined
    const found = fuzzy(q, filesIn(this.session?.cwd || this.cwd), 50)
    return found.length > 0 ? found : undefined
  }

  /** Keys of the open `@` list. False when the key is not the list's. */
  private mentionKey(key: Key, files: string[]): boolean {
    const selected = Math.min(this.menuSelected, files.length - 1)
    if (key.name === "up") this.menuSelected = Math.max(0, selected - 1)
    else if (key.name === "down") this.menuSelected = Math.min(files.length - 1, selected + 1)
    else if (key.name === "tab" || (key.name === "enter" && !key.shift && !key.alt)) {
      const q = mentionAt(this.composer.beforeCursor()) ?? ""
      const file = files[selected]!
      this.composer.replaceBefore(q.length + 1, `${file.includes(" ") ? `@"${file}"` : `@${file}`} `)
      this.menuSelected = 0
    } else if (key.name === "escape") this.mentionClosed = this.composer.beforeCursor()
    else return false
    return true
  }

  key(key: Key) {
    const now = this.now()
    this.lastInput = now
    this.idleSent.clear()
    // Whether what is in front still ignores its answer keys, as drawn before this key.
    const guarded = this.guardLeft(now) > 0
    this.held = guarded
    const plainChar = key.name === "char" && !key.ctrl && !key.alt
    // A script's screen or popup takes every key; ctrl+c closes it if the script does not.
    const shown = this.pluginOnTop()
    const ctrlC = key.ctrl && key.name === "char" && key.char === "c"
    if (!ctrlC) this.quitArmed = undefined
    if (shown) {
      const form = this.screens.get(shown)?.form
      if (form) return this.formKey(key, shown, form, ctrlC === true)
      if (ctrlC) {
        this.dropView(shown)
        // The script hears it, so it does not draw it again.
        this.sendKey("close", shown)
        return
      }
      // A popup just come into sight takes no Enter or characters yet.
      if (guarded && this.popups.has(shown) && (key.name === "enter" || plainChar)) return
      const list = this.listOf(shown)
      if (list) return this.listKey(key, shown, list)
      return this.sendKey(keyName(key), shown)
    }
    // Ctrl+C with chat text selected copies it, and does nothing else.
    if (ctrlC && this.copySelection()) return
    // In a subagent's view: its scroll and fold keys once, the rest are the view's.
    if (this.viewing !== undefined) {
      if (!this.scrollKey(key)) this.viewKey(key)
      return
    }
    // A thread shown on the way to another takes no keys: what they do would land on the wrong thread.
    // Ctrl+C and Ctrl+D still quit, so a slow move never traps the user. A key dropped here is still
    // typing: a card that stays when the thread shows waits out its guard after it.
    if (this.transit > 0) {
      if (ctrlC) return this.transitCancel()
      if (key.ctrl && key.name === "char" && key.char === "d") {
        if (this.composer.isEmpty() && this.cards.length === 0 && !this.picker) this.quit = true
        return
      }
      if (this.scrollKey(key)) return
      this.typed()
      if (key.name === "enter") this.showToast("Opening another thread: send once it shows")
      return
    }
    // A key a script bound, which H7 does not use.
    const name = keyName(key)
    if (!keyReserved(name) && this.bindings.some((b) => b.key === name && b.after_ms === undefined)) return this.sendKey(name)
    if (key.ctrl && key.name === "char" && key.char === "c") return this.cancel()
    if (this.scrollKey(key)) return
    if (this.picker?.kind === "pick") {
      // A pick-list just come into sight, or one the user is typing at, takes no Enter, Esc or characters yet:
      // a reflex Enter or the rest of a sentence must not answer it (its first option is often Allow).
      const editKey = key.name === "backspace" || key.name === "delete"
      if (guarded && (plainChar || editKey)) this.typed()
      if (guarded && (key.name === "enter" || key.name === "escape" || key.name === "char" || editKey)) return
    }
    if (this.picker) return this.pickerKey(key)
    const card = this.cards[0]
    if (this.editing === undefined && card) {
      const typing = card.kind === "questions" && card.questions.typing !== undefined
      // A character the card does not answer to, or a backspace, is the user typing: it holds the guard.
      // An answer key it swallowed does not, so pressing one again answers once the guard ends.
      const editKey = key.name === "backspace" || key.name === "delete"
      if (!typing && ((plainChar && !answers(card, key.char ?? "")) || editKey)) this.typed()
      // Enter, Esc and characters wait out the guard; the arrows only move.
      if (guarded && !typing && (key.name === "enter" || key.name === "escape" || key.name === "char")) return
      return card.kind === "approval" ? this.approvalKey(key, card) : this.questionKey(key, card.questions)
    }
    // Just back after a card or a popup: Enter waits here too, so the `/`
    // or `@` list or a recent chat does not take a second press.
    if (this.held && key.name === "enter" && !key.shift && !key.alt) return
    if (this.composer.isEmpty()) this.pickedForClaude = undefined
    const entries = this.menu()
    if (entries && this.menuKey(key, entries)) return
    // Typing the command's name again undoes a pick.
    if (entries) this.pickedForClaude = undefined
    const files = entries ? undefined : this.mentions()
    if (files && this.mentionKey(key, files)) return
    if ((key.ctrl || key.alt) && key.name === "char" && key.char === "v") return this.pasteImage()
    this.inputKey(key)
  }

  /** A key in a settings form: it edits the form here; a save, a reset or a close goes to the server. */
  private formKey(key: Key, view: string, form: FormView, ctrlC: boolean) {
    const name = key.name === "char" && key.char === " " && !key.ctrl && !key.alt ? "space" : keyName(key)
    const action = ctrlC ? { kind: "close" as const } : formKey(form, name, key.name === "char" ? key.char : undefined)
    if (action.kind === "reply" || action.kind === "close") {
      const op = action.kind === "close" ? { kind: "cancel" as const } : action.op
      const values = action.kind === "reply" ? action.values : undefined
      if (action.kind === "close") {
        this.views.closeForm(form.uiId)
        this.dropView(view)
      }
      this.server
        .request({ type: "ui.form.reply", ui_id: form.uiId, rev: form.piece.rev, op, ...(values ? { values } : {}) })
        .catch((error) => {
          if (action.kind === "close") return
          // A form the server no longer has (it restarted) closes here
          // too; another failure (busy) keeps it and its edits to retry.
          const now = this.screens.get(view)?.form
          if (now?.uiId !== form.uiId) return
          if ((error as { code?: string }).code === "not_found") {
            this.dropView(view)
            this.fail("could not save the settings", error)
          } else {
            now.hint = `not sent: ${(error as Error).message ?? error}; try again`
            this.changed()
          }
        })
    }
    this.changed()
  }

  /** The list screen or popup `key` shows, if it is one. */
  listOf(key: string): ListView | undefined {
    return this.views.listOf(key)
  }

  /** A key in a list: the arrows move its selection here; the rest go to the script with the selected row. */
  private listKey(key: Key, view: string, list: ListView) {
    const page = Math.max(1, this.size.rows - 6)
    if (key.name === "up") moveList(list, -1)
    else if (key.name === "down") moveList(list, 1)
    else if (key.name === "pageup") moveList(list, -page)
    else if (key.name === "pagedown") moveList(list, page)
    else if (key.name === "home") moveList(list, "first")
    else if (key.name === "end") moveList(list, "last")
    else return this.sendKey(keyName(key), view, this.session?.session_id, list.selected)
    this.changed()
  }

  /** The screen or popup keys go to, if one is open: the screen over a popup, the newest of each. */
  pluginOnTop(): string | undefined {
    return this.views.topScreen() ?? this.popupOnTop()
  }

  /**
   * The newest popup, if it shows: not under a subagent's view, the
   * picker, the `/` or `@` list, the shortcuts or a card waiting on the
   * user. One that does not show takes no keys.
   */
  popupOnTop(): string | undefined {
    const key = this.views.topPopup()
    if (key === undefined || this.viewing !== undefined || this.picker || this.cards.length > 0 || this.shortcuts) return undefined
    if (this.menu() || this.mentions()) return undefined
    return key
  }

  /** The screen on top, if one is open. */
  screenOnTop(): PluginScreen | undefined {
    const key = this.views.topScreen()
    return key === undefined ? undefined : this.screens.get(key)
  }

  /**
   * A box for the user came while an idle key's screen (the screensaver)
   * covers the window, with no input since: it closes, so the box shows.
   */
  private closeIdleScreen() {
    if (this.idleSent.size === 0) return
    const key = this.views.topScreen()
    if (key === undefined) return
    this.dropView(key)
    this.sendKey("close", key)
    // The idle wait starts again, from when the box is answered.
    this.idleSent.clear()
    this.lastInput = this.now()
  }

  /** Forgets screen or popup `key` and what the window kept for it: its tick and its blend. */
  private dropView(key: string) {
    this.views.drop(key)
    this.blends.forget(`screen:${key}`)
    this.blends.forget(`popup:${key}`)
  }

  /**
   * Sends `key` to the scripts: for screen or popup `view`, or a key they
   * bound; about the shown session unless `sessionId` says another; with
   * the row selected in a list.
   */
  private sendKey(key: string, view?: string, sessionId = this.session?.session_id, row?: string) {
    this.server
      .request({
        type: "ui.key",
        cwd: this.cwd,
        key,
        columns: this.size.columns,
        rows: this.size.rows,
        ...(view ? { view } : {}),
        ...(sessionId ? { session_id: sessionId } : {}),
        ...(row !== undefined ? { row } : {}),
      })
      .catch(() => {})
  }

  /**
   * Time-driven keys for the scripts: `tick` to the screen on top every
   * `tick_ms`, and each `after_ms` key once after that long without input.
   * Returns how long until the next is due.
   */
  timers(now = this.now()): number | undefined {
    let next: number | undefined
    const due = (ms: number) => {
      next = next === undefined ? ms : Math.min(next, ms)
    }
    const tick = this.views.tick(now)
    if (tick) {
      if (tick.send) this.sendKey("tick", tick.key)
      due(tick.wait)
    }
    if (this.lastInput === 0) this.lastInput = now
    // A running turn or a box waiting on the user is not idle either.
    // Nor is a move on its way: the thread shown meanwhile is not the one the key is for.
    if (this.session?.busy || this.cards.length > 0 || this.transit > 0) this.lastInput = now
    for (const binding of this.bindings) {
      if (binding.after_ms === undefined || this.idleSent.has(binding.key)) continue
      const left = binding.after_ms - (now - this.lastInput)
      if (left <= 0) {
        this.idleSent.add(binding.key)
        this.sendKey(binding.key)
      } else due(left)
    }
    return next
  }

  /** Keys that scroll the chat or unfold tools, whatever has the focus. False if not one. */
  private scrollKey(key: Key): boolean {
    const pickerOpen = this.picker !== undefined
    const scroll = this.viewing !== undefined ? this.agentScroll : this.scroll
    if (key.name === "pageup" && !pickerOpen) scroll.page(-1)
    else if (key.name === "pagedown" && !pickerOpen) scroll.page(1)
    else if (key.ctrl && key.name === "up") scroll.by(-3)
    else if (key.ctrl && key.name === "down") scroll.by(3)
    else if (key.ctrl && key.name === "home") scroll.by(-Number.MAX_SAFE_INTEGER)
    else if (key.ctrl && key.name === "end") scroll.toBottom()
    else if (key.ctrl && key.name === "char" && key.char === "o") this.toggleAll()
    else return false
    return true
  }

  /**
   * Up, Down, Enter and Esc on the home screen's recent chats, and a digit:
   * alt+digit opens that chat, a plain one only once Up or Down chose the
   * list (else it starts a message, as `3 bugs to fix`). False if not one.
   */
  private recentKey(key: Key): boolean {
    if (!this.isHome() || !this.composer.isEmpty() || this.editing !== undefined || this.recent.length === 0) return false
    const last = this.recent.length - 1
    const at = this.recentSelected
    const opens = key.name === "char" && !key.ctrl && (key.alt || at !== undefined) && /^[1-9]$/.test(key.char ?? "")
    const digit = opens ? Number(key.char) - 1 : undefined
    if (digit !== undefined && digit <= last) {
      const chat = this.recent[digit]!
      this.recentSelected = undefined
      this.open(chat.id, chat.cwd || this.cwd).catch((error) => this.fail("could not open the chat", error))
    } else if (key.name === "up") this.recentSelected = at === undefined ? last : Math.max(0, at - 1)
    else if (key.name === "down") this.recentSelected = at === undefined ? 0 : Math.min(last, at + 1)
    else if (key.name === "escape" && at !== undefined) this.recentSelected = undefined
    else if (key.name === "enter" && at !== undefined && !key.shift && !key.alt) {
      const chat = this.recent[at]!
      this.recentSelected = undefined
      this.open(chat.id, chat.cwd || this.cwd).catch((error) => this.fail("could not open the chat", error))
    } else return false
    return true
  }

  private inputKey(key: Key) {
    if (this.recentKey(key)) return
    const c = key.name === "char" ? key.char : undefined
    // `?` on an empty input shows the shortcuts; any key hides them.
    if (this.shortcuts) {
      this.shortcuts = false
      if (c === "?" || key.name === "escape") return
    } else if (c === "?" && !key.ctrl && !key.alt && this.composer.isEmpty() && this.editing === undefined) {
      this.shortcuts = true
      return
    }
    if (c !== undefined && !key.ctrl) this.recentSelected = undefined
    if (key.ctrl && c === "d" && this.composer.isEmpty()) this.quit = true
    else if (key.ctrl && c === "r") void this.openChatPicker()
    else if (key.ctrl && c === "n") void this.nextNeedingYou()
    else if ((key.ctrl && c === "j") || c === "\n") this.composer.insert("\n")
    else if (key.name === "enter" && (key.shift || key.alt)) this.composer.insert("\n")
    // Just back after a card or a popup: Enter waits, so a second press does not send the draft.
    else if (key.name === "enter") {
      if (!this.held) this.submit()
    } else if (key.name === "escape" && this.editing !== undefined) this.endEdit()
    else if (key.name === "escape" && this.session?.busy) this.interrupt()
    else if (c !== undefined && !key.ctrl && !key.alt) {
      this.composer.insert(c)
      this.typed()
      this.menuSelected = this.menuStart()
    } else if (key.name === "backspace") {
      this.composer.backspace()
      this.typed()
      this.menuSelected = this.menuStart()
    } else if (key.name === "delete") {
      this.composer.delete()
      this.typed()
    }
    else if (key.name === "left") this.composer.left()
    else if (key.name === "right") this.composer.right()
    else if (key.name === "up") this.composer.up()
    else if (key.name === "down") this.composer.down()
    else if (key.name === "home") this.composer.home()
    else if (key.name === "end") this.composer.end()
  }

  /** Where the `/` menu's highlight starts for what is typed: a command typed in full, else the first. */
  private menuStart(): number {
    return exactAt(this.menu(), query(this.composer.text()))
  }

  /** Keys of the open `/` menu. False when the key is not the menu's. */
  private menuKey(key: Key, entries: Command[]): boolean {
    const selected = Math.min(this.menuSelected, entries.length - 1)
    const entry = entries[selected]!
    if (key.name === "up") this.menuSelected = Math.max(0, selected - 1)
    else if (key.name === "down") this.menuSelected = Math.min(entries.length - 1, selected + 1)
    else if (key.name === "tab") {
      this.pickedForClaude = toClaude(entry, this.commands) ? entry.name : undefined
      this.composer.set(`/${entry.name} `)
    } else if (key.name === "enter" && !key.shift && !key.alt) {
      this.pickedForClaude = toClaude(entry, this.commands) ? entry.name : undefined
      this.composer.set(`/${entry.name}`)
      this.submit()
    } else if (key.name === "escape") this.composer.clear()
    else return false
    return true
  }

  /**
   * An approval: 1 or y allows; 2 allows and stops asking for the rest of
   * the session, when Claude offers it; the last, n or Esc says no and,
   * for the main agent's own request, stops the turn, so the user can say
   * what to do instead. A subagent's no stops nothing else: the main turn
   * and the other subagents go on. e edits the input first.
   */
  private approvalKey(key: Key, card: Approval) {
    const options = approvalOptions(card)
    const last = options.length - 1
    let answer: ApprovalAnswer | "edit"
    let scope: ApproveScope | undefined
    const n = key.name === "char" && !key.ctrl && /^[1-9]$/.test(key.char ?? "") ? Number(key.char) - 1 : undefined
    if (key.name === "up") return void (this.cardChoice = Math.max(0, this.cardChoice - 1))
    if (key.name === "down") return void (this.cardChoice = Math.min(last, this.cardChoice + 1))
    if (key.name === "enter") ({ answer, scope } = options[Math.min(last, this.cardChoice)]!)
    else if (n !== undefined && n <= last) ({ answer, scope } = options[n]!)
    else if (key.name === "char" && !key.ctrl && key.char === "y") answer = "yes"
    else if (key.name === "char" && !key.ctrl && key.char === "n") answer = "no"
    else if (key.name === "char" && !key.ctrl && key.char === "e") {
      // Its input was cut to fit: editing it would send the cut text back.
      if (card.cut) return this.showToast("This input is too large to edit here: allow or deny it as it is")
      answer = "edit"
    } else if (key.name === "escape") answer = "no"
    else return
    // Not while reconnecting: the answer could not go, so nothing is recorded and the card stays.
    if (answer !== "edit" && this.reconnecting) return this.showToast("Reconnecting to h7-server: answer once it is back")
    this.cardChoice = 0
    const agent = this.agentOf(card.agentId)
    if (agent && answer !== "edit") {
      const { target } = toolVerb(card.tool, card.input, this.transcript.cwd)
      const verb = answer === "no" ? "declined" : "approved"
      const number = options.findIndex((o) => o.answer === answer && o.scope === scope) + 1
      this.transcript.record({ n: agent.n, name: agent.name, verb, what: target || card.tool, answer: String(number), question: false })
    }
    if (answer === "yes") this.approve(card.requestId, { decision: "allow" })
    // The session is the default: a server without scopes takes it so.
    else if (answer === "always") this.approve(card.requestId, { decision: "always", ...(scope && scope !== "session" ? { scope } : {}) })
    else if (answer === "no") {
      this.approve(card.requestId, { decision: "deny", reason: "The user said no and will say what to do instead." })
      if (this.session?.busy && card.agentId === undefined) this.interrupt()
    } else {
      this.editDraft = this.composer.save()
      this.composer.set(JSON.stringify(card.input ?? {}, null, 2))
      this.editing = card.requestId
    }
  }

  /** Leaves editing an approval's input: the input gets back what it held before. */
  private endEdit() {
    if (this.editing === undefined) return
    this.editing = undefined
    if (this.editDraft) this.composer.restore(this.editDraft)
    else this.composer.clear()
    this.editDraft = undefined
  }

  private approve(requestId: string, answer: { decision: Decision; input?: unknown; reason?: string; scope?: ApproveScope }) {
    if (this.reconnecting) return this.showToast("Reconnecting to h7-server: answer once it is back")
    this.cards = this.cards.filter((c) => cardId(c) !== requestId)
    const session = this.session
    if (!session) return
    this.server
      .request({ type: "session.approve", session_id: session.session_id, request_id: requestId, ...answer })
      .catch((error) => this.failed("could not answer", error, session.session_id))
  }

  private questionKey(key: Key, questions: Questions): void {
    let step: Step = "stay"
    if (questions.typing !== undefined) {
      if (key.name === "char" && key.char && !key.ctrl && !key.alt) step = questions.type(key.char)
      else if (key.name === "enter" || key.name === "escape" || key.name === "backspace") step = questions.type(key.name)
      return this.questionStep(step, questions)
    }
    // A number picks that option: a single choice answers at once, a multiple one ticks it.
    const n = key.name === "char" && !key.ctrl && /^[1-9]$/.test(key.char ?? "") ? Number(key.char) - 1 : undefined
    const count = questions.reviewing() ? 2 : questions.choices()
    if (n !== undefined && n < count) {
      questions.cursor = n
      if (questions.current()?.multi_select && n < (questions.current()?.options.length ?? 0)) return questions.toggle()
      return this.questionStep(questions.choose(), questions)
    }
    if (key.name === "up") questions.moveBy(-1)
    else if (key.name === "down") questions.moveBy(1)
    else if (key.name === "tab" && key.shift) questions.go(-1)
    else if (key.name === "tab") questions.go(1)
    else if (key.name === "left") questions.go(-1)
    else if (key.name === "right") questions.go(1)
    else if (key.name === "char" && key.char === " ") questions.toggle()
    else if (key.name === "enter") step = questions.choose()
    else if (key.name === "escape") step = "cancel"
    this.questionStep(step, questions)
  }

  private questionStep(step: Step, questions: Questions) {
    if (step === "cancel") return this.approve(questions.requestId, { decision: "deny", reason: "The user dismissed the questions." })
    if (step !== "submit") return
    if (this.reconnecting) return this.showToast("Reconnecting to h7-server: answer once it is back")
    const card = this.cards.find((c) => cardId(c) === questions.requestId)
    const agent = this.agentOf(card?.agentId)
    if (agent) {
      const first = questions.questions[0]
      const answer = Object.values(questions.answers).join("; ")
      this.transcript.record({ n: agent.n, name: agent.name, verb: "answered", what: first?.question ?? "", answer, question: true })
    }
    this.cards = this.cards.filter((c) => cardId(c) !== questions.requestId)
    const session = this.session
    if (!session) return
    this.server
      .request({
        type: "session.answer",
        session_id: session.session_id,
        request_id: questions.requestId,
        answers: questions.answers,
      })
      .catch((error) => this.failed("could not answer", error, session.session_id))
  }

  private pickerKey(key: Key) {
    const state = this.picker!
    const picker = state.picker
    switch (key.name) {
      case "escape":
        this.closePicker()
        if (state.kind === "pick") this.reply(state.uiId, null)
        return
      case "up":
        return picker.moveBy(-1)
      case "down":
        return picker.moveBy(1)
      case "pageup":
        return picker.moveBy(-10)
      case "pagedown":
        return picker.moveBy(10)
      case "backspace":
        return picker.backspace()
      case "char": {
        // A pick-list's number chooses its option; enter applies it.
        const n = key.char && /^[1-9]$/.test(key.char) && !picker.filter ? Number(key.char) : 0
        if (state.kind === "pick" && n > 0 && n <= picker.visible().length) picker.selected = n - 1
        else if (key.char && !key.ctrl) picker.typeChar(key.char)
        return
      }
      case "enter": {
        this.closePicker()
        if (state.kind === "pick") return this.reply(state.uiId, state.picker.chosenIndex() ?? null)
        const chat = state.picker.chosen()
        if (chat) this.open(chat.id, chat.cwd || this.cwd).catch((error) => this.fail("could not open the chat", error))
        return
      }
      default:
        return
    }
  }

  private reply(uiId: string, value: number | null) {
    this.server.request({ type: "ui.reply", ui_id: uiId, value }).catch((error) => this.fail("could not answer", error))
  }

  /** Copies the mouse selection and clears it. False if nothing is selected. */
  copySelection(): boolean {
    const selection = this.selection
    const text = selection?.text() ?? ""
    if (!selection || !text) return false
    const copied = selection.copy(text)
    selection.clear()
    this.showToast(copied ? "Copied to the clipboard" : "Shift+drag to copy with the terminal")
    return true
  }

  /**
   * Ctrl+C: close the picker, stop the turn, or clear the input; with
   * nothing to stop or clear, the first press says how to quit and a
   * second within `QUIT_MS` quits.
   */
  private cancel() {
    const now = this.now()
    if (this.picker) {
      const state = this.picker
      this.closePicker()
      if (state.kind === "pick") this.reply(state.uiId, null)
    } else if (this.editing !== undefined) this.endEdit()
    else if (this.session?.busy) this.interrupt()
    // A card hides the composer: its draft is not cleared, and Ctrl+C does
    // not quit with the card unanswered.
    else if (this.cards.length > 0) this.showToast("Answer the card first, or Esc to dismiss it")
    else if (!this.composer.isEmpty()) this.composer.clear()
    else return this.armQuit(now)
    this.quitArmed = undefined
  }

  /**
   * Ctrl+C on a thread shown on the way to another: it closes a picker,
   * and otherwise quits on a second press. The card, the draft and the
   * turn belong to a thread that is only on the way: a card there cannot
   * be answered, so it must not keep the user from quitting.
   */
  private transitCancel() {
    if (!this.picker) return this.armQuit(this.now())
    const state = this.picker
    this.closePicker()
    if (state.kind === "pick") this.reply(state.uiId, null)
    this.quitArmed = undefined
  }

  /** The first press says how to quit; a second within `QUIT_MS` quits. */
  private armQuit(now: number) {
    if (this.quitArmed !== undefined && now <= this.quitArmed) {
      this.quit = true
      this.quitArmed = undefined
      return
    }
    this.quitArmed = now + QUIT_MS
    this.showToast("Press Ctrl+C again to quit", QUIT_MS)
  }

  private interrupt() {
    const session = this.session
    if (!session) return
    this.server
      .request({ type: "session.interrupt", session_id: session.session_id })
      .catch((error) => this.failed("could not interrupt", error, session.session_id))
  }

  private submit() {
    if (this.composer.text().trim().length === 0) return
    // The draft stays until the thread is open again.
    if (this.reconnecting) return this.showToast("Reconnecting to h7-server: send once it is back")
    // One too large would never reach the server: it stays in the input.
    if (this.editing === undefined) {
      const message = this.composer.message()
      const tooBig = messageTooBig(message.text.trimEnd(), message.images)
      if (tooBig) return this.showToast(tooBig)
    }
    const draft = this.composer.save()
    const taken = this.composer.takeMessage()
    this.sends++
    const text = taken.text.trimEnd()
    const images = taken.images
    this.menuSelected = 0
    this.scroll.toBottom()
    const session = this.session
    if (this.editing !== undefined) {
      const requestId = this.editing
      try {
        const input: unknown = JSON.parse(text)
        this.endEdit()
        this.approve(requestId, { decision: "allow", input })
      } catch (error) {
        this.transcript.notice(`that input is not valid JSON: ${(error as Error).message}`, "error")
        this.composer.set(text)
      }
      return
    }
    if (!session) return
    const parsed = parseCommand(text)
    // Picked in the menu over a plugin's command of the same name: straight to Claude.
    const command = parsed?.name === this.pickedForClaude ? undefined : parsed
    this.pickedForClaude = undefined
    // The working line shows at once, before the server says the turn started.
    if (!command && !session.busy) this.sentAt = this.now()
    void (async () => {
      try {
        if (command) {
          const { handled } = await this.server.request({
            type: "command.run",
            session_id: session.session_id,
            cwd: this.cwd,
            name: command.name,
            args: command.args,
          })
          if (handled) return
          if (!session.busy) this.sentAt ??= this.now()
          this.changed()
        }
        const attachments = images.map((image) => ({ kind: "image" as const, ...image }))
        await this.server.request({
          type: "session.send",
          session_id: session.session_id,
          text,
          ...(attachments.length > 0 ? { attachments } : {}),
        })
      } catch (error) {
        // Not sent (a thread that is gone, a dropped connection): the
        // message, images too, waits in the input, unless something else
        // was typed meanwhile.
        await this.failed("could not send", error, session.session_id)
        if (this.composer.isEmpty()) {
          this.composer.restore(draft)
          this.changed()
        }
      }
    })()
  }

  /** What is typed and not sent, for when the window goes without sending it. */
  draft(): string {
    return this.composer.text()
  }
}
