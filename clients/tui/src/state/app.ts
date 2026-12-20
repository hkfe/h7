// The TUI's state and what keys do. Everything it shows comes from the
// server; it decides nothing but what to draw and which request to send.

import type { Attached, ChatsChangedMessage, EventMessage, Request, Results, SessionsChangedMessage, UiMessage } from "../connection/client"
import { Burst, type Input } from "../input/burst"
import { clipboardImage, filesIn, fuzzy, imageOf, mention, mentionAt, messageTooBig, pastedPath, readImage } from "../input/attach"
import { Composer, type Draft } from "../input/composer"
import type { Key } from "../input/key"
import type { Agent, ApproveScope, Chat, Command, Decision, Event, KeyBinding, SessionInfo, Transition, UiPiece } from "../protocol"
import { Reveal } from "../ui/reveal"
import { Scroll } from "../ui/scroll"
import { FALLBACK, type Palette, themeColors } from "../ui/theme"
import { Animator, FALLBACK_MOTION, type Motion, motionFrom, spinAt } from "../ui/motion"
import { Blends } from "../ui/blend"
import { type Line, type Style, pluginStyle, span } from "../view/text"
import { type ListView, adopt, move as moveList } from "../ui/list"
import { type FormView, adoptForm, formKey, formPaste } from "../ui/form"
import { running, toolVerb } from "../view/tools"
import { folds, type Item, Transcript } from "../view/transcript"
import { GROUPS, filter, origin, parseCommand, query, toClaude } from "./menu"
import { Picker, chatPicker } from "./picker"
import { type ApprovalAnswer, approvalOptions } from "../ui/cards"
import { exactAt, grouped } from "../ui/menu"
import { Questions, type Step } from "./questions"

/** A subagent's own event, as `agent_event` carries it. */
type AgentEvent = Extract<Event, { kind: "agent_event" }>

const HELP: [string, string][] = [
  ["enter", "send"],
  ["shift+enter, ctrl+j", "new line"],
  ["up, down", "recall sent messages"],
  ["esc", "stop the turn"],
  ["ctrl+c", "copy the selection, stop the turn, clear the input, or quit (twice)"],
  ["ctrl+r", "open another chat"],
  ["/", "commands"],
  ["pgup, pgdn, ctrl+up, ctrl+down, wheel", "scroll the chat (ctrl+end: back to the bottom)"],
  ["ctrl+o, click", "unfold tools and thoughts"],
  ["drag", "select chat text and copy it (shift+drag: the terminal's own selection)"],
  ["up, down (empty chat)", "pick a recent chat; enter opens it"],
  ["? (empty input)", "show the shortcuts"],
  ["1, 2, 3 or y, e, n", "answer an approval: yes, edit the input first, no"],
]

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
  /** The server's epoch (`hello_ok`): a new one after a restart; 0 while down. Fakes may not have it. */
  readonly epoch?: number
}

/** `at` is when the card came. */
export type Card =
  | { kind: "approval"; requestId: string; tool: string; input: unknown; always?: string; scopes?: ApproveScope[]; agentId?: string; toolUseId?: string; cut?: boolean; at?: number }
  | { kind: "questions"; questions: Questions; agentId?: string; toolUseId?: string; at?: number }

/** Pinned chats first, then the newest. */
const byPin = (chats: Chat[]) => [...chats].sort((a, b) => Number(b.pinned) - Number(a.pinned) || b.updated_at - a.updated_at)

/** The request a card answers. */
const cardId = (card: Card) => (card.kind === "approval" ? card.requestId : card.questions.requestId)

/** A card, a popup or a script's pick-list in front waits out the guard before it takes its keys. */
const guardedFront = (front: string) => front.startsWith("card:") || front.startsWith("popup:") || front.startsWith("pick:")

/** True if character `c` answers `card` (or moves its choice): a number, y, n or e; a space ticks a question's option. */
const answers = (card: Card, c: string) => (card.kind === "approval" ? /^[1-9yne]$/.test(c) : /^[1-9 ]$/.test(c))

type PickOption = Extract<UiPiece, { kind: "pick" }>["options"][number]
export type PickerState =
  | { kind: "chats"; picker: Picker<Chat> }
  | { kind: "pick"; uiId: string; title: string; picker: Picker<PickOption>; sessionId?: string; asked?: string }

/** A status line segment from a script: styled spans. */
export interface Segment {
  spans: Line
}

export interface Panel {
  title: string
  lines: { text: string; style?: Style }[][]
}

export interface AppOptions {
  cwd: string
  version: string
  /** The user's home folder, shown as `~`. */
  home?: string
  now?: () => number
  /** The image on the clipboard, as bytes (tests give a fake). */
  clipboard?: () => Promise<Uint8Array | undefined>
}

/** A script's full-window screen. */
export interface PluginScreen {
  key: string
  lines: Line[]
  /** A subagent whose transcript shows under the lines. */
  view?: string
  hint?: Line
  tickMs?: number
  /** How it blends into new lines. */
  transition?: Transition
  /** A list (the `list` piece) in place of the lines. */
  list?: ListView
  /** A settings form (the `form` piece) in place of the lines. */
  form?: FormView
}

/** A script's popup over the chat. */
export interface PluginPopup {
  key: string
  title: string
  right?: string
  footer?: string
  lines: Line[]
  width?: number
  transition?: Transition
  /** A list (the `list` piece, placed as a popup) in place of the lines. */
  list?: ListView
}

/** Keys H7 itself uses, which scripts cannot take. */
const CORE_KEYS = new Set(["ctrl+c", "ctrl+d", "ctrl+r", "ctrl+j", "ctrl+o", "ctrl+v", "alt+v", "ctrl+up", "ctrl+down", "ctrl+home", "ctrl+end"])

/**
 * Keys the cards, the lists and the composer answer to, and any plain
 * character: a script's binding for one would take it from them, so it
 * never fires.
 */
const TUI_KEYS = new Set([
  "enter", "shift+enter", "alt+enter", "esc", "tab", "shift+tab", "up", "down", "left", "right",
  "home", "end", "pageup", "pagedown", "backspace", "delete",
])

/** True for a key H7 uses itself, which goes to no script's binding. */
export const keyReserved = (name: string) => CORE_KEYS.has(name) || TUI_KEYS.has(name) || [...name].length === 1

/** A script's line of spans, in H7's styles. */
const pluginLine = (row: { text: string; style?: Parameters<typeof pluginStyle>[0] }[]): Line =>
  row.map((s) => span(s.text, pluginStyle(s.style)))

/** A key as scripts name it: `ctrl+b`, `shift+tab`, `esc`, `up`, `s`. */
export function keyName(key: Key): string {
  const mods = `${key.ctrl ? "ctrl+" : ""}${key.alt ? "alt+" : ""}`
  if (key.name === "char") return `${mods}${key.char ?? ""}`
  const name = key.name === "escape" ? "esc" : key.name
  return `${mods}${key.shift ? "shift+" : ""}${name}`
}

/** A message that did not go: its thread, what was in the input, and the `send_id` it went with (none: it goes with a new one). */
type Unsent = { session: string; draft: Draft; sendId?: string }

/** A message that did not go, back in the input (see `App.restore`): its text and images' data as given back. */
type Restored = Unsent & { text: string; images: string[] }

/**
 * A message the server took that Claude may not have yet (see
 * `App.unconfirmed`), from the moment it is sent: `pending` until the
 * reply says `sending` or `queued`. `started`: its `user` event came (its
 * turn started); `ended`: Claude stopped before the reply came;
 * `movedOn`: its thread was replaced, and it waits in the new one (see
 * `App.replaced`), so its send's reply or failure does nothing more.
 */
type Unconfirmed = Unsent & { sendId: string; state: "pending" | "sending" | "queued"; started?: boolean; ended?: boolean; movedOn?: boolean }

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
  /** Status segments from plugins, by key: on the right of the status line. */
  segments = new Map<string, Segment>()
  /** Segments for the top line's right end (`slot: "top"`), by key. */
  corner = new Map<string, Segment>()
  /** Panels from plugins, by key. */
  panels = new Map<string, Panel>()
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
  /** Scripts' full-window screens and popups, by key; the last opened is on top. */
  screens = new Map<string, PluginScreen>()
  /** Settings forms closed here, by ui_id: a redraw of one that comes late is dropped. */
  private closedForms = new Set<string>()
  popups = new Map<string, PluginPopup>()
  /** The window's size, for scripts that draw to it. */
  size = { columns: 80, rows: 24 }
  /** When the last key or wheel turn came; which `after_ms` keys went since. */
  private lastInput = 0
  private idleSent = new Set<string>()
  /** When each screen last had its `tick`. */
  private ticked = new Map<string, number>()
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
  /** Messages that could not be sent while something else was in the input, each with its thread and `send_id`: one comes back to that thread's input once it is empty there (a send, or the thread opened). */
  private waiting: Unsent[] = []
  /** The message that did not go, back in the input, until the next send: sent then as it was given back, in its thread, it keeps its `send_id`, so the server never sends it twice. */
  private restored: Restored | undefined
  /**
   * Messages the server took but had not given to Claude when it replied
   * (`sending`, `queued`), each with its `send_id`: if Claude stops before
   * it has one (`ended`), it comes back to the input, and sent again the
   * server says whether it went. Only the shown thread's are followed,
   * from the moment each is sent: an `ended` read in the same chunk as
   * the reply is handled before the reply is.
   */
  private unconfirmed: Unconfirmed[] = []
  /** The thread left's `unconfirmed`: if that thread is replaced, they come back in the new one (see `replaced`). */
  private left: Unconfirmed[] = []
  /** The interrupted thread a message went to: a second Enter before its turn shows sends no "continue". */
  private continuing: string | undefined
  /** The session's subagents, by id. */
  agents = new Map<string, Agent>()
  /** Each subagent's own transcript, by its id. */
  private agentTranscripts = new Map<string, Transcript>()
  /** Subagents whose transcript came whole, from their first event. */
  private agentComplete = new Set<string>()
  /** Each subagent's next event index: one below it is already shown. */
  private agentNext = new Map<string, number>()
  /** Live events of subagents being fetched, held until the reply is in. */
  private agentHeld = new Map<string, { event: AgentEvent; at: number | undefined }[]>()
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
  /** The thread the server has this connection on, from its last attach reply. */
  private on: string | undefined
  /** The connection dropped and is not back, or the thread is not open again yet. */
  reconnecting = false
  /** It dropped because the server was stopped on purpose (`h7 stop`): the window waits for one to appear. */
  serverStopped = false
  /** The server's epoch when the shown thread was last opened: a rejoin on another one is on a restarted server. */
  private shownEpoch: number | undefined
  /** Sessions the server said are gone: a late record of one does not bring it back. */
  private gone = new Set<string>()
  /** How many times the connection dropped. */
  private drops = 0
  /** The shown thread went (closed elsewhere): a new chat is being opened. */
  private movingOn = false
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
    const screen = [...this.screens.keys()].pop()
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
    const last = this.transcript.items[this.transcript.items.length - 1]
    if (last?.kind === "tool" && running(last.tool)) {
      const input = (last.tool.input ?? {}) as Record<string, unknown>
      const str = (k: string) => (typeof input[k] === "string" ? (input[k] as string) : "")
      const base = (path: string) => path.split(/[\\/]/).pop() ?? path
      switch (last.tool.name) {
        case "Bash":
        case "PowerShell": {
          const words = str("command").trim().split(/\s+/)
          const skip = new Set(["python", "python3", "py", "-m", "uv", "run", "npx", "bunx", "sudo"])
          const word = words.find((w) => !skip.has(w)) ?? words[0] ?? ""
          return word ? `Running ${base(word)}` : "Running"
        }
        case "Read":
          return `Reading ${base(str("file_path"))}`
        case "Edit":
        case "MultiEdit":
          return `Editing ${base(str("file_path"))}`
        case "Write":
          return `Writing ${base(str("file_path"))}`
        case "Grep":
        case "Glob":
        case "WebSearch":
          return "Searching"
        case "WebFetch":
          return "Fetching"
        case "Task":
        case "Agent":
          return "Delegating"
        default:
          return "Working"
      }
    }
    if (last?.kind === "assistant" && !last.done) return "Writing"
    return "Thinking"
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
    const session = this.session
    if (session?.session_id !== sessionId || this.reconnecting || this.movingOn) return
    this.movingOn = true
    try {
      await this.open(undefined, session.cwd || this.cwd)
      if (this.session) this.replaced(sessionId, this.session.session_id)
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
    let transcript = this.agentTranscripts.get(id)
    if (!transcript) {
      transcript = new Transcript(this.transcript.cwd)
      this.agentTranscripts.set(id, transcript)
    }
    return transcript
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
    if (!this.agents.has(id)) return
    if (this.viewing !== id) {
      this.agentScroll = new Scroll()
      this.agentExpanded.clear()
    }
    this.viewing = id
    this.changed()
    if (!this.agentComplete.has(id)) this.fetchAgent(id)
  }

  /** Moves the window to thread `sessionId`, then shows its subagent `id`. */
  private async openAgentIn(sessionId: string, id: string, back?: string) {
    try {
      await this.openSession(sessionId)
      if (this.session?.session_id !== sessionId) return
      if (!this.agents.has(id)) {
        const result = await this.server.request({ type: "session.agent", session_id: sessionId, agent_id: id })
        if (this.session?.session_id !== sessionId) return
        this.agents.set(id, result.agent)
      }
      this.openAgent(id)
      this.viewBack = this.viewing === id ? back : undefined
    } catch (error) {
      this.fail("could not open that agent", error)
    }
  }

  /** Fetches subagent `id`'s whole transcript. */
  private fetchAgent(id: string) {
    const session = this.session
    if (!session) return
    this.agentComplete.add(id)
    // Live events that come before the reply are held: the reply replaces
    // the transcript, and may or may not have them already.
    const held: { event: AgentEvent; at: number | undefined }[] = []
    this.agentHeld.set(id, held)
    const release = () => {
      if (this.agentHeld.get(id) !== held) return
      this.agentHeld.delete(id)
      for (const { event, at } of held) this.agentEvent(event, at)
    }
    this.server
      .request({ type: "session.agent", session_id: session.session_id, agent_id: id })
      .then((result) => {
        // A reply after a switch belongs to the chat left.
        if (this.session?.session_id !== session.session_id) return
        const transcript = new Transcript(this.transcript.cwd)
        for (const event of result.events) transcript.apply(event)
        this.agentTranscripts.set(id, transcript)
        this.agentNext.set(id, result.next)
        this.agents.set(id, result.agent)
        this.agentComplete.add(id)
        release()
        this.changed()
      })
      .catch((error) => {
        if (this.session?.session_id !== session.session_id) return
        this.agentComplete.delete(id)
        release()
        this.fail("could not open the agent", error)
      })
  }

  /** One event of subagent `event.agent_id`'s own stream, unless it is already shown. */
  private agentEvent(event: AgentEvent, at: number | undefined) {
    const next = this.agentNext.get(event.agent_id)
    if (next !== undefined && event.index < next) return
    const known = this.agentTranscripts.has(event.agent_id)
    if (!known && event.index === 0) this.agentComplete.add(event.agent_id)
    this.agentTranscript(event.agent_id).apply(event.event, at)
    this.agentNext.set(event.agent_id, event.index + 1)
  }

  /** Keys inside a subagent: [ and ] step between agents, Esc goes back; it is read-only. */
  private viewKey(key: Key) {
    const list = this.agentList()
    const at = list.findIndex((a) => a.id === this.viewing)
    if (key.name === "escape" || (key.ctrl && key.name === "char" && key.char === "c")) {
      this.viewing = undefined
      const back = this.viewBack
      this.viewBack = undefined
      // Back where it was opened from: the script draws its list again.
      if (back !== undefined && key.name === "escape") this.sendKey(back)
      return
    }
    // A key a script bound, which the view does not use (ctrl+b, ctrl+t).
    const name = keyName(key)
    if ((key.ctrl || key.alt) && !keyReserved(name) && this.bindings.some((b) => b.key === name && b.after_ms === undefined)) {
      this.viewing = undefined
      this.viewBack = undefined
      return this.sendKey(name)
    }
    if (key.name === "char" && key.char === "[" && at > 0) this.openAgent(list[at - 1]!.id)
    else if (key.name === "char" && key.char === "]" && at < list.length - 1) this.openAgent(list[at + 1]!.id)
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
   */
  private async attach(request: Extract<Request, { type: "session.open" }>) {
    const n = ++this.attaches
    await this.server.request(request, (reply) => {
      const id = reply.session.session_id
      const again = id === this.on
      this.on = id
      if (n !== this.attaches) return
      // The thread it is on already (opened again): nothing it shows changes.
      if (again && id === this.session?.session_id) return this.kept(reply.session)
      this.show(reply.session, reply.transcript)
    })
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
    // A "continue" may not have gone: Enter on an empty input sends it again.
    this.continuing = undefined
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
      // Another thread than the one lost: what waited for that one follows.
      if (drop === this.drops && before && this.session) this.replaced(before.session_id, this.session.session_id)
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
    const rejoin = before?.session_id === session.session_id
    const kept = new Map<string, Card>(rejoin ? this.cards.map((card) => [cardId(card), card] as const) : [])
    this.session = session
    // A message of this thread that could not be sent, if the input is
    // empty; one of another thread, left as it came back, waits for it
    // (unless a reconnect lost that thread: it goes with the window).
    if (!rejoin) {
      // Messages on their way in a thread left: their events no longer
      // come. They go with a thread that replaces it.
      this.left = this.unconfirmed
      this.unconfirmed = []
      // The input the edit hid first: a draft of the thread left, given
      // back there, waits for it.
      this.endEdit()
      if (!this.reconnecting) this.setAside(session.session_id)
      this.bringBack(session.session_id)
    }
    this.gone.delete(session.session_id)
    this.keepRecord(session)
    this.cards = []
    // The server replays the session's status and panel pieces after the reply.
    this.segments.clear()
    this.corner.clear()
    this.panels.clear()
    this.expanded.clear()
    this.scroll.toBottom()
    this.cost = 0
    this.context = { used: 0, window: 0 }
    this.agents.clear()
    this.agentTranscripts.clear()
    this.agentComplete.clear()
    this.agentNext.clear()
    this.agentHeld.clear()
    this.viewing = undefined
    this.transcript = new Transcript(session.cwd || this.cwd)
    this.recent = []
    this.recentSelected = undefined
    for (const event of transcript) this.follow(event, false)
    if (rejoin) this.reconcile(transcript, session.busy)
    this.shownEpoch = this.server.epoch
    if (!session.busy) {
      // A subagent may still ask after the main turn ends, as on
      // `turn_ended`: its cards stay, and all of them while the server
      // says the session waits for an answer.
      if (!session.waiting) this.cards = this.cards.filter((card) => card.agentId !== undefined)
      this.transcript.close()
    }
    this.cards = this.cards.map((card) => kept.get(cardId(card)) ?? card)
    // The approval being edited is gone: the composer gets its draft back.
    if (this.editing !== undefined && !this.cards.some((card) => cardId(card) === this.editing)) this.endEdit()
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
      case "agent_event": {
        const at = live ? this.now() : undefined
        const held = this.agentHeld.get(event.agent_id)
        if (held) held.push({ event, at })
        else this.agentEvent(event, at)
        break
      }
      case "turn_ended":
        // The turn of a message sent while none ran ended (or of one whose
        // turn started before the reply came): Claude had it.
        if (live) this.unconfirmed = this.unconfirmed.filter((u) => u.state !== "sending" && !(u.state === "pending" && u.started))
        // A subagent may still ask after the main turn ends.
        this.cards = this.cards.filter((card) => card.agentId !== undefined)
        // An edit of a subagent's card that still waits goes on.
        if (this.editing !== undefined && !this.cards.some((c) => cardId(c) === this.editing)) this.endEdit()
        this.context = { used: event.context_used, window: event.context_window }
        this.cost = event.cost_usd
        break
      case "user": {
        // A queued message's turn starts: Claude has it. Known by its id,
        // never by its text (another window's may be the same).
        const u = live && event.send_id !== undefined ? this.unconfirmed.find((x) => x.sendId === event.send_id) : undefined
        if (u?.state === "queued") this.unfollow(u.sendId)
        else if (u) u.started = true
        break
      }
      case "ended":
        this.cards = []
        this.endEdit()
        this.setBusy(false)
        // Messages Claude never had: back in the input, each with its id.
        // One with no reply yet: the reply says (see `send`).
        if (live && session) {
          const lost = this.unconfirmed.filter((u) => u.state !== "pending")
          this.unconfirmed = this.unconfirmed.filter((u) => u.state === "pending")
          for (const u of this.unconfirmed) u.ended = true
          for (const u of lost) this.giveBack({ session: u.session, draft: u.draft, sendId: u.sendId })
        }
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
    switch (piece.kind) {
      case "status": {
        const spans: Line = piece.spans
          ? piece.spans.map((s) => span(s.text, pluginStyle(s.style)))
          : piece.text
            ? [span(piece.text, pluginStyle(piece.style) ?? { fg: "t2" })]
            : []
        const where = piece.slot === "top" ? this.corner : this.segments
        if (spans.length > 0) where.set(piece.key, { spans })
        else where.delete(piece.key)
        break
      }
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
      case "panel":
        if (piece.lines.length > 0) {
          const lines = piece.lines.map((row) => row.map((s) => ({ text: s.text, style: pluginStyle(s.style) })))
          this.panels.set(piece.key, { title: piece.title, lines })
        } else this.panels.delete(piece.key)
        break
      case "action":
        this.action(piece.name, piece.arg, piece.session_id, piece.back)
        break
      case "list": {
        // A redraw keeps the list's place and its selection; only a new one goes on top.
        if (piece.placement === "popup") {
          const old = this.popups.get(piece.key)?.list
          this.popups.set(piece.key, {
            key: piece.key,
            title: piece.title,
            right: piece.right,
            lines: [],
            width: piece.width,
            transition: piece.transition,
            list: adopt(old, piece),
          })
        } else {
          const old = this.screens.get(piece.key)?.list
          this.screens.set(piece.key, { key: piece.key, lines: [], transition: piece.transition, list: adopt(old, piece) })
        }
        break
      }
      case "form": {
        // A form closed here comes back no more (a save's redraw after esc).
        if (this.closedForms.has(message.ui_id)) break
        // A redraw (after a save, a reset or a refused value) keeps the place and the edits not saved.
        const old = this.screens.get(piece.key)?.form
        this.screens.set(piece.key, { key: piece.key, lines: [], form: adoptForm(old, piece, message.ui_id) })
        break
      }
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
      case "screen": {
        const lines = piece.lines.map(pluginLine)
        // A redraw keeps the screen's place; only a new one goes on top.
        this.screens.set(piece.key, {
          key: piece.key,
          lines,
          view: piece.view?.agent_id,
          hint: piece.hint ? pluginLine(piece.hint) : undefined,
          tickMs: piece.tick_ms,
          transition: piece.transition,
        })
        if (piece.view && !this.agentComplete.has(piece.view.agent_id)) this.fetchAgent(piece.view.agent_id)
        break
      }
      case "popup":
        // A redraw keeps the popup's place; only a new one goes on top.
        this.popups.set(piece.key, { ...piece, lines: piece.lines.map(pluginLine) })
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
      case "open_agent":
        if (!arg) return
        if (sessionId !== undefined && sessionId !== this.session?.session_id) {
          void this.openAgentIn(sessionId, arg, back)
          return
        }
        this.openAgent(arg)
        this.viewBack = this.viewing === arg ? back : undefined
        return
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
    const lines: Line[] = [[span("Keys", { fg: "accent", bold: true })]]
    const keyWidth = Math.max(...HELP.map(([k]) => k.length))
    for (const [keys, what] of HELP) lines.push([span("  "), span(keys.padEnd(keyWidth + 2)), span(what, { dim: true })])
    for (const group of GROUPS) {
      const entries = this.commands.filter((c) => c.source === group)
      if (entries.length === 0) continue
      lines.push([], [span(group, group === "h7" ? { fg: "accent", bold: true } : { bold: true })])
      const pad = Math.max(...entries.map((e) => e.name.length + 1))
      for (const entry of entries) {
        let note = entry.description
        if (entry.detail && origin(entry) !== entry.source) note = `${note} (${entry.detail})`
        if (toClaude(entry, this.commands)) note = `${note} (pick it in the / menu to run it)`.trimStart()
        else if (!entry.runs) note = `${note} (shadowed)`.trimStart()
        lines.push([span("  "), span(`${`/${entry.name}`.padEnd(pad)}  `), span(note, { dim: true })])
      }
    }
    this.transcript.info(lines)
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
        this.closedForms.add(form.uiId)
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
    return this.screens.get(key)?.list ?? this.popups.get(key)?.list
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
    return [...this.screens.keys()].pop() ?? this.popupOnTop()
  }

  /**
   * The newest popup, if it shows: not under a subagent's view, the
   * picker, the `/` or `@` list, the shortcuts or a card waiting on the
   * user. One that does not show takes no keys.
   */
  popupOnTop(): string | undefined {
    const key = [...this.popups.keys()].pop()
    if (key === undefined || this.viewing !== undefined || this.picker || this.cards.length > 0 || this.shortcuts) return undefined
    if (this.menu() || this.mentions()) return undefined
    return key
  }

  /** The screen on top, if one is open. */
  screenOnTop(): PluginScreen | undefined {
    const key = [...this.screens.keys()].pop()
    return key === undefined ? undefined : this.screens.get(key)
  }

  /**
   * A box for the user came while an idle key's screen (the screensaver)
   * covers the window, with no input since: it closes, so the box shows.
   */
  private closeIdleScreen() {
    if (this.idleSent.size === 0) return
    const key = [...this.screens.keys()].pop()
    if (key === undefined) return
    this.dropView(key)
    this.sendKey("close", key)
    // The idle wait starts again, from when the box is answered.
    this.idleSent.clear()
    this.lastInput = this.now()
  }

  /** Forgets screen or popup `key` and what the window kept for it: its tick and its blend. */
  private dropView(key: string) {
    this.screens.delete(key)
    this.popups.delete(key)
    this.ticked.delete(key)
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
    const top = this.screenOnTop()
    if (top?.tickMs) {
      const last = this.ticked.get(top.key)
      if (last === undefined) {
        this.ticked.set(top.key, now)
        due(top.tickMs)
      } else if (now - last >= top.tickMs) {
        this.ticked.set(top.key, now)
        this.sendKey("tick", top.key)
        due(top.tickMs)
      } else due(top.tickMs - (now - last))
    }
    if (this.lastInput === 0) this.lastInput = now
    // A running turn or a box waiting on the user is not idle either.
    if (this.session?.busy || this.cards.length > 0) this.lastInput = now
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
  private approvalKey(key: Key, card: Extract<Card, { kind: "approval" }>) {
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
    else if (!this.composer.isEmpty()) {
      // A message given back and cleared: typed again, it is a new one.
      this.composer.clear()
      this.restored = undefined
    } else if (this.quitArmed !== undefined && now <= this.quitArmed) this.quit = true
    else {
      this.quitArmed = now + QUIT_MS
      this.showToast("Press Ctrl+C again to quit", QUIT_MS)
      return
    }
    this.quitArmed = undefined
  }

  private interrupt() {
    const session = this.session
    if (!session) return
    this.server
      .request({ type: "session.interrupt", session_id: session.session_id })
      .catch((error) => this.failed("could not interrupt", error, session.session_id))
  }

  private submit() {
    // One key to go on with a turn a server crash cut short.
    const cut =
      this.session?.interrupted === true && !this.session.busy && this.editing === undefined && this.continuing !== this.session.session_id
    const continued = this.composer.text().trim().length === 0 && cut && this.cards.length === 0
    if (continued) this.composer.set("continue")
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
    // A message given back, sent again as it was: it keeps its id. (An
    // approval's input edited over it left it as it was: it comes back.)
    const restored = this.restored
    this.restored = undefined
    if (!session) return
    const parsed = parseCommand(text)
    // Picked in the menu over a plugin's command of the same name: straight to Claude.
    const command = parsed?.name === this.pickedForClaude ? undefined : parsed
    this.pickedForClaude = undefined
    // A message that could not be sent earlier comes back now the input is
    // empty; after a command, once it ran, if the window is still on its
    // thread (`/clear` opens another).
    if (!command) this.bringBack(session.session_id)
    // Any message goes on with the cut turn, typed or not, and so does a
    // command while it runs: an Enter on the input it left empty sends no
    // "continue" too.
    if (cut) this.continuing = session.session_id
    // The working line shows at once, before the server says the turn started.
    if (!command && !session.busy) this.sentAt = this.now()
    const data = images.map((image) => image.data)
    const same = (r: Restored) =>
      r.session === session.session_id && r.text === text && r.images.length === data.length && r.images.every((d, i) => d === data[i])
    // Its id, if it went with one: kept whatever becomes of this send.
    const reused = restored && same(restored) ? restored.sendId : undefined
    const sendId = reused ?? crypto.randomUUID()
    const unsent = { session: session.session_id, draft }
    let sending = false
    let entry: Unconfirmed | undefined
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
          if (handled) {
            // No turn started: Enter on an empty input goes on again.
            this.stopContinuing(session.session_id)
            if (this.session?.session_id === session.session_id) this.bringBack(session.session_id)
            this.changed()
            return
          }
          if (!session.busy) this.sentAt ??= this.now()
          // Not a command H7 runs: it goes to Claude as a message.
          if (this.session?.session_id === session.session_id) this.bringBack(session.session_id)
          this.changed()
        }
        const attachments = images.map((image) => ({ kind: "image" as const, ...image }))
        sending = true
        if (this.session?.session_id === session.session_id) this.unconfirmed.push((entry = { ...unsent, sendId, state: "pending" }))
        const result = await this.server.request({
          type: "session.send",
          session_id: session.session_id,
          text,
          ...(attachments.length > 0 ? { attachments } : {}),
          send_id: sendId,
        })
        const followed = this.unfollow(sendId)
        // Its thread was replaced meanwhile: it waits in the new one already.
        if (entry?.movedOn) return
        const duplicate = "duplicate" in result && result.duplicate === true
        const state = "state" in result ? result.state : undefined
        const later = (now: boolean) => (now ? "" : " (it comes back once you send what is in the input)")
        if (duplicate || state === "unknown") {
          // No turn starts for it now, and Enter on an empty input goes
          // on with a cut turn again.
          this.sentAt = undefined
          this.stopContinuing(session.session_id)
        }
        if (state === "unknown") {
          // It may never have reached Claude (Claude stopped as it went):
          // back in the input, it goes with a new id if sent again. The
          // warning stays the toast.
          const now = this.giveBack(unsent, true)
          const what = duplicate ? "Sent already, but it" : "Claude stopped as it was sent: it"
          this.showToast(`${what} may not have reached Claude: check the transcript before sending it again${later(now)}`)
        } else if (duplicate && state === "sending") {
          // Still on its way: if that send fails, the server forgets the
          // id. Back in the input with it: sent again, the server says
          // whether it went, and sends it if it did not.
          const now = this.giveBack({ ...unsent, sendId }, true)
          this.showToast(`Still being sent: send it again to see whether it went${later(now)}`)
        } else {
          if (duplicate) this.showToast(`Sent already: it is ${state}`)
          // Not with Claude yet: it comes back if Claude stops first, or
          // stopped before this reply.
          if (followed && (state === "sending" || state === "queued")) {
            if (followed.ended) this.giveBack({ ...unsent, sendId }, duplicate)
            else this.unconfirmed.push({ ...followed, state: state === "queued" && followed.started ? "sending" : state })
          }
        }
      } catch (error) {
        this.unfollow(sendId)
        this.stopContinuing(session.session_id)
        // Not sent (a thread that is gone, a dropped connection): the
        // message, images too, waits in the input; if something else is
        // there now, once it is empty.
        const movedOn = await this.failed("could not send", error, session.session_id)
        // Its thread was replaced first: it waits in the new one already.
        if (entry?.movedOn) return
        // Its thread is gone: it goes with the window to the new one.
        const owner = movedOn ? (this.session?.session_id ?? session.session_id) : session.session_id
        // Sent again as it was, in its thread, it keeps its id: the one it
        // was given back with, too (a send before may have gone).
        const keep = (sending || reused !== undefined) && owner === session.session_id
        this.giveBack({ session: owner, draft, ...(keep ? { sendId } : {}) })
      }
    })()
  }

  /**
   * Thread `gone` is replaced by `now` in this window (it was closed, or a
   * reconnect could not open it again): its messages that wait go to the
   * new thread, each with a new `send_id` (the old one was the old
   * thread's), and the oldest comes back if the input is empty.
   */
  private replaced(gone: string, now: string) {
    if (gone === now) return
    this.waiting = this.waiting.map((w) => (w.session === gone ? { session: now, draft: w.draft } : w))
    // Messages on their way there: that thread's Claude is gone, and may
    // not have had them. They wait too, each with a new id.
    const lost = [...this.left, ...this.unconfirmed].filter((u) => u.session === gone)
    this.left = this.left.filter((u) => u.session !== gone)
    this.unconfirmed = this.unconfirmed.filter((u) => u.session !== gone)
    for (const u of lost) u.movedOn = true
    this.waiting.push(...lost.map((u) => ({ session: now, draft: u.draft })))
    if (lost.length > 0) this.showToast("A message on its way when its thread closed may not have reached Claude: check before sending it again")
    this.bringBack(now)
    this.changed()
  }

  /** Stops following the message sent with `sendId` (see `unconfirmed`); it, if it was followed. */
  private unfollow(sendId: string): Unconfirmed | undefined {
    const at = this.unconfirmed.findIndex((u) => u.sendId === sendId)
    return at < 0 ? undefined : this.unconfirmed.splice(at, 1)[0]
  }

  /**
   * Back on the same thread after a drop: what its transcript shows of
   * each message on its way, as if heard live. One whose turn started
   * and ended is with Claude, and so is one queued whose turn started;
   * one whose turn Claude then stopped comes back, with its id. One the
   * transcript does not show (a server that restarted keeps no `send_id`
   * in it) comes back now, with its id: sent again, the server says what
   * became of it. One with no reply yet: the reply says (see `send`). One
   * queued on a thread still busy on the same server stays followed: its
   * `user` event comes when its turn starts. A server that stopped or
   * restarted (a new epoch) no longer has it queued: it comes back.
   */
  private reconcile(transcript: Event[], busy: boolean) {
    const epoch = this.server.epoch
    const restarted = this.serverStopped || (epoch !== undefined && this.shownEpoch !== undefined && epoch !== this.shownEpoch)
    for (const u of [...this.unconfirmed]) {
      const at = transcript.findIndex((e) => e.kind === "user" && e.send_id === u.sendId)
      if (at < 0) {
        const waits = u.state === "queued" && busy && !restarted
        if (u.state !== "pending" && !waits) {
          this.unfollow(u.sendId)
          this.giveBack({ session: u.session, draft: u.draft, sendId: u.sendId })
        }
        continue
      }
      const after = transcript.slice(at + 1).find((e) => e.kind === "turn_ended" || e.kind === "ended")
      if (u.state === "queued" || after?.kind === "turn_ended") this.unfollow(u.sendId)
      else if (after?.kind === "ended" && u.state === "pending") u.ended = true
      else if (after?.kind === "ended") {
        this.unfollow(u.sendId)
        this.giveBack({ session: u.session, draft: u.draft, sendId: u.sendId })
      } else u.started = true
    }
  }

  /** A message to thread `session` started no turn: Enter on an empty input may go on with a cut turn again. */
  private stopContinuing(session: string) {
    if (this.continuing === session) this.continuing = undefined
  }

  /**
   * Puts a message that did not go back in the input, if its thread is
   * open and the input empty; else keeps it for when it is (see
   * `bringBack`). True if it is back now; `quiet`: no toast.
   */
  private giveBack(unsent: Unsent, quiet = false): boolean {
    const now = this.session?.session_id === unsent.session && this.composer.isEmpty()
    if (now) this.restore(unsent)
    else {
      this.waiting.push(unsent)
      if (!quiet) this.showToast("A message that was not sent comes back once you send what is in the input, or open its thread again")
    }
    this.changed()
    return now
  }

  /** Puts back in the empty input the oldest message of thread `session` that waits (see `giveBack`). */
  private bringBack(session: string) {
    if (!this.composer.isEmpty()) return
    const at = this.waiting.findIndex((w) => w.session === session)
    if (at < 0) return
    this.restore(this.waiting.splice(at, 1)[0]!)
  }

  /** Puts a message that did not go in the input, noting it as given back (see `restored`). */
  private restore(unsent: Unsent) {
    this.composer.restore(unsent.draft)
    const { text, images } = this.composer.message()
    this.restored = { ...unsent, text: text.trimEnd(), images: images.map((image) => image.data) }
  }

  /** A message of another thread than `session`, in the input as it came back: it waits for its own thread again. */
  private setAside(session: string) {
    const restored = this.restored
    if (!restored || restored.session === session) return
    const { text, images } = this.composer.message()
    const data = images.map((image) => image.data)
    const unchanged = text.trimEnd() === restored.text && data.length === restored.images.length && data.every((d, i) => d === restored.images[i])
    this.restored = undefined
    if (!unchanged) return
    const { session: owner, draft, sendId } = restored
    this.waiting.unshift({ session: owner, draft, ...(sendId !== undefined ? { sendId } : {}) })
    this.composer.clear()
  }

  /** What is typed and not sent, for when the window goes without sending it. */
  draft(): string {
    return this.composer.text()
  }
}
