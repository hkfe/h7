// The App's Server port over H7 0.6.0 (spec 9.4): the gateway's replica
// and logs through @h7/client, other requests through the service ports.

import { loginOf, routeFromProp,
  ACTIONS,
  type AnswerResult,
  answerPrompt,
  Catalog,
  type Changes,
  type ClientWarning,
  ActionMode,
  H7Error,
  type H7Client,
  IntentHandler,
  keymap,
  type LinkStatus,
  type LogSub,
  type AccentView,
  accents,
  CLIENT_COMMANDS,
  CommandRouter,
  Codes,
  type Completion,
  type MountView,
  mounts,
  packOf,
  noticeIdOf,
  pickerPlugin,
  pluginCompleter,
  problemOf,
  type ProblemWarnings,
  sendUiEvent,
  type UiEvent,
  type ReplicaNode,
  serverText,
  type LogEntry,
  type Prop,
  type ThreadRow,
  threadRow,
  type ToolConfirm,
  routeLabel,
  routeRowText,
  TranscriptReducer,
  type TranscriptRow,
  type TreeSub,
  Warnings,
} from "@h7/client"
import { create, fromBinary } from "@bufbuild/protobuf"
import { type Action as CatalogAction, ActionSchema, CommandSchema } from "@h7/client/pb/h7/svc/catalog_pb"
import { AskChoiceSchema } from "@h7/client/pb/h7/svc/intents_pb"
import { plugins as pluginsSvc } from "@h7/client/gen"
import { type Problem as PbProblem, ProblemSchema } from "@h7/client/pb/h7/svc/problems_pb"

import { boundActions, linkCaps } from "../../input/actions"
import { filesIn } from "../../input/attach"
import type { Agent, AgentState, Chat, Chip, Event, IntentOp, KeyBinding, Level, UiPiece, QueueGetResult, QueueOp, SessionInfo, SessionResult, Todo } from "../../model"
import { entrySeqs } from "../../view/transcript"
import type {
  Account,
  AccountMove,
  Attached,
  BackendState,
  CatalogCommand,
  CatalogPick,
  ChipsMessage,
  EventMessage,
  LimitsEvent,
  LinkedServer,
  Request,
  Results,
  SessionsChangedMessage,
  SettingAt,
  SwappedEvent,
  ThreadUsage,
  UiMessage,
} from "../port"
import { BACKEND_LIST_UI, ServerError } from "../port"
import { homedir } from "node:os"

import { toneOf, TuiIntents } from "../intents"
import { packPick, packText } from "../../ui/pack"
import { shownProblem } from "../problem"
import { AgentsLists, LIST_KEYS, type ThreadInfo } from "./agents"
import { failedWith, toServerError } from "./errors"
import { isTopThread } from "./ports"
import { CLIENT_VERSION } from "../../version"
import type { Decoders, LogRecord, Ports } from "./types"

/** The code thread.queue_* refuses a sent, withdrawn or changed message with (thread.toml). */
export const QUEUE_CHANGED = Codes.THREAD_QUEUE_CHANGED

/** Where the window's nodes live (Plan 8 tree.toml, Plan 10 plugin nodes). */
/**
 * `limits/**` holds the limits keeper's notices (a bad approval rule, a rate wait), in the server's words;
 * `prompt/<id>` under `svc/<name>` the prompts a service asks the person (a plugin install asks first);
 * `server/*` the server's own node (`update_ready`: the version `h7 update` waits to switch to);
 * and `svc/notices/**` the notices service's notices, the ones notices.clear clears.
 */
export const TREE_PATTERNS: readonly string[] = ["thread/**", "client/**", "plugin/**", "notice/**", "limits/**", "svc/*/prompt/*", "server/**", "svc/notices/**"]
/**
 * The catalog's tree: the SDK Catalog reads `catalog/**` and each thread's
 * `selection/current` from one replica, so it takes the node's whole tree.
 */
export const CATALOG_PATTERN = "**"
export const OPEN_TIMEOUT_MS = 10_000
/** The ui id of the window's key bindings (`keys`): the threads list, the plan and the plugins' actions. */
export const PLUGIN_KEYS_UI = "h7:plugin-keys"
/** The ui id of the notes (`notes`), the SDK's ToastQueue whole. */
export const NOTES_UI = "h7:notes"
const TYPING_MS = 2_000

/**
 * Requests that only inform the server: nothing in 0.6.0 needs them yet.
 * 0.6.0 has no plugin views (the parity design draws the catalog
 * instead), so `view.size` and `view.resync` have nothing to change.
 */
const INFORMS = new Set(["view.size", "view.resync", "clipboard.reply"])

/**
 * What the App may use: presence reports (`window.state`, `view`) and tool
 * output as appended text (`output.delta`). 0.6 has no call that marks an
 * approval as seen, so `approvals.seen` is not claimed.
 */
const CAPS = ["window.state", "view", "output.delta"]

/** A thread's log this window follows. */
interface Open {
  log: LogSub
  seq: number
  /** The open answered (the log went live). */
  answered: boolean
  /** The backend or account of its last `thread.backend_swapped`; none while it never moved. */
  movedTo?: string
  /** Another `session.open` of the thread while this one waits: the same answer. */
  join: (attached?: Attached) => Promise<SessionResult>
  /** Closes the log; an open still waiting fails with `why`. */
  stop: (why: string) => void
}

/** Where the last `swapped` among `events` put the thread. */
function movedTo(events: readonly (Event | LimitsEvent | SwappedEvent)[]): string | undefined {
  let to: string | undefined
  for (const e of events) if (e.kind === "swapped") to = (e as SwappedEvent).backend
  return to
}

export interface SdkServerOptions {
  /** How long `session.open` waits for the thread's log to go live (default OPEN_TIMEOUT_MS). */
  openTimeoutMs?: number
  /** The home folder, shown as `~` in the threads list's folder headings (default the user's). */
  home?: string
}

export class SdkServer implements LinkedServer {
  readonly caps: string[] = [...CAPS]
  /** This window's id: views mount in window 0. */
  readonly conn = 0
  private readonly trees: TreeSub[]
  private readonly catalogTree: TreeSub
  /** The server's lists (models, options, commands, settings) and the threads' selections. */
  readonly catalog: Catalog
  private readonly events = new Set<(m: EventMessage) => void>()
  private readonly uis = new Set<(m: UiMessage) => void>()
  private readonly sessionsFns = new Set<(m: SessionsChangedMessage) => void>()
  private readonly chipsFns = new Set<(m: ChipsMessage) => void>()
  private readonly mountsFns = new Set<() => void>()
  private readonly limitsFns = new Set<(waits: number) => void>()
  private readonly updateFns = new Set<(version: string | undefined) => void>()
  private readonly lostFns = new Set<(stopped: boolean) => void>()
  private readonly backFns = new Set<() => void>()
  private readonly goneFns = new Set<(e: Error) => void>()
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
  /** The catalog and plugin UI warnings shown, by notice id: each once. */
  private readonly catalogWarnings = new Set<string>()
  private readonly openTimeoutMs: number
  private readonly revs = new Map<string, number>()
  private readonly prompts = new Set<string>()
  /** Free-text prompts shown as a question card, by address (each is its own request id). */
  private readonly textPrompts = new Set<string>()
  /**
   * Asks another window pops up (spec 5.4: any window may answer), listed
   * here as a question card in their thread's chat, by address: the
   * answers their options stand for, in order.
   */
  private readonly askCards = new Map<string, string[]>()
  /** Pack views shown in this window, by prompt address: the answer each row of their pick sends. */
  private readonly packs = new Map<string, string[]>()
  /** Pack views whose Prompt node has not reached the replica yet. */
  private readonly packsWaiting = new Set<string>()
  private readonly notices = new Set<string>()
  /** How many backend lists this window opened: each its own ui id. */
  private backendLists = 0
  /** The open backend lists, by ui id: the thread and the provider of each row. */
  private readonly backendPicks = new Map<string, { thread: string; providers: string[] }>()
  /** Agent nodes seen, by address: their number in their thread, and when this window first saw them run and end. */
  private readonly agentsSeen = new Map<string, { n: number; started: number; ended?: number; todo?: string }>()
  /** Each followed thread's todos, as its last TodoWrite call left them. */
  private readonly todos = new Map<string, Todo[]>()
  /** The threads list (ctrl+b) and the plan (ctrl+t): 0.5's agents plugin, built in. */
  private readonly agentsLists: AgentsLists
  private readonly stops: (() => void)[] = []
  /** connect() resolved, so the link is up when this is made. */
  private status: LinkStatus = "up"
  private wasDown = false
  /** This window asked `server.stop`: the next loss is a stop. */
  private stopping = false
  /** Calls this window's link holds back for a rate limit or a busy server. */
  private linkWaits = 0
  /** What waits on the server's limits, as last sent to the App. */
  private serverWaits = 0
  /** The ready update, as last sent to the App. */
  private updateShown: string | undefined
  /** Counts the plan limits asked for: only the last answer shows. */
  private limitsAsked = 0
  /** The login whose plan limits were asked for last. */
  private limitsOn: string | undefined
  /** Every provider's logins, as last read. */
  private logins: readonly Account[] | undefined
  private readonly accountsFns = new Set<() => void>()
  /** Counts the reads of the accounts: an answer that comes after a later one's is older. */
  private accountsAsked = 0
  private accountsRead = 0
  /** The terminal's focus as last reported; a report with only `idle_ms` keeps it. */
  private focused = true
  /** Routes `/` lines (contract spec 6.5): client-local, else commands.run. */
  private readonly router: CommandRouter<undefined>
  /** The window's IntentSurface (contract spec 5.6): intents become UI pieces. */
  readonly intents: TuiIntents
  /** Reads intents once each, from the attach stream and from command and key replies. */
  private readonly intentHandler: IntentHandler
  /** Thread props this window does not know (an enum value of a newer server). */
  private readonly threadWarnings = new Warnings()
  /** Declines and intent kinds this window does not know, and plugin keys that lost a conflict. */
  readonly intentWarnings = new Warnings()
  /** The lists' and the plugins' key actions as bound (`keymap`), by chord. */
  private boundKeys = new Map<string, CatalogAction>()
  /** The keys two actions want, from the last `keymap`: who kept each and who lost it. */
  private keyConflicts: { key: string; kept: string; dropped: string }[] = []
  /** The key bindings last sent to the App, as JSON: sent again only when they change; undefined until a thread opens. */
  private pluginKeysSent: string | undefined

  constructor(
    private readonly client: H7Client,
    private readonly ports: Ports,
    private readonly decoders: Decoders,
    options: SdkServerOptions = {},
  ) {
    this.openTimeoutMs = options.openTimeoutMs ?? OPEN_TIMEOUT_MS
    this.trees = TREE_PATTERNS.map((p) => client.tree(p))
    this.catalogTree = client.tree(CATALOG_PATTERN)
    // The catalog warns, in its tree's Warnings, of an Option kind, a choice
    // or a node this client does not know (design section 4): each shows once.
    this.catalog = new Catalog(this.catalogTree.replica, this.catalogTree.warnings)
    this.agentsLists = new AgentsLists(options.home ?? homedir(), {
      threads: () => this.threadInfos(),
      agents: (thread) =>
        this.ofType("Agent")
          .filter((n) => threadOf(n.address) === thread)
          .map((n) => this.agentOf(n))
          .sort((a, b) => a.n - b.n),
      todos: (thread) => this.todos.get(thread) ?? [],
      shown: () => this.shown,
      backends: () => this.ports.backends(),
      ui: (m) => this.ui(m),
    })
    this.intents = new TuiIntents({
      mountAddress: (plugin, id) => this.mounts().find((m) => m.pluginName === plugin && m.id === id)?.address,
      hasThread: (address) => this.node(address)?.type === "Thread",
      pickerProblem: (option) => this.pickerProblem(option),
      pluginLog: (plugin) => this.ports.pluginLog(plugin),
      asked: (prompt) => {
        if (this.askCards.delete(prompt)) this.textPromptClosed(prompt)
      },
      pack: (prompt, op) => this.showPack(prompt, op),
      ui: (m) => this.ui(m),
    }, { warnings: client.warnings })
    this.intentHandler = new IntentHandler(client, this.intents, {
      name: "tui",
      warnings: this.intentWarnings,
      // The plugin the setting ui/picker names draws pick and multi asks (plugin API v3 9.3).
      picker: {
        provider: () => pickerPlugin(this.catalog.settings()),
        watch: (plugin, mount, drew) => this.watchMount(plugin, mount, drew),
        drawn: (plugin, mount) => this.mountDrawn(plugin, mount),
      },
    })
    this.stops.push(() => {
      this.intentHandler.dispose()
      this.intents.dispose()
    })
    this.stops.push(this.intentHandler.toasts.changed.connect((all) => this.ui({ type: "ui", ui_id: NOTES_UI, piece: { kind: "notes", notes: all.map((t) => ({ id: t.id, text: t.text, tone: toneOf(t.tone) })) } })))
    this.stops.push(this.catalogTree.replica.changed.connect(() => this.pluginKeysChanged()))
    this.stops.push(this.intentWarnings.connect((w) => this.intentWarned(w)))
    // The router does not send: the App sends what it gives back, with its own send tracking.
    this.router = new CommandRouter({ run: (req) => ports.runCommand(req) }, {
      send: async () => undefined,
      intents: this.intentHandler,
      catalog: this.catalog,
      client: { kind: "tui", name: "tui", version: CLIENT_VERSION, os: process.platform, arch: process.arch },
      backend: (thread) => {
        const backend = this.node(thread)?.props.get("backend")
        return typeof backend === "string" ? backend : undefined
      },
      // Command arguments (plugin API v3 10.1): a plugin's choices through plugin.complete, threads and files from what this window holds.
      complete: pluginCompleter(client),
      threads: () => this.sessions().map((s) => ({ id: s.session_id, label: s.title?.trim() || s.cwd || s.session_id })),
      paths: (partial, thread) => {
        const cwd = thread ? this.sessions().find((s) => s.session_id === thread)?.cwd : undefined
        return cwd ? filesIn(cwd).filter((f) => f.startsWith(partial)).slice(0, 50) : []
      },
    })
    for (const t of this.trees) {
      this.stops.push(t.replica.changed.connect((c) => this.treeChanged(c)))
      this.stops.push(t.failed.connect((e) => this.treeRefused(t.pattern, e)))
      // Plugin UI this window cannot draw (a component or slot from a newer server, a node it cannot read): each shows once.
      if (t.pattern === "plugin/**") this.stops.push(t.warnings.connect((w) => this.pluginWarned(w)))
    }
    // A refused catalog leaves the pickers and the `/` menu empty: it says so, as the other trees do.
    this.stops.push(this.catalogTree.failed.connect((e) => this.treeRefused(CATALOG_PATTERN, e)))
    this.stops.push(this.catalogTree.warnings.connect((w) => this.catalogWarned(w)))
    this.stops.push(client.waiting.connect((n) => this.waitingChanged(n)))
    this.stops.push(ports.onPlanLimits(() => void this.showPlanLimits()))
    this.stops.push(ports.onAccounts(() => this.accountsChanged()))
    this.accountsChanged()
    this.stops.push(client.status.connect((s) => this.statusChanged(s)))
    this.stops.push(
      client.gone.connect((e) => {
        for (const fn of this.goneFns) fn(e)
      }),
    )
  }

  /** What a typed command's argument completes to (plugin API v3 10.1), a plugin's own choices included. */
  completeArg(line: string, thread?: string): Promise<Completion[]> {
    return this.router.complete(line, thread)
  }

  /** Whether the argument being typed in a `/` line has anything to complete. */
  completesArg(line: string, thread?: string): boolean {
    return this.router.canComplete(line, thread)
  }

  /** The commands this window runs itself (/clear, /resume, /quit), for the `/` menu when the catalog does not list them. */
  localCommands(): readonly CatalogCommand[] {
    const listed = new Set(this.catalog.commands().map((c) => c.name))
    return Object.entries(CLIENT_COMMANDS)
      .filter(([name]) => !listed.has(name))
      .map(([name, c]) => create(CommandSchema, { name, description: c.doc, source: "client" }))
  }

  /** catalog.select: a pick from the catalog's lists for `thread`. */
  select(thread: string, pick: CatalogPick): Promise<void> {
    return this.ports.select({ thread, ...pick })
  }

  /** catalog.set: a setting's value, globally or in the layer `at` names. */
  set(id: string, value: string, at?: SettingAt): Promise<void> {
    return this.ports.set(id, value, at)
  }

  /** secrets.set_plugin: a plugin's secret setting, write-only. */
  setSecret(plugin: string, key: string, value: string): Promise<void> {
    return this.ports.setSecret(plugin, key, value)
  }

  get accounts(): readonly Account[] | undefined {
    return this.logins
  }

  onAccounts(handler: () => void): void {
    this.accountsFns.add(handler)
  }

  async readAccounts(check?: string): Promise<readonly Account[]> {
    try {
      if (check !== undefined) await this.ports.checkAccounts(check)
      const asked = ++this.accountsAsked
      const read = await this.ports.accounts()
      if (asked > this.accountsRead) {
        this.accountsRead = asked
        this.logins = read
        for (const fn of this.accountsFns) fn()
      }
      return this.logins ?? read
    } catch (e) {
      throw toServerError(e)
    }
  }

  useAccount(thread: string, account: string, accepted: readonly string[]): Promise<AccountMove> {
    return this.ports.useAccount({ thread, account, accepted }).catch((e) => {
      throw toServerError(e)
    })
  }

  limitsOf(login: string): Promise<LimitsEvent | undefined> {
    return this.ports.planLimits(login)
  }

  /** Reads the accounts in the background. A server without them, or a list it cannot read, leaves what was known. */
  private accountsChanged(): void {
    this.readAccounts().catch(() => {
      if (this.logins !== undefined) return
      this.logins = []
      for (const fn of this.accountsFns) fn()
    })
  }

  /** Resolves once the threads' tree has its first copy (or its subscription failed). */
  ready(): Promise<void> {
    return this.threadTree.ready.then(
      () => {},
      () => {},
    )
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

  /** A thread's context chips, from its Context nodes (`thread.attach_context`), whenever they change. */
  onChips(handler: (message: ChipsMessage) => void): void {
    this.chipsFns.add(handler)
  }

  onUi(handler: (message: UiMessage) => void): void {
    this.uis.add(handler)
  }

  onSessions(handler: (message: SessionsChangedMessage) => void): void {
    this.sessionsFns.add(handler)
  }

  /**
   * Asks the server to stop (`h7 stop`); with `ifIdle` only when no thread
   * runs a turn or waits for an answer (`h7 stop --when-idle`), else it
   * fails h7/command_threads_busy and the server keeps running.
   */
  async stopServer(ifIdle: boolean): Promise<void> {
    this.stopping = true
    try {
      await this.ports.stop(ifIdle)
    } catch (e) {
      // Not stopped: the next loss is not one this window asked for.
      this.stopping = false
      throw e
    }
  }

  /** `h7 stop --when-idle`'s last step: stops only if every thread is idle. */
  stopIfIdle(): Promise<void> {
    return this.stopServer(true)
  }

  /** The tools plugins give, with their confirm texts, for a plugin tool's approval card (plugin API v3 14.1). */
  tools(): Promise<readonly ToolConfirm[]> {
    return this.ports.tools()
  }

  threadUsage(thread: string): ThreadUsage | undefined {
    const usage = this.threadRow(thread)?.usage
    if (!usage) return undefined
    const { tokens: _, ...rest } = usage
    return rest
  }

  /**
   * A thread as the SDK's ThreadsModel reads it (contract spec 6.4): busy,
   * needs you, the queue, usage and the route, labelled from the catalog.
   */
  threadRow(thread: string): ThreadRow | undefined {
    const node = this.node(thread)
    if (node?.type !== "Thread") return undefined
    return threadRow(node, this.threadWarnings, this.catalogTree.replica.node(`${thread}/selection/current`), this.catalog)
  }

  /** The address of `plugin`'s mount `id`: plugin/<name>/ui/<id> under this node. */
  private mountAddress(plugin: string, id: string): string {
    return this.client.node.child("plugin", plugin).child("ui", id).toString()
  }

  /** Calls `drew` each time `plugin`'s mount `id` draws (its node changes in the replica); returns its stop. */
  private watchMount(plugin: string, id: string, drew: () => void): () => void {
    const at = this.mountAddress(plugin, id)
    const stops = this.trees
      .filter((t) => t.pattern === "plugin/**")
      .map((t) =>
        t.replica.changed.connect((c) => {
          if (c.changed.has(at)) drew()
        }),
      )
    return () => stops.forEach((stop) => stop())
  }

  /** Whether `plugin`'s mount `id` has a tree in the replica now. */
  private mountDrawn(plugin: string, id: string): boolean {
    const at = this.mountAddress(plugin, id)
    return this.mounts().some((m) => m.address === at && m.root !== undefined)
  }

  /** The plugins' UI mounts, from the plugins' tree; warnings go where the tree's do. */
  mounts(): MountView[] {
    return this.trees.flatMap((t) => (t.pattern === "plugin/**" ? mounts(t.replica, t.warnings) : []))
  }

  accents(): AccentView[] {
    return this.trees.flatMap((t) => (t.pattern === "plugin/**" ? accents(t.replica, undefined, t.warnings) : []))
  }

  onMounts(handler: () => void): void {
    this.mountsFns.add(handler)
  }

  sendUiEvent(mount: MountView, event: UiEvent): Promise<boolean> {
    return sendUiEvent(this.client, mount, event, this.shown)
  }

  backends(): Promise<BackendState[]> {
    return this.ports.backends()
  }

  onLimits(handler: (waits: number) => void): void {
    this.limitsFns.add(handler)
  }

  /** The version `h7 update` waits to switch to (the Server node's `update_ready`); undefined when none waits. */
  onUpdate(handler: (version: string | undefined) => void): void {
    this.updateFns.add(handler)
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

  /** The plugins service over this link: `h7 plugin dev` lists, logs and adds folders through it. */
  plugins(): pluginsSvc.PluginsClient {
    return new pluginsSvc.PluginsClient(this.client.transport)
  }

  close(): void {
    this.closed = true
    for (const s of this.stops.splice(0)) s()
    for (const o of this.open.values()) o.stop("the window closed")
    this.open.clear()
    this.shown = undefined
    for (const t of this.trees) t.close()
    this.catalog.dispose()
    this.catalogTree.close()
    void this.client.close()
  }

  async request<R extends Request>(request: R, attached?: Attached): Promise<Results[R["type"]]> {
    try {
      return (await this.handle(request, attached)) as Results[R["type"]]
    } catch (e) {
      throw toServerError(e)
    }
  }

  private async handle(r: Request, attached?: Attached): Promise<unknown> {
    const p = this.ports
    switch (r.type) {
      case "chats.list":
        return { chats: (await p.listChats(r.cwd, r.scope)).map((c) => this.withNode(c)) }
      case "session.open":
        return this.openSession(r, attached)
      case "session.detach":
      case "session.close": {
        // An open of the thread still on its way fails (see openSession).
        this.closedAt.set(r.session_id, ++this.closes)
        this.drop(r.session_id, `${r.session_id} was closed while it opened`)
        // 0.6 keeps no attach count, so dropping the thread here is the
        // whole of a detach. Only a close calls the server.
        if (r.type === "session.close") await p.close(r.session_id)
        return {}
      }
      case "session.send": {
        const sent = await p.send({ thread: r.session_id, text: r.text, attachments: r.attachments ?? [], ...(r.send_id ? { sendId: r.send_id } : {}), ...(r.steer ? { steer: true } : {}) })
        // The server's answer, in the App's words: queued behind a running
        // turn, or gone at once. 0.6 has no send_id, so nothing is a duplicate.
        if (!r.send_id || sent.seq === undefined) return {}
        return { send_id: r.send_id, state: sent.queued ? "queued" : "accepted" }
      }
      case "session.chip_remove":
        return p.chipRemove(r.session_id, r.chip).then(() => ({}))
      case "session.approve":
        // A free-text prompt's card dismissed: it stays open for the other windows until it times out.
        if (this.textPrompts.has(r.request_id) || this.askCards.has(r.request_id)) return {}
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
        if (this.textPrompts.has(r.request_id)) return this.answerText(r.request_id, Object.values(r.answers)[0] ?? "")
        if (this.askCards.has(r.request_id)) return this.answerAsk(r.request_id, Object.values(r.answers)[0] ?? "")
        return p.answer(r.session_id, r.request_id, r.answers).then(() => ({}))
      case "session.interrupt":
        return p.interrupt(r.session_id).then(() => ({}))
      case "session.queue":
        return this.queue(r.session_id, r.item, r.rev, r.op)
      case "session.agent": {
        const address = `${r.session_id}/agent/${r.agent_id}`
        const node = this.node(address)
        if (!node) throw new ServerError("not_found", `no agent ${r.agent_id}`)
        const events = await this.agentLog(address)
        return { agent: this.agentOf(node), events, more: false, next: events.length }
      }
      case "ui.key": {
        // ctrl+b, ctrl+t (or what they are bound to) reach the lists as their action ids.
        const bound = this.boundKeys.get(r.key)
        const key = bound?.source === "builtin" ? bound.id : r.key
        if (!this.agentsLists.key(key, r.view, r.row) && r.view === undefined) await this.pluginKey(r.key)
        return {}
      }
      case "sessions.list":
        return { sessions: this.sessions() }
      case "command.run": {
        // The SDK routes it: the window's own, the server's (its intents go to the surface), or text for the thread.
        const ran = await this.router.runCommand(`/${r.name}${r.args ? ` ${r.args}` : ""}`, r.session_id)
        if ("local" in ran) return { handled: false, local: ran.local }
        if ("text" in ran) return { handled: false, send: ran.text }
        return { handled: true }
      }
      case "notice.clear":
        return { cleared: await this.clearNewestNotice() }
      case "intent.open":
        // A problem's key hint: this window's own view, so closing it tells the server nothing.
        this.intents.openOwn(r.view)
        return {}
      case "intent.closed": {
        const view = this.intents.closedByHand(r.key)
        if (view) this.intentHandler.closed(view)
        return {}
      }
      case "ui.reply": {
        // An ask's pick: the SDK answers its prompt.
        if (this.intents.answered(r.ui_id, r.value, r.text, r.values)) return {}
        if (this.backendPicks.has(r.ui_id)) return this.backendPicked(r.ui_id, r.value)
        if (r.value === null) return {}
        return this.replyPrompt(r.ui_id, r.value)
      }
      case "ui.query": {
        // An ask's picker provider hears what is typed.
        this.intentHandler.query(r.ui_id, r.text)
        return {}
      }
      case "ui.highlight": {
        // An ask's preview and its picker provider hear the highlighted choice's id.
        const id = this.intents.choiceId(r.ui_id, r.value)
        if (id !== undefined) void this.intentHandler.highlight(r.ui_id, id)
        return {}
      }
      case "server.stop":
        await this.stopServer(false)
        return {}
      case "server.update_ready":
        await p.updateReady(r.version)
        return {}
      case "view.event":
        return p.viewEvent({ view: r.view, node: r.node, event: r.event, rev: r.rev, ...(r.value === undefined ? {} : { value: r.value }) })
      case "window.state": {
        this.focused = r.focused ?? this.focused
        const focus = this.focused ? this.focus() : undefined
        const typing = this.focused && r.idle_ms !== undefined && r.idle_ms < TYPING_MS
        this.client.presence({ typing, name: this.client.address.id ?? "", ...(focus ? { focus } : {}) })
        return {}
      }
      default:
        if (INFORMS.has(r.type)) return {}
        throw new ServerError("unavailable", `${r.type} is not in H7 0.6.0`)
    }
  }

  /** A chat with the title and pin its Thread node has now (rename and pin change the node, not the first entry). */
  private withNode(chat: Chat): Chat {
    const props = this.node(chat.id)?.props
    if (!props) return chat
    const title = props.get("title")
    return { ...chat, ...(typeof title === "string" && title !== "" ? { title } : {}), pinned: props.get("pinned") === true }
  }

  /** notices.clear for the newest notice this window shows that the notices service raised. */
  private async clearNewestNotice(): Promise<boolean> {
    for (const address of [...this.notices].reverse()) {
      if (noticeIdOf(address) !== undefined) return this.ports.clearNotice(address)
    }
    return false
  }

  /** The thread this window shows: the one whose open answered last. */
  private focus(): string | undefined {
    return this.shown
  }

  /** Stops following a thread's log; an open of it still waiting fails with `why`. */
  private drop(thread: string, why: string): void {
    this.open.get(thread)?.stop(why)
    this.open.delete(thread)
    if (this.shown === thread) this.shown = undefined
  }

  /**
   * `full` is not needed: every answer carries the whole transcript, as
   * the log comes again from #1 on each open.
   */
  private async openSession(r: Extract<Request, { type: "session.open" }>, attached?: Attached): Promise<SessionResult> {
    const start = this.closes
    const { thread } = await this.ports.open({
      cwd: r.cwd,
      ...(r.session_id ? { thread: r.session_id } : {}),
      ...(r.chat_id ? { chatId: r.chat_id } : {}),
      ...(r.env ? { env: r.env } : {}),
    })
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
      join: (a) => new Promise<SessionResult>((resolve, reject) => waiters.push({ resolve, reject, ...(a ? { attached: a } : {}) })),
      stop: () => {},
    }
    this.open.set(thread, entry)
    const transcript: Event[] = []
    let live = false
    let treeReady = false
    let settled = false
    const fail = (e: ServerError) => {
      if (settled) return
      settled = true
      for (const w of waiters.splice(0)) w.reject(e)
    }
    const answer = () => {
      if (settled || !live || !treeReady) return
      settled = true
      entry.answered = true
      clearTimeout(timer)
      // One log per window, as a 0.5 connection was on one thread: the
      // one whose open answered last. Opens still waiting go on; the
      // last to answer wins, as the App expects.
      for (const [t, o] of this.open) {
        if (t !== thread && o.answered) {
          o.stop(`the open of ${t} was replaced`)
          this.open.delete(t)
        }
      }
      this.shown = thread
      // The window's key bindings: ctrl+b, ctrl+t and the plugins' keys, as the catalog has them now.
      this.pluginKeysSent = ""
      this.pluginKeysChanged()
      const session = this.session(thread)
      // The thread's agents as the tree has them now: the replay draws them.
      const agents = this.ofType("Agent")
        .filter((n) => threadOf(n.address) === thread)
        .map((n): Event => ({ kind: "agent", agent: this.agentOf(n) }))
      for (const w of waiters.splice(0)) {
        const res: SessionResult = { session, transcript: [...transcript, ...agents], more: false, seq: entry.seq }
        w.attached?.(res)
        w.resolve(res)
      }
      void this.showPlanLimits()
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
    const routes = new RouteRows(thread, this.catalog)
    const stop = log.batches.connect((b) => {
      // A reset after the answer is not handled: the 0.6.0 gateway sends
      // none (its log subscriptions only resume). Before it, the transcript starts again.
      if (b.reset && !entry.answered) transcript.length = 0
      if (b.reset) routes.reset()
      for (const e of b.entries) {
        entry.seq = Number(e.seq)
        const events = routes.add(e, this.decoders.decode(toRecord(thread, e)))
        for (const event of events) {
          entrySeqs.set(event, entry.seq)
          const todos = todosOf(event)
          if (todos) this.todosChanged(thread, todos)
        }
        const moved = movedTo(events)
        if (moved !== undefined) entry.movedTo = moved
        if (entry.answered) for (const event of events) this.emit({ type: "event", session_id: thread, seq: entry.seq, event })
        else transcript.push(...events)
        if (entry.answered && moved !== undefined) void this.showPlanLimits()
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

  /**
   * Answers a prompt this window drew; the first answer wins (spec 9.3) and
   * the server decides. The words are the server's: a lost answer or an error
   * shows them once, in this window whatever thread it shows, as the answer
   * was this window's. A prompt that is no longer open, or whose node or
   * choice is gone, closes with no words, as the server sent none.
   */
  private async replyPrompt(address: string, value: number): Promise<object> {
    const replica = this.trees.find((t) => t.replica.node(address))?.replica
    const choices = replica?.node(address)?.props.get("choices")
    // A pack's rows each send a list of ids; any other pick sends one choice.
    const pack = this.packs.get(address)
    const answer = pack ? pack[value] : Array.isArray(choices) ? choices[value] : undefined
    let out: AnswerResult = { kind: "not_open", status: "" }
    if (replica && typeof answer === "string") {
      try {
        out = await answerPrompt(this.client, replica, address, answer)
      } catch (e) {
        if (!(e instanceof H7Error)) throw e
        this.say(address, serverText(e), "error")
        return {}
      }
    }
    if (out.kind === "answered") return {}
    if (out.kind === "lost") this.say(address, serverText(out), "warn")
    // Lost or no longer open: the prompt is closed for every client.
    this.prompts.delete(address)
    this.packs.delete(address)
    const thread = threadOf(address)
    this.ui({ type: "ui", ui_id: address, piece: { kind: "answered", ui_id: address }, ...(thread ? { session_id: thread } : {}) })
    return {}
  }

  /**
   * The coding agents for a thread (`/backend` alone, or an intent's
   * backend picker), from the catalog's providers: the one the thread runs
   * on marked, one it waits to move to said so, one that is off with the
   * server's reason. A pick moves the thread with catalog.select, which
   * waits for a running turn (routes spec 6.2).
   */
  openBackends(thread: string): void {
    const providers = this.catalog.providers(thread)
    const row = this.threadRow(thread)
    const uiId = `${BACKEND_LIST_UI}${++this.backendLists}`
    this.backendPicks.set(uiId, { thread, providers: providers.map((p) => p.id) })
    const options = providers.map((p) => {
      const current = row?.route?.backend === p.id
      const about = !p.enabled ? p.reason || "off" : current ? "this thread runs on it" : row?.pendingRoute?.backend === p.id ? "next, after this turn" : ""
      return { label: p.label || p.id, ...(about ? { description: about } : {}), ...(current ? { current: true } : {}) }
    })
    this.ui({ type: "ui", ui_id: uiId, session_id: thread, piece: { kind: "pick", title: "coding agent", options } })
  }

  /** A row of a backend list chosen: catalog.select of that provider; the server says in the thread what it did. */
  private async backendPicked(uiId: string, value: number | null): Promise<object> {
    const pick = this.backendPicks.get(uiId)
    this.backendPicks.delete(uiId)
    this.ui({ type: "ui", ui_id: uiId, piece: { kind: "answered", ui_id: uiId } })
    const provider = value === null ? undefined : pick?.providers[value]
    if (!pick || provider === undefined) return {}
    await this.ports.select({ thread: pick.thread, provider, options: {} })
    return {}
  }

  /** The server's words as a notice in this window, with no thread: nothing when it sent none. */
  private say(ui_id: string, text: string, level: "warn" | "error"): void {
    if (text) this.ui({ type: "ui", ui_id, piece: { kind: "notice", text, level } })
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

  /**
   * Something in the catalog this client does not know (design section 4):
   * an Option kind, a choice, a node type the schema this client was built
   * with does not have (a newer server), or an entry it cannot read. A
   * notice, once per warning for the window's life.
   */
  private catalogWarned(w: ClientWarning): void {
    const ui_id = `h7:catalog:${w.kind}:${w.address ?? ""}:${w.detail}`
    // A full resync raises the same warnings again: the window still shows each once.
    if (this.catalogWarnings.has(ui_id)) return
    this.catalogWarnings.add(ui_id)
    const what = w.kind === "unknown_option_kind" ? "an option kind" : w.kind === "unknown_choice" ? "a choice" : w.kind === "unknown_node" ? "a node type" : "an entry"
    this.ui({ type: "ui", ui_id, piece: { kind: "notice", text: `the server sent ${what} this window does not know (${w.detail}${w.address ? ` at ${w.address}` : ""})`, level: "warn" } })
  }

  /**
   * Plugin UI this window does not know (spec 9.6): a component it draws
   * as its fallback, a slot whose mount it leaves out, or a node it cannot
   * read. A notice, once per warning for the window's life.
   */
  private pluginWarned(w: ClientWarning): void {
    const at = w.address ? ` at ${w.address}` : ""
    const text =
      w.kind === "unknown_ui_component"
        ? `a plugin sent a UI component this window does not know (${w.detail})${at}: it shows the plugin's fallback`
        : w.kind === "unknown_ui_slot"
          ? `a plugin sent a UI slot this window does not know (${w.detail})${at}: that mount does not show`
          : w.kind === "bad_value"
            ? `a plugin sent a UI node this window cannot read${at}: it is left out`
            : undefined
    if (!text) return
    const ui_id = `h7:plugin-ui:${w.kind}:${w.address ?? ""}:${w.detail}`
    if (this.catalogWarnings.has(ui_id)) return
    this.catalogWarnings.add(ui_id)
    this.ui({ type: "ui", ui_id, piece: { kind: "notice", text, level: "warn" } })
  }

  /**
   * A change to a thread's send queue. `get` reads the message from the
   * Thread node. The server refuses a sent, withdrawn or changed message
   * with one code (h7/thread_queue_changed): still queued, it changed in
   * another window (bad_request); else it went (not_found).
   */
  private async queue(thread: string, item: string, rev: number, op: QueueOp): Promise<QueueGetResult | Record<string, never>> {
    const now = () => {
      const node = this.node(thread)
      return this.threadRow(thread)?.queue.find((q) => q.id === item)
    }
    if (op.kind === "get") {
      const q = now()
      if (!q) throw new ServerError("not_found", `${item} is no longer queued`)
      return { rev: q.rev, text: q.text }
    }
    try {
      return await this.ports.queue(thread, item, rev, op)
    } catch (e) {
      if (!failedWith(e, QUEUE_CHANGED)) throw e
      const message = e instanceof Error ? e.message : String(e)
      throw new ServerError(now() ? "bad_request" : "not_found", message, false, undefined, { code: QUEUE_CHANGED })
    }
  }

  private session(thread: string): SessionInfo {
    const node = this.node(thread)
    if (node?.type !== "Thread") return { session_id: thread, rev: 0, title: "", pinned: false, cwd: "", mode: "default", busy: false, waiting: false, attached_clients: 1 }
    return this.sessionInfo(node, this.revs.get(thread) ?? 0)
  }

  /** A Thread node as the App's session: busy and waiting are the server's (Thread.busy, needs_you), read through the SDK. */
  private sessionInfo(node: ReplicaNode, rev: number): SessionInfo {
    const row = threadRow(node, this.threadWarnings, this.catalogTree.replica.node(`${node.address}/selection/current`), this.catalog)
    const p = node.props
    const info: SessionInfo = {
      session_id: node.address,
      rev,
      title: row.title,
      pinned: row.pinned,
      cwd: row.cwd,
      mode: row.mode ?? "default",
      busy: row.busy,
      waiting: row.needsYou,
      attached_clients: this.attachedTo(node.address),
    }
    const chat = p.get("chat_id")
    if (typeof chat === "string" && chat !== "") info.chat_id = chat
    const name = p.get("name")
    if (typeof name === "string" && name !== "") info.name = name
    if (row.model) info.model = row.model
    if (row.updatedMs) info.since_ms = row.updatedMs
    // A parked thread (an old server's dormant one) runs nothing, so it does not wait for you.
    if (row.heat === "parked" || p.get("status") === "dormant") info.dormant = true
    const queued = row.queue.map((q) => ({ id: q.id, rev: q.rev, text: q.text, ...(q.images > 0 ? { images: q.images } : {}), ...(q.waits ? { waits: true } : {}) }))
    if (queued.length > 0) info.queued = queued
    return info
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
    return this.ofType("Thread").map((n) => this.sessionInfo(n, this.revs.get(n.address) ?? 0))
  }

  private treeChanged(c: Changes): void {
    const changedSessions: SessionInfo[] = []
    const removed: string[] = []
    for (const address of c.changed) {
      const node = this.node(address)
      if (!node) continue
      if (node.type === "Thread") {
        const rev = (this.revs.get(address) ?? 0) + 1
        this.revs.set(address, rev)
        changedSessions.push(this.sessionInfo(node, rev))
        // A new thread's node may come after its log.
        if (address === this.shown && this.login(address) !== this.limitsOn) void this.showPlanLimits()
      } else if (node.type === "Agent") this.agentChanged(node)
      else if (node.type === "Prompt") this.promptChanged(node)
      else if (node.type === "Notice") this.noticeChanged(node)
    }
    for (const address of c.removed) {
      if (this.revs.delete(address)) removed.push(address)
      if (this.prompts.delete(address)) this.ui({ type: "ui", ui_id: address, piece: { kind: "answered", ui_id: address } })
      if (this.packs.has(address)) this.showPack(address, "close")
      if (this.textPrompts.delete(address) || this.askCards.delete(address)) this.textPromptClosed(address)
      this.intents.promptGone(address)
      // A notice the server removed (cleared, or its cause gone) shows as resolved.
      if (this.notices.delete(address)) {
        const thread = threadOf(address)
        this.ui({ type: "ui", ui_id: address, piece: { kind: "answered", ui_id: address }, ...(thread ? { session_id: thread } : {}) })
      }
    }
    // A Mount or Accent node, or a plugin whose stop dropped them.
    const isUi = (a: string) => /\/plugin\/[^/]+(\/(ui|accent)\/[^/]+)?$/.test(a)
    if (c.full || [...c.changed].some(isUi) || [...c.removed].some(isUi)) for (const fn of this.mountsFns) fn()
    this.chipsChanged(c)
    this.limitsChanged()
    this.updateChanged()
    this.agentsLists.changed()
    // A view an intent named, waiting for its mount or thread.
    this.intents.changed()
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

  /** The chips of each thread whose Context nodes changed (every thread on a full change), oldest first. */
  private chipsChanged(c: Changes): void {
    if (this.chipsFns.size === 0) return
    const isChip = (a: string) => /\/context\/[^/]+$/.test(a)
    const threads = new Set<string>()
    if (c.full) for (const n of this.ofType("Thread")) threads.add(n.address)
    for (const a of [...c.changed, ...c.removed]) {
      const t = isChip(a) ? threadOf(a) : undefined
      if (t) threads.add(t)
    }
    for (const thread of threads) {
      const chips = this.ofType("Context")
        .filter((n) => n.address.startsWith(`${thread}/context/`))
        .map((n) => chipOf(n))
        .sort((x, y) => x.id - y.id)
      const msg: ChipsMessage = { type: "chips", session_id: thread, chips }
      for (const fn of this.chipsFns) fn(msg)
    }
  }

  /**
   * An Agent node as the App's agent record: numbered in its thread in the
   * order this window saw them, its id the path below `<thread>/agent/`
   * (what `session.agent` reads), its times when this window saw it start
   * and end (the node has none).
   */
  private agentOf(node: ReplicaNode): Agent {
    const thread = threadOf(node.address) ?? ""
    let seen = this.agentsSeen.get(node.address)
    if (!seen) {
      const n = [...this.agentsSeen.keys()].filter((a) => threadOf(a) === thread).length + 1
      // The todo it took: the one in progress when this window first saw it.
      const todo = this.todos.get(thread)?.find((t) => t.status === "in_progress")?.content
      seen = { n, started: Date.now(), ...(todo ? { todo } : {}) }
      this.agentsSeen.set(node.address, seen)
    }
    const agent = agentInfo(node, seen.n)
    agent.id = node.address.slice(`${thread}/agent/`.length)
    // The server's start time (tree 1.5), else when this window first saw it.
    if (agent.started_at === 0) agent.started_at = seen.started
    const parent = node.address.slice(0, node.address.lastIndexOf("/agent/"))
    if (parent !== thread) agent.parent = parent.slice(`${thread}/agent/`.length)
    if (agent.state === "done" || agent.state === "failed") agent.ended_at = seen.ended ??= Date.now()
    if (seen.todo) agent.todo = seen.todo
    return agent
  }

  /** Every top-level Thread node as the threads list reads it. */
  private threadInfos(): ThreadInfo[] {
    return this.ofType("Thread")
      .filter((n) => isTopThread(n.address))
      .map((n) => {
        const p = n.props
        const str = (k: string) => {
          const v = p.get(k)
          return typeof v === "string" ? v : ""
        }
        const since = p.get("updated_ms")
        return {
          address: n.address,
          title: str("title"),
          status: str("status"),
          backend: str("backend"),
          cwd: str("cwd"),
          sinceMs: typeof since === "number" ? since : typeof since === "bigint" ? Number(since) : 0,
          windows: this.attachedTo(n.address),
        }
      })
  }

  /** A thread's todos changed (a TodoWrite call): an open plan shows them. */
  private todosChanged(thread: string, todos: Todo[]): void {
    this.todos.set(thread, todos)
    this.agentsLists.changed()
  }

  /**
   * A subagent's own log, decoded, as far as it goes now: read until it is
   * live (or the open timeout), then closed. Its live events are not
   * followed: the window fetches it again when it opens it again.
   */
  private agentLog(address: string): Promise<Event[]> {
    const log = this.client.log(address)
    const events: Event[] = []
    return new Promise<Event[]>((resolve) => {
      let stop = () => {}
      const done = () => {
        clearTimeout(timer)
        stop()
        log.close()
        resolve(events)
      }
      const timer = setTimeout(done, this.openTimeoutMs)
      stop = log.batches.connect((b) => {
        if (b.reset) events.length = 0
        for (const e of b.entries) events.push(...this.decoders.decode(toRecord(address, e)))
        if (b.live) done()
      })
    })
  }

  /** An Agent node changed: the App's agent record, live, for its thread. */
  private agentChanged(node: ReplicaNode): void {
    const thread = threadOf(node.address)
    if (!thread) return
    this.emit({ type: "event", session_id: thread, seq: this.open.get(thread)?.seq ?? 0, event: { kind: "agent", agent: this.agentOf(node) } })
  }

  /**
   * A prompt shows once, when it is open and has its choices: the App
   * takes a second pick with the same ui_id as a replay, so a pick shown
   * before its choices came would stay empty.
   */
  private promptChanged(node: ReplicaNode): void {
    if (this.packsWaiting.delete(node.address)) this.showPack(node.address, "open")
    if (this.packs.has(node.address) && node.props.get("status") !== "open") this.showPack(node.address, "close")
    if (isAsk(node)) return this.askChanged(node)
    const piece = promptPiece(node)
    const thread = threadOf(node.address)
    // Open, and the server wrote no choices (an empty list, not one still to come): the prompt takes free text.
    const choices = node.props.get("choices")
    if (piece && thread && node.props.get("status") === "open" && Array.isArray(choices) && choices.length === 0) {
      if (this.textPrompts.has(node.address)) return
      this.textPrompts.add(node.address)
      const question = { question: piece.title, header: "", multi_select: false, options: [] }
      this.emit({ type: "event", session_id: thread, seq: this.open.get(thread)?.seq ?? 0, event: { kind: "question", request_id: node.address, questions: [question] } })
      return
    }
    if (!piece && this.textPrompts.delete(node.address)) return this.textPromptClosed(node.address)
    if (piece) {
      if (this.prompts.has(node.address) || piece.options.length === 0) return
      this.prompts.add(node.address)
      this.ui({ type: "ui", ui_id: node.address, piece, ...(thread ? { session_id: thread } : {}) })
    } else if (this.prompts.delete(node.address)) {
      this.ui({ type: "ui", ui_id: node.address, piece: { kind: "answered", ui_id: node.address }, ...(thread ? { session_id: thread } : {}) })
    }
  }

  /**
   * An ask's prompt (it has a form). Only the window the ask went to pops
   * it up, through the intent (spec 5.4). Any other window may answer it,
   * so one with the ask's thread lists it as a question card in that chat,
   * which pops nothing up; an ask with no thread, or a paged one, shows
   * only where it went.
   */
  private askChanged(node: ReplicaNode): void {
    const address = node.address
    if (node.props.get("status") !== "open") {
      this.intents.promptGone(address)
      if (this.askCards.delete(address)) this.textPromptClosed(address)
      return
    }
    const thread = threadOf(address)
    if (!thread || this.intents.asking(address) || this.askCards.has(address)) return
    // A paged ask lists no choices here and a card cannot page them, so it
    // shows only where it went: typed text is no picked id.
    if (typeof node.props.get("source") === "string") return
    const choices = askChoices(node)
    this.askCards.set(address, choices.map((c) => c.id))
    const asked = node.props.get("question")
    const question = { question: typeof asked === "string" ? asked : "", header: "", multi_select: false, options: choices.map((c) => ({ label: c.label, description: c.detail })) }
    // A pick or a confirm takes one of its choices only (no `Other`); a text ask takes what is typed.
    this.emit({ type: "event", session_id: thread, seq: this.open.get(thread)?.seq ?? 0, event: { kind: "question", request_id: address, questions: [question], ...(choices.length > 0 ? { cut: true } : {}) } })
  }

  /**
   * A pack view (plugin API v3 spec 11.3): the list of what the folder
   * proposes under the input, then one pick that answers it. Its Prompt
   * may reach the replica after the intent: it shows when it does. Close,
   * or the prompt closing anywhere, takes the pick away.
   */
  private showPack(address: string, op: IntentOp): void {
    if (op === "close") {
      this.packsWaiting.delete(address)
      if (this.packs.delete(address)) this.ui({ type: "ui", ui_id: address, piece: { kind: "answered", ui_id: address } })
      return
    }
    if (this.packs.has(address)) return
    const pack = packOf(this.node(address))
    if (!pack) {
      this.packsWaiting.add(address)
      return
    }
    if (!pack.waiting) return
    const pick = packPick(pack)
    this.packs.set(address, pick.answers)
    this.ui({ type: "ui", ui_id: `${address}:list`, piece: { kind: "reply", text: packText(pack), tone: "normal" } })
    this.ui({ type: "ui", ui_id: address, piece: { kind: "pick", title: pick.title, options: pick.options } })
  }

  /** A free-text prompt closed (answered anywhere, timed out, removed): its card goes. */
  private textPromptClosed(address: string): void {
    const thread = threadOf(address)
    if (!thread) return
    this.emit({ type: "event", session_id: thread, seq: this.open.get(thread)?.seq ?? 0, event: { kind: "approval_resolved", request_id: address } })
  }

  /**
   * Answers a free-text prompt with the text typed into its card; the
   * server decides, as for a pick (replyPrompt). A lost answer or an error
   * shows the server's words once; the card goes either way.
   */
  private async answerText(address: string, text: string): Promise<object> {
    const replica = this.trees.find((t) => t.replica.node(address))?.replica
    let out: AnswerResult = { kind: "not_open", status: "" }
    if (replica) {
      try {
        out = await answerPrompt(this.client, replica, address, text)
      } catch (e) {
        if (!(e instanceof H7Error)) throw e
        this.say(address, serverText(e), "error")
        return {}
      }
    }
    if (out.kind === "answered") return {}
    if (out.kind === "lost") this.say(address, serverText(out), "warn")
    if (this.textPrompts.delete(address) || this.askCards.delete(address)) this.textPromptClosed(address)
    return {}
  }

  /** Answers an ask listed as a card: the chosen label stands for its answer; a text ask's answer is what was typed. */
  private answerAsk(address: string, label: string): Promise<object> {
    const node = this.node(address)
    const choice = node ? askChoices(node).find((c) => c.label === label) : undefined
    return this.answerText(address, choice?.id ?? label)
  }

  /** A notice shows once, on the first change that has its message: the App keeps notices in the transcript. */
  private noticeChanged(node: ReplicaNode): void {
    if (this.notices.has(node.address) || !node.props.get("message")) return
    this.notices.add(node.address)
    const thread = threadOf(node.address)
    this.ui({ type: "ui", ui_id: node.address, piece: noticePiece(node, this.client.warnings), ...(thread ? { session_id: thread } : {}) })
  }

  /**
   * Spec 10.1 "3 waiting": calls the link holds back count in the status
   * line's `N waiting on limits`, with the Limits nodes' waits. Never a
   * line in the chat: it comes and goes with the server's load.
   */
  private waitingChanged(n: number): void {
    this.linkWaits = n
    this.limitsChanged()
  }

  /** The Limits nodes' waits, summed over every node this window follows, and the link's own: sent when the sum changes. */
  private limitsChanged(): void {
    const count = this.ofType("Limits").reduce((n, node) => n + limitsWaiting(node), this.linkWaits)
    if (count === this.serverWaits) return
    this.serverWaits = count
    for (const fn of this.limitsFns) fn(count)
  }

  private updateChanged(): void {
    const ready = this.ofType("Server")
      .map((n) => n.props.get("update_ready"))
      .find((v): v is string => typeof v === "string" && v !== "")
    if (ready === this.updateShown) return
    this.updateShown = ready
    for (const fn of this.updateFns) fn(ready)
  }

  /**
   * The plan's limits belong to the login: what another thread on it was
   * told last counts for the shown thread too, and a thread that moved has
   * those of the login it is on now. A server without the call shows what
   * the thread's own log says.
   */
  private async showPlanLimits(): Promise<void> {
    const thread = this.shown
    const on = thread === undefined ? undefined : this.login(thread)
    this.limitsOn = on
    if (thread === undefined || on === undefined) return
    const asked = ++this.limitsAsked
    const event = await this.ports.planLimits(on).catch(() => undefined)
    // Asked again since, or the window shows another thread or login now.
    if (!event || asked !== this.limitsAsked || this.shown !== thread || this.login(thread) !== on) return
    this.emit({ type: "event", session_id: thread, seq: this.open.get(thread)?.seq ?? 0, event: event as unknown as Event })
  }

  /** The backend or account a thread is on. Its log is ahead of its node after a move. */
  login(thread: string): string | undefined {
    const props = this.node(thread)?.props
    const backend = props?.get("backend")
    const on = routeFromProp(props?.get("route")) ?? (typeof backend === "string" && backend !== "" ? { backend } : undefined)
    return this.open.get(thread)?.movedTo ?? (on && loginOf(on))
  }

  /** `down` after `up` is a loss; the first `up` after it is back. `gone` comes from client.gone. */
  private statusChanged(s: LinkStatus): void {
    const was = this.status
    this.status = s
    if (was === "up" && (s === "down" || s === "connecting")) {
      this.wasDown = true
      for (const fn of this.lostFns) fn(this.stopping)
    } else if (s === "up" && this.wasDown) {
      this.wasDown = false
      // A server that came back is a new run, whatever this window asked before.
      this.stopping = false
      for (const fn of this.backFns) fn()
      void this.showPlanLimits()
      this.accountsChanged()
    }
  }

  /**
   * Why a picker over catalog option `option` cannot open now (an intent's
   * picker view); undefined when it can. The model, the backend and a
   * thread's options need a chat open; a setting does not.
   */
  private pickerProblem(option: string): string | undefined {
    const thread = this.shown
    if (this.catalog.settings().some((o) => o.id === option)) return undefined
    if (!thread) return "no chat is open here"
    if (option === "model" || option === "backend") return undefined
    return this.catalog.effortOptions(thread).some((o) => o.id === option) ? undefined : `the catalog lists no option ${option} for this chat`
  }

  /**
   * The key bindings the App runs through `ui.key`: the threads list and
   * the plan (the TUI's own actions, contract spec 5.7), then the plugins'
   * key actions (catalog/main.actions, source plugin:<name>). All go
   * through `keymap` after the TUI's other keys: a plugin key one of those
   * has loses it (a key_conflict warning), even one the person bound in
   * config.toml [keys] (keysFrom), which keymap would put first. Keys for
   * the transcript or a plugin's own surface are not bound yet.
   */
  private pluginKeysChanged(): void {
    const builtin = (id: string, keys: readonly string[]) => create(ActionSchema, { id, keys: [...keys], mode: ActionMode.GLOBAL, source: "builtin" })
    const own = boundActions(linkCaps([])).map(([id, keys]) => builtin(id, keys))
    const lists = Object.entries(LIST_KEYS).map(([id, keys]) => {
      const a = builtin(id, keys)
      a.label = ACTIONS[id as keyof typeof LIST_KEYS].label
      a.doc = ACTIONS[id as keyof typeof LIST_KEYS].doc
      return a
    })
    // keymap puts a person's own binding first, so a plugin key from
    // [keys] on one of the TUI's keys is taken out here: the TUI keeps it.
    const tuiKeys = new Map<string, string>()
    for (const a of [...own, ...lists]) for (const k of a.keys) if (!tuiKeys.has(k)) tuiKeys.set(k, a.id)
    const taken: { key: string; kept: string; dropped: string }[] = []
    const plugins = this.catalog
      .actions()
      .filter((a) => a.source.startsWith("plugin:") && (a.mode === ActionMode.GLOBAL || a.mode === ActionMode.COMPOSER))
      .map((a) => {
        if (a.keysFrom === undefined) return a
        const keys = a.keys.filter((raw) => {
          const key = raw.trim().split(/\s+/).join(" ")
          const kept = tuiKeys.get(key)
          if (kept !== undefined) taken.push({ key, kept, dropped: a.id })
          return kept === undefined
        })
        return keys.length === a.keys.length ? a : create(ActionSchema, { ...a, keys })
      })
    const map = keymap([...own, ...lists, ...plugins])
    // Each key a plugin lost is a warning, shown once (intentWarned). The
    // TUI's own keys all go in as global here, so two of them on one key
    // (esc: deny a card, stop a turn) act in different places and are no conflict.
    const fromPlugin = new Set(plugins.map((a) => a.id))
    this.keyConflicts = [...taken, ...map.conflicts.filter((c) => fromPlugin.has(c.dropped)).map((c) => ({ key: c.key, kept: c.kept, dropped: c.dropped }))]
    for (const c of this.keyConflicts) this.intentWarnings.warn({ kind: "key_conflict", detail: c.key })
    const ownIds = new Set(own.map((a) => a.id))
    const keys = new Map<string, CatalogAction>()
    const bindings: KeyBinding[] = []
    for (const { action, keys: bound } of map.actions) {
      if (ownIds.has(action.id)) continue
      // which-key and help mark a key that came from the person's config.
      const description = `${action.doc || action.label}${action.keysFrom === undefined ? "" : " (yours)"}`
      for (const key of bound) {
        keys.set(key, action)
        bindings.push({ key, action: action.id, description })
      }
    }
    this.boundKeys = keys
    const sent = JSON.stringify(bindings)
    // As 0.5's agents plugin did, the window gets its bindings once a thread opens.
    if (this.pluginKeysSent === undefined || sent === this.pluginKeysSent) return
    this.pluginKeysSent = sent
    this.ui({ type: "ui", ui_id: PLUGIN_KEYS_UI, piece: { kind: "keys", bindings } })
  }

  /**
   * A warning from intents or key bindings. A key two actions want shows a
   * notice once: who kept it and who lost it (spec 5.7). A declined intent
   * or one this window does not know already shows its line under the
   * input (IntentHandler), so it adds nothing here.
   */
  private intentWarned(w: ClientWarning): void {
    if (w.kind !== "key_conflict") return
    const lost = this.keyConflicts.filter((c) => c.key === w.detail)
    const ui_id = `h7:keys:${w.kind}:${w.detail}`
    if (this.catalogWarnings.has(ui_id)) return
    this.catalogWarnings.add(ui_id)
    const who = lost.map((c) => `${c.dropped} loses it to ${c.kept}`).join("; ")
    this.ui({ type: "ui", ui_id, piece: { kind: "notice", text: `two actions want the key ${w.detail}${who ? `: ${who}` : ""}`, level: "warn" } })
  }

  /** A key bound to a plugin's action: `plugin.key` about the thread shown; its reply is handled like a command's. */
  private async pluginKey(key: string): Promise<void> {
    const action = this.boundKeys.get(key)
    if (!action || !action.source.startsWith("plugin:")) return
    try {
      await this.intentHandler.pressAction(action, this.shown)
    } catch (e) {
      this.say(`${PLUGIN_KEYS_UI}:${action.id}`, e instanceof H7Error ? serverText(e) : (e as Error).message, "error")
    }
  }

  private emit(m: EventMessage): void {
    for (const fn of this.events) fn(m)
  }

  private ui(m: UiMessage): void {
    for (const fn of this.uis) fn(m)
  }
}

/** A prompt an intent's ask opened: it has a form. */
function isAsk(node: ReplicaNode): boolean {
  const form = node.props.get("form")
  return form !== undefined && form !== null && form !== 0 && form !== 0n
}

/**
 * An ask's answers as its Prompt node has them: `choices` holds what is
 * sent back (yes and no, or each pick's id), `choices_detail` the labels.
 * A text ask has none.
 */
function askChoices(node: ReplicaNode): { id: string; label: string; detail: string }[] {
  const ids = node.props.get("choices")
  const detail = node.props.get("choices_detail")
  const details = (Array.isArray(detail) ? detail : []).flatMap((d) => {
    if (!(d instanceof Uint8Array)) return []
    try {
      return [fromBinary(AskChoiceSchema, d)]
    } catch {
      return []
    }
  })
  return (Array.isArray(ids) ? ids : []).flatMap((id) => {
    if (typeof id !== "string") return []
    const c = details.find((d) => d.id === id)
    const label = c?.label || (id === "yes" ? "Yes" : id === "no" ? "No" : id)
    return [{ id, label, detail: c?.detail ?? "" }]
  })
}

/** The todos a TodoWrite call sets (Claude's `{ todos: [{ content, status, activeForm }] }`); none for any other event. */
export function todosOf(event: Event): Todo[] | undefined {
  if (event.kind !== "tool_call" || event.name !== "TodoWrite") return undefined
  const list = (event.input as { todos?: unknown } | null)?.todos
  if (!Array.isArray(list)) return undefined
  return list.flatMap((t): Todo[] => {
    const o = t as { content?: unknown; status?: unknown; activeForm?: unknown }
    if (typeof o?.content !== "string") return []
    return [{ content: o.content, status: typeof o.status === "string" ? o.status : "pending", ...(typeof o.activeForm === "string" ? { active_form: o.activeForm } : {}) }]
  })
}

/** The log kinds that add, change or take away a route row. */
const ROUTE_KINDS: ReadonlySet<string> = new Set([
  "thread.route_requested",
  "thread.route_changed",
  "thread.seed_sent",
  "thread.context_summary",
  "thread.user_message",
  "thread.turn_started",
  "thread.turn_ended",
])

/**
 * The SDK's TranscriptReducer beside the log decoders, for what the
 * reducer owns (routes spec 11): the route, pending route, seed and
 * summary rows, and the route that wrote each agent answer. A summary
 * turn's own rows fold into its summary row, so they are not shown again.
 */
class RouteRows {
  private reducer: TranscriptReducer
  /** The route rows shown, by key, as last drawn. */
  private shown = new Map<string, string>()

  constructor(
    private readonly thread: string,
    private readonly catalog: Catalog,
  ) {
    this.reducer = new TranscriptReducer(thread)
  }

  reset(): void {
    this.reducer = new TranscriptReducer(this.thread)
    this.shown.clear()
  }

  /** The events of entry `e`: its decoded ones with their origin, then the route rows it changed. */
  add(e: LogEntry, decoded: Event[]): Event[] {
    this.reducer.apply({ reset: false, live: false, entries: [e] })
    const rows = this.reducer.rows()
    const key = `e${e.seq}`
    // An entry's row is near the end: look from there.
    const own = rows.findLast((r) => r.key === key)
    // Folded into a summary: the summary row stands for it.
    if (!own && rows.findLast((r) => r.kind === "summary")?.rows.some((x) => x.key === key) === true) decoded = []
    const origin = own?.kind === "message" && own.origin ? routeLabel(own.origin, this.catalog, this.thread) : undefined
    const out = decoded.map((ev) => (origin !== undefined && ev.kind === "text" ? { ...ev, origin } : ev))
    if (!ROUTE_KINDS.has(e.kind)) return out
    const now = new Set<string>()
    for (const row of rows) {
      const ev = this.routeEvent(row)
      if (!ev) continue
      now.add(row.key)
      const drawn = JSON.stringify(ev)
      if (this.shown.get(row.key) === drawn) continue
      this.shown.set(row.key, drawn)
      out.push(ev)
    }
    for (const gone of [...this.shown.keys()].filter((k) => !now.has(k))) {
      this.shown.delete(gone)
      out.push({ kind: "route", key: gone, tone: "pending", text: "", gone: true })
    }
    return out
  }

  private routeEvent(row: TranscriptRow): Extract<Event, { kind: "route" }> | undefined {
    const text = routeRowText(row, this.catalog, this.thread)
    if (text === undefined) return undefined
    switch (row.kind) {
      case "route":
        return { kind: "route", key: row.key, tone: "route", text }
      case "pending_route":
        return { kind: "route", key: row.key, tone: "pending", text }
      case "seed":
        return { kind: "route", key: row.key, tone: "seed", text }
      case "summary":
        return { kind: "route", key: row.key, tone: "summary", text, ...(row.done ? { body: row.text } : {}) }
      default:
        return undefined
    }
  }
}

// Tree nodes as the App's pieces: a Context node as a chip, an Agent as an
// agent, a Prompt as a pick, a Notice as a notice.

const text = (p: Prop | undefined): string => (typeof p === "string" ? p : "")
const num = (p: Prop | undefined): number => (typeof p === "number" ? p : typeof p === "bigint" ? Number(p) : 0)
const count = (p: Prop | undefined): number | undefined => (typeof p === "number" ? p : typeof p === "bigint" ? Number(p) : undefined)

/** A Context node (`<thread>/context/<id>`) as the App's chip: the server names no plugin, its title says what it is. */
export function chipOf(node: ReplicaNode): Chip {
  const id = node.address.slice(node.address.lastIndexOf("/") + 1)
  const p = node.props
  return { id: Number(id), plugin: "", title: text(p.get("title")), body: text(p.get("body")), kind: text(p.get("kind")) || "text", sticky: false }
}

/** The thread an address is under: h7://o/n/thread/1/agent/7 is under h7://o/n/thread/1. */
export function threadOf(address: string): string | undefined {
  const m = /^(h7:\/\/[^/]+\/[^/]+\/thread\/[^/]+)(\/|$)/.exec(address)
  return m?.[1]
}

function agentState(status: string): AgentState {
  if (status === "waiting") return "waiting"
  if (status === "done" || status === "ended") return "done"
  if (status === "failed") return "failed"
  return "running"
}

/** What waits on one Limits node (spec 10.1 "3 waiting"): its rate buckets, spawns and helpers. */
export function limitsWaiting(node: ReplicaNode): number {
  const p = node.props
  return num(p.get("rate_waiting")) + num(p.get("spawns_waiting")) + num(p.get("helpers_waiting"))
}

export function agentInfo(node: ReplicaNode, n: number): Agent {
  const p = node.props
  const action = text(p.get("action"))
  return {
    id: node.address.split("/").at(-1) ?? node.address,
    n,
    name: text(p.get("name")) || "agent",
    kind: "agent",
    state: agentState(text(p.get("status"))),
    // When it started (tree 1.5); 0 from an older server.
    started_at: count(p.get("started_ms")) ?? 0,
    tools: count(p.get("tools")) ?? 0,
    tokens: num(p.get("tokens")),
    todos: [],
    ...(action ? { action } : {}),
  }
}

/** A Prompt node as a pick; none once it is no longer open. */
export function promptPiece(node: ReplicaNode): Extract<UiPiece, { kind: "pick" }> | undefined {
  const p = node.props
  const status = text(p.get("status"))
  if (status !== "" && status !== "open") return undefined
  const choices = p.get("choices")
  const options = Array.isArray(choices) ? choices.map((c) => ({ label: text(c) })) : []
  return { kind: "pick", title: text(p.get("question")), options }
}

function level(l: string): Level {
  return l === "warn" || l === "error" ? l : "info"
}

/**
 * A Notice node's `problem` prop (error codes spec 9.3): the message's bytes,
 * or a record of its fields. Undefined from an older server, which sends
 * none: the class then comes from the code (problemOf).
 */
export function problemProp(prop: Prop | undefined): PbProblem | undefined {
  if (prop instanceof Uint8Array) {
    try {
      return fromBinary(ProblemSchema, prop)
    } catch {
      return undefined
    }
  }
  if (prop === null || typeof prop !== "object" || Array.isArray(prop)) return undefined
  const r = prop as { readonly [key: string]: Prop }
  const str = (k: string) => (typeof r[k] === "string" ? (r[k] as string) : undefined)
  const enm = (k: string) => (typeof r[k] === "string" || typeof r[k] === "number" ? (r[k] as string | number) : undefined)
  const wait = r.retry_after_ms ?? r.retryAfterMs
  // The decoders of @h7/client read an enum by number or by name.
  return {
    code: str("code") ?? "",
    message: str("message") ?? "",
    next: str("next") ?? "",
    fix: str("fix"),
    cause: str("cause"),
    class: enm("class"),
    severity: enm("severity"),
    fixer: enm("fixer"),
    retry: enm("retry"),
    show: enm("show"),
    retryAfterMs: typeof wait === "number" || typeof wait === "bigint" ? BigInt(wait) : undefined,
    from: str("from") ?? "server",
  } as unknown as PbProblem
}

/** A Notice node as a notice piece: drawn through present() when it has a code (error codes spec 10.1). An unknown code warns on `warnings`. */
export function noticePiece(node: ReplicaNode, warnings?: ProblemWarnings): Extract<UiPiece, { kind: "notice" }> {
  const p = node.props
  const next = text(p.get("next"))
  const code = text(p.get("code"))
  const message = text(p.get("message"))
  if (code) {
    const shown = shownProblem(problemOf({ code, message, next, problem: problemProp(p.get("problem")) }, warnings))
    return { kind: "notice", text: shown.text, level: shown.level, problem: shown.problem }
  }
  return { kind: "notice", text: next ? `${message}\n${next}` : message, level: level(text(p.get("level"))) }
}

export function toRecord(thread: string, e: LogEntry): LogRecord {
  return { thread, seq: e.seq, kind: e.kind, actor: e.actor, timeMs: e.timeMs, payload: e.payload }
}
