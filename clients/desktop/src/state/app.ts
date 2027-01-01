// The window's state, apart from Solid: the link to h7-server, and the two
// parts that have a file each, the threads
// (./threads.ts) and the thread shown (./session.ts). It hears the link and
// hands each message to its part. How changes reach the page: ./watch.ts.

import type { SessionsChangedMessage, UiMessage } from "../connection/messages"
import type { ServerLink as Link } from "../connection/link"
import { type Native, tauriNative } from "../connection/native"
import type { SessionInfo } from "../model"
import { Asks } from "./asks"
import { isEmpty } from "./attachments"
import { Commands, Complete } from "./complete"
import { Composer } from "./composer"
import { Facts } from "./facts"
import { Folders } from "./folders"
import type { Card } from "./cards"
import { IntentViews } from "./intents"
import { ModelPicker } from "./models"
import { PluginUi } from "./plugin_ui"
import { Presence } from "./presence"
import { ServerControl } from "./server_control"
import { Settings } from "./settings"
import { Sends } from "./sends"
import { Session, targetOf } from "./session"
import { Swarms } from "./swarms"
import { Tells } from "./tells"
import { Threads } from "./threads"
import { Watch } from "./watch"

/**
 * The link as the window shows it. `reconnecting`: it dropped and a new one
 * is tried; `stopped`: the server was stopped on purpose, so the window
 * waits for one to appear; `gone`: none came back.
 */
export type LinkStatus = "connected" | "reconnecting" | "stopped" | "gone"

/** The model the smoke run gives its thread; it is never asked anything. */
const SMOKE_MODEL = "opus"

/** What the first message of a new swarm starts with. */
const SWARM_START = "Use a swarm of agents to "

export class App {
  /** The link's status, reason, server version or protocol changed. */
  readonly watch = new Watch()
  readonly threads: Threads
  /** Which threads and chats are swarms. */
  readonly swarms = new Swarms()
  readonly session: Session
  /** What the user answers: approvals, questions, and the mode. */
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
  /** A thread to show that the server has not listed yet (`/fork`). */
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
  /** What the chat shown used, the plan's limits, and the context for its next message. */
  readonly facts: Facts
  /** The list of models and efforts, while it is open. */
  readonly models: ModelPicker
  /** What the plugins show, and the palette and words picked. */
  readonly pluginUi: PluginUi
  /** The views the server and the plugins asked for. */
  readonly intents: IntentViews
  /** Their notes came or went. */
  readonly notesChanged = new Watch()
  /** Whether someone looks at this window, as the server is told. */
  readonly presence: Presence
  /** Stops the server, and says that an update waits. */
  readonly control: ServerControl
  /** H7's settings and its plugins'. */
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
      this.sends.opened(session, transcript)
      this.threads.reopened(session.session_id)
      this.shows(session, before)
    }
    this.session.onLeft = () => {
      this.composer.leaves()
      this.sends.left()
      this.shows(undefined)
    }
    this.models = new ModelPicker(this)
    this.pluginUi = new PluginUi({ link: link.pluginUi, thread: () => this.session.info?.session_id, cardWaits: () => this.cardWaits })
    this.intents = new IntentViews(this, link.intents)
    link.intents?.onNotes(() => this.notesChanged.changed())
    this.presence = new Presence(link, { now })
    this.control = new ServerControl(this)
    this.settings = new Settings(this)
    this.connected()
    link.onSessions((message) => this.sessionsChanged(message))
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

  /** Whether a card waits for the user's answer, an approval or a question: the keys are its, not the text box's. */
  get cardWaits(): boolean {
    return this.session.cards.length > 0 || this.asks.prompts.length > 0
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
    if (this.wanted !== undefined) this.showThread(this.wanted)
  }

  /** Resolves once the catalog lists model `id`. */
  private lists(id: string): Promise<void> {
    const { link } = this
    const has = () => link.catalog.models().some((model) => model.id === id)
    return new Promise((resolve) => {
      if (has()) return resolve()
      link.onCatalog(() => {
        if (has()) resolve()
      })
    })
  }

  /**
   * Puts the window on a new thread in `cwd`, for the smoke run only: opening
   * the app must not make chats. Nothing ever runs in that thread. It gets a model with `catalog.select`, its
   * provider kept.
   */
  async openForSmoke(cwd: string) {
    const { link } = this
    const { session } = await link.request({ type: "session.open", cwd })
    // A server just started asks its agents for their models first.
    await this.lists(SMOKE_MODEL)
    await link.select(session.session_id, { model: SMOKE_MODEL, options: {} })
    // Shown as the user would see it: the page is checked too, not only the link.
    // Only a thread in the list opens, and the list may come after the reply.
    await this.list()
    await this.session.open({ session_id: session.session_id, cwd, title: "" })
    if (this.session.problem) throw new Error(this.session.problem)
  }

  /** `/quit`: closes the window. A browser that shows the page has a button of its own. */
  quit() {
    const no = (why: string) => this.tells.tell(`Could not close the window: ${why}`, "warn")
    if (this.native.closeWindow) void this.native.closeWindow().catch((error: Error) => no(error.message))
    else no("close it as any other")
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

  /** `/fork` shows the thread it made. */
  private act({ session_id, piece }: UiMessage) {
    if (piece.kind === "action" && (session_id === undefined || session_id === this.session.info?.session_id)) this.showThread(piece.arg)
  }

  /** Shows thread `id`, once the server has listed it. */
  showThread(id: string) {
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
    if (session_id === undefined) return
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
    this.models.close()
    this.threads.lost()
    this.session.lost()
    this.asks.lost()
    this.seen.clear()
    this.commands.clear()
    this.wanted = undefined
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
}
