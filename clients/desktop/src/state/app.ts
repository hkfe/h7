// The window's state, apart from Solid: the link to h7-server, the plugin
// views, and the two parts that have a file each, the threads
// (./threads.ts) and the thread shown (./session.ts). It hears the link and
// hands each message to its part. How changes reach the page: ./watch.ts.

import type { SessionsChangedMessage, UiMessage, ViewMessage } from "../connection/client"
import type { ServerLink as Link } from "../connection/link"
import { type Native, tauriNative } from "../connection/native"
import type { SessionInfo } from "../protocol"
import { Views } from "../view/store"
import { Asks } from "./asks"
import { isEmpty } from "./attachments"
import { Commands, Complete } from "./complete"
import { Composer } from "./composer"
import { Facts } from "./facts"
import { Folders } from "./folders"
import type { Card } from "./cards"
import { ModelPicker } from "./models"
import { PluginUi } from "./plugin_ui"
import { Presence } from "./presence"
import { ServerControl } from "./server_control"
import { Settings } from "./settings"
import { Sends } from "./sends"
import { Session, targetOf } from "./session"
import { Surfaces } from "./surfaces"
import { Swarms } from "./swarms"
import { Tells } from "./tells"
import { folderOf, Threads } from "./threads"
import { Watch } from "./watch"

/**
 * The link as the window shows it. `reconnecting`: it dropped and a new one
 * is tried; `stopped`: the server was stopped on purpose, so the window
 * waits for one to appear; `gone`: none came back.
 */
export type LinkStatus = "connected" | "reconnecting" | "stopped" | "gone"

/**
 * The folder of the thread the smoke run opens: a page does not know the
 * home folder. It is a folder on every system (on Windows, the root of the
 * server's drive), and nothing ever runs in that thread.
 */
const SMOKE_FOLDER = "/"

/** The model the smoke run gives its thread; it is never asked anything. */
const SMOKE_MODEL = "opus"

/** What the first message of a new swarm starts with. */
const SWARM_START = "Use a swarm of agents to "

export class App {
  /** The link's status, reason, server version or protocol changed. */
  readonly watch = new Watch()
  /** A plugin view came, changed or went. Views change often, so apart from `watch`. */
  readonly viewsWatch = new Watch()
  readonly threads: Threads
  /** Which threads and chats are swarms. */
  readonly swarms = new Swarms()
  readonly session: Session
  /** What the user answers: approvals, questions, folder trust, and the mode. */
  readonly asks: Asks
  /** What is written, and what became of it. */
  readonly composer: Composer
  readonly sends: Sends
  readonly commands: Commands
  readonly complete: Complete
  /** Where a new thread starts. */
  readonly folders: Folders
  /** Shows the chat list; set by the window. */
  pickChat: (() => void) | undefined
  /** A thread a plugin asked to show before the server listed it (`/fork`). */
  private wanted: string | undefined
  /** What an earlier window left unsent was read from disk; before it, `newSwarm` waits: its words would take the place of a draft there. */
  private draftsRead = false
  private swarmWaits = false
  /** `/mode` alone: the list of modes at the foot opens. */
  readonly modeAsked = new Watch()
  /** `/rename` alone, or the sidebar's menu: the title over the chat becomes a field. */
  readonly renameAsked = new Watch()
  /** What the window says for a moment. */
  readonly tells = new Tells()
  /** What the chat shown used, the plan's limits, and the context for its next message (H7 0.6). */
  readonly facts: Facts
  /** The list of models and efforts, while it is open. */
  readonly models: ModelPicker
  /** The bundled plugins' floats and screens. */
  readonly surfaces: Surfaces
  /** What the plugins show, and the palette and words picked (H7 0.6). */
  readonly pluginUi: PluginUi
  /** Whether someone looks at this window, as the server is told. */
  readonly presence: Presence
  /** Stops the server, and says that an update waits. */
  readonly control: ServerControl
  /** H7's settings and its plugins' (H7 0.6). */
  readonly settings: Settings
  /** The asks the server was told are on the screen. */
  private readonly seen = new Set<string>()
  status: LinkStatus = "connected"
  /** Why the link is gone. */
  reason: string | undefined
  /** The server last connected to; kept while the link is down. */
  serverVersion = ""
  protocol = 0
  /** How often the link dropped. */
  private drops = 0
  /** The plugin views of the connection. */
  views = new Views()
  /** The folders the server was asked about on this connection (`meet`), and the last of them. */
  private met = new Map<string, Promise<void>>()
  private meets: string | undefined
  /** The server has answered for one of them: from here on it asks by itself on the way to another folder. */
  private loaded = false

  constructor(
    readonly link: Link,
    readonly native: Native = tauriNative,
    now: () => number = Date.now,
  ) {
    this.threads = new Threads(link, this.swarms)
    this.session = new Session(link, this.threads, now)
    this.session.watch.on(() => {
      const { info, agents } = this.session
      if (info && agents.length > 0) this.swarms.saw(info)
    })
    this.threads.watch.on(() => this.swarms.follow(this.threads.sessions))
    // It moves to another section.
    this.swarms.watch.on(() => this.threads.watch.changed())
    this.asks = new Asks(link, this.session, now)
    this.facts = new Facts(link, this.session, this.tells)
    this.folders = new Folders(this.threads, native)
    this.commands = new Commands(link)
    this.complete = new Complete(this.commands, native)
    this.sends = new Sends(this)
    this.composer = new Composer(this)
    this.session.onShown = (session, transcript, before) => {
      // First: what is said from here on is about the thread that shows.
      if (!before) this.composer.leaves()
      this.sends.opened(session, transcript, before)
      this.threads.reopened(session.session_id)
      // Also when the answer for the home screen's folder is still to come: the server may not have asked about this one then.
      if (!this.loaded) void this.meet(session.cwd)
      this.shows(session, before)
    }
    this.session.onLeft = () => {
      this.composer.leaves()
      this.sends.left()
      this.shows(undefined)
    }
    this.models = new ModelPicker(this)
    this.surfaces = new Surfaces(this)
    this.pluginUi = new PluginUi({ link: link.pluginUi, thread: () => this.session.info?.session_id, cardWaits: () => this.cardWaits })
    this.presence = new Presence(link, { now })
    this.control = new ServerControl(this)
    this.settings = new Settings(this)
    this.connected()
    link.onSessions((message) => this.sessionsChanged(message))
    link.onChats((message) => this.threads.chatChanged(message))
    link.onEvent((message) => {
      this.sends.event(message)
      this.session.event(message)
      this.sends.taken()
      this.pluginUi.followed()
    })
    link.onUi((message) => {
      this.session.ui(message)
      this.asks.ui(message)
      this.act(message)
    })
    link.onView((message) => this.view(message))
    link.onLost((stopped) => this.lost(stopped))
    link.onBack(() => void this.reconnected())
    link.onGone((error) => this.givenUp(error))
  }

  /** The threads the server holds, in the order they came. */
  get sessions(): SessionInfo[] {
    return this.threads.sessions
  }

  /** Whether the server answered `sessions.list` on this connection. */
  get listed(): boolean {
    return this.threads.listed
  }

  /** Whether a card waits for the user's answer, an approval, a question or a folder to trust: the keys are its, not the text box's. */
  get cardWaits(): boolean {
    return this.session.cards.length > 0 || this.asks.picks.length > 0 || this.asks.prompts.length > 0
  }

  /** Asks for the threads the server holds. */
  list(): Promise<void> {
    return this.threads.list()
  }

  /** Threads came, changed or went: said by the server, or found out by a request it refused. */
  sessionsChanged(message: SessionsChangedMessage) {
    this.threads.sessionsChanged(message)
    this.session.threadsChanged(message)
    this.sends.threadsChanged(message)
    this.composer.threadsChanged(message)
    if (this.wanted !== undefined) this.openThread(this.wanted)
  }

  /** Resolves once the catalog lists model `id` (H7 0.6); at once where there is no catalog. */
  private lists(id: string): Promise<void> {
    const { link } = this
    const has = () => link.catalog === undefined || link.catalog.models().some((model) => model.id === id)
    return new Promise((resolve) => {
      if (has()) return resolve()
      link.onCatalog?.(() => {
        if (has()) resolve()
      })
    })
  }

  /**
   * Puts the window on a new thread, for the smoke run only: opening the
   * app must not make chats. The status plugin draws only in a window on a
   * thread whose model is known, so this sets one: on H7 0.6 with
   * `catalog.select`, the thread's provider kept. The server keeps no
   * thread nobody wrote in: this one ends with the window.
   */
  async openForSmoke() {
    const { link } = this
    const { session } = await link.request({ type: "session.open", cwd: SMOKE_FOLDER })
    // A server just started asks its agents for their models first.
    await this.lists(SMOKE_MODEL)
    if (link.select) await link.select(session.session_id, { model: SMOKE_MODEL, options: {} })
    else await link.request({ type: "session.set_model", session_id: session.session_id, model: SMOKE_MODEL })
    // Shown as the user would see it: the page is checked too, not only the link.
    // Only a thread in the list opens, and the list may come after the reply.
    await this.list()
    await this.session.open({ session_id: session.session_id, cwd: SMOKE_FOLDER, title: "" })
    if (this.session.problem) throw new Error(this.session.problem)
  }

  /**
   * Has the server say what it says of `cwd` before a thread runs there:
   * whether to trust it, if it has settings of its own. The TUI asks so as
   * it starts (`loadUi`); by itself the server asks only on the way from
   * one folder to another. Once for each folder and connection, unless its
   * question was left without an answer. It never rejects.
   */
  meet(cwd: string): Promise<void> {
    for (const left of this.asks.leave(cwd)) this.met.delete(folderOf(left))
    const folder = folderOf(cwd)
    this.meets = folder
    const met = this.met.get(folder) ?? this.load(cwd, folder)
    this.met.set(folder, met)
    return met
  }

  private async load(cwd: string, folder: string): Promise<void> {
    const { met } = this
    try {
      const { pieces } = await this.link.request({ type: "ui.load", cwd })
      if (met !== this.met) return
      this.loaded = true
      // Another folder was chosen meanwhile: this one is asked about when it is chosen again.
      const left = this.meets !== folder
      if (left) met.delete(folder)
      for (const { ui_id, piece } of pieces) {
        const message: UiMessage = { type: "ui", ui_id, piece }
        this.session.ui(message)
        if (!left) this.asks.ui(message)
      }
    } catch {
      // An older server, or a folder it does not know yet: the first message asks again.
      met.delete(folder)
    }
  }

  /** The home screen, to write the first message of a new thread in `cwd`; none: in the folder of the thread shown. */
  newThread(cwd = this.session.info?.cwd) {
    if (cwd !== undefined) this.folders.choose(cwd)
    this.session.home()
    this.composer.focus()
  }

  /** A new thread with the first words for a swarm in its box, for the user to go on; what is written there already stays. */
  newSwarm() {
    this.newThread()
    this.swarmWaits = !this.draftsRead
    if (this.draftsRead) this.startSwarm()
  }

  private startSwarm() {
    this.swarmWaits = false
    const { draft } = this.composer
    if (isEmpty(draft)) this.composer.put({ text: SWARM_START, chips: [] })
    else if (!draft.text.startsWith(SWARM_START)) this.tells.tell("Your unsent message is still in the box")
  }

  /** Takes the place of `old`, whose connection is gone for good: its thread shows again after `enter`, and nothing written is lost. */
  takeOver(old: App) {
    old.pluginUi.close()
    this.swarms.takeOver(old.swarms)
    this.draftsRead = old.draftsRead
    this.swarmWaits = old.swarmWaits
    this.session.takeOver(old.session)
    this.asks.takeOver(old.asks)
    this.folders.takeOver(old.folders)
    this.composer.takeOver(old.composer)
    // After it: a message that turns out lost goes to a composer that has the drafts.
    this.sends.takeOver(old.sends)
  }

  /** The thread shown is another: its own draft and commands. */
  private shows(session: SessionInfo | undefined, before?: SessionInfo) {
    // The user went elsewhere: one listed only now does not take the window there.
    this.wanted = undefined
    this.swarmWaits = false
    this.commands.clear()
    this.complete.close()
    this.composer.shows(session, before)
  }

  /** What a command of H7's does in the window: `/clear`, `/resume`, `/fork`, and what one says. */
  private act({ session_id, piece }: UiMessage) {
    if (piece.kind !== "action" || (session_id !== undefined && session_id !== this.session.info?.session_id)) return
    const { arg } = piece
    switch (piece.name) {
      case "toast":
        return void (arg && this.tells.toast(arg))
      case "clear_screen":
        return this.newThread()
      case "resume":
        return this.pickChat?.()
      case "open_session":
        return void (arg && this.openThread(arg))
      case "compose": {
        // What the user writes by now is not replaced.
        const text = arg?.trim() ?? ""
        if (text === "") return
        if (isEmpty(this.composer.draft) && !this.composer.editing) this.composer.put({ text, chips: [] })
        else this.tells.tell("A plugin's text did not go into the box, as something is written there", "warn")
        return
      }
      // `open_chat` and `open_agent` are asked for only by plugins' views that do not show here; `help` and `quit` are the terminal's.
    }
  }

  /** Shows thread `id`, once the server has listed it. */
  private openThread(id: string) {
    const info = this.threads.get(id)
    this.wanted = info ? undefined : id
    if (info) void this.session.open(targetOf(info))
  }

  /**
   * The card of `card` is on the screen: tells the server, once, so that no
   * notification calls for what the user looks at. Questions too, unlike the
   * TUI: they take longer to read.
   */
  cardShown({ requestId: request_id }: Card) {
    const session_id = this.session.info?.session_id
    if (session_id === undefined || !this.link.caps.includes("approvals.seen")) return
    const key = `${session_id}\n${request_id}`
    if (this.seen.has(key)) return
    // Kept small: what no longer waits is not shown again.
    if (this.seen.size > 256) this.seen.clear()
    this.seen.add(key)
    // Not told after all: it may be when the card is next looked at.
    this.link.request({ type: "session.seen", session_id, request_id }).catch(() => this.seen.delete(key))
  }

  /** Takes over what the new connection says of its server. */
  private connected() {
    this.serverVersion = this.link.serverVersion
    this.protocol = this.link.protocol
    this.presence.connected()
  }

  /** The connection dropped: the window says so and waits for it to come back; `stopped`: on purpose. */
  private lost(stopped: boolean) {
    this.drops++
    this.status = stopped ? "stopped" : "reconnecting"
    // The views were the connection's: the next one mounts its own.
    this.views.clear()
    this.surfaces.lost()
    this.threads.lost()
    this.session.lost()
    this.asks.lost()
    this.seen.clear()
    this.commands.clear()
    this.met = new Map()
    this.loaded = false
    this.wanted = undefined
    this.viewsWatch.changed()
    this.watch.changed()
  }

  /** The connection is back: the same server, or a new one after a restart. */
  private async reconnected() {
    this.status = "connected"
    this.control.back()
    this.connected()
    this.watch.changed()
    await this.enter()
  }

  /** Lists the threads of a new connection, then opens the one to show, if there is one. */
  async enter() {
    const drop = this.drops
    // Refused or failed, it does not matter: the server says its threads
    // right after hello too, and the window must not wait for ever.
    await this.list().catch(() => {})
    await this.composer.restore()
    this.draftsRead = true
    if (this.swarmWaits) this.startSwarm()
    // Dropped again meanwhile: the next connection does it.
    if (drop !== this.drops) return
    await this.session.rejoin()
    // A chat is opened only once this connection named it: a list on the
    // screen is asked for again.
    if (drop === this.drops && this.threads.chats && !this.threads.chatsListed) await this.threads.loadChats()
  }

  /** No connection came back: the window says why, and the user may try again. */
  private givenUp(error: Error) {
    // A server stopped on purpose stays so: nothing went wrong.
    if (this.status === "stopped") this.reason = "none was started since"
    else {
      this.status = "gone"
      this.reason = error.message
    }
    this.watch.changed()
  }

  /** A plugin view mounted, patched or unmounted; one a patch did not fit is asked for again. */
  private view(message: ViewMessage) {
    // Asked before it is taken in: then it is no longer awaited.
    const resynced = message.type === "view.mount" && this.views.awaitsResync(message.view)
    const resync = this.views.take(message)
    if (resync !== undefined) {
      // A failure leaves the view as it was: a later patch asks again.
      this.link.request({ type: "view.resync", view: resync }).catch(() => this.views.resyncFailed(resync))
    }
    this.models.viewed(message)
    this.surfaces.viewed(message, resynced)
    this.viewsWatch.changed()
  }
}
