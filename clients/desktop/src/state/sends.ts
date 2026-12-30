// Messages on their way, from the composer to the transcript: each goes with
// a `send_id`, in the order written, and shows until the server's own row or
// its queue has it. One that did not go is given back to the composer. And
// what the user does to the queue and to the turn. It is the TUI's `submit`,
// `reconcile` and `unsent` (clients/tui/src/state/app.ts).

import { isStored, READ_ONLY } from "../connection/read_only"
import type { EventMessage, Results, SessionsChangedMessage } from "../connection/client"
import type { Command, Event, Queued, SessionInfo } from "../protocol"
import type { App } from "./app"
import { attachmentsOf, type Draft, type Message, messageOf, type Picture, tooBig } from "./attachments"
import { modeOf, parseCommand, routeOf } from "./complete"
import { pickAgent, pickModel } from "./models"
import { pluginOf } from "./surfaces"
import { label } from "./threads"
import { Watch } from "./watch"

/** A message the server has not shown yet. */
export interface Sending {
  /** Its `send_id`. */
  readonly id: string
  readonly session: SessionInfo
  readonly draft: Draft
  readonly message: Message
  /** `waiting`: for one before it, or for the command it may be; `asked`: no reply yet; `taken`: the server has it, and its own row is on its way. */
  readonly phase: "waiting" | "asked" | "taken"
}

/** A message that did not go, for the composer to put back. */
export interface Unsent {
  /** The thread it was for. */
  session: SessionInfo
  /** With `sent` in it when the server may have it. */
  draft: Draft
  /** That thread is closed: there is no composer of its own to go back to. */
  gone: boolean
}

/** How a change to the queue went. `stale`: another window changed the message first; `gone`: it was sent or taken out. */
export type Changed = "done" | "stale" | "gone" | "failed"

type Failure = Error & { code?: string }

/** A message until the last word on it is known: longer than its row shows, as one the server has may still come back. */
interface Followed {
  one: Sending
  /**
   * `sending`: the server has it and Claude not yet: if Claude stops first
   * it comes back. `accepted` and `queued`: it went, and only the
   * server's own row is waited for.
   */
  state: "waiting" | "asked" | "sending" | "accepted" | "queued"
  /** The server's row, or its queue, shows it: ours does not. */
  covered: boolean
  /** What was queued already when it went. */
  before: ReadonlySet<string>
  /** Its turn started; and that turn ended, so Claude had it; or Claude stopped. */
  started: boolean
  over: boolean
  stopped: boolean
  /** The thread's record when it was queued: a newer one lists it, unless it left the queue already. */
  rev: number
}

/** The most kept of the pictures sent, as base64: past it the oldest go. */
const KEPT_PICTURES = 48 * 1024 * 1024

/** The server could not start `claude`, as there is no such file (server/h7-claude/src/process.rs, `start_error`). */
const NO_PROGRAM = /^could not start .*\(os error [23]\)/

export class Sends {
  /** `all` or `picturesOf` changed. The queue is in the thread's record: `session.watch`. */
  readonly watch = new Watch()
  /** Those whose own row shows, oldest first, of every thread. */
  all: readonly Sending[] = []
  private followed: Followed[] = []
  /** The last send, until it has gone out: the next waits for it. */
  private before: Promise<void> = Promise.resolve()
  /** Threads the server said it has no more. */
  private closed = new Set<string>()
  /** The server said all its threads on this connection. */
  private complete = false
  /** Queued messages that are known to be one of ours, by thread. */
  private claimed = new Map<string, Set<string>>()
  /** The pictures of the messages sent, by their `send_id`, the latest last. */
  private pictures = new Map<string, readonly Picture[]>()
  /** The same by the transcript's row. */
  private rows = new WeakMap<object, readonly Picture[]>()
  /** A message with pictures whose row the transcript makes next, and the row before it. */
  private due: { pictures: readonly Picture[]; last: object | undefined } | undefined
  /** What took this one's place: replies that still come are for it. */
  private heir: Sends | undefined

  constructor(private readonly app: App) {}

  /** Those of the thread shown, for under its transcript. */
  shown(): readonly Sending[] {
    const id = this.app.session.info?.session_id
    return this.all.filter((one) => one.session.session_id === id)
  }

  /** The queue of the thread shown, first to go first. */
  queue(): readonly Queued[] {
    return this.app.session.info?.queued ?? []
  }

  /** The message before may be `/clear`, and its thread still shows: what is written next would go there, out of sight. */
  get clearing(): boolean {
    const id = this.app.session.info?.session_id
    return this.followed.some(({ one, state }) => state === "waiting" && one.session.session_id === id && parseCommand(one.message.text)?.name === "clear")
  }

  /** Why nothing can be sent now, if so: the words stay in the composer. */
  blocked(): string | undefined {
    const { info } = this.app.session
    return this.unready("send once it is back", "send once it is shown") ?? (info && isStored(info) ? READ_ONLY : undefined)
  }

  /** Why the server cannot be asked about the thread shown now, if so. */
  private unready(back: string, shown: string): string | undefined {
    const { status, session } = this.app
    if (status === "reconnecting") return `Reconnecting to h7-server: ${back}`
    if (status === "stopped") return `h7-server was stopped: ${back}`
    if (status === "gone") return `No connection to h7-server: ${back}`
    return session.unsettled ? `Opening the thread: ${shown}` : undefined
  }

  /**
   * Sends `draft` to the thread shown, or runs the command it is; while a
   * turn runs the server queues it. False, having said why, when it cannot
   * go: the caller keeps the draft. After true, one that fails comes back
   * by `composer.giveBack`, never before this returned. `steer`: into the
   * running turn if the server can, else first in the queue: it says which.
   */
  send(draft: Draft, steer = false): boolean {
    const { session, composer } = this.app
    const message = messageOf(draft)
    const why = this.blocked() ?? tooBig(message)
    if (why !== undefined || !session.info) {
      if (why !== undefined) composer.say(why, "warn")
      return false
    }
    // Given back and not changed: the server may have it, and says so.
    const kept = draft.sent?.session_id === session.info.session_id ? draft.sent.id : undefined
    const one: Sending = { id: kept ?? crypto.randomUUID(), session: session.info, draft, message, phase: "waiting" }
    const f: Followed = { one, state: "waiting", covered: false, before: new Set(), started: false, over: false, stopped: false, rev: 0 }
    this.followed.push(f)
    this.keepPictures(one)
    this.publish()
    this.before = this.go(f, this.before, steer)
    return true
  }

  /** The link is H7 0.6's: the page runs these commands itself. */
  private get on06(): boolean {
    return this.app.link.catalog !== undefined
  }

  /** Resolves once `f` is out, not once it is answered. It never rejects. */
  private async go(f: Followed, before: Promise<void>, steer: boolean): Promise<void> {
    await before
    const { link } = this.app
    const { id, session, message } = f.one
    const { session_id, cwd } = session
    const { text, pictures } = message
    try {
      if (this.closed.has(session_id)) throw new Error("it was closed")
      if (text.startsWith("/")) {
        const commands = await this.commandsOf(session)
        const route = routeOf(text, commands, false, this.app.commands.here)
        if (route.kind === "refused") throw new Error(route.why)
        if (route.kind === "run") {
          // The `chats` plugin's opens a thread nobody wrote in yet: here the first message makes it. A script's own is run.
          if (route.own === undefined && route.name === "clear" && commands.some(({ name, runs, detail }) => name === "clear" && runs && (this.on06 || /^chats[\\/]/.test(detail ?? "")))) {
            this.forget(f)
            if (this.app.session.info?.session_id === session_id) this.app.newThread(cwd)
            return
          }
          // On H7 0.6 no plugin has it: the page's own list of chats.
          if (this.on06 && route.name === "resume") {
            this.forget(f)
            if (this.app.session.info?.session_id === session_id) this.app.pickChat?.()
            return
          }
          if (route.own === undefined && route.name === "mode") {
            this.forget(f)
            // The button's own list and its ways: the plugin's has bypass mode too.
            if (this.app.session.info?.session_id !== session_id) return
            const mode = modeOf(route.args)
            if (mode) this.app.asks.setMode(mode)
            else this.app.modeAsked.changed()
            return
          }
          // On H7 0.6 no plugin has it either.
          if (this.on06 && route.own === undefined && route.name === "backend") {
            this.forget(f)
            if (this.app.session.info?.session_id === session_id) pickAgent(this.app)
            return
          }
          // Nor this: the name is typed over the chat.
          if (this.on06 && route.own === undefined && route.name === "rename" && route.args === "") {
            this.forget(f)
            if (this.app.session.info?.session_id === session_id) this.app.renameAsked.changed()
            return
          }
          if (route.own === undefined && route.name === "model" && route.args === "") {
            this.forget(f)
            // As the button does: the list is for the thread it was asked in.
            if (this.app.session.info?.session_id === session_id) void pickModel(this.app)
            return
          }
          this.app.surfaces.runs(route.name, session_id)
          const { handled } = await link.request({ type: "command.run", session_id, cwd, name: route.name, args: route.args })
          if (handled) return this.forget(f)
          // Turned off since it was listed: as words, `/wt rm old` would have Claude do it.
          if (route.own !== undefined) throw new Error(`${route.own} has no /${route.name} any more`)
          const plugin = pluginOf(route.name)
          if (plugin !== undefined) throw new Error(`the ${plugin} plugin is off`)
        }
      }
    } catch (error) {
      // Refused or failed, a command is never sent to Claude as words.
      return void this.failed(f, error as Failure, false)
    }
    f.before = new Set(this.queued(session_id).map((item) => item.id))
    this.become(f, "asked")
    const attachments = attachmentsOf(pictures)
    void link.request({ type: "session.send", session_id, text, ...(attachments.length > 0 ? { attachments } : {}), send_id: id, ...(steer ? { steer } : {}) }).then(
      (result) => this.answered(f, result),
      (error: Failure) => this.failed(f, error, true),
    )
  }

  /** The commands where `session` is. The app's list is the shown thread's: one the user left meanwhile has its own. */
  private async commandsOf({ session_id, cwd }: SessionInfo): Promise<readonly Command[]> {
    const { commands, session, link } = this.app
    const place = { session_id, cwd }
    if (session.info?.session_id === session_id) {
      if (!commands.of(place)) await commands.load(place)
      const list = commands.of(place)
      if (list) return list
      if (session.info?.session_id === session_id && commands.problem !== undefined) throw new Error(`Could not list the commands: ${commands.problem}`)
    }
    try {
      return (await link.request({ type: "commands.list", session_id, cwd })).commands
    } catch (error) {
      throw new Error(`Could not list the commands: ${(error as Error).message}`)
    }
  }

  /** The server's word on a message sent. */
  private answered(f: Followed, result: Results["session.send"]): void {
    if (this.heir) return this.heir.answered(f, result)
    const state = "state" in result ? result.state : "accepted"
    const again = "duplicate" in result && result.duplicate === true
    if (state === "unknown") {
      // It may never have reached Claude: sent again, it goes under a new id.
      const what = again ? "Sent already, but it" : "Claude stopped as it was sent: it"
      return this.giveBack(f, "new", `${what} may not have reached Claude: check the transcript before sending it again`, "warn")
    }
    if (again && state === "sending") {
      // If that send fails the server forgets the id; sent again, it says which.
      return this.giveBack(f, "same", "Still being sent: send it again to see whether it went", "warn")
    }
    if (again && state === "withdrawn") {
      // The id never goes any more, and Claude never had the words.
      return this.giveBack(f, "new", "It was taken out of the queue before it went: send it again if it should go", "warn")
    }
    if (again) this.app.composer.say(`Sent already: it is ${state}`)
    // One queued whose turn started before this reply is on its way as well.
    if (state === "sending" || (state === "queued" && f.started)) {
      if (f.stopped) return this.stoppedFirst(f)
      return f.over ? this.forget(f) : this.become(f, "sending")
    }
    // Nothing of it is still to come, or nobody sees it.
    if (again || f.covered || state === "withdrawn" || f.one.session.session_id !== this.app.session.info?.session_id) return this.forget(f)
    f.rev = this.app.session.info.rev ?? 0
    this.become(f, state === "queued" ? "queued" : "accepted")
    if (f.state === "queued") this.listed(this.app.session.info)
  }

  /** It did not go, or nobody knows (`asked`: the server may have it). */
  private async failed(f: Followed, error: Failure, asked: boolean): Promise<void> {
    const { app, heir } = this
    if (heir) return heir.failed(f, error, asked)
    const { session_id } = f.one.session
    if (error.code === "not_found" && app.status === "connected" && !this.closed.has(session_id)) {
      const listed = await app.link.request({ type: "sessions.list" }).catch(() => undefined)
      // Closed, and nobody said so: the window moves on too.
      if (listed && !listed.sessions.some((s) => s.session_id === session_id)) app.sessionsChanged({ type: "sessions_changed", sessions: [], removed: [session_id] })
      // The connection was replaced during the wait.
      const heir = this.takenBy()
      if (heir) return heir.failed(f, error, asked)
    }
    // Its turn started, so the server has it, whatever became of the reply: `opened` or its end says the rest.
    if (asked && f.started && !f.stopped && !this.closed.has(session_id)) return f.over ? this.forget(f) : this.become(f, "sending")
    // Else the system's words are all a new user gets.
    const missing = NO_PROGRAM.test(error.message) ? ". Is Claude Code installed? It is at claude.com/claude-code" : ""
    this.giveBack(f, asked ? "same" : "as it was", `Could not send${this.toOther(f)}: ${error.message}${missing}`, "error")
  }

  private takenBy(): Sends | undefined {
    return this.heir
  }

  /** Claude stopped before it had the message. */
  private stoppedFirst(f: Followed) {
    this.giveBack(f, "same", "Claude stopped before it had the message: send it again", "warn")
  }

  /**
   * Hands the message to the composer, and says why. `id`: sent again
   * unchanged it goes under the `same` one, so never twice, or a `new`
   * one; `as it was`: this time it never left.
   */
  private giveBack(f: Followed, id: "same" | "new" | "as it was", why: string, level: "warn" | "error") {
    if (!this.followed.includes(f)) return
    this.forget(f)
    const { composer } = this.app
    const { session, draft, id: sendId } = f.one
    const { sent, ...own } = draft
    const gone = this.closed.has(session.session_id)
    const keeps = id === "same" ? { session_id: session.session_id, id: sendId } : id === "as it was" ? sent : undefined
    const said = composer.said
    composer.giveBack({ session, gone, draft: gone || !keeps ? own : { ...own, sent: keeps } })
    // Where it went, if not into its box, is the composer's to say: both are told.
    const where = composer.said !== said ? composer.said?.text : undefined
    const elsewhere = where !== undefined || session.session_id !== this.app.session.info?.session_id
    composer.say(where ? `${why}${/[.!?]$/.test(why) ? "" : "."} ${where}` : why, level, elsewhere)
  }

  /** The thread it was for, where that is not the one shown. */
  private toOther({ one: { session } }: Followed): string {
    const { session_id } = session
    return session_id === this.app.session.info?.session_id ? "" : ` to ${label(this.app.threads.get(session_id) ?? session)}`
  }

  private become(f: Followed, state: Followed["state"]) {
    f.state = state
    f.one = { ...f.one, phase: state === "waiting" || state === "asked" ? state : "taken" }
    this.publish()
  }

  private forget(f: Followed) {
    this.followed = this.followed.filter((each) => each !== f)
    this.publish()
  }

  /** Tells what shows, if it is not what it was. */
  private publish() {
    const all = this.followed.filter((f) => !f.covered).map((f) => f.one)
    if (all.length === this.all.length && all.every((one, i) => one === this.all[i])) return
    this.all = all
    this.watch.changed()
  }

  /** The followed messages to thread `id`. */
  private of(id: string): Followed[] {
    return this.followed.filter((f) => f.one.session.session_id === id)
  }

  private queued(id: string): readonly Queued[] {
    const { session, threads } = this.app
    return (session.info?.session_id === id ? session.info : threads.get(id))?.queued ?? []
  }

  /** Puts `text` in the place of a queued message's; one the server changed since `item.rev` is left as it is. That it is `stale` or `gone` the composer says, which has the text. */
  edit(item: Queued, text: string): Promise<Changed> {
    return this.change(item, { kind: "edit", text })
  }

  /** Takes a message out of the queue. */
  withdraw(item: Queued): Promise<Changed> {
    return this.change(item, { kind: "withdraw" })
  }

  /** Moves a message to place `to`, 0 the first to go. */
  move(item: Queued, to: number): Promise<Changed> {
    return this.change(item, { kind: "move", to })
  }

  /** Sends a queued message next: at once if Claude is idle, into the turn if that waits for an answer, else right after it. */
  sendNow(item: Queued): Promise<Changed> {
    return this.change(item, { kind: "send_now" })
  }

  /** The whole text of a queued message, which its record may have cut; none, having said why, if it cannot be had. */
  async whole(item: Queued): Promise<Queued | undefined> {
    if (!item.cut) return item
    const session_id = this.changing()
    if (session_id === undefined) return undefined
    try {
      const result = await this.app.link.request({ type: "session.queue", session_id, item: item.id, rev: item.rev, op: { kind: "get" } })
      return "text" in result ? { ...item, cut: false, rev: result.rev!, text: result.text! } : undefined
    } catch (error) {
      this.unchanged(error as Failure)
      return undefined
    }
  }

  private async change(item: Queued, op: { kind: "edit"; text: string } | { kind: "withdraw" | "send_now" } | { kind: "move"; to: number }): Promise<Changed> {
    const session_id = this.changing()
    if (session_id === undefined) return "failed"
    try {
      await this.app.link.request({ type: "session.queue", session_id, item: item.id, rev: item.rev, op })
      return "done"
    } catch (error) {
      return this.unchanged(error as Failure, op.kind === "edit")
    }
  }

  /** The thread whose queue can be changed now; none, having said why. */
  private changing(): string | undefined {
    const why = this.unready("change the queue once it is back", "change the queue once it is shown")
    if (why !== undefined) this.app.composer.say(why, "warn")
    return why === undefined ? this.app.session.info?.session_id : undefined
  }

  /** The server refused a change to the queue: the message went, or another window changed it first. */
  private unchanged(error: Failure, edit = false): Changed {
    const { composer } = this.app
    if (error.code === "not_found") {
      if (!edit) composer.say("That message is no longer queued: it was sent or withdrawn", "warn")
      return "gone"
    }
    if (error.code === "bad_request") {
      if (!edit) composer.say("That message changed in another window: look again", "warn")
      return "stale"
    }
    composer.say(`Could not ${edit ? "save the queued message" : "change the queue"}: ${error.message}`, "error")
    return "failed"
  }

  /** Stops the turn; the server then holds the queue. */
  stop() {
    const { link, session, composer } = this.app
    if (!session.info) return
    // Another thread that opens does not hold it back: this one still runs.
    const why = session.switching && this.app.status === "connected" ? undefined : this.unready("stop it once it is back", "stop it once it is shown")
    if (why !== undefined) {
      // With nothing to stop there is nothing to say.
      if (session.info.busy) composer.say(why, "warn")
      return
    }
    link.request({ type: "session.interrupt", session_id: session.info.session_id }).catch((error: Error) => composer.say(`Could not stop it: ${error.message}`, "error"))
  }

  /** An event of any thread, before the transcript takes it: the server's own row takes the place of the message sent. */
  event({ session_id, event }: EventMessage) {
    this.due = undefined
    switch (event.kind) {
      case "user":
        if (event.send_id !== undefined) this.started(session_id, event.send_id)
        return
      case "session_updated":
        return this.listed(event.session)
      case "turn_ended":
        for (const f of this.of(session_id)) {
          if (f.state === "sending" || f.state === "accepted") this.forget(f)
          else if (f.state === "asked" && f.started) f.over = true
        }
        return
      case "ended":
        for (const f of this.of(session_id)) {
          if (f.state === "sending") this.stoppedFirst(f)
          else if (f.state === "accepted") this.forget(f)
          // No reply yet: that says what to do.
          else if (f.state === "asked") f.stopped = !f.over
        }
    }
  }

  /** The turn of message `id` starts: known by its id, never by its text, as another window's may be the same. */
  private started(session_id: string, id: string) {
    const { session } = this.app
    const pictures = this.pictures.get(id)
    if (pictures && session.info?.session_id === session_id) this.due = { pictures, last: session.page?.transcript.lastServer() }
    const f = this.followed.find((each) => each.one.id === id)
    if (!f) return this.wentAfterAll(id)
    f.started = true
    f.covered = true
    if (f.state === "accepted" || f.state === "queued") this.forget(f)
    else this.publish()
  }

  /** The same event once the transcript took it: its row gets the pictures that went with the message. */
  taken() {
    const { due } = this
    this.due = undefined
    const item = due && this.app.session.page?.transcript.lastServer()
    // None while the whole thread is on its way again.
    if (!item || item === due.last || item.kind !== "user") return
    this.rows.set(item, due.pictures)
    this.watch.changed()
  }

  /** Message `id` went: if it came back, its words leave the box, unless they were changed. */
  private wentAfterAll(id: string) {
    const { composer } = this.app
    const inBox = composer.draft.sent?.id === id
    composer.arrived(id)
    if (inBox) composer.say("That message had gone after all: it is in the chat")
  }

  /** A thread's newer record: its queue shows the messages that wait in it. */
  private listed({ session_id, rev = 0, queued = [] }: SessionInfo) {
    const followed = this.of(session_id).filter((f) => !f.covered && (f.state === "asked" || f.state === "queued"))
    const claimed = new Set([...(this.claimed.get(session_id) ?? [])].filter((id) => queued.some((item) => item.id === id)))
    for (const f of followed) {
      // The queue does not say who sent what: a new one with the same words.
      const item = queued.find((item) => !f.before.has(item.id) && !claimed.has(item.id) && sameWords(f.one.message.text, item))
      if (item) {
        claimed.add(item.id)
        f.covered = true
      }
      // Sent, taken out or changed already: the server has it anyway.
      if (f.state === "queued" && (item || rev > f.rev)) this.forget(f)
    }
    if (claimed.size > 0) this.claimed.set(session_id, claimed)
    else this.claimed.delete(session_id)
    this.publish()
  }

  /** The thread list changed: messages for a thread that went come back. */
  threadsChanged({ sessions, removed = [], full }: SessionsChangedMessage) {
    for (const id of removed) this.closed.add(id)
    this.complete ||= full === true
    if (full) for (const { one } of this.followed) this.closed.add(one.session.session_id)
    for (const info of sessions) {
      this.closed.delete(info.session_id)
      this.listed(info)
    }
    this.sweep()
  }

  /** No thread shows any more. */
  left() {
    this.sweep()
  }

  /** Follows no message further whose thread is not shown and went, nor waits for a row nobody sees. */
  private sweep() {
    const shown = this.app.session.info?.session_id
    for (const f of this.followed) {
      const { session_id } = f.one.session
      if (session_id === shown) continue
      if (f.state === "accepted" || f.state === "queued") this.forget(f)
      // One with no reply yet has it still to come.
      else if (f.state === "sending" && this.closed.has(session_id)) this.closedOn(f)
    }
  }

  /** The thread went with a message Claude may not have had. */
  private closedOn(f: Followed) {
    this.giveBack(f, "new", "A message on its way when its thread closed may not have reached Claude: check before sending it again", "warn")
  }

  /** A thread shows, from its whole transcript: what became of the messages on their way to it. `before`: the thread it takes the place of, as the same chat after a restart. */
  opened({ session_id }: SessionInfo, transcript: readonly Event[], before: SessionInfo | undefined) {
    // One missing from the list after a drop may still open.
    this.closed.delete(session_id)
    // An id is its thread's: in another one the message is a new one.
    if (before && before.session_id !== session_id) {
      // Its box is this one's now.
      this.closed.delete(before.session_id)
      for (const f of this.of(before.session_id)) {
        if (f.state === "sending") this.closedOn(f)
      }
    }
    /** Each message, and how its turn ended, if it did. In one pass: a thread may be very long. */
    const users: { id: string | undefined; end?: "turn_ended" | "ended" }[] = []
    let ended = 0
    for (const event of transcript) {
      if (event.kind === "user") users.push({ id: event.send_id })
      else if (event.kind === "turn_ended" || event.kind === "ended") {
        for (; ended < users.length; ended++) users[ended]!.end = event.kind
      }
    }
    for (const f of this.of(session_id)) {
      const user = users.find(({ id }) => id === f.one.id)
      const end = user?.end
      if (user) {
        f.covered = true
        f.started = true
      }
      if (f.state === "accepted" || f.state === "queued") this.forget(f)
      else if (f.state === "asked") {
        f.over ||= end === "turn_ended"
        f.stopped ||= end === "ended"
      } else if (f.state === "sending") {
        if (end === "turn_ended") this.forget(f)
        // Not there: a server that started again keeps no ids in it.
        else if (end === "ended" || !user) this.stoppedFirst(f)
      }
    }
    // One whose turn Claude stopped may come back all the same.
    for (const { id, end } of users) if (id !== undefined && end !== "ended") this.wentAfterAll(id)
    const items = this.app.session.page?.transcript.items.filter((item) => item.kind === "user") ?? []
    users.forEach(({ id }, i) => {
      const pictures = id === undefined ? undefined : this.pictures.get(id)
      if (pictures && items[i]) this.rows.set(items[i], pictures)
    })
    this.sweep()
    this.publish()
  }

  /** The pictures that went with the transcript's row `item`, if this window sent them: the server's rows have none. */
  picturesOf(item: object): readonly Picture[] {
    return this.rows.get(item) ?? NONE
  }

  private keepPictures({ id, message: { pictures } }: Sending) {
    if (pictures.length === 0) return
    this.pictures.delete(id)
    this.pictures.set(id, pictures)
    const size = (some: readonly Picture[]) => some.reduce((sum, { data }) => sum + data.length, 0)
    let all = [...this.pictures.values()].reduce((sum, some) => sum + size(some), 0)
    for (const [old, some] of this.pictures) {
      if (all <= KEPT_PICTURES || old === id) break
      this.pictures.delete(old)
      all -= size(some)
    }
  }

  /** Takes the place of `old`, whose connection is gone for good. */
  takeOver(old: Sends) {
    this.followed = old.followed
    // The list came before this did.
    const here = (id: string) => this.app.threads.get(id) !== undefined
    const lost = this.complete ? this.followed.map(({ one }) => one.session.session_id) : []
    this.closed = new Set([...old.closed, ...lost].filter((id) => !here(id)))
    this.claimed = old.claimed
    this.pictures = old.pictures
    this.rows = old.rows
    old.heir = this
    this.sweep()
    this.publish()
  }
}

const NONE: readonly Picture[] = []

/** Whether `item`, as a record lists it, is `text`: maybe only its start, and `/claude:name` without `claude:`. */
function sameWords(text: string, item: Queued): boolean {
  const same = (text: string) => (item.cut ? text.startsWith(item.text) : text === item.text)
  return same(text) || same(text.replace(/^\/claude:/, "/"))
}
