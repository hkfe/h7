// The TUI's state and what keys do. Everything it shows comes from the
// server; it decides nothing but what to draw and which request to send.
// The parts it holds have their own modules here (cards, views, agents,
// keys, lists); `ui/*` draws them and nothing here draws.

import {
  type AccentView,
  type ActionId,
  type AtSource,
  atWord,
  availableActions,
  type CapabilitySet,
  ChoiceList,
  ContextComposer,
  type DecodedOption,
  isActionId,
  type ModelEntry,
  OptionKind,
  type LayerCatalog,
  type MountView,
  patternProblem,
  type PickRequest,
  pickTargetFor,
  pluginToolAsk,
  type RouteRef,
  type SearchState,
  type SelectionLabels,
  type SourceRow,
  settingsFor,
  uiFormOptions,
  type UiNodeView,
  type UiSlot,
} from "@h7/client"
import type {
  Account,
  BackendState,
  CatalogCommand,
  CatalogPick,
  ChipsMessage,
  ClipboardAnswer,
  ClipboardRequest,
  EventMessage,
  LimitsEvent,
  SwappedEvent,
  Request,
  Server,
  SessionsChangedMessage,
  ThreadUsage,
  UiMessage,
  ViewMessage,
} from "../connection/port"
import { BACKEND_LIST_UI } from "../connection/port"
import { shownProblem } from "../connection/problem"
import { problemOfError } from "../connection/sdk/errors"
import { Burst, type Input } from "../input/burst"
import { MAX_CLIPBOARD_READ, clipboardImage, clipboardText, cutUtf8, filesIn, fuzzy, imageOf, mention, mentionAt, messageTooBig, pastedPath, readImage } from "../input/attach"
import { completedLine, Composer, type Draft, draftText, keptOf, sameDraft, unedited } from "../input/composer"
import { actionFor, BINDINGS, type KeyMode, linkCaps } from "../input/actions"
import type { Key } from "../input/key"
import { h7Help, keyReserved, pluginRows, step as keyStep, WHICH_KEY_MS, whichKey as whichKeyRows } from "../input/keymap"
import type { Agent, ApproveScope, AskPreview, Chat, Chip, Command, Decision, Event, IntentOp, IntentView, KeyBinding, Note, ProblemHint, QueueOp, Queued, SessionInfo, ShownProblem, Tone, Transition, UiPiece } from "../model"
import { Blends } from "../view/blend"
import { Animator, FALLBACK_MOTION, type Motion, motionFrom, spinAt } from "../view/motion"
import { FALLBACK, type Palette, themeColors } from "../view/palette"
import { type Line, type Style, graphemes, pluginStyle, span } from "../view/text"
import { THINKING_SUMMARY } from "../view/thought"
import { type Tool, toolView } from "../view/tools"
import { folds, type Item, markKind, type Target, Transcript } from "../view/transcript"
import { type View, Views } from "../view/store"
import { customOf, viewsOn } from "../view/decorations"
import { viewEvent } from "../view/node"
import { viewKey } from "../view/collections"
import { FIELDS } from "../view/forms"
import { AccountAsk, AccountPicker, oneLogin, providerOf, shownAccount, UNKNOWN_ACCOUNT } from "./accounts"
import { activityOf } from "./activity"
import { AgentTranscripts } from "./agents"
import { type Approval, type ApprovalAnswer, type Card, answers, approvalOptions, cardId } from "./cards"
import { keyName } from "./keys"
import { type ListView, move as moveList } from "./list"
import { exactAt, exactOnly, parseCommand, query } from "./menu"
import { type OptionStep, OptionPicker, type RouteMarks, type SaveCatalog, SettingsForm } from "./options"
import { agentTrouble } from "./providers"
import { type BrowserStep, UiBrowser } from "./browser"
import { type AccentPicks, type AccentStore, accentKey } from "./accent_store"
import { IDLE_SCREEN_MS, MountFocus, SLOT_NAMES, stopsOf, TOAST_SHOW_MS, type UiStep } from "./plugin_ui"
import { Picker, chatPicker } from "./picker"
import { type Pager, approvalPage, textPage, toolPage } from "./pager"
import { chipPage } from "./chips"
import { Presence } from "./presence"
import { Questions, type Step } from "./questions"
import { Reveal } from "./reveal"
import { Scroll, type ScrollSpot } from "./scroll"
import { type Panel, type PluginPopup, type PluginScreen, PluginViews, type Segment } from "./views"

export type { Server } from "../connection/port"

/** A subagent's own event, as `agent_event` carries it. */
type AgentEvent = Extract<Event, { kind: "agent_event" }>

/** Recent chats the start screen lists. */
const RECENT = 4

/** How long a toast shows. */
export const TOAST_MS = 2500
/** How long a command's or a key's reply shows under the input. */
export const REPLY_MS = 6000
/** A plugin's working-line words change this often. */
const WORDS_EVERY_MS = 4000

/** An accent's colours by tone as palette names: each tone colours what means the same in this TUI. */
const TONE_KEYS: Record<string, readonly string[]> = {
  normal: ["t1", "fg", "assistant"],
  dim: ["t3", "think_txt"],
  accent: ["accent", "user_mark", "meter_on", "badge_bg", "heading", "plan", "edit", "src_h7", "code_kw"],
  ok: ["ok", "run", "add_fg"],
  warn: ["look"],
  error: ["err", "fail", "del_fg"],
  bg: ["bg"],
  border: ["hair", "t4"],
}

function paletteOf(colors: Readonly<Record<string, string>>): Palette {
  const out: Palette = {}
  for (const [tone, hex] of Object.entries(colors)) for (const key of TONE_KEYS[tone] ?? []) out[key] = hex
  return out
}

/** A second Ctrl+C within this long of the first quits. */
export const QUIT_MS = 1500

/**
 * How long a card ignores its answer keys after it shows, and after any
 * typed character: a key meant for the input never answers it.
 */
export const GUARD_MS = 1000

/** How long after ctrl+w a `q` still closes the split that had the focus. */
export const CHORD_MS = 1000

/** The account's usage limits (`thread.limits`): each window's share used, 0 to 1, when the backend reported it. */
export interface UsageLimits {
  /** The 5-hour window. */
  session?: number
  weekly?: number
  /** When the limit that was hit resets, Unix ms; set while `limited`. */
  resetsAtMs?: number
  /** The backend refuses turns until the reset. */
  limited: boolean
  /** The plan's limit is used up: turns go on with paid extra usage. */
  paidExtra?: boolean
}

/** The chat text the mouse selected, as the window has it. */
export interface Selection {
  /** The selected text; empty when nothing is selected. */
  text(): string
  clear(): void
  /** Puts text on the clipboard (OSC 52 and the system's). False if neither took it. */
  copy(text: string): boolean
}

/** The same row of the commands list, in a list the server wrote again. */
function sameCommand(a: CatalogCommand, b: CatalogCommand): boolean {
  return a.name === b.name && a.source === b.source
}

/** The backend's tool that asks the user questions. */
const QUESTION_TOOL = "AskUserQuestion"

/** The pager's title on a row's own text (ctrl+o on a focused row that is not a tool). */
const TEXT_TITLE = { user: "your message", assistant: "answer", thinking: "thought", notice: "notice", route: "route" } as const

/**
 * The ids of the tool calls a card asks the user about: an approval's, or
 * with `questions` a question's too. A card the CLI did not tie to a call
 * names only the newest call of its tool with no result, as the server does.
 */
export function pendingCalls(cards: readonly Card[], tools: readonly Tool[], questions = false): Set<string> {
  const ids = new Set<string>()
  const names: string[] = []
  for (const card of cards) {
    if (card.kind === "questions" && !questions) continue
    if (card.toolUseId) ids.add(card.toolUseId)
    else names.push(card.kind === "approval" ? card.tool : QUESTION_TOOL)
  }
  for (const name of names) {
    const newest = tools.findLast((tool) => tool.name === name && !tool.result && !ids.has(tool.id))
    if (newest) ids.add(newest.id)
  }
  return ids
}

/** A thread's input and view while another thread is shown. */
type Parked = {
  draft?: Draft
  scroll: ScrollSpot
  /** The items unfolded: with `own` put back, the saved row shows the same content. */
  expanded: Set<number>
  /** The window's own items (notices, help): the server's replay lacks them. */
  own: { after: number; item: Item }[]
  /** A mark of each of the server's items when left (see `Transcript.marks`). */
  marks: string[]
  /** What to call the thread when its draft has to be shown elsewhere. */
  label: string
}

/**
 * What was typed for a thread asked for that is not shown after all (see
 * `takeAside`); `id`: its own, for the rest of a paste into it; `where`:
 * the thread it was for.
 */
type Aside = { draft: Draft; id: string; where: string }

/** What to call a thread: its title, else its folder. */
const label = (session: SessionInfo) => session.title?.trim() || session.cwd || session.session_id

/** Pinned chats first, then the newest. */
const byPin = (chats: Chat[]) => [...chats].sort((a, b) => Number(b.pinned) - Number(a.pinned) || b.updated_at - a.updated_at)

/**
 * Each card's own number: a card that replaces another with the same
 * request id, or another thread's card with it, is another card, and
 * comes into sight as one.
 */
const serials = new WeakMap<Card, number>()
let serial = 0
const cardKey = (card: Card) => {
  let n = serials.get(card)
  if (n === undefined) serials.set(card, (n = ++serial))
  return `${cardId(card)}#${n}`
}

/** What each card asks, as the server sent it: a request sent again with the same id may ask another thing. */
const asked = new WeakMap<Card, string>()

/**
 * A card, a popup or a server's question in front waits out the guard
 * before it takes its keys. The settings form (`settings`) does not: the
 * user opened it, and what it hides waits until it closes.
 */
const guardedFront = (front: string) => front.startsWith("card:") || front.startsWith("popup:") || front.startsWith("pick:") || front.startsWith("ask:") || front.startsWith("surface:")

/** A choice the catalog offers for the thread: a model, or one of its options (`state/options`). */
/** `off`: for the model picker, the backends that are off, each with how to turn it on (backends.list). */
/** `routes`: for the models, the thread's route and pending route as the list's values (routes spec 11). */
export type OptionPick = { kind: "option"; option: OptionPicker; off?: BackendState[]; routes?: () => RouteMarks }
/**
 * A question the server asks with choices (a 0.6 Prompt node): its choices
 * in an SDK ChoiceList, each valued by its place. Enter answers it once the
 * guard is over; another window's answer closes it. `sessionId`: the thread
 * it is about; `asked`: its own title, before the name of another thread.
 */
/**
 * A server's question: its choices in a ChoiceList, or with `text` an
 * answer the person types (an intent's ask of form text): what is typed
 * is then the list's filter, and Enter sends it once it matches the
 * pattern, if there is one (`problem` says why it does not).
 *
 * Intents 1.1.0: `groups` is each choice's heading by its place; `ticked`
 * (a multi) the places Space ticked, sent together on Enter; `preview` the
 * asking plugin's mount drawn under the list (`previewMount` finds it in
 * the replica), which hears each new highlight (`highlit`, the last sent).
 *
 * A picker provider (plugin API v3 9.3): `provider` is its mount, drawn in
 * place of the rows (`providerMount` finds it). The window still moves,
 * filters and answers over the ask's own choices; the provider hears the
 * highlight and what is typed (`queried`, the last sent).
 */
export type PromptPick = {
  kind: "pick"
  uiId: string
  title: string
  list: ChoiceList
  sessionId?: string
  asked?: string
  text?: { placeholder?: string; pattern?: string }
  problem?: string
  groups?: (string | undefined)[]
  ticked?: Set<number>
  preview?: AskPreview
  previewMount?: () => MountView | undefined
  highlit?: number
  provider?: AskPreview
  providerMount?: () => MountView | undefined
  queried?: string
}
export type ChatPick = { kind: "chats"; picker: Picker<Chat> }
/** `/account`: the accounts of the thread's provider, and the question before a move to one. */
export type AccountPick = { kind: "accounts"; accounts: AccountPicker } | { kind: "account_ask"; ask: AccountAsk }
export type PickerState = ChatPick | OptionPick | PromptPick | AccountPick

export interface AppOptions {
  cwd: string
  version: string
  /** The user's home folder, shown as `~`. */
  home?: string
  now?: () => number
  /** A number in [0, 1); snapshots give a fixed one. */
  random?: () => number
  /** The image on the clipboard, as bytes (tests give a fake). */
  clipboard?: () => Promise<Uint8Array | undefined>
  /** The shell's toolchain variables (`shellEnv`): a thread this window opens keeps them. */
  env?: Record<string, string>
  /** The text on the clipboard, for a plugin's read (tests give a fake). */
  clipboardText?: () => Promise<string | undefined>
  /** Where the accents picked are kept across windows (client space); none: only for this window's life. */
  accentStore?: AccentStore
}

/** What of a tool its page shows that may change while it is open: the page is made again when one does. */
const pagedOf = (tool: Tool) => ({ input: tool.input, result: tool.result, live: tool.live, ended: tool.ended, draft: tool.draft })

/** True for a key H7 uses itself, which goes to no script's binding. */
export { keyReserved }

/** A message that did not go: its thread, what was in the input, and the `send_id` it went with (none: it goes with a new one). */
type Unsent = { session: SessionInfo; draft: Draft; sendId?: string }

/**
 * A message the server took that Claude may not have yet (see
 * `App.unconfirmed`), from the moment it is sent: `pending` until the
 * reply says `sending`. `started`: its `user` event came (its turn
 * started); `ended`: Claude stopped before the reply came; `movedOn`: its
 * thread was replaced, and it waits in the new one (see `App.replaced`),
 * so its send's reply or failure does nothing more. One the reply says is
 * `queued` is not followed: it is in the server's queue, which keeps it
 * (across a restart too) and lists it.
 */
type Unconfirmed = Unsent & { sendId: string; state: "pending" | "sending"; started?: boolean; ended?: boolean; movedOn?: boolean }

/** The `thinking.summary` setting says to show a thought's words: anything but `off`. */
export function thoughtWordsOn(settings: readonly { id: string; value?: string; default?: string }[] | undefined): boolean {
  const o = settings?.find((s) => s.id === THINKING_SUMMARY)
  return (o?.value ?? o?.default) !== "off"
}

/** The setting H7 offers for reduced motion (spec 9.6). */
export const MOTION_REDUCED = "motion.reduced"

/** The `motion.reduced` setting asks for still frames: `true`; undefined when the catalog does not have it. */
export function motionReducedOn(settings: readonly { id: string; value?: string; default?: string }[] | undefined): boolean | undefined {
  const o = settings?.find((s) => s.id === MOTION_REDUCED)
  return o === undefined ? undefined : (o.value || o.default) === "true"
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
  /** Cards answered whose answer has not been taken yet: one the server refuses comes back. */
  private answering = new Map<string, Card>()
  /** The approvals told to the server as shown (`session.seen`), by thread and request. */
  private seenSent = new Set<string>()
  /** The highlighted option of an approval card. */
  cardChoice = 0
  /** The input holds an approval's input being edited (its request id). */
  editing: string | undefined
  /** What the input held before `e` put the approval's input in it; it comes back after. */
  private editDraft: Draft | undefined
  /** The queued message picked over the composer (its id); its keys are the queue's. */
  queuePick: string | undefined
  /** The last frame had room for the queue's box: if not, Up does not pick from it. */
  queueFits = true
  /** Where the pick was, for the one after it when it goes. */
  private queuePickAt = 0
  /** The message this window withdrew (its thread and id; ids repeat across threads): only its going moves the pick on. */
  private queueWithdrew: { session: string; item: string } | undefined
  /** The composer holds a queued message being edited: its id, and the rev it was read at. */
  queueEdit: { item: string; rev: number } | undefined
  picker: PickerState | undefined
  /** Server questions that came while a picker was open, oldest first: each opens when the one before it closes. */
  picks: PromptPick[] = []
  /** The settings form (`actions.open_settings`), the whole window while open. */
  settings: SettingsForm | undefined
  /** Which of the catalog's settings the form shows: a plugin form shows only its own (undefined: all). */
  private settingsScope: ((all: DecodedOption[]) => DecodedOption[]) | undefined
  /** The plugin UI list (`actions.open_panels`), the whole window while open; the settings form opens over it. */
  uiBrowser: UiBrowser | undefined
  /** Plugin UI (spec 9.6): each screen mount's focus, by the mount's address. */
  private readonly mountFoci = new Map<string, MountFocus>()
  /** Screens shown at once (show now) that the person closed: they show again only once mounted anew. */
  private readonly dismissed = new Set<string>()
  /** The idle screen (a screensaver) showing, by address; the next key closes it. */
  idleScreen: string | undefined
  /** When each toast mount was first seen, by address. */
  private readonly toastsSeen = new Map<string, number>()
  /** The accents the person picked (client space): a palette and words, by `accentKey`. A pick whose accent is not there (yet) stays. */
  accentPicks: AccentPicks = {}
  private readonly accentStore: AccentStore | undefined
  /** The sidebar, toast, card or decoration mount the keys go to (picked from the alt+l list), by address; esc gives them back. */
  inlineMount: string | undefined
  /** The palette and words the server's scripts gave, under any accent picked. */
  private basePalette: Palette = FALLBACK
  private baseWords: { words: string[]; everyMs?: number; style?: Style } | undefined
  /** The highlighted `/` menu entry. */
  menuSelected = 0
  /** A card or an approval's input hid the `/` menu when its highlight was placed (see `placeMenu`). */
  private menuHidden = false
  /** The text before the cursor when Esc closed the `@` list: it stays closed until that changes. */
  private mentionClosed: string | undefined
  /** `@` sources of the thread shown (plugin API v3 23.3): what the plugins provide, and the newest search. */
  private atSources: ContextComposer | undefined
  /** The thread and offset of the `@` word the sources were last read for: a new `@` reads them again. */
  private atRead: string | undefined
  private readonly clipboard: () => Promise<Uint8Array | undefined>
  /** The shell's toolchain variables, sent when the window opens a thread. */
  private readonly env?: Record<string, string>
  private readonly clipboardText: () => Promise<string | undefined>
  /** The first row the menu shows. */
  menuTop = 0
  /** The `/` menu's entries as last shown: a list the server writes again keeps the highlighted row. */
  private menuLast: CatalogCommand[] | undefined
  /** What scripts put on the window: segments, panels, screens and popups. */
  readonly pluginViews = new PluginViews()
  /** Plugin views (protocol 8): the segments in the bars, the decorations and custom rows in the transcript. */
  views = new Views()
  /** The split ctrl+w gave the focus to; `undefined`: the chat has it. */
  splitFocus: string | undefined
  /** Just after ctrl+w: the split that had the focus before it, which `q` closes. */
  private ctrlW: { before: string | undefined; at: number } | undefined
  /** The focused field or Form in each plugin surface, by view id. */
  private surfaceFocusPaths = new Map<string, number[]>()
  /**
   * Transcript mode (Esc in an empty input, idle): the row the cursor is
   * on. j/k or the arrows move it, Enter activates the row's decorations
   * (or folds it), `?` says who drew it, ctrl+o opens its tool, Esc leaves.
   */
  cursor: Target | undefined
  /** The cursor moved: the next frame scrolls it into view. */
  revealCursor = false
  context = { used: 0, window: 0 }
  /** The chat's cost so far, in US dollars, as the CLI counts it. */
  cost = 0
  /** The account's usage limits as the shown thread's backend last reported them. */
  usageLimits: UsageLimits | undefined
  /** What waits on the server's limits (rate buckets, spawns, helpers), from its Limits nodes. */
  serverWaits = 0
  /** The chat area's scroll position. */
  scroll = new Scroll()
  /** Unfolded tools and thinking, by item index. */
  expanded = new Set<number>()
  /** What `r` sends again for a problem a failed request of this window showed. */
  private readonly retries = new WeakMap<ShownProblem, () => void>()
  /** A brief message under the input, until `until`; a reply has its tone. */
  toast: { text: string; until: number; tone?: Tone } | undefined
  /** The notes (intents' notify), as the SDK's ToastQueue holds them: it expires them. */
  notes: Note[] = []
  /** Views an intent opened, by key (`viewKey`), but a picker: the person closing one tells the server. */
  private readonly intentViews = new Map<string, IntentView>()
  /**
   * The picker an intent opened, while it shows or waits: its key, and the
   * option picker, or the ui id of the /backend list (a question the
   * server sends once the command runs; unset until it comes).
   */
  private intentPicker: IntentPicker | undefined
  /** The mouse selection, once a window is drawn. */
  selection: Selection | undefined
  /** The pager, over the whole window while it is open. */
  pager: Pager | undefined
  /** Each thread's context chips, as the server last sent them (see `ui/chips`). */
  private chipsOf = new Map<string, Chip[]>()
  /** The chip `tab` moved to: the keys are on the chips until it goes. */
  chipFocus: number | undefined
  /**
   * The tool the pager shows, by id and which of the tools with that id
   * (a CLI may use one twice): left and right step from it.
   */
  private pagerTool: { id: string; nth: number; agent: string | undefined } | undefined
  /** What the tool's page was made from: when its output grows or its result comes, the page is made again. */
  private pagerFrom: ReturnType<typeof pagedOf> | undefined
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
  /** The keys of a chord typed so far (the leader, a prefix), and when it began. */
  chordKeys: { keys: string[]; at: number } | undefined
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
  /** Tells the server the window's size, the terminal's focus and the user's last input. */
  private readonly presence: Presence
  /** When the last key or wheel turn came; which `after_ms` keys went since. */
  private lastInput = 0
  private idleSent = new Set<string>()
  private uiLoaded = false
  /** `ui.load` notices not shown yet: the thread opened next shows them. */
  private heldNotices: { text: string; level: "info" | "warn" | "error" }[] = []
  quit = false
  /** What takes the keys (see `front`), and the card on top, as last seen. */
  private frontKey = ""
  /** The card on top, by `cardKey`. */
  private topCard: string | undefined
  /** When the card or popup in front was drawn; when the user last typed. */
  private guardFrom = 0
  private typedAt = Number.NEGATIVE_INFINITY
  /** When the composer came back in front after a card or a popup. */
  private inputFrom = Number.NEGATIVE_INFINITY
  /**
   * Chat lists asked for by Ctrl+R that have not come back yet, one number
   * per ask. Choosing a chat drops them all: a late list does not open the
   * picker again, nor hold the keys meant for the chat chosen.
   */
  private chatsAsked = new Set<number>()
  private chatAsks = 0
  /** Goes up each time the window shows another thread. */
  private switches = 0
  /**
   * When the chat switched under the chat picker (open, or its list still
   * on its way): until `GUARD_MS` later, Esc, Ctrl+C, characters and
   * pastes meant for the picker do not act on the chat now shown.
   */
  private switchedAt = Number.NEGATIVE_INFINITY
  /**
   * A chat chosen in the picker, while it opens: Enter waits until its
   * open settled (shown, overtaken or failed) and the window shows the
   * thread the connection is on, or no open is on its way. One per
   * choice, so an earlier open that settles late does not end a later hold.
   */
  private chosen: { settled: boolean } | undefined
  /** Opens on their way. */
  private opens = 0
  /** When a draft put back in the input came into sight, until the user types. */
  private restoredFrom = Number.NEGATIVE_INFINITY
  /** The key being handled came while the guard held. */
  private held = false
  /**
   * The thread a paste the window switched during was pasted in: its rest
   * goes to its input (see `Burst.cut`); `drop`: the paste went elsewhere
   * (a card, a list, an approval's input), and its rest goes nowhere.
   */
  private pasteFor: { id: string; label: string; drop: boolean } | undefined
  /**
   * What of that paste went in before the switch cut it, with its rest so
   * far, for the input `id` names: a file dropped as keys is cut in two,
   * and only whole is it a file's path again (see `restOfPath`). `put`:
   * what went into the input for it, when that start alone named a file
   * (an image's chip, an `@path`).
   */
  private cutHead: { id: string; text: string; put?: string } | undefined
  /** The last paste into the input, and what went in for it when it named a file (see `cutHead`). */
  private lastPut: { text: string; put?: string } | undefined
  /**
   * A clipboard image is being read; how many times the input's message
   * was taken (sent) or replaced by a draft put back, or a thread asked
   * for did not open: an image read meanwhile is not for the message there now.
   */
  private readingClipboard = false
  private sends = 0
  /**
   * The `send_id` a message given back went with, and its thread, by its
   * draft: sent again as it was, in its thread, it keeps the id, so the
   * server never sends it twice (see `giveBack`).
   */
  private sentIds = new WeakMap<Draft, { session: string; sendId: string }>()
  /** The draft last put back in the input (see `restoreInput`), until the next send or a clear. */
  private givenBack: Draft | undefined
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
  /** Each subagent's own transcript. */
  private agentTranscripts = new AgentTranscripts(() => this.newTranscript(this.transcript.cwd))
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
  /**
   * The user's latest attach (`n`), the thread shown when it was asked,
   * and whether its input was empty then, nothing held by paste detection:
   * what is typed until the reply comes is for the thread asked for.
   * `puts`: `this.puts` then; `want`: the thread it names, if one; `chat`:
   * the stored chat it names, if one. Gone once that attach settles.
   */
  private asked: { n: number; from: string | undefined; empty: boolean; puts: number; want?: string; chat?: string } | undefined
  /** The latest attach while its reply is awaited, and the thread or stored chat it names: asking for that again waits for it. */
  private pending: { n: number; want: string; done: Promise<void> } | undefined
  /**
   * Failed sends of the thread shown whose input holds what was typed for
   * the thread asked for: each goes back once that attach settles (see `unsent`).
   */
  private backFor: { session: SessionInfo; draft: Draft; gone: boolean }[] = []
  /**
   * Goes up each time the input gets what the user did not type into it
   * just now: a draft put back, a paste's rest. Neither is for a thread
   * the user asked for meanwhile.
   */
  private puts = 0
  /** How many drafts were set aside (see `takeAside`): each gets an id of its own. */
  private asides = 0
  /** The thread the server has this connection on, from its last attach reply. */
  private on: string | undefined
  /**
   * The thread the connection is on while another is shown (a later
   * attach overtook the reply that put it there): its transcript, and its
   * events and scripts' pieces since, in order. Asked for again, the
   * server sends none of these, as the connection is on it already: this
   * is shown instead.
   */
  private behind: { id: string; session: SessionInfo; transcript: Event[]; later: ({ event: Event } | { ui: UiMessage })[] } | undefined
  /** The connection dropped and is not back, or the thread is not open again yet. */
  reconnecting = false
  /** It dropped because the server was stopped on purpose (`h7 stop`): the window waits for one to appear. */
  serverStopped = false
  /** The version `h7 update` has ready: it switches once no thread works or waits for an answer. */
  updateReady: string | undefined
  /** Sessions the server said are gone: a late record of one does not bring it back. */
  private gone = new Set<string>()
  /** How many times the connection dropped. */
  private drops = 0
  /** The shown thread went (closed elsewhere): a new chat is being opened. */
  private movingOn = false
  /** Each thread's unsent input and scroll position while another thread is shown, by session id. */
  private parked = new Map<string, Parked>()
  /**
   * Drafts with no thread to wait in (closed, or its input holds another):
   * shown in a notice, kept for Up, and printed when the window goes.
   */
  private stray: { label: string; draft: Draft; id?: string }[] = []
  /** Threads that went while shown, and the new chat the window moved on to from each. */
  private movedTo = new Map<string, string>()
  /** Attaches waiting for their reply (see `attach`). */
  private attaching = new Set<Promise<void>>()
  /**
   * The latest attach, until its thread is shown or it fails: meanwhile
   * the shown thread's commands and folder are not the ones the input is
   * for.
   */
  private opening: number | undefined
  private listeners: (() => void)[] = []
  readonly now: () => number
  private readonly random: () => number

  constructor(
    readonly server: Server,
    options: AppOptions,
  ) {
    this.cwd = options.cwd
    this.version = options.version
    this.home = options.home ?? ""
    this.now = options.now ?? Date.now
    this.random = options.random ?? Math.random
    this.clipboard = options.clipboard ?? clipboardImage
    this.env = options.env
    this.clipboardText = options.clipboardText ?? clipboardText
    this.accentStore = options.accentStore
    this.accentPicks = this.accentStore?.load() ?? {}
    this.transcript = this.newTranscript(this.cwd)
    server.onEvent((message) => this.event(message))
    server.onUi((message) => this.ui(message))
    server.onChats?.((message) => this.chatChanged(message.chat))
    server.onSessions?.((message) => this.sessionsChanged(message))
    server.onMounts?.(() => this.mountsChanged())
    server.onLimits?.((waits) => {
      this.serverWaits = waits
      this.changed()
    })
    server.onAccounts?.(() => this.accountsChanged())
    server.onChips?.((message) => this.chipsChanged(message))
    server.onUpdate?.((version) => {
      this.updateReady = version
      this.changed()
    })
    server.onClipboard?.((request) => this.clipboardRequest(request))
    server.onView?.((message) => this.view(message))
    server.catalog?.changed.connect(() => this.catalogChanged())
    this.presence = new Presence(server, { now: this.now })
    this.presence.connected()
  }

  /** A plugin view mounted, patched or unmounted; one a patch did not fit is asked for again. */
  private view(message: ViewMessage) {
    // A mount that is no resync is a new tree: the old focus path may not fit it.
    if (message.type === "view.mount" && !this.views.awaitsResync(message.view)) this.surfaceFocusPaths.delete(message.view)
    if (message.type === "view.unmount") {
      this.surfaceFocusPaths.delete(message.view)
      if (this.splitFocus === message.view) this.splitFocus = undefined
    }
    const resync = this.views.take(message)
    if (resync !== undefined) {
      // A failure leaves the view as it was: a later patch asks again.
      this.server.request({ type: "view.resync", view: resync }).catch(() => this.views.resyncFailed(resync))
    }
    this.changed()
  }

  /**
   * A plugin's `Clipboard:Copy` or `:Read` through this window: a copy goes
   * through the terminal (OSC 52) and the system clipboard, as Ctrl+C's does.
   */
  async clipboardRequest(request: ClipboardRequest): Promise<ClipboardAnswer> {
    if (request.type === "clipboard.copy") return { ok: this.selection?.copy(request.text) ?? false }
    const text = await this.clipboardText().catch(() => undefined)
    // An empty clipboard is none: Clipboard:Read gives nil, not "".
    return text === undefined || text === "" ? { ok: false } : { ok: true, text: cutUtf8(text, MAX_CLIPBOARD_READ) }
  }

  /**
   * The window's size as the screen lays it out. What is in front may
   * change with it (a subagent's view needs room): a card it shows again
   * waits out its guard.
   */
  laidOut(columns: number, rows: number) {
    this.size = { columns, rows }
    this.presence.resized(columns, rows)
    this.noteFront()
  }

  /** The terminal gained or lost the focus (where it reports focus). */
  focusChanged(focused: boolean) {
    this.presence.focus(focused)
  }

  /** A click anywhere in the window: the user is there. */
  touched() {
    this.presence.input()
  }

  /** Status segments from plugins, by key: on the right of the status line. */
  get segments(): Map<string, Segment> {
    return this.pluginViews.segments
  }

  /** Segments for the top line's right end (`slot: "top"`), by key. */
  get corner(): Map<string, Segment> {
    return this.pluginViews.corner
  }

  /** Panels from plugins, by key. */
  get panels(): Map<string, Panel> {
    return this.pluginViews.panels
  }

  /** Scripts' full-window screens, by key; the last opened is on top. */
  get screens(): Map<string, PluginScreen> {
    return this.pluginViews.screens
  }

  /** Scripts' popups, by key; the last opened is on top. */
  get popups(): Map<string, PluginPopup> {
    return this.pluginViews.popups
  }

  /** Called after every change, until the returned function is called. */
  onChange(listener: () => void): () => void {
    this.listeners.push(listener)
    return () => {
      const at = this.listeners.indexOf(listener)
      if (at >= 0) this.listeners.splice(at, 1)
    }
  }

  changed() {
    // An approval's page whose card is gone, answered elsewhere or withdrawn, says so.
    // A card that replaced it with the same request id is another card.
    const pager = this.pager
    if (pager?.card !== undefined && !this.cards.includes(pager.card)) {
      pager.card = undefined
      pager.tag = "no longer waiting"
    }
    this.followTool()
    this.followAt()
    this.noteFront()
    // A copy: a listener may stop itself while they run.
    for (const listener of [...this.listeners]) listener()
  }

  /**
   * What is drawn in front and takes the keys, in the order `key` hands
   * them on: the settings form (the whole window, over a script's screen
   * too), a script's screen, its popup, a subagent's view, the picker (a
   * server's question by its id), the composer editing an approval, the
   * card on top, or the composer.
   */
  private front(): string {
    if (this.pager) return "pager"
    if (this.settings) return "settings"
    if (this.idleScreen !== undefined) return "idle"
    if (this.uiBrowser) return "panels"
    const now = this.nowMount()
    if (now) return `ui:${now.address}`
    const screen = this.pluginViews.topScreen()
    if (screen !== undefined) return `screen:${screen}`
    const popup = this.popupOnTop()
    if (popup !== undefined) return `popup:${popup}`
    if (this.agentShown() !== undefined) return "view"
    if (this.picker?.kind === "account_ask") return `ask:${this.picker.ask.serial}`
    if (this.picker) return this.picker.kind === "pick" ? `pick:${this.picker.uiId}` : "picker"
    if (this.editing !== undefined) return "edit"
    const card = this.cards[0]
    if (card) return `card:${this.session?.session_id ?? ""}:${cardKey(card)}`
    // A plugin's float or screen waits out the guard as a popup does; a split was given the focus on purpose.
    const surface = this.surfaceFocus()
    if (surface !== undefined) return `${this.views.get(surface)?.surface.kind === "split" ? "split" : "surface"}:${surface}`
    return "input"
  }

  /**
   * Starts the guard when what is in front changes: a card or a popup
   * that comes into sight (new, or no longer hidden by a screen, a view,
   * the picker, the `/` menu or editing) waits `GUARD_MS` before it takes
   * its keys, and the composer coming back after one waits as long before
   * Enter sends. An approval being edited that comes back into sight
   * (after a screen or a view) waits too: its Enter approves. A new card
   * on top starts with its first option.
   */
  private noteFront() {
    const top = this.cards[0]
    const id = top ? cardKey(top) : undefined
    if (id !== this.topCard) {
      this.topCard = id
      this.cardChoice = 0
    }
    const front = this.front()
    if (front === this.frontKey) return
    const before = this.frontKey
    this.frontKey = front
    if (guardedFront(front)) this.guardFrom = this.now()
    // Closing the pager too: it may have shown a card answered while it was open.
    else if (front === "edit" || (front === "input" && (guardedFront(before) || before === "edit" || before === "pager"))) this.inputFrom = this.now()
    // A draft put back while something else was in front (the picker, a
    // view, a screen) is first seen now: its guard starts now.
    if (front === "input" && this.restoredFrom !== Number.NEGATIVE_INFINITY) this.restoredFrom = this.now()
    // The `/` menu shows again: its highlight goes where typing the input
    // would put it, if a card or an approval's input hid the menu when it
    // was placed.
    if (front === "input" && this.menuHidden) this.placeMenu()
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
    if (front === "input" || front === "edit") return Math.max(0, Math.max(this.inputFrom, this.restoredFrom) + GUARD_MS - now)
    return 0
  }

  /** A chat chosen in the picker is still opening. */
  private get chatChosen(): boolean {
    return this.chosen !== undefined
  }

  /**
   * Ends the hold of a chosen chat once its open settled, unless an open
   * it overtook moved the connection to a thread the window does not show
   * yet while another is still on its way (Enter would send to the thread left).
   */
  private release() {
    const moving = this.opens > 0 && this.on !== undefined && this.on !== this.session?.session_id
    if (this.chosen?.settled && !moving) this.chosen = undefined
  }

  /** The chat switches under the chat picker: the composer waits out the guard. */
  private guardSwitch() {
    this.inputFrom = this.switchedAt = this.now()
  }

  /**
   * Whether keys and pastes meant for the chat picker may still be coming
   * after a switch. A pick that came back from behind the picker does not
   * take them either; a chat picker opened again does.
   */
  private pickerSwitching(now = this.now()): boolean {
    return this.picker?.kind !== "chats" && now < this.switchedAt + GUARD_MS
  }

  /** The user typed: a change to the composer, or a character no card answers to. */
  private typed() {
    this.typedAt = this.now()
    // The draft put back is seen: what is typed goes with it.
    this.restoredFrom = Number.NEGATIVE_INFINITY
  }

  /** The shown chat's folder; the window's folder when no chat is shown. */
  here(): string {
    return this.session?.cwd || this.cwd
  }

  /** The chat's folder, with the home folder as `~`. */
  folder(): string {
    const folder = this.here()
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

  showToast(text: string, ms = TOAST_MS, tone?: Tone) {
    this.toast = { text, until: this.now() + ms, ...(tone ? { tone } : {}) }
    this.changed()
  }

  /** True if item `index` is unfolded. */
  isExpanded(index: number): boolean {
    return this.expanded.has(index)
  }

  /** Folds or unfolds one tool or thought, or a folded batch (`batchKey`). */
  toggle(index: number) {
    if (this.agentShown() !== undefined) {
      if (!this.agentExpanded.delete(index)) this.agentExpanded.add(index)
      return this.changed()
    }
    if (index >= 0 && !folds(this.transcript.items[index])) return
    if (!this.expanded.delete(index)) this.expanded.add(index)
    this.changed()
  }

  /** Alt+O: unfolds every tool and thought, or folds them all if all are open. */
  toggleAll() {
    // In a subagent's view: its transcript, not the main chat hidden under it.
    const agent = this.agentShown()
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
    this.idleScreen = undefined
    this.presence.input()
    this.idleSent.clear()
    // The pager covers the chat: the wheel scrolls it.
    if (this.pager) {
      this.pager.scroll(direction === "up" ? -3 : 3)
      return this.changed()
    }
    ;(this.agentShown() !== undefined ? this.agentScroll : this.scroll).ease(direction === "up" ? -3 : 3)
    this.changed()
  }

  /** How long the running turn has taken, from the moment it was sent, while one runs. */
  workingFor(now = this.now()): number | undefined {
    const start = this.turnStarted ?? this.sentAt
    return start === undefined ? undefined : Math.max(0, now - start)
  }

  /** True while the chat is empty, or holds only notices: the home screen shows, with them. */
  isHome(): boolean {
    return this.transcript.items.every((item) => item.kind === "notice") && this.workingFor() === undefined
  }

  /** What the turn does now, for the working line: `Thinking`, `Running pytest`. */
  activity(): string {
    return activityOf(this.transcript.lastServer())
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
    const removed = [...(message.removed ?? [])]
    if (message.full) {
      this.threads.clear()
      this.gone.clear()
      // A full list leaves out the threads that went.
      const live = new Set(message.sessions.map((info) => info.session_id))
      for (const id of this.parked.keys()) if (!live.has(id)) removed.push(id)
      // The shown thread too, on a reconnect (a chat nobody wrote in ends
      // with the connection): a thread picked meanwhile must not park its
      // draft there. The reconnect opens a new chat if it is still shown.
      const shown = this.session?.session_id
      if (this.reconnecting && shown !== undefined && !live.has(shown) && !removed.includes(shown)) removed.push(shown)
    }
    for (const info of message.sessions) this.keepRecord(info)
    for (const id of removed) {
      this.threads.delete(id)
      this.gone.add(id)
      this.closed(id)
    }
    // The shown thread was closed (from another window, or a plugin). Not
    // one the window already left for a thread it is about to show, nor
    // while a switch waits for its reply: that thread shows, and a failed
    // switch opens a new chat itself (see `attach`).
    const shown = this.session?.session_id
    if (shown !== undefined && shown === this.on && removed.includes(shown)) void this.moveOn(shown)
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
      if (!this.uiLoaded) await this.loadUi()
      // A thread the user picked before is the one to show: its reply is
      // waited for, not overtaken by a new chat.
      while (this.attaching.size > 0) await Promise.allSettled([...this.attaching])
      if (this.session?.session_id !== sessionId) return
      // Only if the new chat is shown: a thread the user picked meanwhile
      // is not where the closed thread's messages go.
      await this.attach({ type: "session.open", cwd: session.cwd || this.cwd }, sessionId, (shown) => {
        this.moved(sessionId, shown.session_id)
        this.replaced(sessionId)
        this.notice("The thread this window showed was closed. This is a new chat in its folder; ctrl+r opens another.", "warn")
      })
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
        if (sessionId === this.session?.session_id) await this.moveOn(sessionId)
        else this.notice(`${what}: that thread was closed`, "warn")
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
    if (session?.session_id === info.session_id && (info.rev ?? 0) > (session.rev ?? -1)) {
      const was = session.busy
      this.session = { ...info }
      this.followQueue()
      // A 0.6 server sends no `status` event: the thread's record says when
      // its turn starts and ends, and the working line follows it.
      if (info.busy !== was) this.setBusy(info.busy)
    }
  }

  /** The shown thread's queued messages, first to go first. */
  queued(): Queued[] {
    return this.session?.queued ?? []
  }

  /**
   * After the queue changed: a pick this window withdrew moves to the
   * message in its place; a pick that went otherwise (sent, or withdrawn in
   * another window) ends, so no key acts on a message the user did not
   * pick. An edit of a message that went keeps its text in the composer,
   * as a draft.
   */
  private followQueue() {
    const queued = this.queued()
    if (this.queueEdit && !queued.some((q) => q.id === this.queueEdit!.item)) {
      this.queueEdit = undefined
      this.queuePick = undefined
      this.showToast("That message is no longer queued (sent or withdrawn): your text stays in the composer")
      return
    }
    if (this.queuePick === undefined) return
    const at = queued.findIndex((q) => q.id === this.queuePick)
    if (at >= 0) {
      this.queuePickAt = at
      return
    }
    const withdrew = this.queueWithdrew?.session === this.session?.session_id && this.queueWithdrew?.item === this.queuePick
    this.queueWithdrew = undefined
    this.queuePick = withdrew ? queued[Math.min(this.queuePickAt, queued.length - 1)]?.id : undefined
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

  /** A transcript: tool output as deltas only from a server that grants `output.delta`, asked on each event (a reconnect may reach another server). */
  private newTranscript(cwd: string): Transcript {
    const working = (id: string) => {
      const state = this.agents.get(id)?.state
      return state === "running" || state === "waiting"
    }
    return new Transcript(cwd, () => this.server.caps?.includes("output.delta") ?? false, working, () => this.thoughtWords)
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
    const done = this.agentTranscripts.fetching(id)
    const before = this.agents.get(id)
    this.server
      .request({ type: "session.agent", session_id: session.session_id, agent_id: id })
      .then((result) => {
        // A reply after a switch belongs to the chat left.
        if (this.session?.session_id !== session.session_id) return
        // One a later fetch or a switch away and back overtook changes nothing.
        // The agent's record goes in once the transcript is built: a held
        // event that cannot be shown throws after that, a bad reply before.
        let failed: { error: unknown } | undefined
        try {
          const record = () => {
            // An `agent` event that came during the fetch is newer than the reply.
            if (this.agents.get(id) === before && result.agent) this.agents.set(id, result.agent)
          }
          if (!done(result, record)) return
        } catch (error) {
          failed = { error }
        }
        this.changed()
        if (failed) throw failed.error
      })
      .catch((error) => {
        if (this.session?.session_id !== session.session_id) return
        try {
          if (!done()) return
        } catch {
          // A held event that cannot be shown: the error below says enough.
        }
        this.fail("could not open the agent", error)
      })
  }

  /** Keys inside a subagent: [ and ] step between agents, Esc goes back; it is read-only. */
  private viewKey(key: Key, pending: string[] | undefined, now: number) {
    const list = this.agentList()
    const at = list.findIndex((a) => a.id === this.viewing)
    const ctrlC = key.ctrl && key.name === "char" && key.char === "c"
    // A key a script bound, which the view does not use (ctrl+b, ctrl+t), or a chord's last key.
    const chord = ctrlC ? undefined : this.chordStep(key, pending, now)
    if (chord === null) return
    if (chord !== undefined) {
      this.viewing = undefined
      this.viewBack = undefined
      return this.sendKey(chord)
    }
    if (key.name === "escape" || ctrlC) {
      this.viewing = undefined
      const back = this.viewBack
      this.viewBack = undefined
      // Back where it was opened from: the script draws its list again.
      if (back !== undefined && key.name === "escape") this.sendKey(back)
      return
    }
    if (key.name === "char" && key.char === "[" && at > 0) this.openAgent(list[at - 1]!.id)
    else if (key.name === "char" && key.char === "]" && at < list.length - 1) this.openAgent(list[at + 1]!.id)
    else if (key.name === "up") this.agentScroll.by(-1)
    else if (key.name === "down") this.agentScroll.by(1)
  }

  /**
   * A chord over a script's screen or a subagent's view, where plain keys
   * are the view's own: only a ctrl or alt key starts one. The whole chord
   * once its last key comes (or a ctrl or alt key a script bound); null
   * while it waits, after Esc, or after a key no binding has; undefined
   * when `key` is no part of one.
   */
  private chordStep(key: Key, pending: string[] | undefined, now: number): string | null | undefined {
    if (!pending && !key.ctrl && !key.alt) return undefined
    if (pending && key.name === "escape") return null
    const next = keyStep(this.bindings, pending ?? [], keyName(key))
    if (next.kind === "run") return next.key
    if (next.kind === "wait") {
      this.chordKeys = { keys: next.keys, at: now }
      return null
    }
    return pending ? null : undefined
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

  /**
   * The folder's theme and keys from the server's scripts, and the
   * question whether to trust it (its Claude settings and `.h7/env.toml`).
   * Its notices wait for the thread opened next: opening one starts a new
   * transcript, and the server tells them only once.
   */
  async loadUi() {
    this.uiLoaded = true
    try {
      const { pieces } = await this.server.request({ type: "ui.load", cwd: this.cwd })
      for (const item of pieces) {
        if (item.piece.kind === "notice") this.heldNotices.push({ text: item.piece.text, level: item.piece.level })
        else this.piece({ type: "ui", ui_id: item.ui_id, piece: item.piece })
      }
      this.changed()
    } catch {
      // An older server, or none: the built-in look.
    }
  }

  /** Shows the held `ui.load` notices in the transcript shown now. */
  private tellHeld() {
    if (this.heldNotices.length === 0) return
    for (const { text, level } of this.heldNotices.splice(0)) this.transcript.notice(text, level)
    this.changed()
  }

  /**
   * Opens a chat, or a new one without `chatId`. By default it is in the
   * shown thread's folder, which may not be the one the window started in.
   * A chat in another folder gets that folder's theme, keys and trust
   * question from the server once the window is on it: a switch that fails
   * leaves the window's as they were. A switch asked for while the window's
   * own load is on its way overtakes this one, which then sends nothing.
   */
  async open(chatId?: string, cwd = this.here()) {
    const n = this.attaches
    if (!this.uiLoaded) await this.loadUi()
    if (n !== this.attaches) return
    try {
      await this.attach({ type: "session.open", cwd, ...(chatId ? { chat_id: chatId } : {}) })
    } finally {
      this.tellHeld()
    }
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
   * attach overtook is not shown, and neither are its events. `carry`:
   * the thread whose input the new one takes over, if still shown (see
   * `show`); `shown`: called once the thread is shown, not if overtaken.
   */
  private async attach(request: Extract<Request, { type: "session.open" }>, carry?: string, shown?: (session: SessionInfo) => void) {
    // The same thread asked for again before it opened: the server would
    // take a second attach as one to the thread it is on already, and send
    // none of its transcript. What was typed is still for it.
    const pending = this.pending
    const want = request.session_id ?? (request.chat_id === undefined ? undefined : `chat:${request.chat_id}`)
    if (carry === undefined && shown === undefined && pending?.n === this.attaches && pending.want === want) return pending.done
    // What was typed for the thread asked for before, which has not opened yet.
    const since = carry === undefined && this.typedSince(this.session)
    const n = ++this.attaches
    // A new thread keeps them; one the server holds keeps its own.
    if (this.env) request = { ...request, env: this.env }
    if (carry === undefined) {
      // Another one: what was typed for the first is for neither (`asked` still names the first).
      if (since) {
        const aside = this.takeAside()
        if (aside) this.setAside(aside, "Another thread was asked for before it opened")
      }
      // A sent message recalled and not edited is not empty: one key makes it a draft of the thread shown.
      const empty = this.editing === undefined && this.composer.isEmpty() && this.burst.deadline() === undefined
      this.asked = { n, from: this.session?.session_id, empty, puts: this.puts, ...(request.session_id ? { want: request.session_id } : request.chat_id ? { chat: request.chat_id } : {}) }
    }
    this.opening = n
    const done = this.attachReply(request, n, carry, shown)
    this.pending = want === undefined ? undefined : { n, want, done }
    this.attaching.add(done)
    this.opens++
    try {
      await done
    } catch (error) {
      if (n === this.attaches) {
        // A clipboard image still being read was asked for the thread that did not open.
        this.sends++
        // Not opened: what was typed for it must not stay where Enter sends it to the thread shown.
        if (this.typedSince(this.session)) {
          const aside = this.takeAside()
          if (aside) this.setAside(aside, "The thread did not open")
        } else if (this.switching() && !this.burst.resting(this.now())) {
          // Keys paste detection still holds were typed while it opened:
          // handed on now, as then, so none answers a card shown (a `y` would approve).
          this.give(this.burst.flush())
        }
        if (carry === undefined) {
          // With no other open on its way, the window is put right before
          // the failure is told.
          const back = this.backToShown(n, done)
          if (this.attaching.size === 1) await back
          else void back
        }
        this.changed()
      }
      throw error
    } finally {
      this.attaching.delete(done)
      this.opens--
      this.release()
      if (this.opening === n) this.opening = undefined
      if (this.pending?.n === n) this.pending = undefined
      // Settled: what is typed from now on is for the thread shown.
      if (this.asked?.n === n) {
        this.asked = undefined
        const back = this.backFor
        this.backFor = []
        for (const b of back) this.unsent(b.session, b.draft, b.gone)
        if (back.length > 0) this.changed()
      }
    }
  }

  /**
   * Attach `n` failed: an earlier one it overtook may have moved the
   * connection to another thread, whose events would come in place of
   * the shown one's. Once those settle, the connection goes back to the
   * thread shown, unless another attach was asked for meanwhile.
   */
  private async backToShown(n: number, done: Promise<void>) {
    const others = [...this.attaching].filter((p) => p !== done)
    if (others.length > 0) await Promise.allSettled(others)
    const shown = this.session
    if (n !== this.attaches || this.reconnecting || !shown || this.on === undefined) return
    if (this.on === shown.session_id) {
      // An attach overtaken put the connection back here: what came while
      // it was away is in what that attach sent (see `behind`).
      const behind = this.behind
      this.behind = undefined
      if (behind?.id === shown.session_id) this.showBehind({ ...behind, session: shown })
      return
    }
    // The connection is on another thread. The thread shown gets it back
    // while it is still there. If it ended when the connection left it (a
    // thread nobody used ends), the window shows the thread the connection
    // is on instead, in full (it dropped that thread's transcript and
    // pieces), and the input stays. Tried once: a failed try does not try again.
    const back = this.threads.has(shown.session_id) && !this.gone.has(shown.session_id)
    if (!back && this.gone.has(this.on)) {
      // Both were closed meanwhile: neither can be shown, so the window
      // opens a new chat, as when the shown thread closes (see `moveOn`).
      // Not waited for: it waits for this attach to settle first.
      void this.moveOn(shown.session_id)
      return
    }
    const to = back ? shown.session_id : this.on
    const cwd = (back ? shown.cwd : this.threads.get(to)?.cwd) || shown.cwd || this.cwd
    try {
      await this.attach({ type: "session.open", session_id: to, cwd, ...(back ? {} : { full: true }) }, shown.session_id)
    } catch (error) {
      if (n + 1 === this.attaches && !this.reconnecting) {
        this.fail(back ? `could not follow ${label(shown)} again` : "could not show the thread the connection is on", error)
      }
    }
  }

  private async attachReply(request: Extract<Request, { type: "session.open" }>, n: number, carry?: string, shown?: (session: SessionInfo) => void) {
    await this.server.request(request, (reply) => {
      const id = reply.session.session_id
      const again = id === this.on
      this.on = id
      const behind = this.behind?.id === id ? this.behind : undefined
      if (n !== this.attaches) {
        // Not shown: kept, should this thread be asked for again (see `behind`).
        if (!again) this.behind = { id, session: reply.session, transcript: reply.transcript, later: [] }
        else if (!behind) this.behind = undefined
        return
      }
      this.behind = undefined
      this.opening = undefined
      // An attach overtaken put the connection here and kept what it sent
      // (the thread shown too: what came while the connection was away).
      if (again && behind) this.showBehind({ ...behind, session: reply.session }, carry)
      else if (again && id === this.session?.session_id) {
        // The thread it is on already (opened again): nothing it shows changes.
        this.kept(reply.session)
      } else this.show(reply.session, reply.transcript, carry)
      shown?.(reply.session)
    })
  }

  /**
   * Shows the thread the connection is on from what an attach overtaken
   * kept (see `behind`). Events of the thread shown were followed as they
   * came: they join the replay, so the window's own items and the scroll
   * are matched against all of them, and nothing comes out again.
   */
  private showBehind(behind: NonNullable<typeof this.behind>, carry?: string) {
    const seen = behind.id === this.session?.session_id
    const events = seen ? behind.later.flatMap((later) => ("event" in later ? [later.event] : [])) : []
    this.show(behind.session, [...behind.transcript, ...events], carry)
    for (const later of behind.later) {
      if ("ui" in later) this.piece(later.ui)
      else if (!seen) this.follow(later.event)
    }
    this.changed()
  }

  /** The connection dropped: the window says so and waits for it to come back; `stopped`: on purpose. */
  lost(stopped = false) {
    this.drops++
    this.reconnecting = true
    this.serverStopped = stopped
    // The views were the connection's: the next one mounts its own.
    this.views.clear()
    this.surfaceFocusPaths.clear()
    this.splitFocus = undefined
    // The server that waited for the update is gone; the next one says its own.
    this.updateReady = undefined
    this.on = undefined
    this.behind = undefined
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
    // The new connection is a new window to the server: it is told the size, focus and input again.
    this.presence.connected()
    // A "continue" may not have gone: Enter on an empty input sends it again.
    this.continuing = undefined
    try {
      await this.loadUi()
      // A thread the user picked meanwhile is the one to open again: its
      // reply is waited for, not overtaken.
      while (this.attaching.size > 0) await Promise.allSettled([...this.attaching])
      if (drop !== this.drops) return
      const before = this.session
      const cwd = before?.cwd || this.cwd
      const chat = before?.chat_id
      // A message to the thread that fails to send comes back to the one
      // shown in its place.
      const replaced = (shown: SessionInfo) => {
        if (before && shown.session_id !== before.session_id) {
          this.moved(before.session_id, shown.session_id)
          // Messages on their way there follow too.
          this.replaced(before.session_id)
        }
      }
      try {
        await this.attach({
          type: "session.open",
          cwd,
          ...(before ? { session_id: before.session_id } : {}),
          ...(chat ? { chat_id: chat } : {}),
        }, before?.session_id, replaced)
      } catch (error) {
        if (drop !== this.drops) return
        // A thread the user picked while it failed is shown, or on its way: no new chat in its place.
        while (this.attaching.size > 0) await Promise.allSettled([...this.attaching])
        if (drop !== this.drops) return
        if (this.session?.session_id === before?.session_id) {
          await this.attach({ type: "session.open", cwd }, before?.session_id, replaced)
          this.notice(`could not open the chat again (${(error as Error).message}): this is a new chat`, "warn")
        }
      }
      // The scripts' views did not come back with it.
      if (drop === this.drops && this.session) this.dropViews(this.session.session_id)
      this.tellHeld()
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

  /**
   * Shows an opened session: its transcript goes to history once. The
   * thread left keeps its draft and scroll position for when it is shown
   * again; `carry`: if the window still shows that thread, the input stays
   * as it is (a new chat in place of the thread, which could not be opened
   * again).
   */
  private show(session: SessionInfo, transcript: Event[], carry?: string) {
    // Keys paste detection still holds were typed into the thread shown
    // until now: they go there, not into the one shown next, and so does
    // the rest of a paste still coming. The same thread again, or a new
    // chat that keeps the input as it is: a paste still coming goes on.
    const left = this.session
    // What was typed since the user asked for this thread is for it (see `typedSince`).
    // Another thread in place of the one asked for (it was gone, and the
    // server opened a new chat in the folder asked from): that is for
    // neither of them.
    const want = this.asked?.want
    const aside = want !== undefined && want !== session.session_id && this.typedSince(left) ? this.takeAside() : undefined
    // A sent message recalled since and not edited is still history: it
    // gives way to the draft this thread kept.
    const recalled = this.composer.recalling() && this.burst.deadline() === undefined && this.parked.get(session.session_id)?.draft !== undefined
    const since = this.typedSince(left) && !recalled
    // Keys paste detection still holds that were typed for this thread:
    // they go into its input once it is shown, before a card of its own
    // can take them, and so does the rest of a paste still coming (see
    // `pasteRest`). Not before: a card, popup or form of the thread left
    // would take them, and a dropped file would be named from its folder.
    let early: Input[] = []
    if (since && left && left.session_id !== session.session_id && this.keysToInput()) {
      const resting = this.burst.resting(this.now())
      early = this.burst.cut(this.now())
      if (!resting) this.pasteFor = { id: session.session_id, label: label(session), drop: false }
    }
    // A new chat in place of the thread keeps the input, but not a paste
    // into an approval's input, a card or a list: its rest is dropped.
    const keeps = carry === left?.session_id && this.front() === "input"
    if (left && left.session_id !== session.session_id && !keeps && !since) {
      // A paste's rest already coming stays with the thread it began in.
      const resting = this.burst.resting(this.now())
      const cut = this.burst.cut(this.now())
      this.lastPut = undefined
      this.give(cut)
      const head = cut.find((input) => "paste" in input && !input.rest)
      if (head && "paste" in head) this.cutHead = { id: left.session_id, text: head.paste, ...this.putFor(head.paste) }
      if (!resting) this.pasteFor = { id: left.session_id, label: label(left), drop: this.front() !== "input" }
    }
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
    // Messages on their way in a thread left: their events no longer
    // come. They go with a thread that replaces it (see `replaced`).
    if (!rejoin) {
      this.left = this.unconfirmed
      this.unconfirmed = []
    }
    // The chat picker was ranked and labelled for the chat left, open or
    // still on its way. The composer is shared: keys held for the picker
    // are dropped, and Enter waits before it sends there.
    // So was the account picker: it moves the chat left, and no other.
    const ofChat = this.picker?.kind === "chats" || this.picker?.kind === "accounts" || this.picker?.kind === "account_ask"
    const underPicker = !rejoin && (ofChat || this.chatsAsked.size > 0)
    if (underPicker) {
      if (ofChat) {
        this.closePicker()
        this.burst.flush()
      }
      this.guardSwitch()
    }
    // Lists asked for on the chat left are its own, even if the window comes back to it.
    if (!rejoin) {
      this.chatsAsked.clear()
      this.switches++
    }
    // A chat chosen in the picker: what the user types next is meant for
    // it, so only a second Enter waits.
    const chosen = !rejoin && this.chatChosen
    if (chosen) this.inputFrom = this.now()
    // A server's question that came back from behind the chat picker starts its guard again.
    if ((underPicker || chosen) && this.picker?.kind === "pick") this.guardFrom = this.now()
    // A question shown for the chat left is named for it.
    if (!rejoin && this.picker?.kind === "pick") this.picker = this.titled(this.picker)
    this.gone.delete(session.session_id)
    if (!rejoin) {
      // An edit of the other thread's queued message must not go here as a new one.
      // An approval's input edited over it holds that message: it gives it back first, and then it goes.
      this.endEdit()
      this.endQueueEdit()
      this.queuePick = undefined
      this.queueWithdrew = undefined
    }
    this.keepRecord(session)
    this.followQueue()
    this.cards = []
    this.answering.clear()
    // The window's own items (notices, help) stay with their thread, and
    // go on to a new chat shown in its place: the server's replay lacks them.
    const carrying = carry !== undefined && carry === before?.session_id
    const own = rejoin || carrying ? this.transcript.ownItems() : undefined
    // The same thread's items then, to place its own items among the replay's (see `putOwn`).
    const ownMarks = rejoin ? this.transcript.marks() : undefined
    const switched = rejoin ? undefined : this.unpark(before, session.session_id, carrying, since)
    // The same thread again while it stayed on screen (an attach overtaken
    // moved the connection away meanwhile): it keeps where it was scrolled
    // and what was unfolded, as if parked. Not after a drop.
    const stayed = rejoin && !this.reconnecting ? { scroll: this.scroll.save(this.transcript.changes), expanded: new Set(this.expanded), marks: this.transcript.marks() } : undefined
    for (const input of early) {
      if ("key" in input) this.composer.insert(input.key.char ?? "")
      else if (input.rest) this.pasteRest(input.paste)
      else {
        this.pasteInput(input.paste)
        this.cutHead = { id: session.session_id, text: input.paste, ...this.putFor(input.paste) }
      }
    }
    // The pager shows the chat it was opened on: another thread's card or tool is not the one it shows.
    // Back in the same thread, a subagent's tool closes too: the subagent's chat is loaded again, and its view is closed.
    if (!rejoin || this.pagerTool?.agent !== undefined) {
      const old = this.pager
      this.pager = undefined
      this.pagerTool = undefined
      this.pagerGone(old)
    }
    // A card with the same request id in another thread is another card: it starts on its first option.
    if (!rejoin) this.topCard = undefined
    // The server replays the session's status, panel and label pieces after
    // the reply (a new transcript holds no labels).
    this.pluginViews.clearBars()
    this.expanded.clear()
    // Wheel movement still easing belongs to the chat left.
    this.scroll.reset()
    this.cost = 0
    this.context = { used: 0, window: 0 }
    this.usageLimits = undefined
    this.agents.clear()
    this.agentTranscripts.clear()
    this.viewing = undefined
    this.cursor = undefined
    this.transcript = this.newTranscript(session.cwd || this.cwd)
    this.recent = []
    this.recentSelected = undefined
    for (const event of transcript) this.follow(event, false)
    const parked = switched?.parked
    this.transcript.putOwn(own ?? parked?.own ?? [], own ? ownMarks : parked?.marks)
    const view = parked ?? stayed
    if (view) {
      const marks = this.transcript.marks()
      const was = view.marks
      // The first item seen that the replay lacks: the server keeps no
      // thought cut off short. Every one after it moved up a place.
      const lost = was.findIndex((mark, i) => marks[i] === undefined || markKind(marks[i]!) !== markKind(mark))
      if (lost === -1) {
        this.expanded = view.expanded
        // More items, or one grew (a reply, any tool's output).
        const came = marks.length > was.length || was.some((mark, i) => marks[i] !== mark)
        this.scroll.restore(view.scroll, came, this.transcript.changes)
      } else {
        // Only the items before it are where they were: they stay unfolded,
        // and the view follows the bottom rather than show another row.
        const at = this.transcript.serverAt(lost)
        // A folded batch's key is `batchKey` of its first item.
        this.expanded = new Set([...view.expanded].filter((key) => (key >= 0 ? key : -key - 1) < at))
      }
    }
    // The newest record: the replay may have brought a newer one than `session`.
    const now = this.session ?? session
    if (rejoin) this.reconcile(transcript)
    if (!now.busy) {
      // A subagent may still ask after the main turn ends, as on
      // `turn_ended`: its cards stay, and all of them while the server
      // says the session waits for an answer.
      if (!now.waiting) this.cards = this.cards.filter((card) => card.agentId !== undefined)
      this.transcript.close()
    }
    // Only a card that still asks the same: a request sent again with its id but asking another thing is a new card.
    this.cards = this.cards.map((card) => {
      const old = kept.get(cardId(card))
      if (!old || asked.get(old) !== asked.get(card)) return card
      // A cut input is its start and its size: two requests may send the
      // same. An allow typed for the one before is not kept for this one.
      if (old.kind === "approval" && old.cut) old.confirm = undefined
      return old
    })
    // The approval being edited is gone, or asks another thing: the composer gets its draft back.
    const editing = this.editing
    if (editing !== undefined && !this.cards.some((card) => card === kept.get(editing))) this.endEdit()
    // Another thread's turn has its own clock: a busy one starts a fresh one.
    if (before?.session_id !== session.session_id) {
      this.turnStarted = undefined
      this.turnTokens = 0
      this.sentAt = undefined
    }
    this.setBusy(now.busy)
    this.worked = undefined
    // A screen kept through a rejoin that shows a subagent: its transcript
    // comes whole again. Not after a reconnect: the screens go then.
    if (rejoin && !this.reconnecting) {
      for (const screen of this.pluginViews.screens.values()) {
        if (screen.view && !this.agentTranscripts.isComplete(screen.view)) this.fetchAgent(screen.view)
      }
    }
    if (this.transcript.items.length === 0) void this.loadRecent()
    // The thread left was closed already: its draft has nowhere to wait.
    if (switched?.stray) this.putBack(switched.stray.draft, switched.stray.label, switched.stray.closed, before?.session_id)
    if (aside) this.setAside(aside, "Another thread opened in place of the one asked for")
    this.tellHeld()
    this.changed()
  }

  /**
   * The input was empty when the user last asked for a thread, from
   * `left`, and holds what was typed since (keys paste detection holds
   * too): that is for the thread asked for. Not a draft put back or a
   * paste's rest come since: those are `left`'s.
   */
  private typedSince(left: SessionInfo | undefined): boolean {
    const asked = this.asked
    return (
      left !== undefined &&
      asked?.n === this.attaches &&
      asked.from === left.session_id &&
      asked.empty &&
      asked.puts === this.puts &&
      this.editing === undefined &&
      // A sent message recalled with Up since is for that thread too; a
      // paste's rest held is the thread its start went to's, not typed since.
      (!this.composer.isEmpty() || (this.keysToInput() && this.burst.deadline() !== undefined && !this.burst.resting(this.now())))
    )
  }

  /**
   * Keys go to the input: it is in front, or under a card while a thread
   * opens. Not the picker, a list or a view: what is typed there stays there.
   */
  private keysToInput(): boolean {
    const front = this.front()
    return front === "input" || front.startsWith("card:")
  }

  /** The user asked for another thread, which has not opened yet. */
  private switching(): boolean {
    return this.opening !== undefined && this.asked?.n === this.opening
  }

  /**
   * While switching: the input held nothing when the thread was asked
   * for, and was given nothing since, so what it holds is for that thread.
   */
  private forAsked(): boolean {
    return this.switching() && this.asked !== undefined && this.asked.empty && this.asked.puts === this.puts
  }

  /**
   * What was typed for a thread asked for that is not shown after all
   * leaves the input: Enter there would send it to the thread shown.
   */
  private takeAside(): Aside | undefined {
    const now = this.now()
    const id = `aside:${++this.asides}`
    // Keys paste detection holds were typed for that thread too: they go
    // with the rest, not to a card of the thread shown.
    const cut = this.burst.cut(now)
    // The user typed them: a card that shows next waits out its guard.
    if (cut.length > 0) this.typed()
    if (!this.keysToInput()) this.give(cut)
    else for (const input of cut) {
      if ("key" in input) this.composer.insert(input.key.char ?? "")
      else if (input.rest) this.pasteRest(input.paste)
      else {
        this.pasteInput(input.paste)
        this.cutHead = { id, text: input.paste, ...this.putFor(input.paste) }
      }
    }
    // The rest of a paste still coming goes with what is set aside, not into the input shown (see `pasteRest`).
    const want = this.asked?.want
    const known = want === undefined ? undefined : this.threads.get(want)
    const chat = this.asked?.chat
    const where = want !== undefined ? (known ? label(known) : (this.parked.get(want)?.label ?? want)) : chat !== undefined ? this.chatLabel(chat) : "a new chat"
    if (this.burst.resting(now)) this.pasteFor = { id, label: where, drop: false }
    const draft = this.composer.draft()
    if (!draft) {
      // A sent message recalled and not edited: still in history, and not for the thread shown.
      if (this.composer.recalling()) this.composer.clear()
      return undefined
    }
    // A kept draft recalled into the input is set aside now, not also kept as it was.
    const recalled = this.composer.recalledKept()
    if (recalled) this.stray = this.stray.filter((s) => s.draft !== recalled)
    this.composer.clear()
    return { draft, id, where }
  }

  /** How a stored chat asked for is named: by its thread if one is open, else as the chats list names it. */
  private chatLabel(chatId: string): string {
    const thread = [...this.threads.values()].find((t) => t.chat_id === chatId)
    if (thread) return label(thread)
    const chat = this.recent.find((c) => c.id === chatId)
    return chat ? chat.name?.trim() || chat.title.trim() || chat.cwd : "a stored chat"
  }

  /** What `takeAside` took is kept as a draft with nowhere to go (see `putBack`); `why` the thread is not shown. */
  private setAside(aside: Aside, why: string) {
    this.putBack(aside.draft, aside.where, false, undefined, `${why}: what was typed for it was not sent.`, aside.id)
  }

  /**
   * The window leaves thread `from` for `to`: `from` keeps what is typed in
   * it (an approval's input being edited is not) and its own items, and `to` gets back its own; what `to` kept, if it was shown
   * before. A draft with nowhere to go comes back as `stray`: that of a
   * `from` closed already, or with `carry` or `since`, `to`'s while the
   * input holds another. `carry`: the input stays as it is; `since`: so
   * does what was typed after the switch was asked for, which is `to`'s.
   */
  private unpark(from: SessionInfo | undefined, to: string, carry: boolean, since = false): { parked?: Parked; stray?: { draft: Draft; label: string; closed: boolean } } {
    this.endEdit()
    const kept = this.parked.get(to)
    this.parked.delete(to)
    // The input stays as it is: so does its guard (a failed send put back just now).
    if (carry || from === undefined) {
      if (!kept?.draft) return {}
      if (this.composer.isEmpty()) {
        this.restoreInput(kept.draft)
        return {}
      }
      return { stray: { draft: kept.draft, label: kept.label, closed: false } }
    }
    this.restoredFrom = Number.NEGATIVE_INFINITY
    const left: Parked = {
      draft: since ? undefined : this.composer.draft(),
      scroll: this.scroll.save(this.transcript.changes),
      expanded: new Set(this.expanded),
      own: this.transcript.ownItems(),
      marks: this.transcript.marks(),
      label: label(from),
    }
    // A message given back, parked as it was: it keeps its `send_id`.
    const back = this.givenBack && this.sentIds.get(this.givenBack)
    if (back && left.draft && sameDraft(this.givenBack!, left.draft)) this.sentIds.set(left.draft, back)
    this.givenBack = undefined
    // A kept draft recalled into the input waits under the thread now, not also with nowhere to go.
    const recalled = left.draft ? this.composer.recalledKept() : undefined
    if (recalled) this.stray = this.stray.filter((s) => s.draft !== recalled)
    if (!this.gone.has(from.session_id)) this.parked.set(from.session_id, left)
    if (since) return kept?.draft ? { parked: kept, stray: { draft: kept.draft, label: kept.label, closed: false } } : { parked: kept }
    if (kept?.draft) this.restoreInput(kept.draft)
    else this.composer.clear()
    if (this.gone.has(from.session_id) && left.draft) return { parked: kept, stray: { draft: left.draft, label: left.label, closed: true } }
    return { parked: kept }
  }

  /**
   * Puts `draft` in the input: the `/` menu's highlight goes where typing
   * the draft would put it (never a row another input left highlighted).
   * It waits out the guard before Enter sends it: a second press of the
   * Enter that picked the thread, or that sent the message, must not send
   * it unseen.
   */
  private restoreInput(draft: Draft) {
    this.composer.restore(draft)
    this.givenBack = draft
    this.sends++
    this.puts++
    this.placeMenu()
    this.restoredFrom = this.now()
  }

  /**
   * Thread `sessionId` was closed: a draft it kept is shown in a notice
   * rather than wait under a thread nobody can show.
   */
  private closed(sessionId: string) {
    const left = this.parked.get(sessionId)
    this.parked.delete(sessionId)
    for (const [from, to] of this.movedTo) if (to === sessionId) this.movedTo.delete(from)
    if (left?.draft) this.putBack(left.draft, left.label, true, sessionId)
  }

  /**
   * A draft with no input to wait in (its thread closed, or its input
   * holds another): never put into another thread's input, where Enter
   * would send it there. A notice says so; Up in an empty input brings it
   * back, images too, for the user to send where they choose; and it is
   * printed when the window goes. `where`: the thread's name; `closed`:
   * it is closed, else its input holds another draft; `id`: the closed thread's,
   * whose paste still coming goes with it (see `pasteRest`); `aside`: the
   * id a draft set aside gets, for the same (see `takeAside`).
   */
  private putBack(draft: Draft, where: string, closed: boolean, id?: string, why?: string, aside?: string) {
    const rest = aside ?? (closed ? id : undefined)
    this.stray.push({ label: where, draft, ...(rest !== undefined ? { id: rest } : {}) })
    this.composer.keep(draft)
    const what = why ?? (closed ? `A message for a closed thread (${where}) was not sent.` : `A message to ${where} was not sent: its input holds another.`)
    this.notice(`${what} Up in an empty input brings it back:\n${draftText(draft)}`, "warn")
  }

  /** The window's thread `from` is now `to`: what was sent to `from` and fails comes back to `to`. */
  private moved(from: string, to: string) {
    for (const [left, now] of this.movedTo) if (now === from) this.movedTo.set(left, to)
    this.movedTo.set(from, to)
  }

  /**
   * A message to thread `session` was not sent: it goes back to that
   * thread's input (or that of the chat that replaced it) if it is empty.
   * Otherwise, and for a thread that is closed, see `putBack`.
   */
  private unsent(session: SessionInfo, draft: Draft, gone: boolean) {
    const sessionId = session.session_id
    const id = this.movedTo.get(sessionId) ?? sessionId
    const name = label(session)
    if (id === this.session?.session_id) {
      // The input holds what was typed for the thread asked for: the
      // message waits until that thread is shown (it goes back to this
      // one's draft then) or does not open (back into this input). So it
      // does while the input is empty for the thread asked for: put back
      // now, what is typed next for that thread would join it.
      if (this.typedSince(this.session) || (this.forAsked() && this.asked?.from === id)) {
        this.backFor.push({ session, draft, gone })
        return
      }
      // An approval's input being edited holds the composer: not empty.
      // So do keys paste detection still holds, typed since the send.
      const now = this.now()
      const coming = this.front() === "input" && (this.burst.busy(now) || (this.burst.resting(now) && this.pasteFor?.id === id))
      if (this.editing === undefined && this.composer.isEmpty() && !coming) this.restoreInput(draft)
      else this.putBack(draft, name, false)
      return
    }
    // Every thread left and not closed keeps an entry.
    const parked = this.parked.get(id)
    if (!parked || (gone && id === sessionId)) {
      if (parked) this.closed(id)
      return this.putBack(draft, parked?.label ?? name, true)
    }
    if (parked.draft) return this.putBack(draft, parked.label, false)
    parked.draft = draft
  }

  /** This folder's latest chats, for the home screen. */
  async loadRecent() {
    const switches = this.switches
    try {
      const { chats } = await this.server.request({ type: "chats.list", cwd: this.here(), scope: "here" })
      // A reply after a switch lists the folder left, also after a switch back.
      if (this.switches !== switches) return
      const current = this.session?.chat_id
      this.recent = byPin(chats.filter((chat) => chat.id !== current)).slice(0, RECENT)
      this.recentSelected = undefined
      this.changed()
    } catch {
      // No list: the home screen shows none. A failure after a switch is
      // the chat left's, and says nothing either.
    }
  }

  private event(message: EventMessage) {
    // Another thread's: one this window left, or one an attach overtaken
    // by a later one opened.
    // The thread the connection is on, not shown again yet: kept for when
    // it is (see `behind`), the thread shown too, as its replay replaces what it shows.
    if (message.session_id === this.behind?.id) this.behind.later.push({ event: message.event })
    if (message.session_id !== this.session?.session_id) return
    this.follow(message.event)
    this.changed()
  }

  /**
   * A card for a request. One with the id of a card still waiting
   * replaces it, as the server replaced the request: in its place, but a
   * new card, with nothing of the old one's answer, edit or page.
   */
  private addCard(card: Card, event: Event, live: boolean) {
    const { kind: _, ...request } = event as Record<string, unknown>
    asked.set(card, JSON.stringify(request))
    const id = cardId(card)
    const at = this.cards.findIndex((c) => cardId(c) === id)
    if (at < 0) return void this.cards.push(card)
    this.cards[at] = card
    // On a replay the edit waits for the last request: `show` then ends it if that asks another thing.
    if (live && this.editing === id) this.endEdit()
  }

  private follow(event: Event | LimitsEvent | SwappedEvent, live = true) {
    if (event.kind === "limits") {
      this.usageLimits = {
        session: event.session,
        weekly: event.weekly,
        resetsAtMs: event.resets_at_ms,
        limited: event.limited,
        ...(event.paid_extra ? { paidExtra: true } : {}),
      }
      return
    }
    // They were those of the backend or account it left. A new chat on the
    // same one (`/account fresh`) changes no limits.
    if (event.kind === "swapped") {
      if (event.from !== event.backend) this.usageLimits = undefined
      this.adoptAccounts()
      return
    }
    const session = this.session
    switch (event.kind) {
      case "approval_needed": {
        if (live) this.closeIdleScreen()
        // A plugin's tool goes by its H7 name, and its rule is kept on it.
        const plugin = pluginToolAsk(event.tool, event.input, event.view)
        const card: Approval = {
          kind: "approval",
          at: this.now(),
          requestId: event.request_id,
          tool: event.tool,
          input: event.input,
          view: event.view,
          always: event.always,
          scopes: event.always_scopes,
          agentId: event.agent_id,
          toolUseId: event.tool_use_id,
          cut: event.cut,
          ...(plugin ? { plugin } : {}),
        }
        this.addCard(card, event, live)
        // After a replay's batch: a card it also answered is gone by then.
        if (plugin) queueMicrotask(() => this.toolConfirm(card))
        break
      }
      case "question":
        if (live) this.closeIdleScreen()
        this.addCard(
          {
            kind: "questions",
            at: this.now(),
            questions: new Questions(event.request_id, event.questions, event.cut === true),
            agentId: event.agent_id,
            toolUseId: event.tool_use_id,
          },
          event,
          live,
        )
        break
      // Withdrawn by Claude, or answered (here or in another window).
      case "approval_cancelled":
      case "approval_resolved":
        this.cards = this.cards.filter((c) => cardId(c) !== event.request_id)
        this.answering.delete(event.request_id)
        if (live && this.editing === event.request_id) this.endEdit()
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
        // The turn of a message sent while none ran ended (or of one whose
        // turn started before the reply came): Claude had it.
        if (live) this.unconfirmed = this.unconfirmed.filter((u) => u.state !== "sending" && !(u.state === "pending" && u.started))
        // A subagent may still ask after the main turn ends.
        this.cards = this.cards.filter((card) => card.agentId !== undefined)
        // Answers still on their way: a refused one must not bring a dead card back.
        for (const [id, card] of this.answering) if (card.agentId === undefined) this.answering.delete(id)
        // An edit of a subagent's card that still waits goes on. On a replay
        // `show` ends the edit once it knows which cards still wait.
        if (live && this.editing !== undefined && !this.cards.some((c) => cardId(c) === this.editing)) this.endEdit()
        this.context = { used: event.context_used, window: event.context_window }
        this.cost = event.cost_usd
        break
      case "user": {
        // A followed message's turn starts. Known by its id, never by its
        // text (another window's may be the same).
        const u = live && event.send_id !== undefined ? this.unconfirmed.find((x) => x.sendId === event.send_id) : undefined
        if (u) u.started = true
        break
      }
      case "ended":
        this.cards = []
        this.answering.clear()
        if (live) this.endEdit()
        this.setBusy(false)
        // Messages Claude never had: back in the input, each with its id.
        // One with no reply yet: the reply says (see `send`).
        if (live && session) {
          const lost = this.unconfirmed.filter((u) => u.state !== "pending")
          this.unconfirmed = this.unconfirmed.filter((u) => u.state === "pending")
          for (const u of this.unconfirmed) u.ended = true
          for (const u of lost) this.giveBack(u)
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
        break
      default:
        break
    }
    // The server's items: a notice of the window's own after the answer does not end it.
    const before = this.transcript.lastServer()
    const had = before?.kind === "assistant" ? before.text.length : 0
    this.transcript.apply(event, live ? this.now() : undefined)
    // A live answer comes out at an even pace; what the replay showed of it stays shown.
    if (live && (event.kind === "text_delta" || event.kind === "text")) {
      const last = this.transcript.lastServer()
      if (last?.kind === "assistant") this.reveal.start(last, this.now(), last === before ? had : 0)
    }
  }

  private setBusy(busy: boolean) {
    if (busy && this.turnStarted === undefined) {
      this.turnStarted = this.sentAt ?? this.now()
      this.turnTokens = 0
      this.worked = undefined
      this.wordAt = Math.floor(this.random() * 1_000_000)
    }
    if (!busy && this.turnStarted !== undefined) this.worked = { ms: this.now() - this.turnStarted, tokens: this.turnTokens }
    if (!busy) this.turnStarted = undefined
    this.sentAt = undefined
  }

  private ui(message: UiMessage) {
    const id = message.session_id
    const piece = message.piece
    // A server's question answered anywhere closes here; one about another
    // thread shows here too, named after that thread.
    const elsewhere = id !== undefined && id !== this.session?.session_id
    if (piece.kind === "answered" || (piece.kind === "pick" && elsewhere)) {
      this.piece(message)
      return this.changed()
    }
    // The thread the connection is on, not shown again yet: kept for when
    // it is (see `behind`). Of the thread shown, only status, panel and
    // label pieces: drawing it again clears just those, the rest ran already.
    // Pieces of a thread this window is not on go no further.
    const redrawn = !elsewhere && piece.kind !== "status" && piece.kind !== "panel" && piece.kind !== "label"
    if (id && id === this.behind?.id && !redrawn) this.behind.later.push({ ui: message })
    if (id && id !== this.session?.session_id) return
    this.piece(message)
    this.changed()
  }

  private piece(message: UiMessage) {
    const piece = message.piece
    if (this.pluginViews.take(piece)) {
      // A screen that shows a subagent: its transcript comes whole.
      if (piece.kind === "screen" && piece.view && !this.agentTranscripts.isComplete(piece.view.agent_id)) this.fetchAgent(piece.view.agent_id)
      return
    }
    switch (piece.kind) {
      case "notice":
        this.transcript.notice(piece.text, piece.level, message.ui_id, piece.problem)
        break
      case "action":
        // A shared action id (`actions.pick_model`): the server asks for a picker or a form.
        if (isActionId(piece.name)) this.runAction(piece.name)
        else this.action(piece.name, piece.arg, piece.session_id, piece.back)
        break
      case "theme": {
        const { palette, bad } = themeColors(piece.colors)
        this.basePalette = palette
        this.applyAccents()
        if (bad.length > 0) this.showToast(`Theme ${piece.name}: not a colour, the built-in one is used: ${bad.join(", ")}`)
        break
      }
      case "keys":
        this.bindings = piece.bindings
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
        this.baseWords = piece.words.length > 0 ? { words: piece.words, everyMs: piece.every_ms, style: pluginStyle(piece.style) } : undefined
        this.applyAccents()
        break
      case "pick": {
        // A question with choices: shown once (a second piece with its ui_id is a replay).
        const uiId = message.ui_id
        if (this.picker?.kind === "pick" && this.picker.uiId === uiId) break
        if (this.picks.some((p) => p.uiId === uiId)) break
        const list = new ChoiceList({
          id: uiId,
          enabled: true,
          choices: piece.options.map((o, i) => ({ value: String(i), label: o.label, help: o.description ?? "", ...(o.keywords ? { keywords: o.keywords } : {}) })),
          ...(piece.options.some((o) => o.current) ? { value: String(piece.options.findIndex((o) => o.current)) } : {}),
        })
        if (piece.text) for (const c of piece.answer ?? "") list.typeChar(c)
        // The /backend list an intent's picker asked for.
        const mine = this.intentPicker
        if (mine && mine.option === undefined && mine.uiId === undefined && uiId.startsWith(BACKEND_LIST_UI)) mine.uiId = uiId
        const state: PromptPick = {
          kind: "pick",
          uiId,
          title: piece.title,
          list,
          ...(message.session_id !== undefined ? { sessionId: message.session_id } : {}),
          ...(piece.text ? { text: { ...(piece.placeholder ? { placeholder: piece.placeholder } : {}), ...(piece.pattern ? { pattern: piece.pattern } : {}) } } : {}),
          ...(piece.options.some((o) => o.group) ? { groups: piece.options.map((o) => o.group) } : {}),
          ...(piece.multi ? { ticked: new Set<number>() } : {}),
          ...(piece.preview ? { preview: piece.preview, previewMount: this.previewOf(piece.preview) } : {}),
          ...(piece.provider ? { provider: piece.provider, providerMount: this.previewOf(piece.provider), queried: "" } : {}),
        }
        // An open picker (another question, the chats, an option) is not
        // replaced: the question waits until it closes.
        if (this.picker) this.picks.push(state)
        else this.picker = this.titled(state)
        this.highlight()
        break
      }
      case "answered":
        this.answered(piece.ui_id)
        break
      case "pick_native":
        // The provider failed: the question's own rows from now on.
        for (const p of [this.picker, ...this.picks]) {
          if (p?.kind !== "pick" || p.uiId !== piece.ui_id) continue
          delete p.provider
          delete p.providerMount
        }
        break
      case "view":
        this.intentView(piece.op, piece.key, piece.view)
        break
      case "reply": {
        // One line under the input; a longer reply, or one with key hints, goes in the chat.
        const problem = piece.problem && (piece.problem.hints.length > 0 || piece.problem.detail) ? piece.problem : undefined
        const level = piece.tone === "error" ? "error" : piece.tone === "warn" ? "warn" : "info"
        if (problem || piece.text.includes("\n")) this.transcript.notice(piece.text, level, message.ui_id, problem)
        else this.showToast(piece.text, REPLY_MS, piece.tone)
        break
      }
      case "notes":
        this.notes = piece.notes
        break
      default:
        break
    }
  }

  /** A question about another thread than the shown one has that thread's title after its own. */
  private titled(state: PromptPick): PromptPick {
    // `asked` is the server's own title, so a question shown again is not named twice.
    const asked = state.asked ?? state.title
    const id = state.sessionId
    if (id === undefined || id === this.session?.session_id) return { ...state, title: asked, asked }
    const about = this.threads.get(id)?.title || "another chat"
    return { ...state, title: `${asked} · ${about}`, asked }
  }

  /** A question was answered (in any window) or withdrawn: it closes, shown or waiting, with no reply. */
  private answered(uiId: string) {
    // A notice the server removed shows as resolved.
    this.transcript.resolveNotice(uiId)
    this.picks = this.picks.filter((p) => p.uiId !== uiId)
    if (this.picker?.kind === "pick" && this.picker.uiId === uiId) this.closePicker()
  }

  /** Closes the picker; the next waiting question, if any, opens. */
  private closePicker() {
    const closing = this.picker
    // A list asked for again before it closed does not open it again.
    if (this.picker?.kind === "chats") this.chatsAsked.clear()
    const next = this.picks.shift()
    this.picker = next ? this.titled(next) : undefined
    if (closing) this.pickerGone(closing)
    this.highlight()
  }

  /** Finds the preview mount `p` in the replica as it is now. */
  private previewOf(p: AskPreview): () => MountView | undefined {
    return () => this.uiMounts().find((m) => m.pluginName === p.plugin && m.id === p.mount)
  }

  /**
   * The shown question's preview and picker provider hear its highlighted
   * choice, once per move; the provider also hears what is typed.
   */
  private highlight() {
    const state = this.picker
    if (state?.kind !== "pick" || (!state.preview && !state.provider) || state.text) return
    if (state.provider && state.queried !== state.list.filter) {
      state.queried = state.list.filter
      this.server.request({ type: "ui.query", ui_id: state.uiId, text: state.queried }).catch((error) => this.fail("could not update the picker", error))
    }
    const on = state.list.highlighted()
    const value = on === undefined ? undefined : Number(on.value)
    if (value === undefined || value === state.highlit) return
    state.highlit = value
    this.server.request({ type: "ui.highlight", ui_id: state.uiId, value }).catch((error) => this.fail("could not update the preview", error))
  }

  /**
   * Opens a picker the user asked for (the chats, an option). An open
   * server's question is not dropped unanswered: it waits, first, until
   * this picker closes.
   */
  private showPicker(state: PickerState) {
    const replaced = this.picker
    if (replaced?.kind === "pick") this.picks.unshift(replaced)
    this.picker = state
    if (replaced && replaced.kind !== "pick") this.pickerGone(replaced)
  }

  /** Answers a server's question with the choice at `value`, or leaves it unanswered (`null`). */
  private reply(uiId: string, value: number | null) {
    this.server.request({ type: "ui.reply", ui_id: uiId, value }).catch((error) => this.fail("could not answer", error))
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
        // What was typed for a thread asked for is kept, not replaced unseen.
        if (this.typedSince(this.session)) {
          const aside = this.takeAside()
          if (aside) this.setAside(aside, "A script replaced the input while the thread asked for opened")
        }
        // Not typed by the user: not for a thread asked for meanwhile (see `typedSince`).
        this.puts++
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
        return void this.clear().catch((error) => this.fail("could not start a new chat", error))
    }
  }

  /**
   * `/clear`: a new chat in the shown thread's folder. If that folder is
   * gone (the server refuses it as a bad request), the new chat opens in
   * the window's folder instead, and says so. Not if another open came
   * meanwhile (a chat chosen, a plugin's): that one is shown and stays.
   */
  private async clear() {
    const folder = this.here()
    const before = this.attaches
    try {
      await this.open(undefined, folder)
    } catch (error) {
      const overtaken = this.attaches !== before + 1
      if (folder === this.cwd || overtaken || (error as { code?: string }).code !== "bad_request") throw error
      await this.open(undefined, this.cwd)
      this.notice(`could not start a new chat in ${folder} (${(error as Error).message}): this one is in ${this.cwd}`, "warn")
    }
  }

  async openChatPicker() {
    // A chat chosen in the picker is opening: the list would be for the
    // chat left, and dropped once the chosen one shows.
    if (this.chatChosen) return this.notice("Still opening the chat chosen; ctrl+r once it shows.")
    const ask = ++this.chatAsks
    // Only the latest ask opens the picker: an earlier list that comes
    // late does not reset one being filtered.
    this.chatsAsked.clear()
    this.chatsAsked.add(ask)
    // Dropped: a later ask, a chat chosen meanwhile, the picker closed, or
    // the chat switched (each switch drops every ask).
    const stale = () => !this.chatsAsked.has(ask)
    try {
      const { chats } = await this.server.request({ type: "chats.list", cwd: this.here(), scope: "all" })
      // A reply after a switch is ranked for the folder left.
      if (stale()) return
      this.showPicker({ kind: "chats", picker: chatPicker(chats, this.here()) })
    } catch (error) {
      // A failure after a switch is the chat left's: the one shown gets no notice.
      if (stale()) return
      this.fail("could not list chats", error)
    } finally {
      this.chatsAsked.delete(ask)
    }
    this.changed()
  }

  /** The login the shown thread is on. */
  login(): string | undefined {
    const thread = this.thread()
    return thread === undefined ? undefined : this.server.login?.(thread)
  }

  /** The account the shown thread is on, when its provider has more than one. */
  account(): { name: string; removed: boolean } | undefined {
    return shownAccount(this.server.accounts, this.login())
  }

  /** The server's name for the provider of a login. */
  providerName(login: string): string {
    const id = providerOf(login)
    // The catalog has a provider only once its program has answered.
    return this.server.catalog?.providers().find((p) => p.id === id)?.label || this.server.accounts?.find((a) => a.backend === id)?.provider || id
  }

  /**
   * `/account`: the accounts of the thread's provider, to move the thread to
   * one. False when this server has none to show, so the command is its own.
   */
  private async openAccounts(thread: string): Promise<boolean> {
    if (!this.server.readAccounts || !this.server.useAccount) return false
    let accounts: readonly Account[]
    try {
      accounts = await this.server.readAccounts()
    } catch (error) {
      if ((error as { code?: string }).code === "unavailable") return false
      this.notice((error as Error).message, "warn")
      return true
    }
    // Another chat shows now, or the user opened something else meanwhile.
    if (thread !== this.thread() || (this.picker && this.picker.kind !== "pick")) return true
    const login = this.login()
    if (login === undefined) return false
    const one = oneLogin(accounts, login, (p) => this.providerName(p))
    if (one !== undefined) {
      this.notice(one)
      return true
    }
    this.showPicker({ kind: "accounts", accounts: new AccountPicker(thread, accounts, login) })
    this.changed()
    // Whether each login is saved takes a while: the rows say it once it is known.
    this.server.readAccounts(providerOf(login)).catch(() => {})
    return true
  }

  /** The server's list of accounts came again: the status line and an open picker show it. */
  private accountsChanged() {
    this.adoptAccounts()
    this.changed()
  }

  private adoptAccounts() {
    const login = this.login()
    if (this.picker?.kind === "accounts" && login !== undefined) this.picker.accounts.adopt(this.server.accounts ?? [], login)
  }

  private accountKey(state: AccountPick, key: Key) {
    const step = state.kind === "accounts" ? state.accounts.key(key) : state.ask.key(key)
    if (step.kind === "close") this.closePicker()
    else if (step.kind === "pick") void this.useAccount(state, step.id)
  }

  /**
   * Asks the server to move the thread, as the user chose. The picker stays
   * until the answer, so nothing is typed into the thread before it is
   * known where the text goes. What needs the user's word is asked; a
   * refusal shows in place, with nothing changed. The server itself notes a
   * move in the thread.
   */
  private async useAccount(state: AccountPick, to: string) {
    const from = state.kind === "accounts" ? state.accounts : state.ask
    const shown = () => this.picker === state
    const stays = this.login() === to
    from.busy = to
    this.changed()
    try {
      const { moved, needsOk, pending } = await this.server.useAccount!(from.thread, to, state.kind === "account_ask" ? state.ask.needsOk : [])
      if (needsOk.length > 0) {
        // Closed meanwhile is no answer: nothing was changed.
        if (!shown()) return
        const limits = await this.server.limitsOf?.(to).catch(() => undefined)
        if (shown()) this.picker = { kind: "account_ask", ask: new AccountAsk(from.thread, to, needsOk, limits) }
        return
      }
      if (shown()) this.closePicker()
      // The transcript names a route that waits, and one that applied.
      if (moved || pending) return
      const name = this.server.accounts?.find((a) => a.id === to)?.name ?? UNKNOWN_ACCOUNT
      this.showToast(stays && state.kind === "account_ask" ? `This thread goes on with ${name}` : `already on ${name}`)
    } catch (error) {
      if (shown()) from.refusal = (error as Error).message
      else this.notice((error as Error).message, "warn")
    } finally {
      from.busy = undefined
      this.changed()
    }
  }

  /** which-key: once a chord has waited WHICH_KEY_MS, its keys so far and the next keys with what they do. */
  whichKey(now = this.now()): { keys: string[]; next: [string, string][] } | undefined {
    const chord = this.chordKeys
    if (!chord || now - chord.at < WHICH_KEY_MS) return undefined
    return { keys: chord.keys, next: whichKeyRows(this.bindings, chord.keys) }
  }

  /** The capabilities the server listed, which gate H7's actions: the keys that run, `/help` and the `?` box; see `linkCaps`. */
  actionCaps(): CapabilitySet {
    return linkCaps(this.server.caps ?? [])
  }

  /** `/help`: the keys, then the commands in the server's order, each with where it comes from. */
  help() {
    const lines: Line[] = [[span("Keys", { fg: "accent", bold: true })]]
    const help = [...h7Help(this.actionCaps()), ...pluginRows(this.bindings)]
    const keyWidth = Math.max(...help.map(([k]) => k.length))
    for (const [keys, what] of help) lines.push([span("  "), span(keys.padEnd(keyWidth + 2)), span(what, { dim: true })])
    const commands = this.commandList()
    if (commands.length > 0) {
      lines.push([], [span("Commands", { fg: "accent", bold: true })])
      const pad = Math.max(...commands.map((c) => c.name.length + 1))
      for (const command of commands) {
        lines.push([span("  "), span(`${`/${command.name}`.padEnd(pad)}  `), span(command.description, { dim: true }), span(`  ${command.source}`, { dim: true })])
      }
    }
    this.transcript.info(lines)
    this.changed()
  }

  notice(text: string, level: "info" | "warn" | "error" = "info") {
    this.transcript.notice(text, level)
    this.changed()
  }

  /**
   * A request failed: said as a notice. A coded failure is drawn through
   * present() (error codes spec 10.1), with its key hints; `again` sends
   * the same request again, for a problem that may succeed later.
   */
  private fail(what: string, error: unknown, again?: () => void) {
    this.sentAt = undefined
    const problem = problemOfError(error)
    if (!problem) return this.notice(`${what}: ${(error as Error).message ?? error}`, "error")
    const shown = shownProblem(problem, { canRetry: again !== undefined })
    if (again) this.retries.set(shown.problem, again)
    this.transcript.notice(`${what}: ${shown.text}`, shown.level, undefined, shown.problem)
    this.changed()
  }

  /** `key` on a notice with a problem in transcript mode: runs the action it hints. False when it hints none. */
  private problemKey(problem: ShownProblem, key: string): boolean {
    const hint = problem.hints.find((h) => h.key === key)
    if (!hint) return false
    this.problemAction(problem, hint)
    return true
  }

  private problemAction(problem: ShownProblem, hint: ProblemHint) {
    const action = hint.action
    switch (action.kind) {
      case "retry": {
        const again = this.retries.get(problem)
        if (again) again()
        return
      }
      case "report":
        return this.showToast("Run h7 bug in a terminal: it reports this to H7's maintainers")
      case "open":
        // Through the window's IntentSurface, as a server's intent opens a view.
        this.server.request({ type: "intent.open", view: action.view }).catch((error) => this.fail("could not open the view", error))
        return
    }
  }

  /**
   * The thread and notice actions (no default key yet: a new reserved key
   * would take it from plugins; the server's `action` piece runs them, and
   * `/rename`, `/pin`, `/unpin` and `/fork` are typed). Rename puts `/rename <title>` in an empty
   * input to edit and send; pin, unpin and fork run their `/name` at once
   * through the SDK's router, which hands them to the plugin that owns
   * them; with no such plugin a toast says so and nothing reaches the
   * agent. Clear clears the newest notice the server can clear.
   */
  // h7-lint: mirrors ACTIONS: the thread actions, typed ActionId.
  private threadAction(action: "actions.rename_thread" | "actions.pin_thread" | "actions.fork_thread" | "actions.clear_notice") {
    if (action === "actions.clear_notice") {
      this.server
        .request({ type: "notice.clear" })
        .then(({ cleared }) => cleared || this.showToast("No notice here can be cleared"))
        .catch((error) => this.fail("could not clear the notice", error, () => this.threadAction(action)))
      return
    }
    const session = this.session
    if (!session) return this.showToast("Open a thread first")
    if (action === "actions.rename_thread") {
      if (!this.composer.isEmpty()) return this.showToast("Empty the input first: the new title goes there")
      this.composer.insert(`/rename ${this.title()}`)
      this.changed()
      return
    }
    const name = action === "actions.fork_thread" ? "fork" : session.pinned ? "unpin" : "pin"
    this.server
      .request({ type: "command.run", session_id: session.session_id, cwd: this.cwd, name, args: "" })
      .then((ran) => ran.handled || this.showToast(`No plugin runs /${name}`))
      .catch((error) => this.fail(`could not ${name} the thread`, error, () => this.threadAction(action)))
  }

  // Input.

  /**
   * Whether a finished thought's line ends in its first words: the
   * server's `thinking.summary` setting, on until the catalog says `off`.
   */
  thoughtWords = true

  /** The thread shown, as the catalog names it. */
  private thread(): string | undefined {
    return this.session?.session_id
  }

  /** The shown thread's context and cost, as its Thread node keeps them. */
  threadUsage(): ThreadUsage | undefined {
    const thread = this.thread()
    return thread === undefined ? undefined : this.server.threadUsage?.(thread)
  }

  /**
   * The thread's model and each of its choice options as the server labels
   * them (`Catalog.selectionLabels`): nothing when the server has no name for
   * what the thread has. A thread nobody picked for has no selection node
   * (the server writes one on the first pick), so then it is its route's:
   * the model the route names, or the provider's default model, with each
   * option's default (`routeLabels`).
   */
  selectionLabels(): SelectionLabels {
    const catalog = this.server.catalog
    const thread = this.thread()
    if (!catalog || thread === undefined) return { options: {} }
    if (catalog.selection(thread)) return catalog.selectionLabels(thread)
    return routeLabels(catalog.models({ thread }), this.server.threadRow?.(thread)?.route)
  }

  /**
   * Why the shown thread's coding agent cannot start, in the server's
   * words (`state/providers`): nothing when it can, or before the server
   * has listed its providers.
   */
  agentTrouble(): string | undefined {
    const catalog = this.server.catalog
    if (!catalog) return undefined
    const thread = this.thread()
    const selected = thread === undefined ? undefined : catalog.selection(thread)?.provider
    return agentTrouble(catalog.providers(thread), selected || undefined)
  }

  /**
   * Runs one of the shared actions that open a picker or a form (from a key
   * or the server's `action` piece). An action the server did not list runs
   * nothing, as its key does nothing.
   */
  // h7-lint: mirrors ACTIONS: the actions that open a picker or a form.
  runAction(action: ActionId) {
    if (!availableActions(this.actionCaps()).includes(action)) return
    if (action === "actions.rename_thread" || action === "actions.pin_thread" || action === "actions.fork_thread" || action === "actions.clear_notice") return this.threadAction(action)
    // The settings form is the whole window: a picker opened under it could not be seen.
    if (this.settings) return
    if (action === "actions.open_settings") this.openSettings()
    else if (action === "actions.open_panels") this.uiBrowser = new UiBrowser()
    else if (this.uiBrowser) return
    else this.openOptionPicker(action)
    this.changed()
  }

  /**
   * The picker the action opens (`pickTargetFor`): over the catalog's
   * models, or over one option of the thread's model, starting on what the
   * thread has now. Nothing opens when the catalog lists no such option.
   */
  private openOptionPicker(action: ActionId) {
    const catalog = this.server.catalog
    const thread = this.thread()
    const target = thread === undefined ? undefined : pickTargetFor(action, thread)
    if (!catalog || !target) return
    const picker = OptionPicker.open(catalog, target)
    if (!picker) {
      // No models: say why, not nothing. Usually the agent cannot start.
      if (target.kind === "model") {
        const why = this.agentTrouble()
        this.notice(why ?? "No models to choose from yet: the coding agent has not listed any. Try again in a moment.", why ? "warn" : "info")
      }
      return
    }
    const state: OptionPick = { kind: "option", option: picker, ...(target.kind === "model" ? { routes: () => this.routeMarks(target.thread) } : {}) }
    this.showPicker(state)
    // Under the models, the backends that are off, dimmed, with how to turn each on (0.5 showed them so).
    if (target.kind === "model")
      this.server
        .backends?.()
        .then((all) => {
          const off = all.filter((b) => b.enabled === false)
          if (off.length === 0 || this.picker !== state) return
          state.off = off
          this.changed()
        })
        .catch(() => {})
  }

  /**
   * The model picker's marks: every provider's models are one list, the
   * model the thread runs on and the one it waits for marked, from its
   * route (an unset model is the provider's default).
   */
  routeMarks(thread: string): RouteMarks {
    const models = this.server.catalog?.models({ thread }) ?? []
    const row = this.server.threadRow?.(thread)
    const valueOf = (route: RouteRef | undefined) =>
      route && models.find((m) => m.provider === route.backend && (route.model === undefined ? m.default : m.id === route.model))?.address
    const labels = new Map((this.server.catalog?.providers(thread) ?? []).map((p) => [p.id, p.label || p.id]))
    const providers = Object.fromEntries(models.map((m) => [m.address, labels.get(m.provider) ?? m.provider]))
    const applied = valueOf(row?.route)
    const pending = valueOf(row?.pendingRoute)
    return { providers, ...(applied === undefined ? {} : { applied }), ...(pending === undefined ? {} : { pending }) }
  }

  /**
   * An intent opens, focuses or closes a view in this window (contract spec
   * 5.1). Opening an open view brings it forward; focusing a closed one
   * opens it; closing a closed one does nothing. A view an intent opened
   * and the person closes tells the server (`intent.closed`).
   */
  private intentView(op: IntentOp, key: string, view: IntentView) {
    if (view.kind === "picker") this.pickerIntent(op, key, view.option)
    else if (op === "close") {
      this.intentViews.delete(key)
      this.closeView(view)
    } else {
      this.intentViews.set(key, view)
      this.openView(view, op === "focus")
    }
    this.changed()
  }

  private openView(view: IntentView, focus: boolean) {
    switch (view.kind) {
      case "mount":
        return this.openMount(view.address)
      case "thread":
        if (view.thread !== this.session?.session_id) void this.openSession(view.thread).catch((error) => this.fail("could not open that thread", error))
        return
      case "settings":
        if (!this.settings) this.openSettings()
        return
      case "plugins":
        if (this.uiBrowser?.direct) this.uiBrowser = undefined
        this.uiBrowser ??= new UiBrowser()
        this.uiBrowser.shown = undefined
        return
      case "help":
        return this.help()
      case "log":
        if (focus && this.pager?.title === `${LOG_TITLE}${view.plugin}`) return
        return this.openPager(textPage(`${LOG_TITLE}${view.plugin}`, view.lines.length > 0 ? view.lines.join("\n") : `${view.plugin} has logged nothing`))
      case "pack":
        if (focus && this.pager?.title === PACK_TITLE) return
        return this.openPager(textPage(PACK_TITLE, PACK_TEXT))
    }
  }

  private closeView(view: IntentView) {
    switch (view.kind) {
      case "mount": {
        if (this.uiBrowser?.shown === view.address) {
          if (this.uiBrowser.direct) this.uiBrowser = undefined
          else this.uiBrowser.shown = undefined
        }
        if (this.inlineMount === view.address) this.inlineMount = undefined
        const mount = this.uiMounts().find((m) => m.address === view.address)
        if (mount?.slot === "screen" && mount.show === "now") this.dismissed.add(mount.address)
        return
      }
      case "settings":
        this.settings = undefined
        this.settingsScope = undefined
        return
      case "plugins":
        this.uiBrowser = undefined
        return
      case "log":
        if (this.pager?.title === `${LOG_TITLE}${view.plugin}`) this.pager = undefined
        return
      case "pack":
        if (this.pager?.title === PACK_TITLE) this.pager = undefined
        return
      // A window always shows a thread; help is a notice in the chat.
      default:
        return
    }
  }

  /**
   * A mount an intent opened: a screen shows over the window (a now screen
   * shows again, once closed); a mount elsewhere that takes keys gets them.
   */
  private openMount(address: string) {
    const mount = this.uiMounts().find((m) => m.address === address)
    if (!mount) return
    if (mount.slot === "screen") {
      if (mount.show === "now") {
        this.dismissed.delete(address)
        return
      }
      this.uiBrowser = new UiBrowser()
      this.uiBrowser.shown = address
      this.uiBrowser.direct = true
      this.mountFocus(address).adopt(mount)
      return
    }
    if (stopsOf(mount.root).length > 0) {
      this.inlineMount = address
      this.mountFocus(address).adopt(mount)
    }
  }

  /**
   * An intent's picker over catalog option `option`: the models, the
   * backends (the /backend list), one of the thread's options, else a
   * setting. Open or focus shows it once: shown or waiting, it stays.
   * Close takes it away, a /backend list unanswered.
   */
  private pickerIntent(op: IntentOp, key: string, option: string) {
    const mine = this.intentPicker?.key === key ? this.intentPicker : undefined
    if (op === "close") {
      if (!mine) return
      this.intentPicker = undefined
      if (mine.uiId !== undefined) {
        const shown = this.picker?.kind === "pick" && this.picker.uiId === mine.uiId
        const waiting = this.picks.some((p) => p.uiId === mine.uiId)
        this.picks = this.picks.filter((p) => p.uiId !== mine.uiId)
        if (shown) this.closePicker()
        if (shown || waiting) this.reply(mine.uiId, null)
      } else if (this.picker && ownsPicker(mine, this.picker)) this.closePicker()
      return
    }
    // The /backend list on its way, or this picker shown or waiting.
    if (mine && mine.option === undefined && mine.uiId === undefined) return
    if (mine && ((this.picker && ownsPicker(mine, this.picker)) || this.picks.some((p) => ownsPicker(mine, p)))) return
    const thread = this.thread()
    if (option === "backend") {
      if (thread === undefined || !this.server.openBackends) return
      // The list comes as a pick with a backend list's ui id, which the picker takes.
      this.intentPicker = { key }
      this.server.openBackends(thread)
      return
    }
    const before = this.picker
    // h7-lint: mirrors ACTIONS: the model option opens the model picker.
    if (option === "model") this.runAction("actions.pick_model")
    else {
      const catalog = this.server.catalog
      if (!catalog) return
      const own = thread === undefined ? undefined : OptionPicker.open(catalog, { kind: "option", thread, id: option })
      const picker = own ?? OptionPicker.open(catalog, { kind: "setting", id: option })
      if (picker) this.showPicker({ kind: "option", option: picker })
    }
    if (this.picker !== before && this.picker?.kind === "option") this.intentPicker = { key, option: this.picker.option }
  }

  /** A picker went (picked, esc, ctrl+c, another in its place): when an intent opened it, the server tells its owner. */
  private pickerGone(state: PickerState) {
    const mine = this.intentPicker
    if (!mine || !ownsPicker(mine, state)) return
    this.intentPicker = undefined
    this.server.request({ type: "intent.closed", key: mine.key }).catch(() => {})
  }

  /** The pager went from a plugin's log or the pack (esc, ctrl+c, a thread switch, another page): as a view closed by hand. */
  private pagerGone(old: Pager | undefined) {
    if (!old || this.pager === old) return
    if (old.title === PACK_TITLE) this.closedByHand({ kind: "pack" })
    else if (old.title.startsWith(LOG_TITLE)) this.closedByHand({ kind: "log", plugin: old.title.slice(LOG_TITLE.length), lines: [] })
  }

  /** The person closed a view (esc, ctrl+c): when an intent opened it, the server tells its owner. */
  private closedByHand(view: IntentView) {
    for (const [key, v] of this.intentViews) {
      if (!sameView(v, view)) continue
      this.intentViews.delete(key)
      this.server.request({ type: "intent.closed", key }).catch(() => {})
    }
  }

  /**
   * The settings form over the catalog's settings, the whole window, until
   * it closes. With a thread shown, the form is for that chat: its own
   * values (its Selection.options) show as "this chat".
   */
  private openSettings() {
    const catalog = this.server.catalog
    const chat = this.thread()
    this.settingsScope = chat === undefined ? undefined : (all) => settingsFor(all, this.server.catalog?.selection(chat)?.options ?? {})
    if (catalog) {
      const all = catalog.settings()
      this.settings = new SettingsForm(this.settingsScope ? this.settingsScope(all) : all, chat === undefined ? {} : { chat })
    }
  }

  // Plugin UI (spec 9.6).

  /** The plugins' UI mounts as the server has them now; with `slot`, only those. */
  uiMounts(slot?: UiSlot): MountView[] {
    const all = this.server.mounts?.() ?? []
    return slot === undefined ? all : all.filter((m) => m.slot === slot)
  }

  /** The plugins' accents (palettes, working-line words). */
  pluginAccents(): AccentView[] {
    return this.server.accents?.() ?? []
  }

  /** The focus of screen mount `address`, kept while the window lives. */
  mountFocus(address: string): MountFocus {
    let f = this.mountFoci.get(address)
    if (!f) this.mountFoci.set(address, (f = new MountFocus()))
    return f
  }

  /** A form node's Options: the catalog's settings of the mount's own plugin that it names. */
  mountFormOptions(mount: MountView, form: UiNodeView): DecodedOption[] {
    return uiFormOptions(mount, form, this.server.catalog?.settings() ?? [])
  }

  /** The screen mount the plugin UI list shows, if it shows one. */
  browserMount(): MountView | undefined {
    const shown = this.uiBrowser?.shown
    return shown === undefined ? undefined : this.uiMounts("screen").find((m) => m.address === shown)
  }

  /** The plugin UI list's rows: listed screens, then the mounts in view that take keys, then palettes and words. */
  browserEntries(): { address: string; title: string; right: string }[] {
    const screens = this.uiMounts("screen")
      .filter((m) => m.show === "listed")
      .map((m) => ({ address: m.address, title: m.title || m.id, right: m.pluginName }))
    const inline = this.inlineMounts().map((m) => ({ address: m.address, title: `${SLOT_NAMES[m.slot]}: ${m.title || m.id}`, right: m.pluginName }))
    const accents = this.pluginAccents().map((a) => {
      const on = this.accentPicks[a.kind] === accentKey(a)
      return { address: a.address, title: `${a.kind === "palette" ? "Palette" : "Words"}: ${a.label || a.id}${on ? "  (on)" : ""}`, right: a.pluginName }
    })
    return [...screens, ...inline, ...accents]
  }

  /**
   * The mounts outside a screen that have an input and are in view: the
   * sidebar's, the toasts showing, and the shown thread's cards and
   * decorations. Each can take the keys from the alt+l list.
   */
  inlineMounts(): MountView[] {
    const thread = this.session?.session_id
    const toasts = new Set(this.toastsShown().map((t) => t.mount.address))
    return this.uiMounts().filter((m) => {
      if (stopsOf(m.root).length === 0) return false
      switch (m.slot) {
        case "sidebar":
          return true
        case "toast":
          return toasts.has(m.address)
        case "card":
        case "decoration":
          return thread !== undefined && m.target === thread
        default:
          return false
      }
    })
  }

  /** The mount outside a screen that has the keys, while it is still mounted. */
  inlineFocused(): MountView | undefined {
    const at = this.inlineMount
    return at === undefined ? undefined : this.uiMounts().find((m) => m.address === at)
  }

  private browserOthers(): string[] {
    return this.browserEntries().map((e) => e.address)
  }

  /** The screen shown at once (show now) that the person has not closed. */
  nowMount(): MountView | undefined {
    return this.uiMounts("screen").find((m) => m.show === "now" && !this.dismissed.has(m.address))
  }

  /** The idle screen showing, while it is still mounted. */
  idleMount(): MountView | undefined {
    const at = this.idleScreen
    return at === undefined ? undefined : this.uiMounts("screen").find((m) => m.address === at)
  }

  /** The toasts that show at `now`: each for TOAST_SHOW_MS from when it was first seen. */
  toastsShown(now = this.now()): { mount: MountView; until: number }[] {
    return this.uiMounts("toast").flatMap((mount) => {
      const seen = this.toastsSeen.get(mount.address) ?? now
      this.toastsSeen.set(mount.address, seen)
      const until = seen + TOAST_SHOW_MS
      // A toast with the keys stays until it gives them back.
      return now < until || this.inlineMount === mount.address ? [{ mount, until }] : []
    })
  }

  /** Mounts or accents changed: what is gone is forgotten; a picked accent that went stays picked, and applies when it comes back. */
  private mountsChanged() {
    const all = this.uiMounts()
    const live = new Set(all.map((m) => m.address))
    for (const a of [...this.mountFoci.keys()]) if (!live.has(a)) this.mountFoci.delete(a)
    for (const a of [...this.dismissed]) if (!live.has(a)) this.dismissed.delete(a)
    for (const a of [...this.toastsSeen.keys()]) if (!live.has(a)) this.toastsSeen.delete(a)
    const now = this.now()
    for (const m of all) if (m.slot === "toast" && !this.toastsSeen.has(m.address)) this.toastsSeen.set(m.address, now)
    if (this.idleScreen !== undefined && !live.has(this.idleScreen)) this.idleScreen = undefined
    if (this.inlineMount !== undefined && !live.has(this.inlineMount)) this.inlineMount = undefined
    this.uiBrowser?.adopt(this.browserOthers())
    this.applyAccents()
    this.changed()
  }

  /** Picks `accent`, or unpicks it when it is the one picked: the built-in comes back. */
  pickAccent(accent: AccentView) {
    const key = accentKey(accent)
    const picks: AccentPicks = { ...this.accentPicks }
    if (picks[accent.kind] === key) delete picks[accent.kind]
    else picks[accent.kind] = key
    this.accentPicks = picks
    this.accentStore?.save(picks)
    this.applyAccents()
    this.changed()
  }

  /** The palette and words: the scripts' own, under the accents picked that are still there. */
  private applyAccents() {
    const accents = this.pluginAccents()
    const palette = accents.find((a) => a.kind === "palette" && accentKey(a) === this.accentPicks.palette)
    const words = accents.find((a) => a.kind === "words" && accentKey(a) === this.accentPicks.words)
    this.palette = palette ? { ...this.basePalette, ...paletteOf(palette.colors) } : this.basePalette
    this.words = words && words.words.length > 0 ? { words: [...words.words], everyMs: WORDS_EVERY_MS } : this.baseWords
  }

  /** A key on a screen mount: `close` runs for esc; an event goes to the mount's plugin, its outcome a note under the screen. */
  private mountKey(mount: MountView, key: Key, close: () => void) {
    const focus = this.mountFocus(mount.address)
    this.uiStep(focus.key(key, mount), focus, close)
    this.changed()
  }

  private uiStep(step: UiStep, focus: MountFocus, close: () => void) {
    if (step.kind === "close") close()
    else if (step.kind === "form") {
      const { mount, form } = step
      this.settingsScope = (all) => uiFormOptions(mount, form, all)
      this.settings = new SettingsForm(this.mountFormOptions(mount, form))
    } else if (step.kind === "event") {
      const send = this.server.sendUiEvent
      if (!send) return
      const { mount, event } = step
      send
        .call(this.server, mount, event)
        .then((handled) => {
          // A change the plugin keeps no handler for is fine: its value is set.
          focus.note = handled || event.kind === "change" ? undefined : { text: `${mount.pluginName} did not take that ${event.kind}`, error: true }
          this.changed()
        })
        .catch((error: unknown) => {
          focus.note = { text: error instanceof Error ? error.message : String(error), error: true }
          this.changed()
        })
    }
  }

  /** Esc on a screen shown from the plugin UI list: back to the list, or, when an intent opened the screen, out of it. */
  private closeBrowserMount(browser: UiBrowser, address: string) {
    if (browser.direct) this.uiBrowser = undefined
    else browser.shown = undefined
    this.closedByHand({ kind: "mount", address })
  }

  /** What a key in the plugin UI list did: close it, or open or pick an entry. */
  private browserStep(step: BrowserStep) {
    const browser = this.uiBrowser
    if (!browser) return
    if (step.kind === "close") {
      this.uiBrowser = undefined
      this.closedByHand({ kind: "plugins" })
    }
    else if (step.kind === "entry") {
      const accent = this.pluginAccents().find((a) => a.address === step.address)
      const inline = this.inlineMounts().find((m) => m.address === step.address)
      if (accent) this.pickAccent(accent)
      else if (inline) {
        // The list closes; the keys go to the mount where it shows.
        this.uiBrowser = undefined
        this.closedByHand({ kind: "plugins" })
        this.inlineMount = inline.address
        this.mountFocus(inline.address).adopt(inline)
      } else {
        browser.shown = step.address
        const mount = this.browserMount()
        if (mount) this.mountFocus(mount.address).adopt(mount)
      }
    }
  }

  /**
   * What a key in an option picker or the settings form did. A refusal (a
   * disabled option) shows the server's reason, and the picker or form
   * stays open with it until the next key. A pick closes the picker at
   * once and goes to the server as the catalog call it means; should the
   * server refuse it, its reason shows as a notice, with the picker gone.
   * A save is the SDK's (`SettingsForm.save`: `saveSettings`, one
   * `catalog.set` per change, in order, over the port), and the form marks
   * what the server took (its next list drops those edits); a refused
   * change shows the server's reason as a notice and stays in the form.
   */
  private optionStep(step: OptionStep, where: OptionPicker | SettingsForm) {
    if (step.kind === "close") {
      if (where instanceof SettingsForm) {
        this.settings = undefined
        this.settingsScope = undefined
        this.closedByHand({ kind: "settings" })
      } else this.closePicker()
    } else if (step.kind === "pick" && where instanceof OptionPicker) {
      const call = where.pick.request(step.value)
      this.closePicker()
      if (call) {
        const pick = () => void this.catalogCall(call)?.catch((error) => this.fail("could not pick", error, pick))
        pick()
      }
    } else if (step.kind === "save" && where instanceof SettingsForm) {
      where
        .save(this.saveCatalog())
        .then((results) => {
          for (const r of results) if (!r.ok) this.notice(`could not save the setting: ${r.error.message}`, "error")
          this.changed()
        })
        .catch((error) => this.fail("could not save the setting", error))
    } else if (step.kind === "save_chat" && where instanceof SettingsForm) {
      where
        .saveChat(this.layerCatalog())
        .then((results) => {
          for (const r of results) if (!r.ok) this.notice(`could not save the setting for this chat: ${r.error.message}`, "error")
          this.changed()
        })
        .catch((error) => this.fail("could not save the setting for this chat", error))
    } else if (step.kind === "reset_chat" && where instanceof SettingsForm) {
      const request = where.resetChat(step.id)
      if (request) this.layerCatalog().set(request).catch((error) => this.fail("could not reset the setting", error))
    }
  }

  /** catalog.set in a layer (a chat's save or reset), over the port. */
  private layerCatalog(): LayerCatalog {
    return {
      set: (r) => {
        if (!r.id) return Promise.reject(new Error("the setting has no id"))
        const at = r.layer === undefined ? undefined : { layer: r.layer, ...(r.thread === undefined ? {} : { thread: r.thread }) }
        return this.server.set?.(r.id, r.value ?? "", at) ?? Promise.reject(new Error("this server cannot save settings"))
      },
    }
  }

  /** The catalog calls a save makes (`SettingsForm.save`), over the port. */
  private saveCatalog(): SaveCatalog {
    return {
      set: (change) => this.catalogCall({ method: "set", request: change }) ?? Promise.reject(new Error("this server cannot save settings")),
      setSecret: (plugin, key, value) => this.server.setSecret?.(plugin, key, value) ?? Promise.reject(new Error("this server cannot store a secret")),
      select: (request) => this.catalogCall({ method: "select", request }) ?? Promise.reject(new Error("this server cannot change the thread's options")),
    }
  }

  /**
   * A catalog call, through the port's `select` or `set`. A call with no
   * option id or no thread is refused here: an empty one would go to the
   * server as a real name.
   */
  private catalogCall(call: PickRequest): Promise<void> | undefined {
    if (call.method === "set") {
      const { id, value } = call.request
      if (!id) return Promise.reject(new Error("the setting has no id"))
      return this.server.set?.(id, value ?? "")
    }
    const r = call.request
    if (!r.thread) return Promise.reject(new Error("no thread to change"))
    return this.server.select?.(r.thread, { ...(r.provider !== undefined ? { provider: r.provider } : {}), ...(r.model !== undefined ? { model: r.model } : {}), options: { ...r.options }, ...(r.keepLogin ? { keepLogin: true } : {}) })
  }

  /** Keys of the settings form. */
  private settingsKey(key: Key) {
    const form = this.settings!
    const step = form.key(key)
    this.optionStep(step, form)
  }

  /** The commands the server lists, in its order, those matching `filter` (the SDK catalog's `commands`), less hidden ones. */
  commandList(filter = ""): CatalogCommand[] {
    // A hidden command still runs when typed; it is not offered.
    const listed = (this.server.catalog?.commands(filter ? { text: filter } : {}) ?? []).filter((c) => !c.hidden)
    // The window's own commands come first, and a catalog row of the same name is left out: it would not run.
    const own = this.server.localCommands?.() ?? []
    if (own.length === 0) return listed
    const q = filter.toLowerCase()
    const mine = own.filter((c) => q === "" || c.name.toLowerCase().includes(q) || c.description.toLowerCase().includes(q))
    const names = new Set(own.map((c) => c.name))
    return [...mine, ...listed.filter((c) => !names.has(c.name))]
  }

  /** The `/` menu entries for what is typed, if the menu is open. */
  menu(): CatalogCommand[] | undefined {
    if (this.editing !== undefined || this.cards.length > 0) return undefined
    // While a thread opens, the list is the thread shown's: Enter or Tab would complete to its commands.
    if (this.opening !== undefined) return undefined
    return this.menuEntries()
  }

  /** The `/` menu entries for what is typed, as they show once no card or edit is in the way. */
  private menuEntries(): CatalogCommand[] | undefined {
    // A recalled `/command` opens no menu: Up and Down keep going through history.
    const q = this.composer.recalling() ? undefined : query(this.composer.text())
    if (q === undefined) {
      this.menuLast = undefined
      return undefined
    }
    // Kept when empty too: a list that comes then opens the menu as typing does.
    this.menuLast = this.commandList(q)
    return this.menuLast.length > 0 ? this.menuLast : undefined
  }

  /**
   * The server wrote part of the catalog again (the commands list, a
   * model's options, the thread's selection): the menu shows the new list
   * in its order. The highlighted row stays highlighted where the new list
   * moves it. Gone, another is highlighted only if it is named exactly
   * what is typed: Enter would put a longer name in place of it.
   */
  private catalogChanged() {
    this.thoughtWords = thoughtWordsOn(this.server.catalog?.settings())
    // Reduced motion: every animation, plugin UI motion presets included, holds its still frame.
    const reduced = motionReducedOn(this.server.catalog?.settings())
    if (reduced !== undefined && reduced !== this.motion.reduced) this.motion = { ...this.motion, reduced }
    // The settings form takes the server's whole list again, keeping the edits it does not hold yet.
    const catalog = this.server.catalog
    if (this.settings && catalog) this.settings.form.adopt(this.settingsScope ? this.settingsScope(catalog.settings()) : catalog.settings())
    // An open picker takes the new list; its option gone, it closes.
    if (this.picker?.kind === "option" && catalog && !this.picker.option.adopt(catalog)) this.closePicker()
    // The menu as last worked out for what is typed: undefined when it was
    // not (a card hid it), empty when no command matched.
    const before = this.menuLast
    const held = before && before.length > 0 && this.menuSelected >= 0 ? before[Math.min(this.menuSelected, before.length - 1)] : undefined
    const after = this.menuEntries()
    if (after) {
      const at = held ? after.findIndex((c) => sameCommand(c, held)) : -1
      if (at >= 0) this.menuSelected = at
      else if (before?.length === 0) this.menuSelected = this.menuStart()
      // None highlighted stays so, and an unknown or gone row is not replaced
      // by a longer name: only a row named exactly what is typed.
      else this.menuSelected = exactOnly(after, query(this.composer.text()))
    } else if (before && before.length > 0) this.menuSelected = 0
    this.changed()
  }

  /** A key from the terminal, through paste detection, at `now`. */
  input(key: Key) {
    this.presence.input()
    this.give(this.burst.key(key, this.now()))
  }

  /** A bracketed paste from the terminal. */
  pasted(text: string) {
    this.presence.input()
    this.give([...this.burst.flush(), { paste: text }])
  }

  /** Hands on keys held back by paste detection, once due. */
  tick() {
    this.give(this.burst.tick(this.now()))
  }

  /** Hands on inputs; also tells the screen when keys are held, so it ticks them in when due. */
  private give(inputs: Input[]) {
    for (const input of inputs) {
      // The user's own input: a paste cut short before is over.
      if (!("paste" in input && input.rest)) this.cutHead = undefined
      if ("key" in input) this.key(input.key, input.at)
      else if (input.rest) this.pasteRest(input.paste)
      else this.paste(input.paste, input.at)
    }
    if (inputs.length > 0 || this.burst.deadline() !== undefined) this.changed()
  }

  /**
   * The rest of a paste the window switched threads during: it goes on
   * in the thread it was pasted in, not into the input shown now (as keys,
   * its Enter would send that input). A thread closed since keeps it as
   * a draft of its own (see `putBack`).
   */
  private pasteRest(text: string) {
    const to = this.pasteFor
    if (to === undefined || to.id === this.session?.session_id) this.puts++
    // Not a key of the user's: a draft put back keeps its guard.
    const here = () => {
      const restored = this.restoredFrom
      this.paste(text)
      this.restoredFrom = restored
    }
    if (to === undefined) return here()
    // It went to an approval's input, a card or a list: so does its rest,
    // which is dropped, also once the window is back on its thread.
    if (to.drop) return
    const head = this.cutHead?.id === to.id ? this.cutHead : undefined
    if (to.id === this.session?.session_id) {
      if (this.editing === undefined && this.restOfPath(this.composer, head, text, true)) return this.changed()
      // A card or a list came up in front of its input since: the rest
      // still goes into the input under it, not to what is in front.
      if (this.front() === "input" || this.editing !== undefined) return here()
      this.composer.paste(text)
      return this.changed()
    }
    const parked = this.parked.get(to.id)
    // Its thread closed since: the draft kept for it gets the rest, as one.
    const stray = parked ? undefined : this.stray.findLast((s) => s.id === to.id)
    const composer = new Composer()
    const was = parked?.draft ?? stray?.draft
    if (was) composer.restore(was)
    if (!this.restOfPath(composer, head, text, false)) composer.paste(text)
    const draft = composer.draft()
    if (!draft) return
    if (parked) parked.draft = draft
    else if (stray && this.composer.grow(stray.draft, draft)) {
      stray.draft = draft
      this.notice(`The rest of a paste into ${to.label} went with its message:\n${draftText(draft)}`, "warn")
    } else if (to.id.startsWith("aside:")) {
      this.putBack(draft, to.label, false, undefined, `The rest of a paste for ${to.label}, which is not shown, was not sent.`, to.id)
    } else this.putBack(draft, to.label, true, to.id)
  }

  /**
   * The rest of a paste cut short goes into `composer` after `head`, what
   * went in before the cut: if together they are an image's path (or with
   * `files`, another file's), that start is taken back out and the whole
   * is pasted as a file. False if not, and `head` grows by the rest.
   */
  private restOfPath(composer: Composer, head: { text: string; put?: string } | undefined, text: string, files: boolean): boolean {
    if (!head) return false
    const whole = head.text + text
    const file = pastedPath(whole)
    if (!file || (!files && file.kind !== "image")) {
      // Its start alone named a file, the whole does not: that start goes back to text.
      if (head.put !== undefined && composer.unpaste(head.put)) {
        head.text = whole
        delete head.put
        if (files) this.pasteInput(whole)
        else composer.paste(whole)
        return true
      }
      head.text = whole
      return false
    }
    if (!composer.unpaste(head.put ?? head.text)) {
      head.text = whole
      return false
    }
    this.cutHead = undefined
    if (files) {
      this.pasteInput(whole)
      return true
    }
    const image = readImage(file.path)
    if (typeof image === "string") this.showToast(image)
    else composer.attach(image)
    return true
  }

  /** `at`: when the paste's first key came, for one held back by paste detection. */
  paste(text: string, at = this.now()) {
    // The pager takes it, into a search being typed, over whatever it covers.
    if (this.pager) {
      this.pager.paste(text)
      return this.changed()
    }
    // The settings form is the whole window: a paste goes into the field being typed in.
    if (this.settings) {
      for (const c of text) if (!/\p{Cc}/u.test(c)) this.settings.key({ name: "char", char: c })
      return this.changed()
    }
    // A paste goes where keys go. A script's screen or popup and a
    // subagent's view have no text field: it is dropped.
    const top = this.pluginOnTop()
    if (top !== undefined || this.agentShown() !== undefined) return
    // A plugin's screen, float or split with the focus takes it, as it takes keys.
    const surface = this.surfaceFocus()
    if (surface !== undefined) {
      this.surfacePaste(surface, text, at)
      return this.changed()
    }
    // The rest of a paste meant for the chat picker, after a switch closed
    // it, also when it is handed on after the guard ended. It is typing: a
    // card or pick shown meanwhile waits on.
    if (this.pickerSwitching(at)) return this.typed()
    // Fast typing comes as a paste: a server's question in its guard when it
    // began, or held while a chosen chat opens, takes none of it, as with keys.
    if ((this.picker?.kind === "pick" || this.picker?.kind === "account_ask") && (this.guardLeft(at) > 0 || this.chatChosen)) return this.typed()
    if (this.picker?.kind === "account_ask") return
    if (this.picker?.kind === "accounts") {
      for (const c of text) if (!/\p{Cc}/u.test(c)) this.picker.accounts.typeChar(c)
      return
    }
    if (this.picker) {
      const list = this.picker.kind === "chats" ? this.picker.picker : this.picker.kind === "option" ? this.picker.option.pick.list : this.picker.list
      for (const c of text) if (!/\p{Cc}/u.test(c)) list.typeChar(c)
      return
    }
    // A paste ends a queue pick, as a typed letter does: the keys after it
    // edit the composer, not the picked message.
    this.queuePick = undefined
    // A card hides the composer: a paste goes into an `Other` answer or
    // `allow` being typed, as one line, and is dropped otherwise. Fast
    // typing comes as one: the `allow` field keeps what a key would.
    const card = this.cards[0]
    // A paste is typing, and holds a card's guard; but not into a field the
    // card has open, as characters typed into it do not.
    const field = this.editing === undefined && card && (card.kind === "questions" ? card.questions.typing !== undefined : card.confirm !== undefined)
    if (!field) this.typed()
    // While the thread asked for opens, a paste is for its input, not a card of the thread shown,
    // and not the thread shown's own draft hidden under the card.
    if (this.editing === undefined && card && this.switching() && !this.forAsked()) return
    if (this.editing === undefined && card && !this.switching()) {
      if (card.kind === "questions" && card.questions.typing !== undefined) {
        card.questions.typing += text.replace(/\r\n?|\n/g, " ").replace(/\p{Cc}/gu, "")
      } else if (card.kind === "approval" && card.confirm) {
        card.confirm.typed = (card.confirm.typed + text.replace(/\r\n?|\n/g, " ").replace(/\p{Cc}/gu, "")).slice(0, 20)
      }
      return
    }
    this.pasteInput(text)
  }

  /** What went into the input for `text`, if it was the last paste and named a file (see `cutHead`). */
  private putFor(text: string): { put?: string } {
    const put = this.lastPut?.text === text ? this.lastPut.put : undefined
    return put === undefined ? {} : { put }
  }

  /** A paste into the input: a file becomes `@path` or an image chip. */
  private pasteInput(text: string) {
    this.menuSelected = 0
    this.lastPut = { text }
    // A pasted or dropped file: an image becomes a chip, another file `@path`.
    const file = pastedPath(text)
    if (file?.kind === "image") {
      const image = readImage(file.path)
      if (typeof image === "string") this.showToast(image)
      else this.lastPut.put = this.composer.attach(image)
      return
    }
    // While a thread opens, its folder is not known yet: the path stays whole.
    if (file) {
      const put = `${mention(file.path, this.opening !== undefined ? undefined : this.session?.cwd || this.cwd)} `
      this.composer.insert(put)
      this.lastPut.put = put
    } else this.composer.paste(text)
    // As typed: a command pasted in full is highlighted, not the first.
    if (!file) this.placeMenu()
  }

  /** Ctrl+V or Alt+V: the clipboard's image, as a chip. */
  private pasteImage() {
    // One read at a time: each would attach its own copy.
    if (this.readingClipboard) return this.showToast("Reading the clipboard…")
    this.readingClipboard = true
    // The image goes into the input it was asked for, not one sent or
    // switched since, nor one whose thread was asked to switch since: what
    // the input holds then may go with the thread asked for.
    const sessionId = this.session?.session_id
    const editing = this.editing
    const sends = this.sends
    const attaches = this.attaches
    // Nor one a script or a draft put back replaced since.
    const puts = this.puts
    void this.clipboard()
      .then((bytes) => {
        this.readingClipboard = false
        if (this.session?.session_id !== sessionId || this.editing !== editing || this.sends !== sends || this.attaches !== attaches || this.puts !== puts) {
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
    // While a thread opens, its folder is not known yet.
    if (this.opening !== undefined) return undefined
    const before = this.composer.beforeCursor()
    const q = mentionAt(before)
    if (q === undefined || this.mentionClosed === before) return undefined
    if (this.atOf(before)?.kind === "search") return undefined
    const found = fuzzy(q, filesIn(this.session?.cwd || this.cwd), 50)
    return found.length > 0 ? found : undefined
  }

  /** Keys of the open `@` list: the sources `names` first, then the files. False when the key is not the list's. */
  private mentionKey(key: Key, files: string[], names: readonly SourceRow[] = []): boolean {
    const count = names.length + files.length
    const selected = Math.max(0, Math.min(this.menuSelected, count - 1))
    if (key.name === "up") this.menuSelected = Math.max(0, selected - 1)
    else if (key.name === "down") this.menuSelected = Math.min(count - 1, selected + 1)
    else if (key.name === "tab" || (key.name === "enter" && !key.shift && !key.alt)) {
      const q = mentionAt(this.composer.beforeCursor()) ?? ""
      // A source: `@tickets:`, and the list goes on to its search.
      const name = names[selected]
      if (name) this.composer.replaceBefore(q.length + 1, name.put)
      else {
        const file = files[selected - names.length]!
        this.composer.replaceBefore(q.length + 1, `${file.includes(" ") ? `@"${file}"` : `@${file}`} `)
      }
      this.menuSelected = 0
    } else if (key.name === "escape") this.mentionClosed = this.composer.beforeCursor()
    else return false
    return true
  }

  /** The `@` sources of the thread shown; undefined before it opens or when the server has no context service. */
  private atComposer(): ContextComposer | undefined {
    const thread = this.session?.session_id
    if (thread === undefined || this.opening !== undefined) return undefined
    if (this.atSources?.thread === thread) return this.atSources
    const calls = this.server.context
    if (!calls) return undefined
    this.atSources = new ContextComposer(calls, thread, () => this.changed())
    return this.atSources
  }

  /** What the `@` word ending `before` completes to from the sources, while the `@` list may show. */
  private atOf(before: string): AtSource | undefined {
    if (this.picker || this.editing !== undefined || this.cards.length > 0 || this.composer.recalling()) return undefined
    if (this.mentionClosed === before) return undefined
    const compose = this.atSources
    return compose && compose.thread === this.session?.session_id && this.opening === undefined ? compose.at(before) : undefined
  }

  /**
   * Reads the sources when an `@` word starts, and searches the one typed
   * as `@source:query`. A late answer redraws only if it is still the newest.
   */
  private followAt() {
    const before = this.composer.beforeCursor()
    const word = atWord(before)
    if (word === undefined) return
    const compose = this.atComposer()
    if (!compose) return
    const read = `${compose.thread} ${before.length - word.length}`
    if (this.atRead !== read) {
      this.atRead = read
      void compose.load()
    }
    const at = this.atOf(before)
    if (at?.kind === "search") void compose.search(at)
  }

  /** The sources `@` completes to, before a colon: they come first in the `@` list. */
  atNames(): readonly SourceRow[] {
    const at = this.atOf(this.composer.beforeCursor())
    return at?.kind === "sources" ? at.rows : []
  }

  /** The search of `@source:query` at the cursor, and what it gave so far. */
  atSearch(): { at: Extract<AtSource, { kind: "search" }>; state: SearchState } | undefined {
    const at = this.atOf(this.composer.beforeCursor())
    if (at?.kind !== "search") return undefined
    return { at, state: this.atSources?.results(at) ?? { kind: "waiting" } }
  }

  /**
   * Keys of an `@source:` search. Tab or Enter attaches the highlighted
   * result as a chip and takes the `@` word out of the input; while the
   * search runs they wait, so the message is not sent half typed.
   */
  private atSearchKey(key: Key, found: NonNullable<ReturnType<App["atSearch"]>>): boolean {
    const choices = found.state.kind === "found" ? found.state.choices : []
    const selected = Math.max(0, Math.min(this.menuSelected, choices.length - 1))
    // Up and Down stay with the list while it is open, even with no result.
    if (key.name === "up") this.menuSelected = Math.max(0, selected - 1)
    else if (key.name === "down") this.menuSelected = Math.max(0, Math.min(choices.length - 1, selected + 1))
    else if (key.name === "tab" || (key.name === "enter" && !key.shift && !key.alt)) {
      if (found.state.kind === "waiting") return true
      const choice = choices[selected]
      if (!choice) return false
      const compose = this.atSources!
      const word = this.composer.beforeCursor().slice(-(found.at.typed.length + 1))
      this.composer.replaceBefore(word.length, "")
      this.menuSelected = 0
      // A failed attach puts the word back, if the input is as it was left.
      const thread = this.session?.session_id
      const text = this.composer.text()
      const before = this.composer.beforeCursor()
      void compose.pick(found.at.source, choice).then(
        () => this.changed(),
        (error) => {
          if (this.session?.session_id === thread && this.composer.text() === text && this.composer.beforeCursor() === before) this.composer.replaceBefore(0, word)
          this.fail(`could not attach ${choice.label}`, error)
        },
      )
    } else if (key.name === "escape") this.mentionClosed = this.composer.beforeCursor()
    else return false
    return true
  }

  /** `at`: when the key came, for one held back by paste detection; the guards judge it by that. */
  key(key: Key, at?: number) {
    const now = at ?? this.now()
    this.lastInput = this.now()
    this.idleSent.clear()
    // The idle screen (a screensaver) goes at the next key, which does nothing else.
    if (this.idleScreen !== undefined) {
      this.idleScreen = undefined
      return this.changed()
    }
    // Whether what is in front still ignores its answer keys, as drawn before this key.
    const guarded = this.guardLeft(now) > 0
    // A chat chosen in the picker and still opening holds Enter too.
    this.held = guarded || this.chatChosen
    const plainChar = key.name === "char" && !key.ctrl && !key.alt
    // A ctrl+w chord lasts one key, whoever takes it, and at most CHORD_MS.
    const chord = this.ctrlW && now - this.ctrlW.at <= CHORD_MS ? this.ctrlW : undefined
    this.ctrlW = undefined
    // A leader chord lasts one key too: a key something else takes ends it.
    const pending = this.chordKeys?.keys
    this.chordKeys = undefined
    // A script's screen or popup takes every key; ctrl+c closes it if the script does not.
    const shown = this.pluginOnTop()
    const ctrlC = key.ctrl && key.name === "char" && key.char === "c"
    if (!ctrlC) this.quitArmed = undefined
    // The pager takes every key over whatever it covers; ctrl+c closes it.
    if (this.pager) return this.pagerKey(key, ctrlC === true)
    // The settings form is the whole window, over a script's screen too: it
    // takes every key, before a script's binding. Ctrl+C closes it (with
    // unsaved edits it asks first) and does nothing else (no turn stops, no
    // card is answered under it).
    if (this.settings) {
      // With unsaved edits, ctrl+c asks first, as esc does.
      if (ctrlC) this.optionStep(this.settings.close(), this.settings)
      else this.settingsKey(key)
      return
    }
    // The plugin UI list is the whole window too; ctrl+c closes it.
    if (this.uiBrowser) {
      const browser = this.uiBrowser
      const mount = this.browserMount()
      if (ctrlC) {
        this.uiBrowser = undefined
        if (mount) this.closedByHand({ kind: "mount", address: mount.address })
        this.closedByHand({ kind: "plugins" })
      } else if (mount) this.mountKey(mount, key, () => this.closeBrowserMount(browser, mount.address))
      else this.browserStep(browser.key(key, this.browserOthers()))
      return
    }
    // A plugin's screen shown at once (show now): the whole window until closed.
    const nowScreen = this.nowMount()
    if (nowScreen) {
      const close = () => {
        this.dismissed.add(nowScreen.address)
        this.closedByHand({ kind: "mount", address: nowScreen.address })
      }
      if (ctrlC) close()
      else this.mountKey(nowScreen, key, close)
      return this.changed()
    }
    // A sidebar, toast, card or decoration mount picked from the list takes the keys until esc (or ctrl+c).
    const inline = this.inlineFocused()
    if (inline) {
      const close = () => {
        this.inlineMount = undefined
        this.closedByHand({ kind: "mount", address: inline.address })
      }
      if (ctrlC) close()
      else this.mountKey(inline, key, close)
      return this.changed()
    }
    if (shown) {
      if (ctrlC) {
        this.dropView(shown)
        // The script hears it, so it does not draw it again.
        this.sendKey("close", shown)
        return
      }
      // A popup just come into sight takes no Enter or characters yet.
      if (guarded && this.popups.has(shown) && (key.name === "enter" || plainChar)) return
      // A chord goes to the script whole, so a list can close on the chord that opened it.
      const chord = this.chordStep(key, pending, now)
      if (chord === null) return
      const list = this.listOf(shown)
      if (list) return chord === undefined ? this.listKey(key, shown, list) : this.sendKey(chord, shown, this.session?.session_id, list.selected)
      return this.sendKey(chord ?? keyName(key), shown)
    }
    // Ctrl+C with chat text selected copies it, and does nothing else.
    if (ctrlC && this.copySelection()) return
    // In a subagent's view: its scroll and fold keys once, the rest are the view's.
    // A window too small for the view draws the main chat: the keys are the main chat's.
    if (this.agentShown() !== undefined) {
      if (pending || !this.scrollKey(key)) this.viewKey(key, pending, now)
      return
    }
    // A plugin's screen, float or split with the focus, or ctrl+w moving it.
    if (this.surfaceKey(key, ctrlC === true, chord, now)) return
    // A key a script bound, which H7 does not use, or the next key of a chord.
    const name = keyName(key)
    if (pending && key.name === "escape") return
    const next = keyStep(this.bindings, pending ?? [], name)
    if (next.kind === "run") return this.sendKey(next.key)
    if (next.kind === "wait") {
      this.chordKeys = { keys: next.keys, at: now }
      return
    }
    // A chord no binding has: its last key goes nowhere either, but for
    // H7's own Ctrl+C and Ctrl+D and Enter, which end it and do their job.
    const ctrlD = key.ctrl && key.name === "char" && key.char === "d"
    if (pending && !ctrlC && !ctrlD && key.name !== "enter") return
    // Just switched away from the chat picker: an Esc, a Ctrl+C or typing
    // meant for it (the rest of a paste that comes as keys) does not
    // interrupt the chat now shown, answer its pick or change its draft.
    const editKey = key.name === "backspace" || key.name === "delete"
    // Ctrl+V or Alt+V: an image pasted for the picker is not attached to the new chat's draft.
    const imageKey = (key.ctrl || key.alt) && key.name === "char" && key.char === "v"
    if ((ctrlC || key.name === "escape" || plainChar || editKey || imageKey) && this.pickerSwitching(now)) {
      // It is typing all the same: a card or pick shown meanwhile waits on.
      if (plainChar || editKey) this.typed()
      return
    }
    if (key.ctrl && key.name === "char" && key.char === "c") return this.cancel()
    // Ctrl+O on an approval: its whole input, in the pager.
    const top = this.cards[0]
    if (key.ctrl && key.name === "char" && key.char === "o" && top?.kind === "approval" && !this.picker && this.editing === undefined) {
      return this.openPager(approvalPage(top, this.transcript.cwd))
    }
    if (this.scrollKey(key)) return
    if (this.picker?.kind === "pick" || this.picker?.kind === "account_ask") {
      // A server's question just come into sight, or one the user is typing
      // at, takes no Enter, Esc or characters yet: a reflex Enter or the rest
      // of a sentence must not answer it (its first choice is often Allow).
      // A chat chosen in the picker and still opening holds it too.
      if (this.held && (plainChar || editKey)) this.typed()
      if (this.held && (key.name === "enter" || key.name === "escape" || key.name === "char" || editKey)) return
    }
    if (this.picker) return this.pickerKey(key)
    const card = this.cards[0]
    // While the thread asked for opens, keys are for its input: none
    // answers a card of the thread shown (a `y` would approve). Text goes
    // into the input under the card; Enter, Esc and the rest do nothing.
    if (this.editing === undefined && card && this.switching()) {
      if (key.ctrl || key.alt) return
      // The user is typing: should the thread not open, Enter must not answer the card at once.
      this.typed()
      // The input under the card holds the thread shown's own draft: no key edits it unseen.
      if (!this.forAsked()) return
      if (plainChar && key.char) this.composer.insert(key.char)
      else if (key.name === "backspace") this.composer.backspace()
      else if (key.name === "delete") this.composer.delete()
      return
    }
    // ctrl+enter is never a card's answer: it steers the draft in the input into the turn the card holds.
    // The card hides the input, but a draft typed before it came is kept and is what goes.
    // h7-lint: mirrors ACTIONS: the steer key.
    const steerKey = this.actionOf(card ? "card" : "composer", key) === "actions.steer"
    // An approval's edited input is answered with Enter, never steered.
    if (steerKey && this.editing !== undefined) return this.showToast("ctrl+enter does not answer an approval: press enter to allow it")
    // The card's guard holds its answer keys; ctrl+enter answers nothing, so it goes through.
    if (steerKey && card) this.held = false
    if (steerKey && this.editing === undefined && card && this.composer.text().trim().length === 0) {
      return this.showToast("Nothing to steer: type the message before the card comes, or answer it first")
    }
    if (this.editing === undefined && card && !steerKey) {
      const typing = card.kind === "questions" ? card.questions.typing !== undefined : card.confirm !== undefined
      // A character the card does not answer to, or a backspace, is the user typing: it holds the guard.
      // An answer key it swallowed does not, so pressing one again answers once the guard ends.
      const editKey = key.name === "backspace" || key.name === "delete"
      if (!typing && ((plainChar && !answers(card, key.char ?? "")) || editKey)) this.typed()
      // Enter, Esc and characters wait out the guard; the arrows only move.
      if (this.held && !typing && (key.name === "enter" || key.name === "escape" || key.name === "char")) return
      // Typing (`allow`, or an `Other` answer) goes on under the guard, but its Enter waits it out: the card may have just come back.
      if (this.held && typing && key.name === "enter") return
      return card.kind === "approval" ? this.approvalKey(key, card) : this.questionKey(key, card.questions)
    }
    // Just back after a card or a popup: Enter waits here too, so the `/`
    // or `@` list, a recent chat or the transcript row under the cursor
    // does not take a second press.
    if (this.held && key.name === "enter" && !key.shift && !key.alt) return
    if (this.cursor && this.editing === undefined && this.transcriptKey(key)) return
    if (this.queuePick !== undefined && this.queueEdit === undefined && this.editing === undefined && this.queueKey(key)) return
    const entries = this.menu()
    if (entries && this.menuKey(key, entries)) return
    const found = entries ? undefined : this.atSearch()
    if (found && this.atSearchKey(key, found)) return
    const files = entries || found ? undefined : this.mentions()
    const names = entries || found ? [] : this.atNames()
    if ((files || names.length > 0) && this.mentionKey(key, files ?? [], names)) return
    // Tab in the chips moves out of them, never into an argument.
    if (!entries && !found && !files && names.length === 0 && this.chipFocus === undefined && this.argKey(key)) return
    if (this.chipKey(key)) return
    // h7-lint: mirrors ACTIONS: the image paste key.
    if (this.actionOf("composer", key) === "actions.paste_image") return this.pasteImage()
    this.inputKey(key)
  }

  /** The action `key` runs in `mode`, if the server listed it (see `actionFor`). */
  private actionOf(mode: KeyMode, key: Key): ActionId | undefined {
    return actionFor(mode, keyName(key), { caps: this.actionCaps(), empty: this.composer.isEmpty() })
  }

  /**
   * True when `key` is bound to an action in `mode` that the server did not
   * list: the key does nothing. A plain character in a composer that holds
   * text is text, never an action.
   */
  private unlisted(mode: KeyMode, key: Key): boolean {
    const name = keyName(key)
    if (mode === "composer" && [...name].length === 1 && !this.composer.isEmpty()) return false
    return BINDINGS[mode].byKey.has(name) && this.actionOf(mode, key) === undefined
  }

  /**
   * Tab at the end of a `/command ` line completes the argument being
   * typed (plugin API v3 10.1): to the one choice, or as far as every
   * choice agrees. A plugin's choices come from plugin.complete, so the
   * line changes when they come, if it is still what was typed. Tab on
   * an argument with nothing to complete goes on to the chips.
   */
  private argKey(key: Key): boolean {
    if (key.name !== "tab" || key.shift || key.ctrl || key.alt || this.editing !== undefined) return false
    const text = this.composer.text()
    const complete = this.server.completeArg?.bind(this.server)
    if (!complete || !text.startsWith("/") || !/\s/.test(text) || text.includes("\n") || this.composer.beforeCursor() !== text) return false
    const thread = this.session?.session_id
    if (this.server.completesArg?.(text, thread) === false) return false
    void complete(text, thread).then(
      (found) => {
        if (this.composer.text() !== text) return
        const line = completedLine(
          found.map((c) => c.line),
          text,
        )
        if (line === undefined) return
        this.composer.set(line)
        this.changed()
      },
      () => {},
    )
    return true
  }

  /** The context chips of the thread shown, oldest first. */
  chips(): Chip[] {
    const id = this.session?.session_id
    return (id !== undefined && this.chipsOf.get(id)) || []
  }

  private chipsChanged(message: ChipsMessage) {
    if (message.chips.length > 0) this.chipsOf.set(message.session_id, message.chips)
    else this.chipsOf.delete(message.session_id)
    if (this.chipFocus !== undefined) {
      const n = this.chips().length
      this.chipFocus = n > 0 ? Math.min(this.chipFocus, n - 1) : undefined
    }
    this.changed()
  }

  /**
   * A key for the chips over the composer: `tab` moves into them (and
   * back); left and right go along them; Enter opens one in the pager; `x`
   * or Delete removes it. Any other key leaves them for the composer.
   */
  private chipKey(key: Key): boolean {
    const chips = this.chips()
    const bare = !key.ctrl && !key.alt
    if (this.chipFocus === undefined) {
      if (key.name !== "tab" || key.shift || !bare || chips.length === 0 || this.editing !== undefined) return false
      this.chipFocus = 0
      return true
    }
    const chip = chips[this.chipFocus]
    if (!chip) {
      this.chipFocus = undefined
      return false
    }
    switch (key.name) {
      case "tab":
      case "escape":
        this.chipFocus = undefined
        return true
      case "left":
        this.chipFocus = Math.max(0, this.chipFocus - 1)
        return true
      case "right":
        this.chipFocus = Math.min(chips.length - 1, this.chipFocus + 1)
        return true
      case "enter":
        this.openPager(chipPage(chip))
        return true
      case "delete":
      case "backspace":
        this.removeChip(chip)
        return true
      case "char":
        if (key.char === "x" && bare) {
          this.removeChip(chip)
          return true
        }
    }
    this.chipFocus = undefined
    return false
  }

  /** The user removes a chip: the server tells every window, and the plugin hears it. */
  private removeChip(chip: Chip) {
    const session = this.session
    if (!session) return
    this.server.request({ type: "session.chip_remove", session_id: session.session_id, chip: chip.id }).catch((error) => {
      // Gone already: sent, or removed in another window.
      if ((error as { code?: string }).code !== "not_found") this.fail("could not remove the chip", error)
    })
  }

  /** The list screen or popup `key` shows, if it is one. */
  listOf(key: string): ListView | undefined {
    return this.pluginViews.listOf(key)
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

  /**
   * The plugin surface with the focus (protocol 8), if any: the newest
   * screen, else the newest float that takes keys, else the split ctrl+w
   * moved to. None while anything H7 draws is in front: a card waiting on
   * the user above all (design §9.5), the pager, a script's screen or
   * popup, a subagent's view, the picker or an approval's input in the
   * composer.
   */
  surfaceFocus(): string | undefined {
    if (this.pager || this.screens.size > 0 || this.popupOnTop() !== undefined || this.agentShown() !== undefined) return undefined
    if (this.picker || this.editing !== undefined || this.cards.length > 0) return undefined
    const screen = this.views.screens().at(-1)
    if (screen) return screen.view
    const float = this.views.floats().filter((f) => f.surface.focus !== false).at(-1)
    if (float) return float.view
    const split = this.splitFocus
    return split !== undefined && this.views.splits().some((s) => s.view === split) ? split : undefined
  }

  /**
   * The focused field or Form of plugin surface `view`, if one was moved
   * to. A view that is one field (a float to type a name in) has it
   * from the start: nothing else could take the focus.
   */
  surfaceFocusPath(view: string): number[] | undefined {
    const moved = this.surfaceFocusPaths.get(view)
    if (moved) return moved
    const tree = this.views.get(view)?.tree
    return tree && FIELDS.includes(tree.t) ? [] : undefined
  }

  /**
   * A key for the plugin surface with the focus, or ctrl+w moving the
   * focus over the splits and back to the chat (`ctrl+w q` closes the
   * split that had it). A screen or a float takes every key, and Esc or
   * ctrl+c closes it; a split takes the keys until Esc gives the focus
   * back to the chat. The plugin hears a close as a `key` event. A key
   * the surface lists in its `keys` goes to the plugin before its nodes.
   * False when no surface takes the key.
   */
  private surfaceKey(key: Key, ctrlC: boolean, chord: { before: string | undefined } | undefined, now: number): boolean {
    const reachable = !this.pager && this.screens.size === 0 && this.popupOnTop() === undefined && !this.picker && this.editing === undefined
    if (!reachable || this.cards.length > 0 || this.agentShown() !== undefined) return false
    const name = keyName(key)
    // Only a ctrl+w that left a split makes a chord: after one from the chat, q goes to the split it moved to.
    const left = chord?.before === undefined ? undefined : this.views.get(chord.before)
    if (left && name === "q") {
      this.closeSurface(left, "ctrl+w q")
      this.splitFocus = undefined
      this.changed()
      return true
    }
    const focus = this.surfaceFocus()
    const top = focus === undefined ? undefined : this.views.get(focus)
    const covers = top !== undefined && top.surface.kind !== "split"
    const splits = this.views.splits()
    if (name === "ctrl+w" && splits.length > 0 && !covers) {
      const order = [undefined, ...splits.map((s) => s.view)]
      const before = top?.view
      this.splitFocus = order[(Math.max(0, order.indexOf(before)) + 1) % order.length]
      this.ctrlW = { before, at: now }
      this.changed()
      return true
    }
    if (!top) return false
    // Just come into sight, or being typed at: a reflex Enter or Esc, or the
    // rest of a sentence, waits out the guard. Typing restarts it.
    if (covers && this.held && !ctrlC) {
      const typing = (key.name === "char" && !key.ctrl && !key.alt) || name === "backspace" || name === "delete"
      if (typing) this.typed()
      if (typing || name === "enter" || name === "esc") return true
    }
    if (name === "esc" || (ctrlC && covers)) {
      if (covers) this.closeSurface(top, "esc")
      else this.splitFocus = undefined
      this.changed()
      return true
    }
    // A split leaves ctrl+c to the chat: it stops the turn as ever.
    if (ctrlC) return false
    // A key the plugin handles itself (the surface's `keys`, its `Keys`)
    // goes to it before any node takes it: enter on a List is its own.
    const own = top.surface.kind === "float" || top.surface.kind === "screen" ? top.surface.keys : undefined
    if (own?.includes(name)) {
      this.server.request(viewEvent(top.view, top.rev, [], "key", name)).catch(() => {})
      return true
    }
    this.surfaceTake(top.view, name)
    return true
  }

  /**
   * Key `name` for plugin surface `view`: what it does to the tree, the
   * focus and the plugin. A key no node of a float or a screen takes
   * (enter in a one-line field, or any key at a screen saver, which its
   * `AnyKeyCloses` closes) goes to its plugin as a `key` event with no
   * node; the plugin then runs its own binding of it, if any. A pasted
   * character (`typed`) never goes to the plugin, nor does a split's key:
   * a split leaves its keys to the chat.
   */
  private surfaceTake(view: string, name: string, typed = false) {
    const top = this.views.get(view)
    if (!top) return
    const out = viewKey(top.tree, name, { focus: this.surfaceFocusPath(top.view), page: Math.max(1, this.size.rows - 6) })
    if (out) {
      if (out.set) this.views.setProps(top.view, out.path, out.set)
      if (out.focus) this.surfaceFocusPaths.set(top.view, out.focus)
      if (out.event) this.server.request(viewEvent(top.view, top.rev, out.path, out.event.event, out.event.value)).catch(() => {})
      this.changed()
    } else if (!typed && (top.surface.kind === "float" || top.surface.kind === "screen")) {
      this.server.request(viewEvent(top.view, top.rev, [], "key", name)).catch(() => {})
    }
  }

  /**
   * A paste for the plugin surface with the focus: typed into it a
   * character at a time, as one line, so a line break never submits a
   * Form. A screen or float just come into sight, or being typed at,
   * drops it and holds that guard. A paste that goes in leaves the guard
   * alone, so keys typed right after it go in too.
   */
  private surfacePaste(view: string, text: string, at: number) {
    const covers = this.views.get(view)?.surface.kind !== "split"
    if (covers && this.guardLeft(at) > 0) return this.typed()
    for (const c of text.replace(/\r\n?|\n/g, " ")) if (!/\p{Cc}/u.test(c)) this.surfaceTake(view, c, true)
  }

  /** Closes plugin surface `view` here, and tells its plugin which key did it. */
  private closeSurface(view: View, how: string) {
    this.views.close(view.view)
    this.surfaceFocusPaths.delete(view.view)
    if (this.splitFocus === view.view) this.splitFocus = undefined
    this.server.request(viewEvent(view.view, view.rev, [], "key", how)).catch(() => {})
  }

  /** The screen or popup keys go to, if one is open: the screen over a popup, the newest of each. */
  pluginOnTop(): string | undefined {
    return this.pluginViews.topScreen() ?? this.popupOnTop()
  }

  /**
   * The newest popup, if it shows: not under a subagent's view, the
   * picker, the `/` or `@` list, the shortcuts or a card waiting on the
   * user. One that does not show takes no keys.
   */
  popupOnTop(): string | undefined {
    const key = this.pluginViews.topPopup()
    if (key === undefined || this.agentShown() !== undefined || this.picker || this.cards.length > 0 || this.shortcuts) return undefined
    if (this.menu() || this.mentions() || this.atNames().length > 0 || this.atSearch()) return undefined
    return key
  }

  /** The screen on top, if one is open. */
  screenOnTop(): PluginScreen | undefined {
    const key = this.pluginViews.topScreen()
    return key === undefined ? undefined : this.screens.get(key)
  }

  /**
   * A box for the user came while an idle key's screen (the screensaver)
   * covers the window, with no input since: it closes, so the box shows.
   */
  private closeIdleScreen() {
    if (this.idleSent.size === 0) return
    const key = this.pluginViews.topScreen()
    if (key === undefined) return
    this.dropView(key)
    this.sendKey("close", key)
    // The idle wait starts again, from when the box is answered.
    this.idleSent.clear()
    this.lastInput = this.now()
  }

  /** Forgets screen or popup `key` and what the window kept for it: its tick and its blend. */
  private dropView(key: string) {
    this.pluginViews.drop(key)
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
    const tick = this.pluginViews.tick(now)
    if (tick) {
      if (tick.send) this.sendKey("tick", tick.key)
      due(tick.wait)
    }
    // which-key shows WHICH_KEY_MS after a chord began.
    const which = this.chordKeys ? WHICH_KEY_MS - (now - this.chordKeys.at) : 0
    if (which > 0) due(which)
    if (this.lastInput === 0) this.lastInput = now
    // A running turn or a box waiting on the user is not idle either.
    if (this.session?.busy || this.cards.length > 0) this.lastInput = now
    // A plugin's idle screen, once the person has been idle long enough.
    const idle = this.idleScreen === undefined ? this.uiMounts("screen").find((m) => m.show === "idle") : undefined
    if (idle) {
      const left = IDLE_SCREEN_MS - (now - this.lastInput)
      if (left <= 0) {
        this.idleScreen = idle.address
        this.changed()
      } else due(left)
    }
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
  // h7-lint: mirrors ACTIONS: key dispatch names the action ids, typed ActionId.
  private scrollKey(key: Key): boolean {
    const pickerOpen = this.picker !== undefined
    const scroll = this.agentShown() !== undefined ? this.agentScroll : this.scroll
    const action = this.actionOf("composer", key)
    // The page keys move the picker's list while it is open.
    const page = !key.ctrl && (key.name === "pageup" || key.name === "pagedown")
    if (page && pickerOpen) return false
    if (action === "actions.scroll_up") page ? scroll.page(-1) : scroll.by(-3)
    else if (action === "actions.scroll_down") page ? scroll.page(1) : scroll.by(3)
    // No action id for this one yet (see `UNBOUND_KEYS`).
    else if (key.ctrl && key.name === "home") scroll.by(-Number.MAX_SAFE_INTEGER)
    else if (action === "actions.scroll_bottom") scroll.toBottom()
    else if (action === "actions.tool_detail") this.openTool()
    else if (action === "actions.expand_tools") this.toggleAll()
    else return this.unlisted("composer", key) && (page || key.ctrl === true || key.alt === true)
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

  // h7-lint: mirrors ACTIONS: key dispatch names the action ids, typed ActionId.
  private inputKey(key: Key) {
    if (this.recentKey(key)) return
    const c = key.name === "char" ? key.char : undefined
    // The keys go through the shared action ids; one the server did not list does nothing.
    const action = this.actionOf("composer", key)
    // Esc leaves a local edit (an approval's input, a queued message) whatever
    // the server lists: editing here is not a server feature.
    const leaveEdit = key.name === "escape" && (this.editing !== undefined || this.queueEdit !== undefined)
    if (action === undefined && !leaveEdit && this.unlisted("composer", key)) return
    // `?` on an empty input shows the shortcuts; any key hides them.
    if (this.shortcuts) {
      this.shortcuts = false
      if (action === "actions.shortcuts" || key.name === "escape") return
    } else if (action === "actions.shortcuts" && this.editing === undefined) {
      this.shortcuts = true
      return
    }
    if (c !== undefined && !key.ctrl) this.recentSelected = undefined
    if (action === "actions.quit") {
      if (this.composer.isEmpty()) this.quit = true
    } else if (action === "actions.recent_chats") void this.openChatPicker()
    else if (action === "actions.next_waiting_thread") void this.nextNeedingYou()
    else if (action === "actions.pick_model" || action === "actions.pick_effort" || action === "actions.pick_mode" || action === "actions.open_settings" || action === "actions.open_panels") this.runAction(action)
    else if (action === "actions.newline" || c === "\n") this.composer.insert("\n")
    // Just back after a card or a popup: Enter waits, so a second press does not send the draft.
    // ctrl+enter steers (D10): into the running turn, or first in the queue.
    else if (action === "actions.send" || action === "actions.steer") {
      if (!this.held) this.submit(action === "actions.steer")
    } else if (leaveEdit && this.editing !== undefined) this.endEdit()
    else if (leaveEdit) this.endQueueEdit()
    // Idle, Esc still goes to the server: it cancels a wait to resume
    // after a usage limit ("esc cancels"), which the TUI cannot see.
    else if (action === "actions.stop" && this.session) {
      this.interrupt()
      // Idle with nothing typed: transcript mode.
      if (!this.session.busy && this.composer.isEmpty()) this.enterTranscript()
    }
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
      this.menuSelected = this.menuStart()
    }
    else if (key.name === "left") this.composer.left()
    else if (key.name === "right") this.composer.right()
    else if (action === "actions.history_prev" && this.canPickQueue()) this.pickQueue(this.queued().length - 1)
    else if (action === "actions.history_prev") this.composer.up()
    else if (action === "actions.history_next") this.composer.down()
    else if (key.name === "home") this.composer.home()
    else if (key.name === "end") this.composer.end()
  }

  /**
   * Puts the `/` menu's highlight where typing the input would. A card or
   * an approval's input hiding the menu leaves no row to find: it is
   * placed again once the input is in front (see `noteFront`).
   */
  private placeMenu() {
    this.menuHidden = this.cards.length > 0 || this.editing !== undefined
    this.menuSelected = this.menuStart()
  }

  /**
   * Where the `/` menu's highlight starts for what is typed: a command
   * typed in full, else the first; with `exact`, none rather than the first.
   */
  private menuStart(exact = false): number {
    const entries = this.menuEntries()
    const typed = query(this.composer.text())
    return exact && entries ? exactOnly(entries, typed) : exactAt(entries, typed)
  }

  /** Keys of the open `/` menu. False when the key is not the menu's. */
  private menuKey(key: Key, entries: CatalogCommand[]): boolean {
    const selected = Math.min(this.menuSelected, entries.length - 1)
    // No row highlighted (see `commandsChanged`): Tab completes the first.
    const entry = entries[selected] ?? (key.name === "tab" ? entries[0] : undefined)
    if (key.name === "up") this.menuSelected = Math.max(0, selected - 1)
    else if (key.name === "down") this.menuSelected = Math.min(entries.length - 1, selected + 1)
    else if (key.name !== "tab" && (key.name !== "enter" || key.shift || key.alt)) {
      if (key.name === "escape") this.composer.clear()
      else return false
    }
    // No row highlighted: Enter sends what is typed.
    else if (!entry) return key.name === "tab"
    else this.pick(entry, key.name === "tab")
    return true
  }

  /**
   * Puts a row's name in the input: with Tab, to add to; with Enter, sent.
   * Not sent (the link is down), the highlight is the row named exactly
   * that, or none: the old index may now be a longer name's.
   */
  private pick(entry: CatalogCommand, tab: boolean) {
    this.composer.set(tab ? `/${entry.name} ` : `/${entry.name}`)
    this.menuSelected = this.menuStart(true)
    if (!tab) this.submit()
  }

  /**
   * An approval: 1 or y allows; 2 allows and stops asking for the rest of
   * the session, when Claude offers it; the last, n or Esc says no and,
   * for the main agent's own request, stops the turn, so the user can say
   * what to do instead. A subagent's no stops nothing else: the main turn
   * and the other subagents go on. e edits the input first.
   */
  // h7-lint: mirrors ACTIONS: an approval card's answer keys.
  private approvalKey(key: Key, card: Approval) {
    if (card.confirm) return this.confirmKey(key, card)
    const options = approvalOptions(card)
    const last = options.length - 1
    let answer: ApprovalAnswer | "edit"
    let scope: ApproveScope | undefined
    const n = key.name === "char" && !key.ctrl && /^[1-9]$/.test(key.char ?? "") ? Number(key.char) - 1 : undefined
    if (key.name === "up") return void (this.cardChoice = Math.max(0, this.cardChoice - 1))
    if (key.name === "down") return void (this.cardChoice = Math.min(last, this.cardChoice + 1))
    // The answers go through the shared action ids; the numbers and the arrows are the list's.
    const action = this.actionOf("card", key)
    if (key.name === "enter" && !key.ctrl) ({ answer, scope } = options[Math.min(last, this.cardChoice)]!)
    else if (n !== undefined && n <= last) ({ answer, scope } = options[n]!)
    else if (action === "actions.approve") answer = "yes"
    else if (action === "actions.deny") answer = "no"
    else if (action === "actions.approve_edit") {
      // Its input was cut to fit: editing it would send the cut text back.
      if (card.cut) return this.showToast("This input is too large to edit here: allow or deny it as it is")
      answer = "edit"
    } else return
    // Not while reconnecting: the answer could not go, so nothing is recorded and the card stays.
    if (answer !== "edit" && this.reconnecting) return this.showToast("Reconnecting to h7-server: answer once it is back")
    // Part of the input is not shown: allowing it waits on `allow` typed.
    if (card.cut && (answer === "yes" || answer === "always")) {
      card.confirm = { typed: "", answer, ...(scope ? { scope } : {}) }
      return
    }
    this.answerApproval(card, answer, scope)
  }

  /**
   * A plugin tool's confirm text, from the tools the server lists, with
   * the input filled in: the card shows it once it comes. A server that
   * cannot list them leaves the card as it is.
   */
  private toolConfirm(card: Approval) {
    if (!this.cards.includes(card)) return
    this.server
      .tools?.()
      .then((tools) => {
        const ask = pluginToolAsk(card.tool, card.input, card.view, tools)
        if (!ask?.says || !this.cards.includes(card)) return
        card.plugin = ask
        this.changed()
      })
      .catch(() => {})
  }

  /** Typing `allow` for a cut approval: Enter allows once it is typed, Esc goes back to the options. */
  private confirmKey(key: Key, card: Extract<Card, { kind: "approval" }>) {
    const confirm = card.confirm!
    if (key.name === "escape") card.confirm = undefined
    else if (key.name === "backspace") confirm.typed = graphemes(confirm.typed).slice(0, -1).join("")
    else if (key.name === "char" && !key.ctrl && !key.alt && key.char) confirm.typed = (confirm.typed + key.char).slice(0, 20)
    else if (key.name === "enter") {
      if (confirm.typed.trim().toLowerCase() !== "allow") return this.showToast("Type allow to allow it, or esc to go back")
      if (this.reconnecting) return this.showToast("Reconnecting to h7-server: answer once it is back")
      card.confirm = undefined
      this.answerApproval(card, confirm.answer, confirm.scope)
    }
  }

  /** Sends the answer to an approval, or starts editing its input. */
  private answerApproval(card: Extract<Card, { kind: "approval" }>, answer: ApprovalAnswer | "edit", scope: ApproveScope | undefined) {
    const options = approvalOptions(card)
    this.cardChoice = 0
    const agent = this.agentOf(card.agentId)
    const transcript = this.transcript
    // Where the answer was given: the record goes there, not after what came meanwhile.
    const at = transcript.items.length
    // Recorded once the server takes the answer: a refused one is answered
    // again. Only in the thread it was given in: the window may have moved on.
    const record = () => {
      if (!agent || this.transcript !== transcript) return
      const { target } = toolView(card.tool, card.view)
      const verb = answer === "no" ? "declined" : "approved"
      const number = options.findIndex((o) => o.answer === answer && o.scope === scope) + 1
      this.shiftUnfolded(transcript.record({ n: agent.n, name: agent.name, verb, what: target || card.tool, answer: String(number), question: false }, at))
      this.changed()
    }
    if (answer === "yes") this.approve(card.requestId, { decision: "allow" }, record)
    // The session is the default: a server without scopes takes it so.
    else if (answer === "always") this.approve(card.requestId, { decision: "always", ...(scope && scope !== "session" ? { scope } : {}) }, record)
    else if (answer === "no") {
      this.approve(card.requestId, { decision: "deny", reason: "The user said no and will say what to do instead." }, record)
      if (this.session?.busy && card.agentId === undefined) this.interrupt()
    } else {
      this.editDraft = this.composer.save()
      this.composer.set(JSON.stringify(card.input ?? {}, null, 2))
      this.editing = card.requestId
      // The keys now go to the input, not to a picked queued message.
      this.queuePick = undefined
    }
  }

  /** Leaves editing an approval's input: the input gets back what it held before. */
  private endEdit() {
    if (this.editing === undefined) return
    this.editing = undefined
    if (this.editDraft) this.composer.restore(this.editDraft, true)
    else this.composer.clear()
    this.editDraft = undefined
    this.menuSelected = this.menuStart()
  }

  private approve(
    requestId: string,
    answer: { decision: Decision; input?: unknown; reason?: string; scope?: ApproveScope },
    taken?: () => void,
  ) {
    if (this.reconnecting) return this.showToast("Reconnecting to h7-server: answer once it is back")
    this.takeCard(requestId)
    const session = this.session
    if (!session) return
    this.server
      .request({ type: "session.approve", session_id: session.session_id, request_id: requestId, ...answer })
      .then(() => {
        this.answering.delete(requestId)
        taken?.()
      })
      .catch((error) => {
        if (answer.decision === "always" && this.offerGone(error, session.session_id, requestId)) return
        void this.unanswered("could not answer", error, session.session_id, requestId)
      })
  }

  /**
   * The server refused "always" for a plugin tool whose offer the card made
   * up (a 0.6 server sends none): a hook took the offer away. The card
   * comes back without the option, so the person can allow or deny it.
   */
  private offerGone(error: unknown, sessionId: string, requestId: string): boolean {
    const card = this.answering.get(requestId)
    if (card?.kind !== "approval" || !card.plugin || card.always !== undefined) return false
    if ((error as { code?: string }).code !== "bad_request") return false
    this.answering.delete(requestId)
    if (this.session?.session_id !== sessionId || this.cards.some((c) => cardId(c) === requestId)) return true
    card.scopes = []
    this.cards.push(card)
    this.showToast("This approval does not offer always allow: allow or deny it")
    this.changed()
    return true
  }

  /** An item put in at `at`: the unfolded items at or after it move one on (a batch's key is `-(first + 1)`). */
  private shiftUnfolded(at: number) {
    const shift = (index: number) => (index >= at ? index + 1 : index)
    this.expanded = new Set([...this.expanded].map((key) => (key >= 0 ? shift(key) : -(shift(-key - 1) + 1))))
  }

  /** Takes an answered card off the screen until the server takes the answer. */
  /**
   * The approval card is drawn on screen: tells the server, once, for a
   * plugin's Approvals `Seen` (capability `approvals.seen`; an older server
   * is told nothing).
   */
  cardShown(card: Card) {
    const session = this.session
    if (card.kind !== "approval" || !session || !this.server.caps?.includes("approvals.seen")) return
    const key = `${session.session_id}\n${card.requestId}`
    if (this.seenSent.has(key)) return
    // Kept small: what is no longer waiting cannot be drawn again.
    if (this.seenSent.size > 256) this.seenSent.clear()
    this.seenSent.add(key)
    this.server
      .request({ type: "session.seen", session_id: session.session_id, request_id: card.requestId })
      .catch(() => undefined)
  }

  private takeCard(requestId: string) {
    const card = this.cards.find((c) => cardId(c) === requestId)
    if (card) this.answering.set(requestId, card)
    this.cards = this.cards.filter((c) => cardId(c) !== requestId)
  }

  /**
   * The server refused an answer: a card it still waits on comes back, as
   * nothing else would show it (an interrupt waits for it).
   */
  private async unanswered(what: string, error: unknown, sessionId: string, requestId: string) {
    const card = this.answering.get(requestId)
    this.answering.delete(requestId)
    if (await this.failed(what, error, sessionId)) return
    // Not one answered or withdrawn meanwhile, nor one another thread had.
    const back = card && this.session?.session_id === sessionId && !this.cards.some((c) => cardId(c) === requestId)
    if (back && (error as { code?: string }).code !== "not_found") {
      this.cards.push(card)
      this.changed()
    }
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
    this.takeCard(questions.requestId)
    const session = this.session
    const transcript = this.transcript
    // Where the answer was given: the record goes there, not after what came meanwhile.
    const at = transcript.items.length
    if (!session) return
    this.server
      .request({
        type: "session.answer",
        session_id: session.session_id,
        request_id: questions.requestId,
        answers: questions.answers,
      })
      .then(() => {
        this.answering.delete(questions.requestId)
        // Recorded once the server takes the answer, in the thread it was
        // given in: a refused one is answered again.
        if (!agent || this.transcript !== transcript) return
        const first = questions.questions[0]
        const answer = Object.values(questions.answers).join("; ")
        this.shiftUnfolded(transcript.record({ n: agent.n, name: agent.name, verb: "answered", what: first?.question ?? "", answer, question: true }, at))
        this.changed()
      })
      .catch((error) => this.unanswered("could not answer", error, session.session_id, questions.requestId))
  }

  /**
   * Keys of a server's question, once its guard is over (see `key`): move,
   * filter, Enter answers (`ui.reply` with the choice's place), Esc leaves
   * it unanswered and says so (`ui.reply` with no choice). The next
   * question waiting opens after it.
   */
  private promptKey(state: PromptPick, key: Key) {
    this.promptStep(state, key)
    this.highlight()
  }

  private promptStep(state: PromptPick, key: Key) {
    const list = state.list
    if (key.name === "escape") {
      this.closePicker()
      return this.reply(state.uiId, null)
    }
    // A question answered with text: what is typed is the answer, once it matches the pattern.
    if (state.text) {
      if (key.name === "backspace" || (key.name === "char" && key.char && !key.ctrl && !key.alt)) delete state.problem
      if (key.name === "backspace") return list.backspace()
      if (key.name === "char" && key.char && !key.ctrl && !key.alt) return list.typeChar(key.char)
      const text = list.filter.trim()
      if (key.name !== "enter" || text === "") return
      const problem = patternProblem({ ...(state.text.pattern ? { pattern: state.text.pattern } : {}) }, text)
      if (problem !== undefined) {
        state.problem = problem
        return
      }
      this.closePicker()
      this.server.request({ type: "ui.reply", ui_id: state.uiId, value: null, text }).catch((error) => this.fail("could not answer", error))
      return
    }
    if (key.name === "up" || key.name === "down") return list.moveBy(key.name === "up" ? -1 : 1)
    if (key.name === "backspace") return list.backspace()
    // A multi: Space ticks or unticks the highlighted choice.
    const ticked = state.ticked
    if (ticked && key.name === "char" && key.char === " " && !key.ctrl && !key.alt) {
      const on = list.highlighted()
      if (on && on.enabled !== false) {
        const at = Number(on.value)
        if (!ticked.delete(at)) ticked.add(at)
      }
      return
    }
    // A digit with no filter typed highlights that choice (Enter answers); other characters filter.
    const n = key.name === "char" && key.char && /^[1-9]$/.test(key.char) && !list.filter ? Number(key.char) : 0
    if (n > 0 && n <= list.choices.length) return list.moveBy(n - 1 - list.selected)
    if (key.name === "char" && key.char && !key.ctrl && !key.alt) return list.typeChar(key.char)
    if (key.name !== "enter") return
    // A multi sends what is ticked, in the list's order; nothing ticked sends the highlighted one.
    if (ticked && ticked.size > 0) {
      this.closePicker()
      this.server.request({ type: "ui.reply", ui_id: state.uiId, value: null, values: [...ticked].sort((a, b) => a - b) }).catch((error) => this.fail("could not answer", error))
      return
    }
    const result = list.enter()
    if (result?.kind !== "chosen") return
    this.closePicker()
    if (ticked) {
      this.server.request({ type: "ui.reply", ui_id: state.uiId, value: null, values: [Number(result.value)] }).catch((error) => this.fail("could not answer", error))
      return
    }
    this.reply(state.uiId, Number(result.value))
  }

  private pickerKey(key: Key) {
    const state = this.picker!
    if (state.kind === "accounts" || state.kind === "account_ask") return this.accountKey(state, key)
    if (state.kind === "option") return this.optionStep(state.option.key(key), state.option)
    if (state.kind === "pick") return this.promptKey(state, key)
    const picker = state.picker
    switch (key.name) {
      case "escape":
        this.closePicker()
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
      case "char":
        if (key.char && !key.ctrl) picker.typeChar(key.char)
        return
      case "enter": {
        this.closePicker()
        const chat = state.picker.chosen()
        if (!chat) return
        // A second Enter waits, here and in the chat once it opens; the
        // hold ends however this open ends.
        const chosen = { settled: false }
        this.chosen = chosen
        this.chatsAsked.clear()
        // What is typed from now on is meant for the chat chosen: an earlier
        // switch's guard drops none of it. Enter still waits.
        this.switchedAt = Number.NEGATIVE_INFINITY
        this.inputFrom = this.now()
        this.open(chat.id, chat.cwd || this.cwd)
          .catch((error) => this.fail("could not open the chat", error))
          .finally(() => {
            chosen.settled = true
            this.release()
          })
        return
      }
      default:
        return
    }
  }

  /** Opens `pager` over the whole window. */
  openPager(pager: Pager) {
    const old = this.pager
    this.pager = pager
    this.pagerTool = undefined
    this.pagerGone(old)
    this.changed()
  }

  /**
   * Tool `index` (the newest when none is given) in the pager, whole;
   * left and right then step to the tools before and after it. `agent`:
   * the subagent whose chat it is in, the one the screen draws when none is given.
   */
  openTool(index?: number, agent = this.agentShown()) {
    this.openToolIn(index, agent)
  }

  /** `openTool` in the chat of `agent`, the main one when it is undefined: not the one in view. */
  private openToolIn(index: number | undefined, agent: string | undefined) {
    const transcript = agent !== undefined ? this.agentTranscript(agent) : this.transcript
    // In transcript mode, the row under the cursor: the real one, whatever a plugin drew over it.
    const focused = agent === undefined && this.cursor && "item" in this.cursor && this.cursor.item >= 0 ? this.cursor.item : undefined
    const at = index ?? focused ?? transcript.items.findLastIndex((item) => item.kind === "tool")
    const item = transcript.items[at]
    // A focused row that is not a tool: its own text, as a plugin may have drawn over it.
    if (index === undefined && focused !== undefined && item && item.kind !== "tool" && "text" in item) {
      return this.openPager(textPage(TEXT_TITLE[item.kind], item.kind === "route" && item.body !== undefined ? item.body : item.text))
    }
    if (item?.kind !== "tool") return this.showToast("No tool to show yet")
    const id = item.tool.id
    const old = this.pager
    this.pager = toolPage(item.tool, transcript.cwd, true)
    this.pagerGone(old)
    this.pagerTool = { id, nth: transcript.items.slice(0, at).filter((i) => i.kind === "tool" && i.tool.id === id).length, agent }
    this.pagerFrom = pagedOf(item.tool)
    this.changed()
  }

  /** The chat of the tool the pager shows: the subagent's it was opened in, or the main one. */
  private pagerTranscript(): Transcript {
    const agent = this.pagerTool?.agent
    return agent !== undefined ? this.agentTranscript(agent) : this.transcript
  }

  /** The tool the pager shows, made again where it was when its output grew or its result came. */
  private followTool() {
    if (!this.pager || this.pagerTool === undefined) return
    const transcript = this.pagerTranscript()
    const item = transcript.items[this.pagerToolAt(transcript.items)]
    const from = this.pagerFrom
    const tool = item?.kind === "tool" ? item.tool : undefined
    // Its input too: Codex revises a patch when it asks; and an ask too large to send whole marks it a draft.
    const now = tool && pagedOf(tool)
    if (!now || (from && (Object.keys(now) as (keyof typeof now)[]).every((k) => now[k] === from[k]))) return
    const page = toolPage(tool!, transcript.cwd, true)
    page.follow(this.pager)
    this.pager = page
    this.pagerFrom = now
  }

  /** Where in `items` the tool the pager shows is: the same one of those with its id, else the last; -1 if none. */
  private pagerToolAt(items: Transcript["items"]): number {
    const shown = this.pagerTool
    if (shown === undefined) return -1
    let last = -1
    let n = 0
    for (let i = 0; i < items.length; i++) {
      const item = items[i]!
      if (item.kind !== "tool" || item.tool.id !== shown.id) continue
      if (n++ === shown.nth) return i
      last = i
    }
    return last
  }

  /** From the tool the pager shows to the one before (`step` -1) or after. */
  private stepTool(step: 1 | -1) {
    const items = this.pagerTranscript().items
    // By id: the chat may have been loaded again since it opened.
    const from = this.pagerToolAt(items)
    if (from < 0) return this.showToast("That tool is no longer in the chat")
    for (let i = from + step; i >= 0 && i < items.length; i += step) {
      if (items[i]!.kind === "tool") return this.openToolIn(i, this.pagerTool?.agent)
    }
    this.showToast(step < 0 ? "This is the first tool" : "This is the newest tool")
  }

  /** A key in the pager: it closes, copies, or moves and searches itself. */
  private pagerKey(key: Key, ctrlC: boolean) {
    const pager = this.pager!
    const did = ctrlC ? "close" : pager.key(key)
    if (did === "close") {
      this.pager = undefined
      this.pagerGone(pager)
    }
    else if (did === "prev" || did === "next") return this.stepTool(did === "prev" ? -1 : 1)
    else if (did === "copy") {
      const copied = this.selection?.copy(pager.text()) ?? false
      this.showToast(copied ? `Copied ${pager.rows.length} lines to the clipboard` : "Could not copy: no clipboard to copy to")
    }
    this.changed()
  }

  /**
   * A click on a chat row of item `index`. `seeAll`: the row is (part of)
   * the row under a tool H7 cut, which opens the tool in the pager; any
   * other row folds or unfolds the item. A custom row's view id: the
   * row hears it (`OnActivate`), as Enter on it does.
   */
  click(index: number | string, seeAll = false) {
    this.presence.input()
    if (typeof index === "string") {
      const view = this.views.get(index)
      if (view) this.activateView(view)
      return
    }
    // The blank row before a custom row: nothing of H7's to fold.
    if (Number.isNaN(index)) return
    // The chat the screen draws: a window too small for a subagent's view draws the main one.
    const agent = this.agentShown()
    const items = (agent !== undefined ? this.agentTranscript(agent) : this.transcript).items
    if (seeAll && items[index]?.kind === "tool") return this.openToolIn(index, agent)
    // A decorated row: its decorations hear it; a replaced one has nothing of H7's to fold.
    if (agent === undefined && index >= 0) {
      const views = this.rowViews(index)
      for (const view of views) this.activateView(view)
      const first = views[0]?.surface
      if (first?.kind === "decoration" && first.place === "replace") return
    }
    this.toggle(index)
  }

  /** The tool calls of the main chat an open approval (or with `questions` a question) is about. */
  pendingCalls(questions = false): Set<string> {
    const tools = this.transcript.items.flatMap((item) => (item.kind === "tool" ? [item.tool] : []))
    return pendingCalls(this.cards, tools, questions)
  }

  /**
   * The decoration views on item `index` of the main chat: the replace
   * first. A row that waits on the user drops its replace, as the screen does.
   */
  rowViews(index: number): View[] {
    const views = viewsOn(this.views, this.session?.session_id, this.transcript.entryIds()[index])
    const item = this.transcript.items[index]
    if (item?.kind !== "tool" || !this.pendingCalls(true).has(item.tool.id)) return views
    return views.filter((view) => !(view.surface.kind === "decoration" && view.surface.place === "replace"))
  }

  /** What transcript mode's cursor can be on now. */
  targets(): Target[] {
    return this.transcript.targets(customOf(this.views, this.session?.session_id), (i) => this.isExpanded(i))
  }

  /** Esc in an empty input, idle: transcript mode, the cursor on the last row. */
  private enterTranscript() {
    const targets = this.targets()
    if (targets.length === 0) return
    this.cursor = targets[targets.length - 1]
    this.revealCursor = true
    this.changed()
  }

  /** A key in transcript mode. False if it is not one: the mode ends, and the key goes on as usual (typing types). */
  private transcriptKey(key: Key): boolean {
    const targets = this.targets()
    const cursor = this.cursor
    if (!cursor || targets.length === 0) {
      this.cursor = undefined
      return false
    }
    const same = (t: Target) => ("item" in t && "item" in cursor ? t.item === cursor.item : "custom" in t && "custom" in cursor && t.custom === cursor.custom)
    let at = targets.findIndex(same)
    if (at < 0) at = targets.length - 1
    const c = key.name === "char" && !key.ctrl && !key.alt ? key.char : undefined
    if (key.name === "up" || c === "k") at = Math.max(0, at - 1)
    else if (key.name === "down" || c === "j") at = Math.min(targets.length - 1, at + 1)
    else if (key.name === "home" || c === "g") at = 0
    else if (key.name === "end" || c === "G") at = targets.length - 1
    else if (key.name === "escape") {
      this.cursor = undefined
      // A turn started while the mode was on: Esc stops it, as it does outside the mode.
      if (this.session?.busy) this.interrupt()
      this.changed()
      return true
    } else if (key.name === "enter" && !key.shift && !key.alt) {
      this.activateTarget(targets[at]!)
      return true
    } else if (c === "?") {
      this.whoDrew(targets[at]!)
      return true
    } else if (c !== undefined && this.problemKeyAt(targets[at]!, c)) {
      return true
    } else {
      this.cursor = undefined
      this.changed()
      return false
    }
    this.cursor = targets[at]
    this.revealCursor = true
    this.changed()
    return true
  }

  /** Enter in transcript mode, as a click: the row's decorations hear it (`OnActivate`); a row not replaced folds or unfolds. */
  private activateTarget(target: Target) {
    if ("custom" in target) {
      const view = this.views.get(target.custom)
      if (view) this.activateView(view)
      return
    }
    const views = target.item >= 0 ? this.rowViews(target.item) : []
    for (const view of views) this.activateView(view)
    const first = views[0]?.surface
    if (first?.kind === "decoration" && first.place === "replace") return
    this.toggle(target.item)
  }

  private activateView(view: View) {
    this.server.request(viewEvent(view.view, view.rev, [], "activate")).catch(() => {})
  }

  /** A problem's key on its notice in transcript mode (error codes spec 10.1). */
  private problemKeyAt(target: Target, key: string): boolean {
    const item = "item" in target && target.item >= 0 ? this.transcript.items[target.item] : undefined
    if (item?.kind !== "notice" || !item.problem || item.resolved) return false
    // Only its hinted keys: any other plain key leaves the mode.
    return this.problemKey(item.problem, key)
  }

  /** `?` in transcript mode: which plugin drew the row, if one replaced it. */
  private whoDrew(target: Target) {
    const plugin = (view: string) => view.slice(0, Math.max(0, view.indexOf("/")))
    if ("custom" in target) return this.showToast(`A row of the ${plugin(target.custom)} plugin`)
    const replace = target.item >= 0 ? this.rowViews(target.item).find((v) => v.surface.kind === "decoration" && v.surface.place === "replace") : undefined
    if (!replace) return this.showToast("H7 drew this row")
    this.showToast(`Drawn by the ${plugin(replace.view)} plugin; ctrl+o shows the real row`)
  }

  /** The subagent whose chat the screen draws: none in a window too small for its view, which draws the main chat. */
  agentShown(): string | undefined {
    return this.agentOf(this.viewing) && this.size.columns >= 20 && this.size.rows >= 8 ? this.viewing : undefined
  }

  /**
   * A drag over the chat's rows: while text is selected the chat stays put.
   * A drag in the pager selects the pager's text: the chat goes on following.
   */
  dragged() {
    if (!this.pager) this.scroll.hold()
  }

  /** Copies the mouse selection and clears it. False if nothing is selected. */
  copySelection(): boolean {
    const selection = this.selection
    const text = selection?.text() ?? ""
    if (!selection || !text) return false
    const copied = selection.copy(text)
    selection.clear()
    // The selection is gone: the chat no longer stays put for it.
    this.scroll.release()
    this.showToast(copied ? "Copied to the clipboard" : "Shift+drag to copy with the terminal")
    return true
  }

  /**
   * Ctrl+C: close the picker, stop the turn (saying no to the main
   * agent's approval card first), or clear the input; with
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
    else if (this.queueEdit !== undefined) this.endQueueEdit()
    else if (this.queuePick !== undefined) this.queuePick = undefined
    else if (this.session?.busy) {
      // On the main agent's approval card it says no first, as Esc does:
      // the stop the steer fixtures record is a denial, then the interrupt.
      const card = this.cards[0]
      if (card?.kind === "approval" && card.agentId === undefined && !this.reconnecting) this.approvalKey({ name: "escape" }, card)
      else this.interrupt()
    }
    // A card hides the composer: its draft is not cleared, and Ctrl+C does
    // not quit with the card unanswered.
    else if (this.cards.length > 0) this.showToast("Answer the card first, or Esc to dismiss it")
    else if (!this.composer.isEmpty()) {
      this.composer.clear()
      this.restoredFrom = Number.NEGATIVE_INFINITY
      // A message given back and cleared: typed again, it is a new one.
      this.givenBack = undefined
    } else if (this.quitArmed !== undefined && now <= this.quitArmed) this.quit = true
    else {
      this.quitArmed = now + QUIT_MS
      this.showToast("Press Ctrl+C again to quit", QUIT_MS)
      return
    }
    this.quitArmed = undefined
  }

  /** Up on an empty composer, not recalling, with messages queued: Up picks one. */
  private canPickQueue(): boolean {
    return this.queued().length > 0 && this.queueFits && this.composer.isEmpty() && !this.composer.recalling() && this.editing === undefined && this.queueEdit === undefined
  }

  private pickQueue(at: number) {
    this.queuePickAt = at
    this.queuePick = this.queued()[at]?.id
  }

  /**
   * Keys while a queued message is picked: Up and Down choose (Up past the
   * first goes on to the messages sent before, Down past the last back to
   * the composer), Enter edits, `s` sends it now, plain Delete withdraws, shift
   * with Up or Down moves it, Esc leaves. False for a key that is not the
   * queue's: the pick ends and the composer takes it.
   */
  private queueKey(key: Key): boolean {
    const queued = this.queued()
    const at = queued.findIndex((q) => q.id === this.queuePick)
    const item = queued[at]
    // Text in the composer (pasted, say) is what the keys edit.
    if (!item || !this.composer.isEmpty()) {
      this.queuePick = undefined
      return false
    }
    const plain = !key.ctrl && !key.alt
    if (key.name === "up" && key.shift && plain) {
      if (at > 0) this.queueOp(item, { kind: "move", to: at - 1 })
    } else if (key.name === "down" && key.shift && plain) {
      if (at < queued.length - 1) this.queueOp(item, { kind: "move", to: at + 1 })
    } else if (key.name === "up" && plain) {
      if (at > 0) this.pickQueue(at - 1)
      else {
        this.queuePick = undefined
        this.composer.up()
      }
    } else if (key.name === "down" && plain) {
      if (at < queued.length - 1) this.pickQueue(at + 1)
      else this.queuePick = undefined
    } else if (key.name === "enter" && !key.shift && plain) this.editQueued(item)
    else if (key.name === "delete" && !key.shift && plain) this.queueOp(item, { kind: "withdraw" })
    else if (key.name === "char" && key.char === "s" && plain) {
      this.queuePick = undefined
      this.queueOp(item, { kind: "send_now" })
    } else if (key.name === "escape") this.queuePick = undefined
    else {
      this.queuePick = undefined
      return false
    }
    return true
  }

  /** Sends `op` for `item` at the rev this window saw. */
  private queueOp(item: Queued, op: QueueOp) {
    const session = this.session
    if (!session) return
    if (this.reconnecting) return this.showToast("Reconnecting to h7-server: change the queue once it is back")
    // A withdraw the server takes moves the pick on; one it refuses does not.
    const withdrew = { session: session.session_id, item: item.id }
    if (op.kind === "withdraw") this.queueWithdrew = withdrew
    this.server
      .request({ type: "session.queue", session_id: session.session_id, item: item.id, rev: item.rev, op })
      .catch((error) => {
        if (op.kind === "withdraw" && this.queueWithdrew === withdrew) this.queueWithdrew = undefined
        return this.queueFailed(error, session.session_id)
      })
  }

  /** A change the server refused: the message went, or another window changed it first. */
  private async queueFailed(error: unknown, sessionId: string) {
    const code = (error as { code?: string }).code
    if (code === "not_found") return this.showToast("That message is no longer queued: it was sent or withdrawn")
    if (code === "bad_request") return this.showToast("That message changed in another window: look again")
    await this.failed("could not change the queue", error, sessionId)
  }

  /** Puts `item` in the composer to edit; a message the record lists cut is read whole first. */
  private editQueued(item: Queued) {
    const session = this.session
    if (!session) return
    const start = (rev: number, text: string) => {
      // Something else was typed, or the pick moved on, meanwhile: leave it.
      if (this.session?.session_id !== session.session_id || this.queuePick !== item.id || !this.composer.isEmpty()) return
      this.queueEdit = { item: item.id, rev }
      this.composer.set(text)
      this.changed()
    }
    if (!item.cut) return start(item.rev, item.text)
    this.server
      .request({ type: "session.queue", session_id: session.session_id, item: item.id, rev: item.rev, op: { kind: "get" } })
      .then((whole) => {
        if ("text" in whole) start(whole.rev, whole.text)
      })
      .catch((error) => this.queueFailed(error, session.session_id))
  }

  /** Leaves editing a queued message: it stays as it was, and the composer empties. */
  private endQueueEdit() {
    if (this.queueEdit === undefined) return
    this.queueEdit = undefined
    this.composer.clear()
  }

  /**
   * Saves the queued message being edited, in its place. One sent
   * meanwhile keeps the text in the composer; one another window changed
   * first keeps it too, and a second Enter saves it over theirs.
   */
  private saveQueueEdit() {
    const edit = this.queueEdit
    const session = this.session
    if (!edit || !session) return
    if (this.composer.message().images.length > 0) return this.showToast("A queued message keeps its own images: remove the new ones to save")
    const draft = this.composer.save()
    const text = this.composer.message().text.trimEnd()
    this.queueEdit = undefined
    this.queuePick = undefined
    this.composer.clear()
    this.server
      .request({ type: "session.queue", session_id: session.session_id, item: edit.item, rev: edit.rev, op: { kind: "edit", text } })
      .catch(async (error) => {
        const code = (error as { code?: string }).code
        const back = this.session?.session_id === session.session_id && this.composer.isEmpty()
        if (back) this.composer.restore(draft)
        const now = this.queued().find((q) => q.id === edit.item)
        // Still queued: the edit goes on, so the next Enter saves it again, not sends it as a new message.
        if (code !== "not_found" && back && now) {
          this.queueEdit = { item: edit.item, rev: now.rev }
          this.queuePick = edit.item
        }
        if (code === "bad_request" && back && now) this.showToast("Another window changed that message first: Enter again saves yours over it")
        else if (code === "not_found") this.showToast("That message is no longer queued (sent or withdrawn): your text stays in the composer")
        else await this.failed("could not save the queued message", error, session.session_id)
        this.changed()
      })
  }

  private interrupt() {
    const session = this.session
    if (!session) return
    // The request could not go: idle there is nothing to say, busy says why.
    if (this.reconnecting) {
      if (session.busy) this.showToast("Reconnecting to h7-server: stop it once it is back")
      return
    }
    this.server
      .request({ type: "session.interrupt", session_id: session.session_id })
      .catch((error) => this.failed("could not interrupt", error, session.session_id))
  }

  /** The last send on its way to the server, if any: the next waits for it. */
  private dispatching: Promise<void> | undefined

  /** Sends the composer's message; `steer`: into the running turn, or first in the queue. */
  private submit(steer = false) {
    // One key to go on with a turn a server crash cut short.
    const cut =
      this.session?.interrupted === true && !this.session.busy && this.editing === undefined && this.continuing !== this.session.session_id
    const continued = this.composer.text().trim().length === 0 && cut && this.cards.length === 0
    if (continued) this.composer.set("continue")
    if (this.composer.text().trim().length === 0) return
    // The draft stays until the thread is open again.
    if (this.reconnecting) return this.showToast("Reconnecting to h7-server: send once it is back")
    // A thread on its way is where what is typed now goes: not the one still shown.
    // Nor is an approval of the thread shown answered meanwhile.
    if (this.attaching.size > 0) return this.showToast(this.editing === undefined ? "Opening the thread: send once it is shown" : "Opening the thread: answer once it is shown")
    // An approval's input edited over a queue edit: Enter answers the approval first.
    if (this.queueEdit && this.editing === undefined) return this.saveQueueEdit()
    // One too large would never reach the server: it stays in the input.
    if (this.editing === undefined) {
      const message = this.composer.message()
      const tooBig = messageTooBig(message.text.trimEnd(), message.images)
      if (tooBig) return this.showToast(tooBig)
    }
    // An approval's input that is not JSON stays in the input as it is,
    // chips and all: nothing is taken from it (a kept draft recalled in it
    // is kept still).
    let input: unknown
    if (this.editing !== undefined) {
      try {
        input = JSON.parse(this.composer.message().text.trimEnd())
      } catch (error) {
        this.transcript.notice(`that input is not valid JSON: ${(error as Error).message}`, "error")
        return
      }
    }
    const draft = this.composer.save()
    // One kept with nowhere to go and brought back with Up: it goes now.
    // Only that one: another thread's the same is still not sent.
    const recalled = this.composer.recalledKept()
    if (recalled) this.stray = this.stray.filter((s) => s.draft !== recalled)
    const taken = this.composer.takeMessage(draft)
    this.sends++
    // A draft put back is gone with it: its guard does not come back with the input.
    if (this.editing === undefined) this.restoredFrom = Number.NEGATIVE_INFINITY
    const text = taken.text.trimEnd()
    const images = taken.images
    this.menuSelected = 0
    this.scroll.toBottom()
    const session = this.session
    if (this.editing !== undefined) {
      const requestId = this.editing
      this.endEdit()
      this.approve(requestId, { decision: "allow", input })
      return
    }
    // A message given back, sent again as it was: it keeps its id. (An
    // approval's input edited over it left it as it was: it comes back.)
    const back = recalled ?? this.givenBack
    this.givenBack = undefined
    if (!session) return
    // A `/name` asks `command.run` first; the server says if it handled it.
    const command = parseCommand(text)
    // Any message goes on with the cut turn, typed or not, and so does a
    // command while it runs: an Enter on the input it left empty sends no
    // "continue" too.
    if (cut) this.continuing = session.session_id
    // The working line shows at once, before the server says the turn started.
    if (!command && !session.busy) this.sentAt = this.now()
    // Its id, if it went with one, in this thread: kept whatever becomes of this send.
    const had = back && this.sentIds.get(back)
    const reused = had && had.session === session.session_id && sameDraft(back!, draft) ? had.sendId : undefined
    const sendId = reused ?? crypto.randomUUID()
    const unsent: Unsent = { session, draft }
    let sending = false
    let entry: Unconfirmed | undefined
    // Sends go out in the order typed: one waits until the one before it
    // has gone to the server or been handled, past its `command.run`.
    const before = this.dispatching
    let done!: () => void
    const mine = new Promise<void>((resolve) => (done = resolve))
    this.dispatching = mine
    void (async () => {
      try {
        if (before) await before
        let line = text
        if (command) {
            // `/account` alone chooses in this window; with a name it is the server's.
            if (command.name === "account" && command.args === "" && (await this.openAccounts(session.session_id))) {
              this.stopContinuing(session.session_id)
              this.changed()
              return
            }
          const ran = await this.server.request({
            type: "command.run",
            session_id: session.session_id,
            cwd: this.cwd,
            name: command.name,
            args: command.args,
          })
          if (ran.handled || ran.local) {
            // No turn started: Enter on an empty input goes on again.
            this.stopContinuing(session.session_id)
            // /clear, /resume and /quit are this window's to do (contract spec 6.5).
            if (ran.local) this.action(ran.local === "clear" ? "clear_screen" : ran.local)
            this.changed()
            return
          }
          // An agent's command, or a command's message for the thread.
          if (ran.send) line = ran.send
          if (!session.busy) this.sentAt ??= this.now()
          this.changed()
        }
        const attachments = images.map((image) => ({ kind: "image" as const, ...image }))
        sending = true
        if (this.session?.session_id === session.session_id) this.unconfirmed.push((entry = { ...unsent, sendId, state: "pending" }))
        const sent = this.server.request({
          type: "session.send",
          session_id: session.session_id,
          text: line,
          ...(attachments.length > 0 ? { attachments } : {}),
          send_id: sendId,
          ...(steer ? { steer } : {}),
        })
        done()
        const result = await sent
        const followed = this.unfollow(sendId)
        // Its thread was replaced meanwhile: it waits in the new one already.
        if (entry?.movedOn) return
        const duplicate = "duplicate" in result && result.duplicate === true
        const state = "state" in result ? result.state : undefined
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
          this.giveBack(unsent)
          const what = duplicate ? "Sent already, but it" : "Claude stopped as it was sent: it"
          this.showToast(`${what} may not have reached Claude: check the transcript before sending it again`)
        } else if (duplicate && state === "sending") {
          // Still on its way: if that send fails, the server forgets the
          // id. Back in the input with it: sent again, the server says
          // whether it went, and sends it if it did not.
          this.giveBack({ ...unsent, sendId })
          this.showToast("Still being sent: send it again to see whether it went")
        } else {
          if (duplicate) this.showToast(`Sent already: it is ${state}`)
          // Not with Claude yet: it comes back if Claude stops first, or
          // stopped before this reply. One `queued` is the server's queue's
          // to keep (it lists it, and keeps it if Claude stops), unless its
          // turn started already.
          if (followed && (state === "sending" || (state === "queued" && followed.started))) {
            if (followed.ended) this.giveBack({ ...unsent, sendId })
            else this.unconfirmed.push({ ...followed, state: "sending" })
          }
        }
      } catch (error) {
        this.unfollow(sendId)
        this.stopContinuing(session.session_id)
        // Not sent (a thread that is gone, a dropped connection): the
        // message, images too, goes back to its thread's input, or if that
        // holds another, it is kept (see `unsent`).
        // A command the server refused: its own words say what to do.
        const refused = command !== undefined && !sending && (error as { details?: { code?: unknown } }).details?.code !== undefined
        const gone = await this.failed(refused ? `/${command.name}` : `could not send to ${label(session)}`, error, session.session_id)
        // Its thread was replaced first: it waits in the new one already.
        if (entry?.movedOn) return
        // Sent again as it was, in its thread, it keeps its id: the one it
        // was given back with, too (a send before may have gone).
        if (!gone && (sending || reused !== undefined)) this.sentIds.set(draft, { session: session.session_id, sendId })
        this.unsent(session, draft, gone)
        this.changed()
      } finally {
        done()
        if (this.dispatching === mine) this.dispatching = undefined
      }
    })()
  }

  /**
   * Thread `gone` is replaced in this window (it was closed, or a
   * reconnect could not open it again; see `moved`): its messages on their
   * way there go to the new thread, each with a new `send_id` (the old one
   * was the old thread's), as a message that failed to send does.
   */
  private replaced(gone: string) {
    // That thread's Claude is gone, and may not have had them.
    const lost = [...this.left, ...this.unconfirmed].filter((u) => u.session.session_id === gone)
    if (lost.length === 0) return
    this.left = this.left.filter((u) => u.session.session_id !== gone)
    this.unconfirmed = this.unconfirmed.filter((u) => u.session.session_id !== gone)
    for (const u of lost) {
      u.movedOn = true
      this.unsent(u.session, u.draft, false)
    }
    this.showToast("A message on its way when its thread closed may not have reached Claude: check before sending it again")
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
   * and ended is with Claude; one whose turn Claude then stopped comes
   * back, with its id. One the transcript does not show (a server that
   * restarted keeps no `send_id` in it) comes back now, with its id: sent
   * again, the server says what became of it. One with no reply yet: the
   * reply says (see `submit`). A queued message is not followed: the
   * server's queue keeps it, across a restart too.
   */
  private reconcile(transcript: Event[]) {
    for (const u of [...this.unconfirmed]) {
      const at = transcript.findIndex((e) => e.kind === "user" && e.send_id === u.sendId)
      if (at < 0) {
        if (u.state !== "pending") {
          this.unfollow(u.sendId)
          this.giveBack(u)
        }
        continue
      }
      const after = transcript.slice(at + 1).find((e) => e.kind === "turn_ended" || e.kind === "ended")
      if (after?.kind === "turn_ended") this.unfollow(u.sendId)
      else if (after?.kind === "ended" && u.state === "pending") u.ended = true
      else if (after?.kind === "ended") {
        this.unfollow(u.sendId)
        this.giveBack(u)
      } else u.started = true
    }
  }

  /** A message to thread `session` started no turn: Enter on an empty input may go on with a cut turn again. */
  private stopContinuing(session: string) {
    if (this.continuing === session) this.continuing = undefined
  }

  /**
   * A message that did not go comes back as one that failed to send does
   * (see `unsent`), with the `send_id` it went with, if any: sent again
   * as it was, in its thread, it keeps that id.
   */
  private giveBack(unsent: Unsent) {
    if (unsent.sendId !== undefined) this.sentIds.set(unsent.draft, { session: unsent.session.session_id, sendId: unsent.sendId })
    this.unsent(unsent.session, unsent.draft, false)
    this.changed()
  }

  /**
   * What is typed and not sent, for when the window goes without sending
   * it: the shown thread's input (its own draft, while an approval's input
   * is edited), and with other threads' drafts each under the thread's name.
   */
  draft(): string {
    const editing = this.editing !== undefined
    // A message recalled with Up and not edited is not a draft: it is kept already.
    const input = editing ? (this.editDraft && !unedited(this.editDraft) ? this.editDraft : undefined) : this.composer.draft()
    const shown = input ? draftText(input) : ""
    const others = [...this.parked.values()].flatMap((p) => (p.draft ? [{ label: p.label, text: draftText(p.draft) }] : []))
    others.push(...this.backFor.map((b) => ({ label: label(b.session), text: draftText(b.draft) })))
    // A kept draft brought back into the input is printed once; another
    // thread's the same is another draft.
    const recalled = input === undefined ? undefined : editing ? keptOf(input) : this.composer.recalledKept()
    others.push(...this.stray.flatMap((s) => (s.draft === recalled ? [] : [{ label: s.label, text: draftText(s.draft) }])))
    if (others.length === 0) return shown
    const all = shown ? [{ label: this.session ? label(this.session) : "this window", text: shown }, ...others] : others
    return all.map((d) => `[${d.label}]\n${d.text}`).join("\n\n")
  }
}

/** The title of the pager over a plugin's log, before the plugin's name. */
const LOG_TITLE = "log · "

/** The pager over a folder's team pack (plugin API v3 17.7). */
const PACK_TITLE = "team pack"

/** What the pack view lists when its intent names no Prompt to answer (a folder's settings come as a Prompt, V1.13). */
const PACK_TEXT = [
  "This folder proposes a team pack:",
  "- plugins at fixed versions (.h7/plugins.lock)",
  "- folder settings and approval rules (.h7/config.toml)",
  "",
  "Nothing in it applies or installs until you accept it.",
  "This window cannot list or accept a pack yet.",
].join("\n")

/** An intent's picker: its view key, and the option picker or the /backend list's ui id (neither while that list is on its way). */
type IntentPicker = { key: string; option?: OptionPicker; uiId?: string }

/** Whether `state` is the picker an intent opened. */
function ownsPicker(mine: IntentPicker, state: PickerState): boolean {
  if (state.kind === "option") return mine.option !== undefined && state.option === mine.option
  return state.kind === "pick" && mine.uiId !== undefined && state.uiId === mine.uiId
}

/** Whether two views are the same view of this window: a log of any lines, a mount by address. */
function sameView(a: IntentView, b: IntentView): boolean {
  if (a.kind !== b.kind) return false
  if (a.kind === "mount" && b.kind === "mount") return a.address === b.address
  if (a.kind === "thread" && b.kind === "thread") return a.thread === b.thread
  if (a.kind === "log" && b.kind === "log") return a.plugin === b.plugin
  return true
}

/**
 * What a thread runs on before anyone picked for it, as the catalog labels
 * it: the model its route names, else the provider's default model, and for
 * each choice option of that model the label of its default value. Nothing
 * when the catalog does not list the model.
 */
export function routeLabels(models: readonly ModelEntry[], route: RouteRef | undefined): SelectionLabels {
  if (!route) return { options: {} }
  const model = models.find((m) => m.provider === route.backend && (route.model === undefined ? m.default : m.id === route.model))
  if (!model) return { options: {} }
  const options: Record<string, string> = {}
  for (const o of model.options) {
    if (o.kind !== OptionKind.CHOICE) continue
    const label = o.choices.find((c) => c.value === o.default)?.label
    if (label !== undefined) options[o.id] = label
  }
  return { ...(model.label ? { model: model.label } : {}), options }
}
