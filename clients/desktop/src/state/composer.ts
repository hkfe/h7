// What is written: a draft for each thread and one for the home screen, the
// messages sent before (Up), and the queued message being chosen or edited.
// It is the TUI's composer (clients/tui/src/input/composer.ts, and the queue
// in state/app.ts) without the text editing, which the page's text box does.

import { READ_ONLY } from "../connection/read_only"
import type { SessionsChangedMessage } from "../connection/client"
import type { Level, Queued, SessionInfo } from "../protocol"
import { oneLine } from "../view/unseen"
import type { App } from "./app"
import { type Draft, EMPTY, isEmpty, messageOf } from "./attachments"
import { type Place, query, routeOf } from "./complete"
import { DraftsOnDisk, nameOf, type OnDisk } from "./drafts"
import type { Unsent } from "./sends"
import { same, type Target, targetOf } from "./session"
import { label } from "./threads"
import { Watch } from "./watch"

/** Something said over the composer for a moment. */
export interface Said {
  text: string
  level: Level
}

/** The parts of a KeyboardEvent the queue's keys are told from. */
export type Press = Pick<KeyboardEvent, "key" | "shiftKey" | "ctrlKey" | "altKey" | "metaKey">

/** A draft beside what finds its thread again: a server that starts anew may hold the chat in another one. */
interface Kept {
  draft: Draft
  chat_id?: string
  label: string
}

/** A message Up brings back. */
interface Entry {
  draft: Draft
  /** It was never sent, and this is its only copy: it stays, however many are sent after it. */
  kept: boolean
  /** The thread it went to. */
  session_id?: string
  /** Its id on disk, for one that is kept. */
  id?: string
  /** It had pictures, which only the newest keep. */
  bare?: boolean
}

/** The most sent messages Up goes back to, and how many of them keep their pictures. */
const HISTORY = 100
const WITH_PICTURES = 5

/** How many of those that never went are on disk, the newest. */
const KEPT_ON_DISK = 20

/** The most characters of a plugin's toast that are said. */
const TOAST = 300

/** The home screen's draft, among the threads'. */
const HOME = ""

/** Claude reads the folder's settings as it starts: the answer comes before the message, as in the TUI. */
const TRUST_FIRST = "Answer first whether to trust the folder"

const UP_BRINGS_IT = "Up in an empty input brings it back."
/** The words of what only has to wait: for the link, or for a thread to show. */
const PASSING = / once it is (back|shown|there)$/
const NO_LONGER_QUEUED = "That message is no longer queued (sent or withdrawn)"

export class Composer {
  /** Any field changed, or `draft`. */
  readonly watch = new Watch()
  said: Said | undefined
  /** Goes up whenever the text was put here by other than typing: the text box then takes it, with the caret at its end. */
  puts = 0
  /** Goes up whenever the text box should have the keys: a new thread, a message put back. */
  calls = 0
  /** The queued message the keys are on. */
  picked: string | undefined
  /** The queued message being edited, with the draft it is; the thread's own draft waits. */
  editing: { readonly item: Queued; readonly draft: Draft } | undefined
  /** An edit is on its way to the server: the box waits for the answer. */
  saving = false
  /** The home screen's message is looked at, or its thread starts. */
  private beginning = false
  private readonly drafts = new Map<string, Kept>()
  /** What was written since another thread was asked for, which does not show yet: `key`'s draft before that, and what the box showed. */
  private ahead: { to: Target; key: string; own: Draft; shown: Draft } | undefined
  /** Those of an earlier window whose thread is not there yet, or has another draft: they stay on disk. */
  private waiting: OnDisk[] = []
  /** What is on disk was read; and another has this one's place, and the disk with it. */
  private restored = false
  private replaced = false
  private disk: DraftsOnDisk
  /** The latest last. */
  private history: Entry[] = []
  /** The one shown in the box, not changed; none: the text is the user's own. */
  private recalled: Entry | undefined
  /** The one last shown there, which the text may have grown from. */
  private from: Entry | undefined
  /** Where `picked` was in the queue: the one that takes its place is picked once it is taken out here. */
  private pickedAt = 0
  /** The message this window is taking out. */
  private taking: string | undefined
  /** Another window changed the message being edited: the next save is over its newest record. */
  private over = false
  /** The cut turn's thread a message went to: a second Enter before its turn shows sends no "continue". */
  private goingOn: { session_id: string; command: boolean } | undefined
  /**
   * Enter was pressed on `draft`, and nothing could go then: `goes` once the
   * thread is back; else it is said that it did not go. Any other word or
   * step of the user's ends it.
   */
  private held: { readonly draft: Draft; goes: boolean } | undefined
  /** `said` is only that nothing can go now: it goes once something can. */
  private passing = false
  /** `said` is not about the thread shown: it stays when the user goes to another. */
  private anywhere = false
  /** The thread shown went while another one was on its way: its draft is moved once that shows. */
  private went: string | undefined
  /** The server said all its threads on this connection. */
  private complete = false
  /** The thread shown when `shows` was last called. */
  private on: string | undefined

  constructor(private readonly app: App) {
    app.watch.on(() => this.follow())
    app.session.watch.on(() => this.follow())
    app.asks.watch.on(() => {
      if (this.said?.text === TRUST_FIRST && app.asks.picks.length === 0) this.hush()
    })
    this.disk = new DraftsOnDisk(app.native)
    this.watch.on(() => this.keepOnDisk())
  }

  /** Brings back what an earlier window left unsent, each to its thread; what has none now waits for it. */
  async restore(): Promise<void> {
    if (this.restored) return
    this.disk.failed = (why) => this.say(why, "warn", true)
    const found = await this.disk.load()
    if (this.replaced) return
    this.restored = true
    this.waiting = found.filter(({ up }) => up === undefined)
    for (const { up, draft, session_id } of found) if (up !== undefined) this.remember({ draft, kept: true, session_id, id: up })
    this.settle()
    this.keepOnDisk()
  }

  /** Writes what is not on disk yet: the window goes. */
  flush(): Promise<void> {
    return this.disk.flush()
  }

  /** Puts the waiting drafts whose thread is there now in its box, if that is empty. */
  private settle() {
    const still: OnDisk[] = []
    let shown = false
    for (const one of this.waiting) {
      const key = this.home(one)
      // An empty box, and not one with a sent message in it to look at.
      if (key === undefined || this.drafts.has(key) || (key === this.key && this.recalled)) {
        still.push(one)
        continue
      }
      this.drafts.set(key, { draft: one.draft, chat_id: one.chat_id, label: one.label })
      shown ||= key === this.key && !this.editing
    }
    if (still.length === this.waiting.length) return
    this.waiting = still
    if (shown) this.puts++
    this.watch.changed()
  }

  /** Where `one` belongs now. A chat is found by its own id: a server that started anew has other threads. */
  private home({ chat_id, session_id }: OnDisk): string | undefined {
    if (chat_id !== undefined) return this.holds("", chat_id)
    if (session_id === undefined || this.app.threads.get(session_id)) return session_id ?? HOME
    // The server keeps no thread nobody wrote in: its first message is one for a new thread again.
    return this.app.listed ? HOME : undefined
  }

  private keepOnDisk() {
    if (!this.restored || this.replaced) return
    const drafts = [...this.drafts].map(([key, { draft, chat_id, label }]): OnDisk => ({ draft, chat_id, session_id: key === HOME ? undefined : key, label }))
    const all = drafts.filter(({ draft }) => !isEmpty(draft))
    // Two for one chat: the older one waits in memory, and the disk has the box's.
    const names = new Set(all.map(nameOf))
    const up = this.history.filter(({ kept }) => kept).slice(-KEPT_ON_DISK)
    const forUp = up.map((entry): OnDisk => ({ draft: entry.draft, session_id: entry.session_id, up: (entry.id ??= crypto.randomUUID()), label: "" }))
    this.disk.keep([...all, ...this.waiting.filter((one) => !names.has(nameOf(one))), ...forUp])
  }

  /** The thread written to; `HOME` on the home screen. */
  private get key(): string {
    return this.app.session.info?.session_id ?? HOME
  }

  /** Where it writes, for the menus. */
  get place(): Place {
    const info = this.app.session.info
    if (info) return { session_id: info.session_id, cwd: info.cwd }
    const cwd = this.app.folders.current()
    return cwd === undefined ? {} : { cwd }
  }

  get draft(): Draft {
    return this.editing?.draft ?? this.recalled?.draft ?? this.drafts.get(this.key)?.draft ?? EMPTY
  }

  /** A message sent before is in the box, not changed: no menu opens on it. */
  get recalling(): boolean {
    return this.recalled !== undefined
  }

  /** The box takes nothing: what is in it is on its way. */
  get busy(): boolean {
    const { info, starting } = this.app.session
    return this.saving || starting !== undefined || (this.beginning && !info) || this.app.sends.clearing
  }

  /** Whether a menu may open on what is written: not where the text is no message being typed, nor `/` in a queued one, which is saved and not run. */
  get suggests(): boolean {
    if (this.busy || this.recalling || this.app.cardWaits) return false
    return !this.editing || query(this.draft.text) === undefined
  }

  /** The turn was cut (the server died), and Enter in the empty box goes on with it. */
  get goesOn(): boolean {
    const { session, sends } = this.app
    const going = this.goingOn?.session_id === session.info?.session_id && !(this.goingOn?.command && sends.shown().length === 0)
    return this.cut && !going && !this.app.cardWaits && !this.editing && this.picked === undefined && isEmpty(this.draft)
  }

  private get cut(): boolean {
    const info = this.app.session.info
    return info?.interrupted === true && !info.busy
  }

  /** The user wrote. An edit of what was given back is another message: it loses `sent`. */
  type(text: string, chips = this.draft.chips) {
    if (text === this.draft.text && chips === this.draft.chips) return
    if (!this.editing) this.picked = undefined
    this.said = undefined
    this.held = undefined
    const to = this.editing ? undefined : this.app.session.switching
    if (!to) this.ahead = undefined
    else if (!this.ahead || !same(this.ahead.to, to)) this.ahead = { to, key: this.key, own: this.own(), shown: this.draft }
    this.keep({ text, chips })
    this.watch.changed()
  }

  /**
   * `session` shows, and the user wrote since they asked for it: that is for
   * it. The draft of the thread they left is again what it was. Nothing
   * moves if they changed that too.
   */
  private bring(session: SessionInfo) {
    const { ahead } = this
    if (!ahead || !same(ahead.to, targetOf(session))) return
    const { text, chips } = this.own(ahead.key)
    const typed = insertedIn(ahead.shown.text, text)
    if (!typed) return
    const there = this.own(session.session_id)
    const added = chips.filter((chip) => !ahead.shown.chips.includes(chip))
    // Two with one mark would be taken for each other.
    if (added.some(({ mark }) => there.chips.some((chip) => chip.mark === mark))) return
    this.keepFor(ahead.key, ahead.own)
    this.keepFor(session.session_id, { text: there.text + typed, chips: [...there.chips, ...added] })
  }

  /** Puts `draft` in the box in place of what is there. */
  put(draft: Draft) {
    this.keep(draft)
    this.puts++
    this.watch.changed()
  }

  private keep(draft: Draft) {
    this.recalled = undefined
    if (this.editing) this.editing = { ...this.editing, draft }
    else this.keepFor(this.key, draft)
  }

  private keepFor(key: string, draft: Draft) {
    // A blank one too: the box must not lose a space the user typed.
    if (draft.text === "") return void this.drafts.delete(key)
    const info = key === this.app.session.info?.session_id ? this.app.session.info : this.app.threads.get(key)
    this.drafts.set(key, { draft, chat_id: info?.chat_id, label: info ? label(info) : "" })
  }

  /** The draft of thread `key` itself, under a message recalled or edited. */
  private own(key = this.key): Draft {
    return this.drafts.get(key)?.draft ?? EMPTY
  }

  /**
   * Enter: saves the queued message being edited, starts a thread on the
   * home screen, or sends. What cannot go stays in the box, with why. Empty,
   * it goes on with a turn that was cut. `steer` (ctrl+Enter): what is sent
   * goes into the running turn, or first after it; it answers no card.
   */
  async enter(steer = false): Promise<void> {
    if (this.busy) return
    if (this.editing) return this.save(this.editing)
    if (isEmpty(this.draft)) {
      if (this.goesOn) this.send({ text: "continue", chips: [] }, steer)
      else if (steer && this.app.cardWaits) this.say("Nothing to steer: type the message first, or answer the card", "warn")
      return
    }
    if (this.app.asks.picks.length > 0) return this.say(TRUST_FIRST, "warn")
    if (!this.app.session.info) {
      this.beginning = true
      this.watch.changed()
      const begun = await this.begin(this.draft)
      this.beginning = false
      this.watch.changed()
      if (!begun) return
    }
    this.send(this.draft, steer)
  }

  private send(draft: Draft, steer: boolean) {
    const { app, cut } = this
    this.hush()
    if (!app.sends.send(draft, steer)) return this.hold()
    const session_id = this.key
    if (cut) this.goingOn = { session_id, command: draft.text.startsWith("/") }
    // One that was kept because it had not gone is a sent message now.
    const { from } = this
    if (from?.kept && from.draft.text === draft.text && from.draft.chips === draft.chips) this.history = this.history.filter((entry) => entry !== from)
    const { sent: _, ...own } = draft
    this.remember({ draft: own, kept: false, session_id })
    this.put(EMPTY)
  }

  /**
   * Enter while nothing can go. The thread shown is on its way back: what is
   * in the box goes then, by itself. Not one that may have gone already
   * (`sent`): the chat may come back in another thread, which does not know
   * it. Nor once the app gave up on the link: it may be long until the next.
   */
  private hold() {
    const { sends, session, status } = this.app
    const why = sends.blocked()
    // Too large, or meant for the thread that opens: `sends` said it.
    if (why === undefined || session.switching) return
    // It never can go there.
    if (why === READ_ONLY) return this.say(why, "warn")
    const goes = session.info !== undefined && status !== "gone" && this.draft.sent === undefined
    this.held = { draft: this.draft, goes }
    if (goes) this.say(why.replace(": send once", ": this goes once"), "warn")
  }

  /** The link or the thread changed: sends what is held once it can go, or says that it did not. */
  private release() {
    const { held } = this
    if (!held) return
    const { sends, status } = this.app
    const why = sends.blocked()
    if (why !== undefined) {
      if (!held.goes || status !== "gone") return
      held.goes = false
      return this.say(why, "warn")
    }
    this.held = undefined
    // Something else is in the box now.
    if (this.draft !== held.draft) return
    if (held.goes && !this.busy) return void this.enter()
    this.say("Your message was not sent: Enter sends it", "warn")
  }

  /** Starts a thread in the folder chosen, for the home screen's `draft`. False, the draft still there, if none came or the user should look first. */
  private async begin(draft: Draft): Promise<boolean> {
    const { app } = this
    const why = app.sends.blocked()
    const cwd = app.folders.current()
    if (why !== undefined || cwd === undefined) {
      this.say(why ?? "Choose a folder first", "warn")
      this.hold()
      return false
    }
    // Not a word more is waited for with any other text: what is opened next would be overtaken.
    const { text } = messageOf(draft)
    if (text.startsWith("/") && (await this.commandAtHome(draft, text, cwd))) return false
    if (!(await this.cleared(cwd))) return false
    if (!(await this.startIn(cwd, draft))) return false
    // By the user's own config.toml or Claude's settings, and the home screen could not know: nothing runs before they saw it.
    const { mode, may_bypass } = app.session.info ?? {}
    if (mode === "bypassPermissions" || may_bypass) {
      const runs = mode === "bypassPermissions" ? "New threads run everything here without asking you (bypass permissions)" : "Claude's own settings may run everything here without asking you (bypass permissions)"
      this.say(`${runs}. Enter again sends your message`, "warn")
      return false
    }
    return true
  }

  /** Whether a thread may start in `cwd`: not before the server said whether the user must trust it first, and they answered. */
  private async cleared(cwd: string): Promise<boolean> {
    const { app } = this
    await app.meet(cwd)
    // Meanwhile the user went elsewhere, or the link dropped.
    if (app.session.info) return false
    const why = app.sends.blocked() ?? (app.asks.picks.length > 0 ? TRUST_FIRST : undefined)
    if (why !== undefined) this.say(why, "warn")
    return why === undefined
  }

  /** Starts a thread in `cwd` and takes there what is written: `draft`, or what it became since. False if none came: the reason is in `session.problem`, or it was overtaken. */
  private async startIn(cwd: string, draft: Draft): Promise<boolean> {
    const from = this.key
    if (!(await this.app.session.startNew(cwd))) return false
    // Read again: a picture may have come into it since.
    const now = this.own(from)
    this.drafts.delete(from)
    this.put(isEmpty(now) ? draft : now)
    return true
  }

  /**
   * Starts the home screen's thread before its first message, for what only
   * a thread has (its models); or one in `cwd` in place of the thread shown,
   * in which nothing was said, with the model and the effort chosen there.
   * False if none came.
   */
  async startEarly(cwd = this.app.folders.current()): Promise<boolean> {
    const { app } = this
    const { info } = app.session
    if (this.busy || (info && !app.session.unsaid)) return false
    const why = app.status === "connected" ? undefined : "H7 is not connected"
    if (why !== undefined || cwd === undefined) {
      this.say(why ?? "Choose a folder first", "warn")
      return false
    }
    this.beginning = true
    this.watch.changed()
    const begun = await this.startIn(cwd, this.own())
    this.beginning = false
    this.watch.changed()
    const now = app.session.info
    // The thread that stays is still in its own folder.
    if (!begun && info && now === info) app.folders.choose(info.cwd)
    if (!begun || !now) return false
    const chosen = info && app.link.catalog?.selection(info.session_id)
    if (chosen && app.link.select && (info.model !== now.model || info.effort !== now.effort)) {
      const { provider, model, options } = chosen
      try {
        await app.link.select(now.session_id, { provider, model, options: options.effort ? { effort: options.effort } : {} })
      } catch (error) {
        app.tells.tell(`Could not keep the model: ${(error as Error).message}`, "warn")
      }
    }
    return true
  }

  /** H7's own commands need a thread, and there is none yet: but `/resume`, it says so and the words stay. False for a message to send. */
  private async commandAtHome(draft: Draft, text: string, cwd: string): Promise<boolean> {
    const { app } = this
    if (!app.commands.of({ cwd })) await app.commands.load({ cwd })
    // Meanwhile the user went elsewhere, or a picture came into it.
    if (app.session.info || app.session.opening || app.status !== "connected" || this.draft !== draft) return true
    // Never in a folder that is not the one on the screen.
    if (app.folders.current() !== cwd) {
      this.say("The folder is another one now: Enter again starts the thread there", "warn")
      return true
    }
    const commands = app.commands.of({ cwd })
    if (!commands) {
      this.say(`Could not list the commands: ${app.commands.problem ?? "try again"}`, "error")
      return true
    }
    const route = routeOf(text, commands, true, app.commands.here)
    if (route.kind === "send") return false
    if (route.kind === "refused") this.say(route.why, "warn")
    else {
      if (route.own === undefined) app.pickChat?.()
      else if (!(await this.runs(route.name, route.args, cwd))) return true
      this.remember({ draft, kept: false })
      if (this.draft === draft) this.put(EMPTY)
    }
    return true
  }

  /** Runs a plugin's command without a thread. False if it did not: the words stay. */
  private async runs(name: string, args: string, cwd: string): Promise<boolean> {
    try {
      const { handled } = await this.app.link.request({ type: "command.run", cwd, name, args })
      if (!handled) this.say(`No plugin has /${name} any more`, "error")
      return handled
    } catch (error) {
      this.say(`/${name} failed: ${(error as Error).message}`, "error")
      return false
    }
  }

  /** Puts `entry` among what Up brings back. */
  private remember(entry: Entry) {
    if (isEmpty(entry.draft)) return
    this.history = [...this.history, entry]
    const sent = this.history.filter((one) => !one.kept)
    const old = new Set(sent.slice(0, Math.max(0, sent.length - HISTORY)))
    const bare = new Set(sent.slice(0, Math.max(0, sent.length - WITH_PICTURES)))
    this.history = this.history.filter((one) => !old.has(one))
    for (const one of this.history) {
      if (!bare.has(one) || one === this.recalled || !one.draft.chips.some((chip) => chip.kind === "image")) continue
      one.draft = { ...one.draft, chips: one.draft.chips.filter((chip) => chip.kind !== "image") }
      one.bare = true
    }
  }

  /** Shows the message `step` places on in the history; past the newest, the empty box. False if there is none to show. */
  private recall(step: 1 | -1): boolean {
    if (this.history.length === 0) return false
    const at = this.recalled ? this.history.indexOf(this.recalled) : this.history.length
    const next = Math.max(0, (at < 0 ? this.history.length : at) + step)
    this.recalled = this.from = this.history[next]
    this.said = undefined
    this.puts++
    this.watch.changed()
    return true
  }

  /** Up on the first line: the last queued message, else what was sent before. False when it is not the composer's: the caret moves. */
  up(): boolean {
    if (this.busy || this.editing) return false
    if (this.recalled) return this.recall(-1)
    if (this.draft.text !== "") return false
    const queue = this.app.sends.queue()
    if (queue.length === 0) return this.recall(-1)
    this.pick(queue.length - 1)
    return true
  }

  /** Down on the last line, the same: on from a message sent before. */
  down(): boolean {
    return !this.busy && this.recalled !== undefined && this.recall(1)
  }

  private pick(at: number) {
    this.pickedAt = at
    this.picked = this.app.sends.queue()[at]?.id
    this.watch.changed()
  }

  /** Off the queue, back in the box. */
  private unpick() {
    this.picked = undefined
    this.watch.changed()
  }

  /**
   * Keys while a queued message is picked: Up and Down choose (Up past the
   * first goes on to what was sent before, Down past the last back to the
   * box), Enter edits, `s` sends it now, plain Delete takes it out, shift
   * with Up or Down moves it, Esc leaves. False for a key that is not the
   * queue's: the pick ends and the box takes it.
   */
  queueKey(press: Press): boolean {
    if (this.picked === undefined || this.editing) return false
    const queue = this.app.sends.queue()
    const at = queue.findIndex((item) => item.id === this.picked)
    const item = queue[at]
    // A modifier alone is the start of another key.
    if (["Shift", "Control", "Alt", "Meta"].includes(press.key)) return true
    const plain = !press.ctrlKey && !press.altKey && !press.metaKey
    if (!item || !plain || this.draft.text !== "") {
      this.unpick()
      return false
    }
    const { key, shiftKey } = press
    if (key === "ArrowUp" && shiftKey) {
      if (at > 0) void this.app.sends.move(item, at - 1)
    } else if (key === "ArrowDown" && shiftKey) {
      if (at < queue.length - 1) void this.app.sends.move(item, at + 1)
    } else if (key === "ArrowUp") {
      if (at > 0) this.pick(at - 1)
      else {
        this.unpick()
        this.recall(-1)
      }
    } else if (key === "ArrowDown") {
      if (at < queue.length - 1) this.pick(at + 1)
      else this.unpick()
    } else if (key === "Enter" && !shiftKey) void this.edit(item)
    else if (key === "Delete" && !shiftKey) void this.withdraw(item)
    else if (key === "s") {
      this.unpick()
      void this.app.sends.sendNow(item)
    } else if (key === "Escape") this.unpick()
    else {
      this.unpick()
      return false
    }
    return true
  }

  /** Takes `item` out of the queue. If the keys are on it they go to the one that takes its place. */
  async withdraw(item: Queued): Promise<void> {
    this.taking = item.id
    if ((await this.app.sends.withdraw(item)) !== "done" && this.taking === item.id) this.taking = undefined
  }

  /**
   * Esc: leaves the edit or the queue, else stops the turn. False when there
   * is nothing to leave or stop. An idle thread's goes to the server all the
   * same: it cancels a wait to resume after a usage limit ("esc cancels"),
   * which the window cannot see.
   */
  escape(): boolean {
    const { session, sends } = this.app
    if (this.saving) return true
    if (this.editing) this.leaveQueue()
    else if (this.picked !== undefined) this.unpick()
    // It stays in the box and does not go by itself.
    else if (this.held?.goes) this.hush()
    // The card says what Esc does to it.
    else if (session.info && !this.app.cardWaits) {
      sends.stop()
      return session.info.busy
    } else return false
    return true
  }

  /** Puts a queued message in the box to change it. */
  async edit(item: Queued): Promise<void> {
    if (this.busy) return
    const { key, picked, editing } = this
    const whole = await this.app.sends.whole(item)
    // Meanwhile the user went elsewhere or on, or the message went.
    if (!whole || key !== this.key || picked !== this.picked || editing?.item.id !== this.editing?.item.id || this.busy) return
    if (!this.app.sends.queue().some((one) => one.id === item.id)) return this.say(NO_LONGER_QUEUED, "warn")
    this.keepEdit()
    this.recalled = undefined
    this.over = false
    this.editing = { item: whole, draft: { text: whole.text, chips: [] } }
    this.picked = item.id
    this.said = undefined
    this.puts++
    this.calls++
    this.watch.changed()
  }

  /** Saves the queued message being edited, in its place. Not saved, the text stays in the box. */
  private async save(editing: { readonly item: Queued; readonly draft: Draft }): Promise<void> {
    const { sends } = this.app
    const { text, pictures } = messageOf(editing.draft)
    if (text.trim() === "") return this.say("Nothing is left of that message: Esc keeps it as it was", "warn")
    if (pictures.length > 0) return this.say("A queued message keeps its own images: remove the new ones to save", "warn")
    this.saving = true
    this.hush()
    this.watch.changed()
    const changed = await sends.edit(editing.item, text)
    this.saving = false
    // It may be over already: the message went, or another thread shows.
    if (this.editing?.item.id === editing.item.id) {
      if (changed === "done") this.leaveQueue()
      else if (changed === "gone") this.editGone()
      else if (changed === "stale") {
        this.over = true
        this.follow()
        this.say("Another window changed that message first: Enter again saves yours over it", "warn")
      }
    }
    this.watch.changed()
  }

  /** Back from the queue to the thread's own draft: a change not saved is dropped. */
  leaveQueue() {
    this.editing = undefined
    this.picked = undefined
    this.over = false
    this.puts++
    this.watch.changed()
  }

  /** The user goes on to something else: what was changed of the message being edited is kept for Up. */
  private keepEdit() {
    const { editing } = this
    if (editing && editing.draft.text !== editing.item.text) this.remember({ draft: editing.draft, kept: true })
  }

  /** The message being edited was sent or taken out: its text stays in the box, as an ordinary draft. */
  private editGone() {
    const { editing } = this
    if (!editing) return
    this.editing = undefined
    this.picked = undefined
    this.over = false
    const own = this.own()
    if (isEmpty(own)) {
      this.keep(editing.draft)
      this.say(`${NO_LONGER_QUEUED}: your text stays in the composer`, "warn")
    } else if (editing.draft.text === editing.item.text) {
      // Nothing was changed: what waited under it comes back.
      this.puts++
      this.say(NO_LONGER_QUEUED, "warn")
    } else {
      this.remember({ draft: own, kept: true })
      this.keep(editing.draft)
      this.say(`${NO_LONGER_QUEUED}: your text stays in the composer. What you wrote before it: ${UP_BRINGS_IT}`, "warn")
    }
  }

  /** After the thread's record or the link changed. */
  private follow() {
    const { app, editing } = this
    if (this.passing && app.sends.blocked() === undefined) this.unsay()
    this.release()
    if (!app.session.info) return
    // The turn the message went for began: the next one cut is another.
    if (app.session.info.busy && this.goingOn?.session_id === app.session.info.session_id) this.goingOn = undefined
    const queue = app.sends.queue()
    if (editing) {
      const now = queue.find((item) => item.id === editing.item.id)
      if (!now) return this.saving ? undefined : this.editGone()
      if (this.over && now.rev !== editing.item.rev) {
        this.over = false
        this.editing = { ...editing, item: now }
      }
      return
    }
    if (this.picked === undefined) return
    const at = queue.findIndex((item) => item.id === this.picked)
    if (at >= 0) {
      this.pickedAt = at
      return
    }
    // Taken out here, the next one is picked. Gone otherwise, none is: no key acts on a message the user did not pick.
    const next = this.taking === this.picked ? queue[Math.min(this.pickedAt, queue.length - 1)]?.id : undefined
    this.taking = undefined
    this.picked = next
    this.watch.changed()
  }

  /**
   * A message did not go: back into its thread's box, or, when that holds
   * another or is gone, for Up to bring back. Then it says so and is false.
   */
  giveBack({ session, draft, gone }: Unsent): boolean {
    const { session_id, chat_id } = session
    // It is in the box again, or kept: not also among those sent.
    const sent = this.history.filter((entry) => !entry.kept && entry.session_id === session_id && entry.draft.text === draft.text)
    const was = sent.findLast((entry) => entry.draft.chips === draft.chips) ?? sent.findLast((entry) => entry.bare)
    if (was) this.history = this.history.filter((entry) => entry !== was)
    if (this.goingOn?.session_id === session_id) this.goingOn = undefined

    const to = this.holds(session_id, chat_id) ?? (gone ? undefined : session_id)
    const back = to !== undefined && isEmpty(this.own(to))
    if (back) {
      this.keepFor(to, draft)
      if (this.key === to) {
        // A message only recalled is in the history still.
        this.recalled = undefined
        if (!this.editing) this.puts++
      }
    } else {
      this.remember({ draft, kept: true })
      this.say(to === undefined ? closed(label(session)) : `A message to ${label(session)} was not sent: its input holds another. ${UP_BRINGS_IT}`, "error", true)
    }
    this.watch.changed()
    return back
  }

  /** The message sent under `id` did go, though it was given back: takes it out again. */
  arrived(id: string) {
    for (const [key, { draft }] of this.drafts) {
      if (draft.sent?.id !== id) continue
      this.drafts.delete(key)
      this.remember({ draft: { text: draft.text, chips: draft.chips }, kept: false, session_id: draft.sent.session_id })
      if (key === this.key && !this.editing) this.puts++
      this.watch.changed()
    }
    for (const entry of this.history) {
      if (entry.draft.sent?.id !== id) continue
      const { sent, ...own } = entry.draft
      entry.draft = own
      entry.kept = false
      entry.session_id = sent.session_id
      this.watch.changed()
    }
  }

  /** The thread that is `id` now, or has its chat. */
  private holds(id: string, chat_id: string | undefined): string | undefined {
    const { session, threads } = this.app
    if (session.info?.session_id === id || threads.get(id)) return id
    if (chat_id === undefined) return undefined
    const has = (info: SessionInfo) => info.chat_id === chat_id || info.aliases?.includes(chat_id)
    return (session.info && has(session.info) ? session.info : threads.sessions.find(has))?.session_id
  }

  /**
   * Says `text` over the composer, until the user writes or something else is
   * said; also until another thread shows, unless it holds `anywhere`.
   */
  say(text: string, level: Level = "info", anywhere = false) {
    this.said = { text, level }
    this.anywhere = anywhere
    this.passing = PASSING.test(text) && this.app.sends.blocked() !== undefined
    this.watch.changed()
  }

  /** The user goes to another thread, or home: what was said about this one goes. */
  leaves() {
    if (!this.anywhere) this.hush()
  }

  /** The text box takes the keys, once there is one. */
  focus() {
    this.calls++
    this.watch.changed()
  }

  /** Takes back what is said, and with it an Enter that waits. */
  hush() {
    this.held = undefined
    this.unsay()
  }

  private unsay() {
    this.passing = false
    if (!this.said) return
    this.said = undefined
    this.watch.changed()
  }

  /**
   * A thread shows, or the home screen (none). `before`: the same chat, as
   * it was before a drop; in another thread after a restart, so its draft
   * moves there. Without one the user went elsewhere, and leaves the queue.
   */
  shows(session: SessionInfo | undefined, before?: SessionInfo) {
    // A "continue" may not have gone: Enter on an empty input sends it again.
    this.goingOn = undefined
    this.taking = undefined
    if (session && before) {
      if (before.session_id !== session.session_id) {
        // Its queue is another one, where the same id may be another message.
        this.editGone()
        this.picked = undefined
        this.move(before.session_id, session.session_id)
      }
    } else {
      if (session) this.bring(session)
      this.keepEdit()
      this.editing = undefined
      this.picked = undefined
      this.over = false
      this.recalled = undefined
      this.held = undefined
    }
    // It was closed, or could not be opened again: `problem` says so.
    const left = this.on
    this.on = session?.session_id
    if (left !== undefined && left !== this.on) {
      const over = !session && this.app.session.problem !== undefined && !this.app.threads.get(left)
      if (over || this.went === left) this.move(left)
    }
    this.went = undefined
    this.ahead = undefined
    this.puts++
    this.settle()
    this.watch.changed()
  }

  /** Thread `from` went: its draft goes to `to`, which has its chat now, or to what Up brings back. */
  private move(from: string, to = this.holds(from, this.drafts.get(from)?.chat_id)) {
    const kept = this.drafts.get(from)
    this.drafts.delete(from)
    if (!kept || isEmpty(kept.draft)) return
    if (to !== undefined && isEmpty(this.own(to))) this.keepFor(to, kept.draft)
    else {
      this.remember({ draft: kept.draft, kept: true })
      this.say(to === undefined ? closed(kept.label) : `A message to ${kept.label} was not sent: its input holds another. ${UP_BRINGS_IT}`, "error", true)
    }
    this.watch.changed()
  }

  /** The thread list changed: the draft of a thread that went goes to the thread that has its chat now, or to what Up brings back. */
  threadsChanged(message: SessionsChangedMessage) {
    for (const { session_id, chat_id } of message.sessions) {
      // Claude may resume a chat under another id.
      const kept = this.drafts.get(session_id)
      if (kept) this.drafts.set(session_id, { ...kept, chat_id: chat_id ?? kept.chat_id })
    }
    const listed = (id: string) => message.sessions.some((info) => info.session_id === id)
    const gone = (id: string) => id !== HOME && (message.removed?.includes(id) || (message.full === true && !listed(id)))
    const { key } = this
    this.complete ||= message.full === true
    // The thread shown may be opened again by its chat: `shows` moves its draft then, and what is still written in it.
    if (gone(key)) this.went = key
    else if (listed(key)) this.went = undefined
    for (const id of [...this.drafts.keys()]) if (id !== key && gone(id)) this.move(id)
    this.settle()
    this.keepOnDisk()
  }

  /** Takes the place of `old`, whose connection is gone for good: every draft stays. */
  takeOver(old: Composer) {
    for (const [key, kept] of old.drafts) this.drafts.set(key, kept)
    old.replaced = true
    this.restored = old.restored
    this.waiting = old.waiting
    this.disk = old.disk
    this.disk.failed = (why) => this.say(why, "warn", true)
    this.history = old.history
    this.recalled = old.recalled
    this.from = old.from
    this.editing = old.editing
    this.picked = old.picked
    this.pickedAt = old.pickedAt
    this.over = old.over
    this.on = old.on
    this.went = old.went
    this.held = old.held
    if (old.said && !old.passing) {
      this.said = old.said
      this.anywhere = old.anywhere
    }
    // The list came before this did.
    for (const id of this.complete ? [...this.drafts.keys(), this.key] : []) {
      if (id === HOME || this.app.threads.get(id)) continue
      if (id === this.key) this.went = id
      else this.move(id)
    }
    this.puts++
    this.watch.changed()
  }
}

/** What was put into `before`, at its end or elsewhere in one piece, to make it `after`; none if it was changed in another way. */
function insertedIn(before: string, after: string): string | undefined {
  if (after.startsWith(before)) return after.slice(before.length)
  const more = after.length - before.length
  if (more <= 0) return undefined
  let end = 0
  while (end < before.length && before.at(-1 - end) === after.at(-1 - end)) end++
  const at = before.length - end
  return after.startsWith(before.slice(0, at)) ? after.slice(at, at + more) : undefined
}

const closed = (name: string) => `A message for a closed thread (${name}) was not sent. ${UP_BRINGS_IT}`
