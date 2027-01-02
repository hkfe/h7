// The page's link to h7-server (spec 9.4): the gateway's replica and logs
// through @h7/client, other requests through the service ports, as the
// page's requests and messages (../messages.ts), as the TUI's SdkServer does (clients/tui/src/connection/sdk/server.ts,
// whose rules these are).

import {
  type Changes,
  type H7Client,
  isClientCommand,
  type LinkStatus,
  type LogSub,
  PROTOWIRE_VERSION,
  type ReplicaNode,
  sendUiEvent,
  type ThreadRow,
  threadRow,
  type TreeSub,
  Warnings,
} from "@h7/client"

import type { Account, ApproveScope, Event, SessionInfo, SessionResult } from "../../model"
import type { Attached, CommandRun, EventMessage, Request, Results, SessionsChangedMessage, UiMessage } from "../messages"
import { ServerError } from "../errors"
import type { ServerLink } from "../link"
import { Agents } from "./agents"
import { isMain, loginFrom, PageCatalog, providerOf, UNKNOWN_ACCOUNT } from "./catalog"
import { commandsOf } from "./commands"
import { toServerError } from "./errors"
import { Facts } from "./facts"
import { Asked } from "./asked"
import { saidBefore } from "./forked"
import type { Host } from "./host"
import { Intents } from "./intents"
import { LiveAgents } from "./live_agents"
import { type Known, queuedOf, sessionInfo, threadOf, toRecord } from "./model"
import { PluginNodes } from "./plugin_ui"
import { Prompts } from "./prompts"
import { SendQueue } from "./queue"
import { type AskOf, type Keeps, Rules } from "./rules"
import { Sends } from "./sends"
import { entrySeqs } from "../../view/transcript"
import { READ_ONLY } from "../read_only"
import { RouteRows } from "./routes"
import { isThreadCommand, runThreadCommand } from "./thread_commands"
import type { CatalogPick, Decoders, Ports } from "./types"

/**
 * Where the window's nodes live (tree.toml), as the TUI follows them:
 * `limits/**` has the limits keeper's notices, `svc/*/prompt/*` what a
 * service asks the person (a plugin's install), `server/**` the server's own
 * node, and `svc/notices/**` the notices that can be cleared.
 */
export const TREE_PATTERNS: readonly string[] = ["thread/**", "client/**", "plugin/**", "notice/**", "limits/**", "svc/*/prompt/*", "server/**", "svc/notices/**"]
/**
 * The catalog's tree: the SDK Catalog reads `catalog/**` and each thread's
 * `selection/current` from one replica, so it takes the node's whole tree.
 */
export const CATALOG_PATTERN = "**"
export const OPEN_TIMEOUT_MS = 10_000
const TYPING_MS = 2_000
/**
 * How long a request that was on its way when the connection dropped waits
 * for its answer once the connection is back. An unacked call goes again
 * and is answered at once; one the server took and then lost (it stopped,
 * or crashed) is never answered, so it fails here instead of hanging.
 */
export const ANSWER_AFTER_BACK_MS = 15_000
/** How often, and first how long after, a failed read of the accounts is tried again; each wait is twice the one before. */
const ACCOUNTS_TRIES = 5
const ACCOUNTS_AGAIN_MS = 1_000

/** A thread's log this window follows. */
interface Open {
  log: LogSub
  seq: number
  /** The open answered (the log went live). */
  answered: boolean
  asked: Asked
  routes: RouteRows
  /** Another `session.open` of the thread while this one waits: the same answer. */
  join: (attached?: Attached) => Promise<SessionResult>
  /** Closes the log; an open still waiting fails with `why`. */
  stop: (why: string) => void
}

export interface SdkServerOptions {
  /** How long `session.open` waits for the thread's log to go live (default OPEN_TIMEOUT_MS). */
  openTimeoutMs?: number
  /** How long a request on its way at a loss waits once the connection is back (default ANSWER_AFTER_BACK_MS). */
  answerAfterBackMs?: number
}

export class SdkServer implements ServerLink {
  /** ProtoWire's version: the app shows it with the server's. */
  readonly protocol = PROTOWIRE_VERSION
  /** Counts the connections: each one back is a new one. */
  epoch = 1
  private readonly trees: TreeSub[]
  private readonly catalogTree: TreeSub
  /** The server's lists (models, options, commands, settings) and the threads' selections. */
  readonly catalog: PageCatalog
  /** The plugins' UI (spec 9.6). */
  readonly pluginUi: PluginNodes
  readonly intents: Intents
  /** Thread properties this window does not know (an enum value of a newer server). */
  private readonly threadWarnings = new Warnings()
  private readonly events = new Set<(m: EventMessage) => void>()
  private readonly uis = new Set<(m: UiMessage) => void>()
  private readonly sessionsFns = new Set<(m: SessionsChangedMessage) => void>()
  private readonly lostFns = new Set<(stopped: boolean) => void>()
  private readonly backFns = new Set<() => void>()
  private readonly goneFns = new Set<(e: Error) => void>()
  private readonly updateFns = new Set<(version: string | undefined) => void>()
  /** The version last said to wait. */
  private update: string | undefined
  private readonly open = new Map<string, Open>()
  /** The thread whose open answered last: the one this window shows. */
  private shown: string | undefined
  /** close() was called. */
  private closed = false
  /** Counts `session.detach` and `session.close`; closedAt keeps the count at each thread's last one. */
  private closes = 0
  private readonly closedAt = new Map<string, number>()
  /** Subscriptions whose refusal was told once already. */
  private readonly treeFailed = new Set<string>()
  private readonly openTimeoutMs: number
  private readonly answerAfterBackMs: number
  private readonly revs = new Map<string, number>()
  private readonly stops: (() => void)[] = []
  /** connect() resolved, so the link is up when this is made. */
  private status: LinkStatus = "up"
  private wasDown = false
  /** This window asked `server.stop`: the next loss is a stop. */
  private stopping = false
  private commandsRun = 0
  private accountsKnown: readonly Account[] | undefined
  private readonly accountsFns = new Set<() => void>()
  /** Counts the reads of the accounts: an answer that comes after a later one's is older. */
  private accountsAsked = 0
  private accountsRead = 0
  /** The next read of accounts never read yet, after a failed one. */
  private accountsAgain: ReturnType<typeof setTimeout> | undefined
  /** The terminal's focus as last reported; a report with only `idle_ms` keeps it. */
  private focused = true
  /** Each thread's folder, which its Thread node does not carry: from threads this window made, else read once from the thread's first entry. */
  private readonly folders = new Map<string, string>()
  private readonly asked = new Set<string>()
  private readonly prompts: Prompts
  private readonly rules: Rules
  private readonly sends: Sends
  private readonly queue: SendQueue
  private readonly agents: Agents
  readonly facts: Facts
  private readonly live: LiveAgents
  /** Requests on their way: a loss gives each a deadline once the connection is back. */
  private readonly pending = new Set<{ fail: (e: Error) => void; timer?: ReturnType<typeof setTimeout> }>()

  constructor(
    private readonly client: H7Client,
    private readonly ports: Ports,
    private readonly decoders: Decoders,
    options: SdkServerOptions = {},
  ) {
    this.openTimeoutMs = options.openTimeoutMs ?? OPEN_TIMEOUT_MS
    this.answerAfterBackMs = options.answerAfterBackMs ?? ANSWER_AFTER_BACK_MS
    this.trees = TREE_PATTERNS.map((p) => client.tree(p))
    const host = this.host()
    this.prompts = new Prompts(host)
    this.rules = new Rules(host)
    this.sends = new Sends(host)
    this.queue = new SendQueue(host, this.sends)
    this.live = new LiveAgents(host, decoders, this.openTimeoutMs)
    this.agents = new Agents(host, decoders, (address) => this.live.idOf(address), (thread) => this.open.get(thread)?.asked.waits === true)
    this.facts = new Facts(host)
    this.catalogTree = client.tree(CATALOG_PATTERN)
    // The catalog warns, in its tree's Warnings, of an Option kind, a choice
    // or a node this client does not know (design section 4): each shows once.
    this.catalog = new PageCatalog(this.catalogTree.replica, this.catalogTree.warnings)
    this.pluginUi = new PluginNodes(this.trees[TREE_PATTERNS.indexOf("plugin/**")]!, this.catalogTree.replica, this.catalog, (mount, event) => {
      // Not kept for later: the plugin may show something else by then.
      if (!this.up) return Promise.reject(new ServerError("unavailable", "there is no connection to h7-server"))
      return this.answered(sendUiEvent(client, mount, event, this.shown))
    }, (action) => {
      if (!this.up) return Promise.reject(new ServerError("unavailable", "there is no connection to h7-server"))
      return this.answered(this.intents.press(action, this.shown))
    })
    this.stops.push(() => this.pluginUi.close())
    this.intents = new Intents(client, {
      mountAddress: (plugin, id) => this.pluginUi.mounts().find((one) => one.pluginName === plugin && one.id === id)?.address,
      hasThread: (address) => this.node(address)?.type === "Thread",
      readLog: (plugin) => this.readLog(plugin),
      asked: (prompt, asked, ended) => this.prompts.asked(prompt, asked, ended),
      pack: (prompt, does) => this.prompts.pack(prompt, does),
      say: (piece, thread) => this.ui({ type: "ui", ui_id: `h7:command:${++this.commandsRun}`, piece, ...(thread ? { session_id: thread } : {}) }),
    })
    this.stops.push(() => this.intents.dispose())
    for (const t of this.trees) {
      this.stops.push(t.replica.changed.connect((c) => this.treeChanged(c)))
      this.stops.push(t.failed.connect((e) => this.treeRefused(t.pattern, e)))
    }
    for (const t of this.trees) this.stops.push(t.replica.changed.connect(() => this.intents.changed()))
    // A refused catalog leaves the pickers and the `/` menu empty: it says so, as the other trees do.
    this.stops.push(this.catalogTree.failed.connect((e) => this.treeRefused(CATALOG_PATTERN, e)))
    this.stops.push(this.catalogTree.warnings.connect((w) => this.prompts.catalogWarned(w)))
    // A thread's mode is its catalog selection: the thread's record changes with it.
    this.stops.push(this.catalogTree.replica.changed.connect((c) => this.selectionChanged(c)))
    this.stops.push(client.waiting.connect((n) => this.prompts.waitingChanged(n)))
    this.stops.push(
      ports.onDelta((d) => {
        if (this.open.get(d.thread)?.routes.folding) return
        const event: Event =
          d.kind === "tool_output" ? { kind: "tool_output", id: d.id ?? "", text: d.text } : { kind: d.kind === "text" ? "text_delta" : "thinking_delta", text: d.text }
        this.emit({ type: "event", session_id: d.thread, seq: this.open.get(d.thread)?.seq ?? 0, event })
      }),
    )
    this.stops.push(client.status.connect((s) => this.statusChanged(s)))
    this.stops.push(ports.onAccounts(() => this.learnAccounts()))
    this.learnAccounts()
    const learnLimits = () => void this.facts.learn(() => ports.planLimits())
    this.stops.push(ports.onPlanLimits(learnLimits))
    learnLimits()
    this.stops.push(
      client.gone.connect((e) => {
        for (const fn of this.goneFns) fn(e)
      }),
    )
  }

  /** The catalog changed: a list or a thread's selection. */
  onCatalog(handler: () => void): void {
    this.stops.push(this.catalogTree.replica.changed.connect(() => handler()))
  }

  /** catalog.select: a pick from the catalog's lists for `thread`. */
  async select(thread: string, pick: CatalogPick): Promise<void> {
    if (this.ports.stored?.has(thread)) throw new ServerError("unavailable", READ_ONLY)
    return this.ports.select({ thread, ...this.catalog.named(thread, pick) })
  }

  /** The thread goes on with agent `to`: through the catalog, so its selection follows, where that lists the agent's models. */
  async swapAgent(thread: string, to: string): Promise<void> {
    if (this.catalog.selection(thread) && this.catalog.models({ provider: to }).length > 0) return this.ports.select({ thread, provider: to, options: {} })
    return this.ports.swapBackend(thread, to)
  }

  get accounts(): readonly Account[] | undefined {
    return this.accountsKnown
  }

  onAccounts(handler: () => void): void {
    this.accountsFns.add(handler)
  }

  async readAccounts(check?: string): Promise<readonly Account[]> {
    return this.answered(
      (async () => {
        if (check !== undefined) await this.ports.checkAccounts(check)
        const asked = ++this.accountsAsked
        const read = await this.ports.accounts()
        if (asked > this.accountsRead && !this.closed) {
          this.accountsRead = asked
          this.accountsKnown = read
          for (const fn of this.accountsFns) fn()
          // A thread's record names its account.
          for (const { session_id, backend } of this.sessions()) if (backend && !isMain(backend.id)) this.threadChanged(session_id)
        }
        return this.accountsKnown ?? read
      })(),
    )
  }

  /**
   * Reads the accounts in the background. A server without them, or a list
   * it cannot read, leaves what was known; a list never read yet is asked
   * for again a few times, as the rows name their accounts from it.
   */
  private learnAccounts(tries = 0): void {
    this.readAccounts().catch(() => {
      if (this.closed || this.accountsKnown !== undefined || this.accountsAgain !== undefined || tries >= ACCOUNTS_TRIES) return
      this.accountsAgain = setTimeout(() => {
        this.accountsAgain = undefined
        if (!this.closed) this.learnAccounts(tries + 1)
      }, ACCOUNTS_AGAIN_MS * 2 ** tries)
    })
  }

  loginOf(thread: string): string | undefined {
    return loginFrom(this.node(thread)?.props)
  }

  async useAccount(thread: string, to: string, accepted: readonly string[]): Promise<{ moved: boolean; needsOk: readonly string[]; pending?: boolean }> {
    if (this.ports.stored?.has(thread)) throw new ServerError("unavailable", READ_ONLY)
    // Not `answered`: it waits for the user's word in a dialog.
    return this.ports.useAccount({ thread, account: to, accepted }).catch((e) => Promise.reject(toServerError(e)))
  }

  /** Where "don't ask again" may be kept for an ask of `thread`. */
  keeps(thread: string, ask: AskOf): Keeps | undefined {
    return this.rules.keeps(thread, ask)
  }

  keepRule(prompt: string, scope: ApproveScope): Promise<void> {
    return this.rules.keep(prompt, scope)
  }

  /** catalog.set: a setting's value. */
  async set(id: string, value: string): Promise<void> {
    await this.ports.set(id, value).catch((e) => {
      throw toServerError(e)
    })
  }

  /** secrets.set_plugin: a plugin's secret, write-only. */
  async setSecret(plugin: string, key: string, value: string): Promise<void> {
    await this.ports.setSecret(plugin, key, value).catch((e) => {
      throw toServerError(e)
    })
  }

  removeContext(thread: string, id: string): Promise<void> {
    return this.ports.chipRemove(thread, id).catch((e) => Promise.reject(toServerError(e)))
  }

  async clearNotice(id: string): Promise<boolean> {
    const cleared = await this.ports.clearNotice(id).catch((e) => Promise.reject(toServerError(e)))
    if (cleared) this.prompts.cleared(id)
    return cleared
  }

  replyText(uiId: string, text: string): Promise<void> {
    return this.prompts.replyText(uiId, text).catch((e) => Promise.reject(toServerError(e)))
  }

  highlight(uiId: string, value: number): void {
    const id = this.prompts.idOf(uiId, value)
    if (id !== undefined && this.up) this.intents.highlight(uiId, id)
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

  /** Stops the server, and resolves once it says so or the link ends: one that stops may not get to answer. */
  async stopServer(ifIdle: boolean): Promise<void> {
    this.stopping = true
    let ended = () => {}
    const lost = new Promise<void>((resolve) => (ended = resolve))
    this.lostFns.add(ended)
    try {
      await Promise.race([this.ports.stop(ifIdle), lost])
    } catch (e) {
      // Not stopped: the next loss is not one this window asked for.
      this.stopping = false
      throw toServerError(e)
    } finally {
      this.lostFns.delete(ended)
    }
  }

  onUpdate(handler: (version: string | undefined) => void): void {
    this.updateFns.add(handler)
    if (this.update !== undefined) handler(this.update)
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
    this.closed = true
    clearTimeout(this.accountsAgain)
    for (const s of this.stops.splice(0)) s()
    for (const o of this.open.values()) o.stop("the window closed")
    this.open.clear()
    this.shown = undefined
    this.agents.show(undefined)
    this.live.show(undefined)
    for (const t of this.trees) t.close()
    this.catalog.dispose()
    this.catalogTree.close()
    void this.client.close()
  }

  async request<R extends Request>(request: R, attached?: Attached): Promise<Results[R["type"]]> {
    return (await this.answered(this.handle(request, attached))) as Results[R["type"]]
  }

  /** `work`, which asks something of the server. */
  private async answered<T>(work: Promise<T>): Promise<T> {
    // Settled by the answer, or failed by the deadline after a loss (see ANSWER_AFTER_BACK_MS).
    let entry!: { fail: (e: Error) => void; timer?: ReturnType<typeof setTimeout> }
    const lost = new Promise<never>((_, reject) => {
      entry = { fail: reject }
    })
    this.pending.add(entry)
    try {
      return await Promise.race([work, lost])
    } catch (e) {
      throw toServerError(e)
    } finally {
      if (entry.timer !== undefined) clearTimeout(entry.timer)
      this.pending.delete(entry)
    }
  }

  private async handle(r: Request, attached?: Attached): Promise<unknown> {
    const p = this.ports
    // Nothing is asked of a chat made outside H7 but to be read.
    if ("session_id" in r && r.session_id !== undefined && p.stored?.has(r.session_id)) {
      if (r.type === "session.detach" || r.type === "session.close") return {}
      if (r.type.startsWith("session.") && r.type !== "session.open") throw new ServerError("unavailable", READ_ONLY)
    }
    switch (r.type) {
      case "chats.list":
        return { chats: await p.listChats(r.cwd, r.scope) }
      case "session.open":
        return this.openSession(r, attached)
      case "session.detach":
      case "session.close": {
        // First the call for the thread shown: refused, the window stays on it.
        const first = r.type === "session.close" && this.open.get(r.session_id)?.answered === true
        if (first) await p.close(r.session_id)
        // An open of the thread still on its way fails (see openSession).
        this.closedAt.set(r.session_id, ++this.closes)
        this.drop(r.session_id, `${r.session_id} was closed while it opened`)
        if (!first) await (r.type === "session.detach" ? p.detach(r.session_id) : p.close(r.session_id))
        return {}
      }
      case "session.send": {
        // Half read, the log's end is not known.
        const open = this.open.get(r.session_id)
        return this.sends.send(r, open?.answered ? open.seq : undefined)
      }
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
        return this.queue.change(r)
      case "session.agent":
        return this.live.open(r.session_id, r.agent_id)
      case "sessions.list":
        return { sessions: this.sessions() }
      case "commands.list":
        return { commands: commandsOf(this.catalog, r.session_id) }
      case "command.run":
        if (isThreadCommand(r.name)) return runThreadCommand(this.host(), r.name, r.args, r.session_id, this.shown)
        return this.runCommand(r)
      case "ui.reply": {
        if (r.value === null) return {}
        return this.prompts.reply(r.ui_id, r.value)
      }
      case "window.state": {
        this.focused = r.focused ?? this.focused
        const focus = this.focused ? this.focus() : undefined
        const typing = this.focused && r.idle_ms !== undefined && r.idle_ms < TYPING_MS
        this.client.presence({ typing, name: this.client.address.id ?? "", ...(focus ? { focus } : {}) })
        return {}
      }
    }
  }

  /** What a thread's node does not say: its folder (asked for once when not known), its mode and its effort. */
  private known(thread: string): Known {
    const cwd = this.folders.get(thread)
    if (cwd === undefined) this.learnFolder(thread)
    const mode = this.optionOf(thread, "mode")
    const account = this.accountOf(thread)
    const agent = this.agentOf(thread, account)
    const effort = this.optionOf(thread, "effort")
    return { ...(cwd === undefined ? {} : { cwd }), ...(mode === undefined ? {} : { mode }), ...(effort === undefined ? {} : { effort }), ...(agent === undefined ? {} : { agent }), ...(account === undefined ? {} : { account }) }
  }

  /** The name of the thread's coding agent, with its account when that is not the main one; none for Claude Code on its main login. */
  private agentOf(thread: string, account: string | undefined): string | undefined {
    const id = this.loginOf(thread)
    if (id === undefined || id === "claude") return undefined
    const provider = providerOf(id)
    const label = this.catalog.providers().find((one) => one.id === provider)?.label || provider
    return account === undefined ? label : `${label} (${account})`
  }

  /**
   * The name of the added account the thread is on; none on a main login.
   * The server's list of accounts names it, else the catalog, which comes
   * with the first trees. Before the list was read, one neither names is
   * not called unknown: it may be listed in a moment.
   */
  private accountOf(thread: string): string | undefined {
    const id = this.loginOf(thread)
    if (id === undefined || isMain(id)) return undefined
    const account = this.accountsKnown?.find((a) => a.id === id)
    if (account) return `${account.name}${account.removed ? ", removed" : ""}`
    return this.catalog.accountLabel(id) ?? (this.accountsKnown === undefined ? undefined : UNKNOWN_ACCOUNT)
  }

  /** The thread's mode or effort, as its catalog selection has it (else the Option's default). */
  private optionOf(thread: string, id: "mode" | "effort"): string | undefined {
    const option = this.catalog.effortOptions(thread).find((o) => o.id === id)
    const value = option?.value ?? option?.default
    return typeof value === "string" && value !== "" ? value : undefined
  }

  /** Reads a thread's folder from its first entry, once; the thread's record then says it. */
  private learnFolder(thread: string): void {
    if (this.asked.has(thread) || !this.ports.folder) return
    this.asked.add(thread)
    void this.ports.folder(thread).then(
      (cwd) => {
        if (cwd === undefined || this.closed) return
        this.folders.set(thread, cwd)
        this.threadChanged(thread)
      },
      // Unreadable now: asked again the next time its record is made.
      () => this.asked.delete(thread),
    )
  }

  /** Tells the App a thread's record changed, when its node is known. */
  private threadChanged(thread: string): void {
    const node = this.node(thread)
    if (!node || node.type !== "Thread") return
    const rev = (this.revs.get(thread) ?? 0) + 1
    this.revs.set(thread, rev)
    const msg: SessionsChangedMessage = { type: "sessions_changed", sessions: [this.info(node, rev, this.attachedTo(thread), this.known(thread))] }
    for (const fn of this.sessionsFns) fn(msg)
  }

  /** A selection changed in the catalog: its thread's mode may have. An agent did: the threads that name theirs may have its name now. */
  private selectionChanged(c: Changes): void {
    const names = c.full || [...c.changed, ...c.removed].some((address) => address.includes("/catalog/"))
    if (names) for (const [thread, open] of this.open) if (open.answered) for (const event of open.routes.renamed()) this.emit({ type: "event", session_id: thread, seq: open.seq, event })
    const threads = new Set<string>()
    for (const address of c.changed) {
      const thread = threadOf(address)
      if (thread && address !== thread) threads.add(thread)
    }
    if (c.full || [...c.changed].some((address) => /\/provider\/[^/]+$/.test(address))) for (const { session_id, backend } of this.sessions()) if (backend) threads.add(session_id)
    for (const thread of threads) this.threadChanged(thread)
  }

  /** The thread this window shows: the one whose open answered last. */
  private focus(): string | undefined {
    return this.shown
  }

  /** Stops following a thread's log; an open of it still waiting fails with `why`. */
  private drop(thread: string, why: string): void {
    this.open.get(thread)?.stop(why)
    this.open.delete(thread)
    if (this.shown === thread) {
      this.shown = undefined
      this.agents.show(undefined)
      this.live.show(undefined)
    } else this.live.leave(thread)
  }

  /** A chat made outside H7, to be read: no log is followed, and the window is on no thread. */
  private async openStored(id: string, stored: NonNullable<Ports["stored"]>, attached?: Attached): Promise<SessionResult> {
    const res: SessionResult = await stored.open(id)
    for (const thread of [...this.open.keys()]) if (this.open.get(thread)?.answered) this.drop(thread, `the open of ${thread} was replaced`)
    attached?.(res)
    return res
  }

  /**
   * Every answer carries the whole transcript, as the log comes again from
   * #1 on each open.
   */
  private async openSession(r: Extract<Request, { type: "session.open" }>, attached?: Attached): Promise<SessionResult> {
    const { stored } = this.ports
    const start = this.closes
    const chat = !r.session_id && r.chat_id && stored?.has(r.chat_id) ? r.chat_id : undefined
    // A stored chat goes on as the thread the server makes of it.
    const made = chat === undefined ? undefined : await stored?.thread(chat)
    if (chat !== undefined && stored && made === undefined) return this.openStored(chat, stored, attached)
    const known = made ?? r.session_id ?? r.chat_id
    const { thread } = await this.ports.open({
      cwd: r.cwd,
      ...(known ? { listed: () => made !== undefined || this.node(known) !== undefined } : {}),
      ...(made ?? r.session_id ? { thread: made ?? r.session_id } : {}),
      ...(r.chat_id && !made ? { chatId: r.chat_id } : {}),
    })
    // A thread made just now is in the folder it was made in.
    if (!r.session_id && !r.chat_id && r.cwd) this.folders.set(thread, r.cwd)
    // Closed while the open was on its way: nothing is followed.
    if (this.closed) throw new ServerError("unavailable", "the window closed")
    if ((this.closedAt.get(thread) ?? 0) > start) throw new ServerError("unavailable", `${thread} was closed while it opened`)
    const before = this.open.get(thread)
    // The same thread asked for again before it answered: one log, one answer for both.
    if (before && !before.answered) return before.join(attached)
    // Opened again after it answered: the log comes again from #1 for the new transcript.
    before?.stop(`the open of ${thread} was replaced`)
    this.open.delete(thread)
    return this.follow(thread, attached)
  }

  /**
   * Opens the thread's log and answers once it is live and the thread's
   * node is known (or its subscription failed: session() then falls back).
   * Only `thread/**` is waited for: the other subscriptions are told
   * through treeRefused and never block an open.
   */
  private follow(thread: string, attached?: Attached): Promise<SessionResult> {
    const log = this.client.log(thread)
    const waiters: { resolve: (r: SessionResult) => void; reject: (e: Error) => void; attached?: Attached }[] = []
    const entry: Open = {
      log,
      seq: 0,
      answered: false,
      asked: new Asked(),
      routes: new RouteRows(thread, this.catalog),
      join: (a) => new Promise<SessionResult>((resolve, reject) => waiters.push({ resolve, reject, ...(a ? { attached: a } : {}) })),
      stop: () => {},
    }
    this.open.set(thread, entry)
    const transcript: Event[] = []
    /** The user's messages in it. */
    const users: { index: number; at: number }[] = []
    /** What was said before, where the thread is a fork. */
    let before: Event[] = []
    let reading = false
    let live = false
    let treeReady = false
    let agentsReady: boolean | undefined
    let settled = false
    const fail = (e: ServerError) => {
      if (settled) return
      settled = true
      for (const w of waiters.splice(0)) w.reject(e)
    }
    const answer = () => {
      if (settled || !live || !treeReady || reading) return
      if (agentsReady === undefined) {
        agentsReady = false
        this.live.prepare(thread, () => {
          agentsReady = true
          answer()
        })
        return
      }
      if (!agentsReady) return
      settled = true
      entry.answered = true
      clearTimeout(timer)
      // One log per window: that of the thread whose open answered last. Opens still waiting go on; the
      // last to answer wins, as the App expects.
      for (const [t, o] of this.open) {
        if (t !== thread && o.answered) {
          o.stop(`the open of ${t} was replaced`)
          this.open.delete(t)
        }
      }
      this.shown = thread
      const session = this.session(thread)
      const all = this.live.show(thread, transcript, users)
      for (const w of waiters.splice(0)) {
        const res: SessionResult = { session, transcript: [...before, ...all] }
        w.attached?.(res)
        w.resolve(res)
      }
      this.agents.show(thread)
    }
    const timer = setTimeout(() => {
      fail(new ServerError("deadline_exceeded", `the log of ${thread} did not catch up in ${this.openTimeoutMs / 1000} s`))
      if (this.open.get(thread) === entry) this.drop(thread, "")
      else entry.stop("")
    }, this.openTimeoutMs)
    this.threadTree.ready.then(
      () => {
        treeReady = true
        answer()
      },
      () => {
        treeReady = true
        answer()
      },
    )
    const stop = log.batches.connect((b) => {
      // A reset after the answer is not handled: the gateway sends
      // none (its log subscriptions only resume). Before it, the transcript starts again.
      if (b.reset && !entry.answered) {
        transcript.length = users.length = 0
        entry.asked.reset()
        entry.routes.reset()
      }
      for (const e of b.entries) {
        entry.seq = Number(e.seq)
        if (e.kind === "thread.created" && !entry.answered) {
          reading = true
          void saidBefore(e.payload, this.ports, this.decoders, this.catalog).then((events) => {
            before = events
            reading = false
            answer()
          })
        }
        const record = toRecord(thread, e)
        this.facts.logged(record)
        const events = entry.asked.take(record, entry.routes.add(record, this.decoders.decode(record))).map((event) => (entry.answered ? this.sends.stamp(thread, event) : this.sends.stampAgain(thread, event, entry.seq)))
        for (const event of events) entrySeqs.set(event, entry.seq)
        this.live.heard(thread, e)
        if (entry.answered) for (const event of events) this.emit({ type: "event", session_id: thread, seq: entry.seq, event })
        else {
          if (events[0]?.kind === "user") users.push({ index: transcript.length, at: Number(e.timeMs) })
          transcript.push(...events)
        }
      }
      if (entry.answered) {
        this.live.tell()
        this.agents.asked()
      }
      if (b.live) {
        live = true
        answer()
      }
    })
    entry.stop = (why) => {
      clearTimeout(timer)
      stop()
      log.close()
      fail(new ServerError("unavailable", why))
    }
    return entry.join(attached)
  }

  /** The link as its parts see it. */
  private host(): Host {
    return {
      client: this.client,
      ports: this.ports,
      node: (address) => this.node(address),
      replicaOf: (address) => this.trees.find((t) => t.replica.node(address))?.replica,
      ofType: (type) => this.ofType(type),
      event: (thread, event) => this.emit({ type: "event", session_id: thread, seq: this.open.get(thread)?.seq ?? 0, event }),
      ui: (message) => this.ui(message),
    }
  }

  /** Runs a command of the server's or of a plugin, and shows what it says where it was asked, as the TUI does. */
  private async runCommand({ session_id, cwd, name, args }: Extract<Request, { type: "command.run" }>): Promise<CommandRun> {
    const own = name.toLowerCase()
    if (isClientCommand(own)) return { handled: false, local: own }
    const { handled, send, reply, text } = await this.ports.runCommand({ cwd, name, args, ...(session_id ? { thread: session_id } : {}) })
    if (reply) this.intents.handle(reply, session_id)
    else if (text) this.ui({ type: "ui", ui_id: `h7:command:${++this.commandsRun}`, ...(session_id ? { session_id } : {}), piece: { kind: "notice", text, level: "info" } })
    return { handled, ...(send === undefined ? {} : { send }) }
  }

  /** What a plugin's log says, as its command prints it. */
  private async readLog(plugin: string): Promise<string> {
    const { reply, text } = await this.ports.runCommand({ cwd: "", name: "plugin", args: `log ${plugin}`, ...(this.shown ? { thread: this.shown } : {}) })
    return text ?? (reply?.intents ?? []).flatMap((one) => (one.reply?.text ? [one.reply.text] : [])).join("\n")
  }

  /** A thread as the SDK reads it (contract spec 6.4): its state, what waits, the queue and what it runs on. */
  threadRow(thread: string): ThreadRow | undefined {
    const node = this.node(thread)
    return node?.type === "Thread" ? threadRow(node, this.threadWarnings, this.catalogTree.replica.node(`${thread}/selection/current`), this.catalog) : undefined
  }

  private get threadTree(): TreeSub {
    // TREE_PATTERNS[0] is thread/**.
    return this.trees[0] as TreeSub
  }

  /** A subscription the gateway refused: told once per window, never failing an open. */
  private treeRefused(pattern: string, e: { code: string; message: string }): void {
    if (this.treeFailed.has(pattern)) return
    this.treeFailed.add(pattern)
    const ui_id = `h7:tree:${pattern}`
    this.ui({ type: "ui", ui_id, piece: { kind: "notice", text: `cannot follow ${pattern}: ${e.message} [${e.code}]`, level: "warn" } })
  }

  private session(thread: string): SessionInfo {
    const node = this.node(thread)
    if (!node) return { session_id: thread, rev: 0, title: "", pinned: false, cwd: this.folders.get(thread) ?? "", mode: "default", busy: false, waiting: false, attached_clients: 1, chat_id: thread }
    return this.info(node, this.revs.get(thread) ?? 0, this.attachedTo(thread), this.known(thread))
  }

  private info(node: ReplicaNode, rev: number, attached: number, known: Known): SessionInfo {
    return sessionInfo(node, this.threadRow(node.address)!, rev, attached, known)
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
    return others + (this.shown === thread ? 1 : 0)
  }

  private sessions(): SessionInfo[] {
    return this.ofType("Thread").map((n) => this.info(n, this.revs.get(n.address) ?? 0, this.attachedTo(n.address), this.known(n.address)))
  }

  /** The Server node's `update_ready` (tree.toml). */
  private updateChanged(): void {
    const ready = this.ofType("Server")
      .map((n) => n.props.get("update_ready"))
      .find((v): v is string => typeof v === "string" && v !== "")
    if (ready === this.update) return
    this.update = ready
    for (const fn of this.updateFns) fn(ready)
  }

  private treeChanged(c: Changes): void {
    this.updateChanged()
    const changedSessions: SessionInfo[] = []
    const removed: string[] = []
    for (const address of c.changed) {
      const node = this.node(address)
      if (!node) continue
      if (node.type === "Thread") {
        const rev = (this.revs.get(address) ?? 0) + 1
        this.revs.set(address, rev)
        this.sends.listed(address, queuedOf(node))
        changedSessions.push(this.info(node, rev, this.attachedTo(address), this.known(address)))
      } else if (node.type === "Agent" || node.type === "Workflow") {
        if (node.type === "Agent") this.agents.changed(node)
        this.live.changed(node)
      } else if (node.type === "Prompt") this.prompts.promptChanged(node)
      else if (node.type === "Notice") this.prompts.noticeChanged(node)
    }
    for (const address of c.removed) {
      if (this.revs.delete(address)) removed.push(address)
      this.prompts.removed(address)
      this.agents.removed(address)
      this.live.removed(address)
    }
    this.facts.treeChanged(c)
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

  /** `down` after `up` is a loss; the first `up` after it is back. `gone` comes from client.gone. */
  private statusChanged(s: LinkStatus): void {
    const was = this.status
    this.status = s
    if (was === "up" && (s === "down" || s === "connecting")) {
      this.wasDown = true
      // A server that waits to be updated goes for that.
      for (const fn of this.lostFns) fn(this.stopping || this.update !== undefined)
    } else if (s === "up" && this.wasDown) {
      this.wasDown = false
      this.epoch++
      // What was on its way when the connection dropped gets its answer soon, or fails.
      for (const p of this.pending) {
        if (p.timer !== undefined) continue
        p.timer = setTimeout(() => p.fail(new ServerError("unavailable", "the server did not answer: it may have stopped before it did")), this.answerAfterBackMs)
      }
      // A server that came back is a new run, whatever this window asked before.
      this.stopping = false
      this.learnAccounts()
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
