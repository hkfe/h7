// The user's answers, on their way to h7-server: to the cards of the thread
// shown (./cards.ts), to the server's question whether to trust a folder,
// and the thread's mode. On H7 0.6 the modes are the server's: the mode
// Option of the thread's model in the catalog, set with `catalog.select`. It is what the TUI App's approvals, questions and
// pick-lists do (clients/tui/src/state/app.ts), without the keys.
//
// The Rust core checks each answer, and asks in a system dialog before what
// outlives the moment. So a card stays until the server says that it was
// answered, and a refusal is said on it, with what was written kept.

import { ServerError, type UiMessage } from "../connection/client"
import type { ServerLink as Link } from "../connection/link"
import type { ApproveScope, Decision } from "../protocol"
import { inexact } from "../view/unseen"
import { type Approval, approvalOptions, type Asking, type Card, type Option } from "./cards"
import { Questions, type Step } from "./questions"
import type { Session } from "./session"
import { sameFolder } from "./threads"
import { onlyLoads, trustedFolder } from "./trust"
import { Watch } from "./watch"

/** How long a card takes no answer after it came into sight, and after a typed character: the TUI's, and the core's. */
export const GUARD_MS = 1000

/** The most answers begun that are kept, of cards out of sight too. */
const MOST_KEPT = 64

/** `sending`: on its way. `dialog`: the core asks the user in a system dialog first. */
export type Stage = "open" | "sending" | "dialog"

/**
 * Why an answer did not count. `declined`: a no in the system's dialog;
 * `early`: pressed too soon; `busy`: no dialog may come up now; `gone`:
 * nothing waits for it any more; `large`: an edit the dialog cannot show
 * whole; `link`: the connection dropped; `opening`: it is back, but not on
 * the thread yet; `refused`: anything else.
 */
export interface Refusal {
  kind: "declined" | "early" | "busy" | "gone" | "large" | "link" | "opening" | "refused"
  text: string
}

/** Where an answer is; `said`: why the last try did not count, until the next. */
export interface Sent {
  stage: Stage
  said?: Refusal
}

/** An answer as the user has it so far. It is replaced, never changed in place; but `questions` is. */
export interface Answering extends Sent {
  /** What the card shows: the options, the reason of a no, the input to edit, or `allow` to be typed for a cut one. */
  shows: "options" | "reason" | "edit" | "allow"
  /** The highlighted option of an approval. */
  choice: number
  reason: string
  /** What was written into a field of the input, by its name. */
  edits: ReadonlyMap<string, string>
  /** What is typed so far where `allow` is asked for, and the option it is for. */
  allow?: { typed: string; option: Option }
  /** A question card's answers. */
  questions?: Questions
}

/** A question of the server's that is not a thread's ask (H7 0.6 `tree.Prompt`): a plugin's install, for one. */
export interface PromptPick extends Sent {
  uiId: string
  title: string
  /** None: it is answered in the user's own words. */
  options: readonly { label: string }[]
  /** What is written so far. */
  text: string
}

/** An answer the core asks about again in a system dialog: a plugin installed or given leave, a rule kept beyond the thread. */
const askedAgain = (uiId: string, label: string) => label === "install" || (label === "allow" && /\/prompt\/consent-[^/]*$/.test(uiId)) || label.startsWith("always:")

/** The server's question whether to trust a folder. */
export interface TrustPick extends Sent {
  uiId: string
  folder: string
  title: string
  options: readonly { label: string; description?: string; current?: boolean }[]
}

/** The modes the page may set on the 0.5 link; never the one without approvals. */
export const MODES = ["default", "plan", "acceptEdits", "auto"] as const
export type Mode = (typeof MODES)[number]

/** Those the core asks about in a system dialog. */
const LOOSER: readonly string[] = ["acceptEdits", "auto"]

/** The model Option a thread's mode is on H7 0.6 (the SDK's `actions.pick_mode` target). */
const MODE_OPTION = "mode"

/** The one mode no window sets: without approvals. The core refuses it too. */
const UNGUARDED = "bypasspermissions"

/** A mode the server lists (H7 0.6), in its words. */
export interface ModeChoice {
  value: string
  label: string
  help: string
}

/** A thread's modes on H7 0.6: what it has, and what it can be given. */
export interface CatalogModes {
  current: string | undefined
  choices: readonly ModeChoice[]
}

export interface ModeChange extends Sent {
  /** The mode asked for last. */
  to?: string
}

/** What the core's refusals on the H7 0.6 link start with. */
const CORE_SAYS = "refused by the desktop app: "

const NEW: Answering = { stage: "open", shows: "options", choice: 0, reason: "", edits: new Map() }

/** A thread's mode with nothing on its way. */
const NO_CHANGE: ModeChange = { stage: "open" }

export class Asks {
  /** Anything below changed. */
  readonly watch = new Watch()
  /** The folders to trust or not, oldest first: the first shows, before the cards. */
  picks: readonly TrustPick[] = []
  /** The server's other questions with choices, oldest first: the first shows after the folders, before the cards. */
  prompts: readonly PromptPick[] = []

  private readonly answers = new Map<string, Answering>()
  /** How long the server may take to pass a kept rule's yes on to the thread. */
  keepMs = 5000
  private readonly keys = new WeakMap<Card, string>()
  /** The cards with the rules the server offers to keep for them, where it says so apart from the ask (H7 0.6). */
  private readonly offers = new WeakMap<Card, Approval>()
  /** The prompts whose answer was taken and never reached the thread: nothing more is offered for them. */
  private readonly undelivered = new Set<string>()
  private changes: { session: string; change: ModeChange } | undefined
  /** The mode each thread was given last, until it shows: the server takes it before Claude does. */
  private readonly given = new Map<string, string>()
  /** When what is in front came into sight, and when a character was typed last. */
  private shownAt = Number.NEGATIVE_INFINITY
  private typedAt = Number.NEGATIVE_INFINITY
  /** What is in front, the page it is on, and the cards when last looked at. */
  private front: string | Card | undefined
  private page: unknown
  private cards: readonly Card[] = []

  constructor(
    private readonly link: Link,
    private readonly session: Session,
    private readonly now: () => number = Date.now,
  ) {
    session.watch.on(() => {
      const { info } = session
      if (info && this.given.get(info.session_id) === info.mode) this.given.delete(info.session_id)
      const gone = this.prune()
      const offered = this.reoffer()
      if (this.look() || gone || offered) this.watch.changed()
    })
    // The modes listed, and the one a thread has, are the catalog's on 0.6.
    link.onCatalog?.(() => this.watch.changed())
  }

  /**
   * True if something else is in front than before. It takes no answer at
   * first: the card behind one answered elsewhere comes up under a key meant
   * for that one. So does the same card of a thread opened again, as after a
   * drop: the core's first second begins anew. While another thread opens no
   * card is in front: the keys are meant for that thread.
   */
  private look(): boolean {
    const { page, cards, viewing, switching } = this.session
    // No card shows on a subagent's page.
    const front = viewing === undefined ? (this.picks[0]?.uiId ?? this.prompts[0]?.uiId ?? (switching ? undefined : cards[0])) : undefined
    const again = page !== this.page
    if (front === this.front && !again) return false
    this.front = front
    this.page = page
    if (front !== undefined) this.shownAt = this.now()
    if (again) this.back()
    return true
  }

  /** The thread is open: what was said of its not being so holds no more. */
  private back() {
    for (const [key, answering] of this.answers) if (answering.said && NOT_NOW.has(answering.said)) this.answers.set(key, { ...answering, said: undefined })
    if (this.changes?.change.said && NOT_NOW.has(this.changes.change.said)) this.changes = undefined
  }

  /** Drops the answers begun to asks of the shown thread that wait no more. True if there were any. */
  private prune(): boolean {
    const { info, cards } = this.session
    if (!info || cards === this.cards) return false
    this.cards = cards
    const waiting = new Set(cards.map((card) => this.key(card)))
    const gone = [...this.answers.keys()].filter((key) => key.startsWith(`${info.session_id}\n`) && !waiting.has(key))
    for (const key of gone) this.answers.delete(key)
    return gone.length > 0
  }

  /** A card came into sight: it takes no answer for `GUARD_MS`. */
  shown() {
    this.shownAt = this.now()
    this.watch.changed()
  }

  /** A character was typed that was not for the card: the next may not be either. */
  typed() {
    this.typedAt = this.now()
    this.watch.changed()
  }

  /** Another thread opens in place of the one shown, whose cards take no answer meanwhile, as in the TUI. */
  get leaving(): boolean {
    return this.session.switching !== undefined
  }

  /** How many ms what is in front still takes no answer; 0 once it does. */
  guardLeft(): number {
    return Math.max(0, Math.max(this.shownAt, this.typedAt) + GUARD_MS - this.now())
  }

  // Cards.

  /** The answer to `card` so far, kept while another card or thread shows. */
  of(card: Card): Answering {
    const key = this.key(card)
    let answering = this.answers.get(key)
    if (!answering) {
      answering = card.kind === "question" ? { ...NEW, questions: new Questions(card.requestId, card.questions, card.cut) } : NEW
      this.answers.set(key, answering)
      for (const [old, { stage }] of this.answers) {
        if (this.answers.size <= MOST_KEPT) break
        if (stage === "open" && old !== key) this.answers.delete(old)
      }
    }
    return answering
  }

  /** `card` with the rules that may be kept for it: its answers are `approvalOptions` of this. */
  offered(card: Approval): Approval {
    return this.offers.get(card) ?? card
  }

  /** Where a rule may be kept for `card` now; none for one of two that ask the same, as the server does not say which is which. */
  private keeps(card: Approval) {
    const { info, cards } = this.session
    const keeps = info && this.link.keeps?.(info.session_id, card)
    if (!keeps || this.undelivered.has(keeps.prompt)) return undefined
    const twin = cards.some((c) => c !== card && c.kind === "approval" && this.link.keeps?.(info.session_id, c)?.prompt === keeps.prompt)
    return twin ? undefined : keeps
  }

  /**
   * What the server offers comes apart from the ask, and may come after it.
   * The highlight then stays on the answer it was on, and the card takes no
   * answer at first: another one may be under the user's key. True if any changed.
   */
  private reoffer(): boolean {
    if (!this.link.keeps) return false
    let changed = false
    for (const card of this.session.cards) {
      if (card.kind !== "approval" || this.of(card).stage !== "open") continue
      const keeps = this.keeps(card)
      const was = this.offered(card)
      if ((was.scopes ?? []).join() === (keeps?.scopes ?? []).join()) continue
      const now = keeps ? { ...card, always: keeps.covers, scopes: keeps.scopes } : card
      this.offers.set(card, now)
      if (this.of(card).choice > 0) this.put(card, { choice: approvalOptions(now).length - 1 })
      if (card === this.session.cards[0]) this.shownAt = this.now()
      changed = true
    }
    return changed
  }

  /** The user moved, wrote or went back in `card`. Nothing changes while an answer is on its way. */
  change(card: Card, change: Partial<Pick<Answering, "shows" | "choice" | "reason" | "edits" | "allow">>) {
    if (this.of(card).stage === "open") this.put(card, change)
  }

  /**
   * Option `option` of an approval. A no opens the reason, which `deny`
   * sends; a yes to an input that was cut waits for `allow` to be typed.
   */
  choose(card: Approval, option: Option) {
    if (option.answer === "no") return this.change(card, { shows: "reason" })
    if (card.cut) return this.change(card, { shows: "allow", allow: { typed: "", option } })
    this.allow(card, option)
  }

  /** `allow` was typed for a cut input. False while it is not. */
  confirm(card: Approval): boolean {
    const { allow } = this.of(card)
    if (!allow || allow.typed.trim().toLowerCase() !== "allow") return false
    this.allow(card, allow.option)
    return true
  }

  /** No, with the reason written, if one was. Without one the turn stops too, as in the TUI; not for a subagent, whose main chat goes on. */
  deny(card: Approval) {
    const reason = this.of(card).reason.trim()
    const stops = reason === "" && card.agentId === undefined && this.session.info?.busy === true
    this.approve(card, "deny", { reason: reason ? `The user said no, and what to do instead: ${reason}` : "The user said no. Stop here: they will say what to do instead." }, stops)
  }

  /** Allows `card` with the fields as written; as it is when none is another. */
  allowEdited(card: Approval) {
    const input = editedInput(card.input, this.of(card).edits)
    this.approve(card, "allow", input === undefined ? {} : { input })
  }

  /** A step in a question card, such as `(q) => q.choose()`: the last one sends the answers, or dismisses the questions. */
  step(card: Asking, take: (questions: Questions) => Step | void) {
    const { stage, questions } = this.of(card)
    if (stage !== "open" || !questions) return
    const step = take(questions)
    if (step === "submit") {
      const { requestId: request_id } = card
      this.send(card, "sending", (session_id) => this.link.request({ type: "session.answer", session_id, request_id, answers: { ...questions.answers } }))
    } else if (step === "cancel") this.approve(card, "deny", { reason: "The user dismissed the questions." })
    else this.watch.changed()
  }

  private allow(card: Approval, option: Option) {
    if (option.answer === "yes") return this.approve(card, "allow", {})
    if (this.link.keepRule && card.always === undefined) return this.keep(card, option.scope ?? "session")
    // The session is the default: a server without scopes takes it so.
    this.approve(card, "always", option.scope && option.scope !== "session" ? { scope: option.scope } : {})
  }

  /** Yes to `card`, and its rule kept at `scope` (H7 0.6): the core asks first where that goes beyond the thread. */
  private keep(card: Approval, scope: ApproveScope) {
    this.send(card, scope === "session" || this.link.dialogs === false ? "sending" : "dialog", async () => {
      const keeps = this.keeps(card)
      if (!keeps?.scopes.includes(scope)) throw new ServerError("bad_request", "the server no longer offers this")
      await this.link.keepRule?.(keeps.prompt, scope)
      if (await this.goes(card)) return
      this.undelivered.add(keeps.prompt)
      throw new ServerError("unavailable", "the server did not pass this on to the chat. Answer Yes or No instead")
    })
  }

  /** Whether `card` goes, or its thread is left, within `keepMs`: the prompt desk's yes does not say that the thread took it. */
  private goes(card: Card): Promise<boolean> {
    return new Promise((resolve) => {
      const page = this.session.page
      const look = () => {
        if (this.session.page === page && this.session.cards.includes(card)) return
        done(true)
      }
      const done = (gone: boolean) => {
        clearTimeout(timer)
        stop()
        resolve(gone)
      }
      const stop = this.session.watch.on(look)
      const timer = setTimeout(() => done(false), this.keepMs)
      look()
    })
  }

  private approve(card: Card, decision: Decision, more: { input?: unknown; reason?: string; scope?: ApproveScope }, stops = false) {
    const { requestId: request_id } = card
    const asked = this.link.dialogs !== false && (more.input !== undefined || more.scope !== undefined)
    this.send(card, asked ? "dialog" : "sending", async (session_id) => {
      await this.link.request({ type: "session.approve", session_id, request_id, decision, ...more })
      // Only once the no counts: another window may have said yes. If it cannot be stopped, Claude still knows to stop.
      if (stops) this.link.request({ type: "session.interrupt", session_id }).catch(() => {})
    })
  }

  /** Why nothing can be answered now; none if it can. */
  private notNow(): Refusal | undefined {
    if (!this.link.up) return NO_LINK
    return this.session.followed ? undefined : NOT_OPEN
  }

  /** Sends one answer to `card`; none while another is on its way, or the connection is not on the thread. */
  private send(card: Card, stage: Stage, request: (session: string) => Promise<unknown>) {
    const { info, page } = this.session
    if (!info || this.leaving || this.of(card).stage !== "open") return
    const session = info.session_id
    const why = this.notNow()
    if (why) return this.put(card, { said: why })
    const key = this.key(card)
    this.put(card, { stage, said: undefined })
    const shown = () => this.session.cards.some((c) => this.key(c) === key)
    // Taken: the card goes with the server's `approval_resolved`, mostly before the reply. Until then it takes no other answer.
    const taken = () => void (shown() || this.answers.delete(key))
    request(session).then(taken, (error: Error) => {
      const said = refusal(error)
      const answering = this.answers.get(key)
      const again = (said?: Refusal) => void (answering && this.answers.set(key, { ...answering, stage: "open", said }))
      if (this.session.info?.session_id !== session) {
        // Another thread shows: this one is as it was when the user comes back.
        again()
      } else if (!shown()) {
        // It went meanwhile, and another card may have its id.
        this.answers.delete(key)
        if (said.kind === "gone" || said.kind === "refused") this.session.page?.transcript.notice(said.text, "info")
      } else if (said.kind !== "gone") again(said)
      // The thread was left or opened again meanwhile: the core had lost sight of the ask, which still waits.
      else if (this.session.page !== page || !this.session.followed) again(LOST_SIGHT)
      else {
        this.session.drop(card.requestId)
        this.session.page?.transcript.notice(said.text, "info")
      }
      this.reoffer()
      this.watch.changed()
    })
  }

  private put(card: Card, change: Partial<Answering>) {
    const answering = this.of(card)
    const key = this.key(card)
    // Last again: the first to go is the one nobody touched for longest.
    this.answers.delete(key)
    this.answers.set(key, { ...answering, ...change })
    this.watch.changed()
  }

  /** What `card` asks and where: the same for the same ask of a thread opened again. */
  private key(card: Card): string {
    let key = this.keys.get(card)
    if (key === undefined) {
      key = `${this.session.info?.session_id}\n${JSON.stringify({ ...card, at: undefined })}`
      this.keys.set(card, key)
    }
    return key
  }

  // Folders to trust.

  /** A piece of the `ui` channel: a question whether to trust a folder, or on H7 0.6 another of the server's, is kept, or goes once answered in any window. */
  ui(message: UiMessage) {
    const { ui_id, piece } = message
    if (this.reoffer()) this.watch.changed()
    if (piece.kind === "answered") {
      this.unprompt(piece.ui_id)
      return this.unpick(piece.ui_id)
    }
    if (piece.kind !== "pick") return
    const folder = trustedFolder(piece)
    if (folder === undefined) {
      this.unpick(ui_id)
      // A thread's prompts are its cards; any other is shown as it is, where the link answers it.
      if (this.link.serverPrompts && message.session_id === undefined) this.prompt(ui_id, piece.title, piece.options)
      return
    }
    const { title, options } = piece
    if (this.picks.some((pick) => pick.uiId === ui_id && pick.title === title)) return
    // Asked twice about one folder, as when a thread opened while the server was asked, the latest will do.
    const others = this.picks.filter((pick) => pick.uiId !== ui_id && (pick.title !== title || pick.stage !== "open"))
    this.picks = [...others, { uiId: ui_id, folder, title, options, stage: "open" }]
    this.look()
    this.watch.changed()
  }

  /** The next thread starts in `cwd`: what was asked about the settings of other folders, and not answered, goes. The folders it was about. */
  leave(cwd: string): string[] {
    const left = this.picks.filter((pick) => pick.stage === "open" && onlyLoads(pick.options) && !sameFolder(pick.folder, cwd))
    if (left.length === 0) return []
    this.picks = this.picks.filter((pick) => !left.includes(pick))
    this.look()
    this.watch.changed()
    return left.map((pick) => pick.folder)
  }

  /** Answers `pick`: option 0 trusts the folder, 1 does not, null closes the question, which does not either. */
  trust(pick: TrustPick, value: 0 | 1 | null) {
    const { uiId } = pick
    if (this.picks.find((p) => p.uiId === uiId)?.stage !== "open") return
    if (!this.link.up) return this.putPick(uiId, { stage: "open", said: NO_LINK })
    this.putPick(uiId, { stage: value === 0 ? "dialog" : "sending", said: undefined })
    this.link.request({ type: "ui.reply", ui_id: uiId, value }).then(
      () => this.unpick(uiId),
      (error: Error) => {
        const said = refusal(error)
        // A no that is refused for good closes it all the same: nothing is trusted, and it must not stay in front of the cards.
        if (said.kind === "gone" || (value !== 0 && said.kind === "refused")) this.unpick(uiId)
        else this.putPick(uiId, { stage: "open", said })
      },
    )
  }

  /** Answers `prompt` with option `value`; null closes it here, answering nothing. */
  answerPrompt(prompt: PromptPick, value: number | null) {
    const { uiId } = prompt
    const now = this.prompts.find((p) => p.uiId === uiId)
    if (now?.stage !== "open") return
    if (!this.link.up) return this.putPrompt(uiId, { stage: "open", said: NO_LINK })
    const label = value === null ? undefined : now.options[value]?.label
    const asked = label !== undefined && askedAgain(uiId, label) && this.link.dialogs !== false
    this.putPrompt(uiId, { stage: asked ? "dialog" : "sending", said: undefined })
    this.link.request({ type: "ui.reply", ui_id: uiId, value }).then(
      () => this.unprompt(uiId),
      (error: Error) => {
        const said = refusal(error)
        if (said.kind === "gone") this.unprompt(uiId)
        else this.putPrompt(uiId, { stage: "open", said })
      },
    )
  }

  /** The user writes in `prompt`, which has no choices. */
  writePrompt({ uiId }: PromptPick, text: string) {
    if (this.prompts.find((p) => p.uiId === uiId)?.stage === "open") this.putPrompt(uiId, { text })
  }

  /** Answers `prompt` with what is written in it; what does not count stays in the box. */
  sendPrompt({ uiId }: PromptPick) {
    const now = this.prompts.find((p) => p.uiId === uiId)
    if (now?.stage !== "open" || now.text.trim() === "" || !this.link.replyText) return
    if (!this.link.up) return this.putPrompt(uiId, { said: NO_LINK })
    this.putPrompt(uiId, { stage: "sending", said: undefined })
    this.link.replyText(uiId, now.text).then(
      () => this.unprompt(uiId),
      (error: Error) => {
        const said = refusal(error)
        if (said.kind === "gone") this.unprompt(uiId)
        else this.putPrompt(uiId, { stage: "open", said })
      },
    )
  }

  private prompt(uiId: string, title: string, options: readonly { label: string }[]) {
    if (this.prompts.some((p) => p.uiId === uiId && p.title === title)) return
    this.prompts = [...this.prompts.filter((p) => p.uiId !== uiId), { uiId, title, options: options.map(({ label }) => ({ label })), text: "", stage: "open" }]
    this.look()
    this.watch.changed()
  }

  private unprompt(uiId: string) {
    if (!this.prompts.some((p) => p.uiId === uiId)) return
    this.prompts = this.prompts.filter((p) => p.uiId !== uiId)
    this.look()
    this.watch.changed()
  }

  private putPrompt(uiId: string, sent: Partial<Pick<PromptPick, "stage" | "said" | "text">>) {
    this.prompts = this.prompts.map((p) => (p.uiId === uiId ? { ...p, ...sent } : p))
    this.watch.changed()
  }

  private unpick(uiId: string) {
    if (!this.picks.some((pick) => pick.uiId === uiId)) return
    this.picks = this.picks.filter((pick) => pick.uiId !== uiId)
    this.look()
    this.watch.changed()
  }

  private putPick(uiId: string, sent: Sent) {
    this.picks = this.picks.map((pick) => (pick.uiId === uiId ? { ...pick, ...sent } : pick))
    this.watch.changed()
  }

  /** Takes the place of `old`, whose connection is gone for good: what was written stays. */
  takeOver(old: Asks) {
    for (const [key, answering] of old.answers) this.answers.set(key, { ...answering, stage: "open" })
  }

  /** The connection dropped: the next one has none of its picks. Answers to cards are refused one by one. */
  lost() {
    this.picks = []
    this.prompts = []
    this.look()
    this.watch.changed()
  }

  // The mode.

  /** The change of the shown thread's mode on its way, or why the last did not come about. */
  get mode(): ModeChange {
    return this.changes?.session === this.session.info?.session_id ? (this.changes?.change ?? NO_CHANGE) : NO_CHANGE
  }

  /**
   * The shown thread's modes as the server lists them (H7 0.6): the mode
   * Option of its model, never the one without approvals. None on the 0.5
   * link, whose modes are MODES; no choices when the model has no modes.
   */
  catalogModes(): CatalogModes | undefined {
    const { catalog } = this.link
    if (!catalog) return undefined
    const thread = this.session.info?.session_id
    const option = thread === undefined ? undefined : catalog.effortOptions(thread).find((o) => o.id === MODE_OPTION && o.enabled)
    if (!option) return { current: undefined, choices: [] }
    const choices = option.choices.filter((c) => c.value.toLowerCase() !== UNGUARDED).map((c) => ({ value: c.value, label: c.label || c.value, help: c.help }))
    return { current: option.value ?? option.default, choices }
  }

  /** Sets the thread's mode. The new one shows once the server says it. */
  setMode(to: string) {
    const info = this.session.info
    if (!info || this.mode.stage !== "open") return
    const session = info.session_id
    const listed = this.catalogModes()
    if (listed) return this.selectMode(session, to, listed)
    // A change that was taken may not show yet: choosing the mode shown takes that back.
    if (info.mode === to && !this.given.has(session)) return
    const put = (change: ModeChange) => {
      this.changes = { session, change }
      this.watch.changed()
    }
    const why = this.notNow()
    if (why) return put({ to, stage: "open", said: why })
    const sent: ModeChange = { to, stage: LOOSER.includes(to) && this.link.dialogs !== false ? "dialog" : "sending" }
    put(sent)
    const done = (said?: Refusal) => {
      // Another thread's change may have taken its place.
      if (this.changes?.change === sent) put({ to, stage: "open", said })
    }
    this.link.request({ type: "session.set_mode", session_id: session, mode: to }).then(
      () => {
        // The change may have shown before this reply did.
        const { info } = this.session
        if (info?.session_id === session && info.mode === to) this.given.delete(session)
        else this.given.set(session, to)
        done()
      },
      (error: Error) => done(refusal(error)),
    )
  }

  /** Sets the mode with `catalog.select` (H7 0.6): only one the server lists, and it shows once the catalog says it. */
  private selectMode(session: string, to: string, listed: CatalogModes) {
    if (listed.current === to || !listed.choices.some((c) => c.value === to)) return
    const put = (change: ModeChange) => {
      this.changes = { session, change }
      this.watch.changed()
    }
    const why = this.notNow()
    if (why) return put({ to, stage: "open", said: why })
    // The core asks first for a mode that asks less, as on 0.5.
    const sent: ModeChange = { to, stage: LOOSER.includes(to) && this.link.dialogs !== false ? "dialog" : "sending" }
    put(sent)
    const done = (said?: Refusal) => {
      if (this.changes?.change === sent) put({ to, stage: "open", said })
    }
    const { select } = this.link
    if (!select) return done(refusal(new Error("the server takes no mode")))
    select.call(this.link, session, { options: { [MODE_OPTION]: to } }).then(
      () => done(),
      (error: Error) => done(refusal(error)),
    )
  }

  /** The user read why the mode did not change. */
  dismissMode() {
    if (this.mode.stage !== "open") return
    this.changes = undefined
    this.watch.changed()
  }
}

const NO_LINK: Refusal = { kind: "link", text: "There is no connection to h7-server: try again once it is back." }
const NOT_OPEN: Refusal = { kind: "opening", text: "The thread is being opened again: try again in a moment." }
/** Said without sending anything: they go once the thread is open. */
const NOT_NOW: ReadonlySet<Refusal> = new Set([NO_LINK, NOT_OPEN])
const LOST_SIGHT: Refusal = { kind: "refused", text: "This did not count, as the thread was left or opened again meanwhile: answer again." }

/** What a refusal of the core or the server means. Its words: `src-tauri/src/bridge.rs` and `src-tauri/src/gate/asks.rs`. */
export function refusal(error: Error): Refusal {
  // The link's own words for a request that a drop took the answer of (./connection/sdk/server.ts).
  if (!(error instanceof ServerError) || error.message.startsWith("the server did not answer")) return { kind: "link", text: "The connection dropped, so this may not have counted: if it still waits, answer again." }
  const { code } = error
  // On H7 0.6 the core's words come after its name (src-tauri/src/wire/relay.rs).
  const message = error.message.startsWith(CORE_SAYS) ? error.message.slice(CORE_SAYS.length) : error.message
  if (code === "not_found" || message.startsWith("nothing waits for this answer")) return { kind: "gone", text: "It was answered in another window, or withdrawn." }
  if (message.includes("less than a second")) return { kind: "early", text: "That was too soon to count: read it, then answer again." }
  if (message.startsWith("declined")) return { kind: "declined", text: "You said no in the system's dialog: nothing was changed." }
  // On 0.6 the core says these as a refusal.
  if (message.startsWith("another dialog")) return { kind: "busy", text: "Another system dialog is open: answer that one first." }
  if (message.startsWith("too many dialogs")) return { kind: "busy", text: "Too many dialogs were declined: wait a moment, then try again." }
  if (code === "busy") return { kind: "busy", text: `Not now: ${message}` }
  if (message.startsWith("what the user said yes to")) return { kind: "refused", text: "It changed while the system's dialog was open: read it, then answer again." }
  if (message.includes("more than can be shown")) return { kind: "large", text: "This edit is too long for the system's dialog to show whole: make it shorter, or edit it in the terminal window." }
  return { kind: "refused", text: `Not taken: ${message}` }
}

/** A field of an input the user may rewrite: a text, with its line ends as a text box has them. */
export interface Field {
  name: string
  text: string
}

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const inBox = (text: string) => text.replace(/\r\n?/g, "\n")

/**
 * The fields of `card`'s input the user may edit: its texts. None when the
 * page does not have the input whole and exact: an edit sends all of it.
 */
export function fieldsOf(card: Approval): Field[] {
  if (card.cut || inexact(card.input) || !isRecord(card.input)) return []
  return Object.entries(card.input).flatMap(([name, value]) => (typeof value === "string" ? [{ name, text: inBox(value) }] : []))
}

/** `input` with `edits` in it; none when they change nothing. A text whose lines all ended in CRLF keeps those. */
export function editedInput(input: unknown, edits: ReadonlyMap<string, string>): Record<string, unknown> | undefined {
  if (!isRecord(input)) return undefined
  let changed = false
  const fields = Object.entries(input).map(([name, value]): [string, unknown] => {
    const edit = edits.get(name)
    if (edit === undefined || typeof value !== "string" || inBox(edit) === inBox(value)) return [name, value]
    changed = true
    const crlf = value.includes("\r\n") && !/(?<!\r)\n/.test(value)
    return [name, crlf ? inBox(edit).replaceAll("\n", "\r\n") : inBox(edit)]
  })
  return changed ? Object.fromEntries(fields) : undefined
}
