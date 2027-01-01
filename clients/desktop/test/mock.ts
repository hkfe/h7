// A stand-in for an h7-server in memory, for the tests and `npm run
// dev:mock`. Never part of the app. The page's own link (SdkServer) runs on
// the SDK's FakeGateway: the threads are its nodes and logs, and the service
// ports are served here, with a send queue, turns, the catalog and the chats
// stored outside H7. The Rust core's answers to what lasts stand in front
// (./core_rules.ts). A message starts a turn that runs until the test or the
// scene ends it (`reply`), as an agent would.
//
// It uses nothing of Bun or Node: dev:mock runs it inside the browser.

import { create, type DescMessage, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import { type H7Client, H7Error } from "@h7/client"
import { CommandSchema, OptionKind, OptionSchema } from "@h7/client/pb/h7/svc/catalog_pb"
import { QueuedMessageSchema } from "@h7/client/pb/h7/svc/tree_pb"
import { FakeGateway } from "@h7/client/testing"

import { type ErrorCode, OpenError, ServerError } from "../src/connection/errors"
import type { Attached, Request } from "../src/connection/messages"
import { QUEUE_CHANGED } from "../src/connection/sdk/queue"
import type { Used } from "../src/connection/sdk/facts"
import { SdkServer } from "../src/connection/sdk/server"
import type { CatalogPick, Decoders, Delta, Ports } from "../src/connection/sdk/types"
import type { Account, Agent, Chat, Event, QueueOp, SessionInfo } from "../src/model"
import { type AskEvent, AskRules, bypassDialog, type Dialog, type DialogAnswer, Dialogs, isAsk, modeRule, type Refused } from "./core_rules"
import { createdIn, decoders, fakeClient, fakePorts, NODE, say, statusProps } from "./sdk_fakes"

/** What an agent does in a thread: what its log has, or a change of the thread's record. */
export type Played = Event | { kind: "status"; model?: string; mode?: string; effort?: string; busy: boolean }

/** A thread's record as a test or a scene gives it: `session_id` may be the last part of its address only. */
export type Given = Partial<SessionInfo>

interface Waiting {
  id: string
  rev: number
  text: string
  images: number
}

interface Thread {
  info: SessionInfo
  log: Event[]
  /** Each subagent's own events, by its id. */
  agents: Map<string, Event[]>
  /** What waits for the turn to end, first to go first. */
  queue: Waiting[]
  /** A turn's end sends none of it until one is sent now. */
  paused: boolean
  nextQueued: number
  /** What its turns cost, in dollars. */
  cost: number
  /** How many turns started here or were stopped. */
  turns: number
}

/** A command of the server's list. */
export interface MockCommand {
  name: string
  description: string
  /** `builtin`, `claude`, `user`, `project`, `skill:…` or `plugin:…`. */
  source: string
}

/** What the server lists of commands: H7's own, and some of the agent's. */
export const COMMANDS: readonly MockCommand[] = [
  { name: "help", description: "Keys and commands", source: "builtin" },
  { name: "version", description: "H7's version and debug details", source: "builtin" },
  { name: "info", description: "This thread: its folder, chat and environment", source: "builtin" },
  { name: "review", description: "Review a pull request", source: "project" },
  { name: "release-notes", description: "Draft the notes of a release", source: "user" },
  { name: "csv-check", description: "Check a CSV file against its schema", source: "skill:csv-check" },
  { name: "tracker:issue", description: "Open an issue in the tracker", source: "plugin:tracker" },
  { name: "compact", description: "Free up context by summarising the conversation so far", source: "claude" },
  { name: "cost", description: "Show the total cost and duration of the session", source: "claude" },
]

const choices = (all: Record<string, string>) => Object.entries(all).map(([value, help]) => ({ value, label: value, help }))
const EFFORTS = { low: "Quick answers, little thinking", medium: "Some thinking, for everyday tasks", high: "Thinks it through", max: "Thinks as long as it needs" }
const MODES = { default: "Ask before edits and commands", acceptEdits: "Make edits without asking; ask before commands", plan: "Read and plan only; change nothing", auto: "The agent decides what to ask", bypassPermissions: "Never ask" }
/** The logins of the providers: Claude Code has three. */
const ACCOUNTS: Account[] = [
  { id: "claude", backend: "claude", name: "Main", state: "ready", billing: "plan", isDefault: false, removed: false },
  { id: "claude.k7fm2q9x", backend: "claude", name: "Work", state: "ready", billing: "plan", isDefault: true, removed: false },
  { id: "claude.uni0uni0", backend: "claude", name: "Uni", state: "signed_out", billing: "unknown", isDefault: false, removed: false },
  { id: "codex", backend: "codex", name: "Main", state: "ready", billing: "plan", isDefault: true, removed: false },
]

const MODELS: Record<string, Record<string, string>> = {
  claude: { opus: "The most capable, for complex work", sonnet: "Fast and capable, for everyday tasks", haiku: "The fastest, for quick answers" },
  codex: { "gpt-5.2-codex": "For code" },
}

const bin = <D extends DescMessage>(schema: D, init: MessageInitShape<D>) => toBinary(schema, create(schema, init))
const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms))

/** What the user answered, as the server took it. */
export type Answered = { session_id: string; ask: AskEvent; decision?: string; input?: unknown; reason?: string; scope?: string; answers?: Record<string, string> }

export interface MockOptions {
  /** The clock of the core's first second and pauses; a test may move it. */
  now?: () => number
  /** How many redials in a row fail before a link is gone; without end by default. */
  redials?: number
}

/** The page's link to the mock: what the page asks goes through the core's rules first. */
class MockLink extends SdkServer {
  readonly asks: AskRules
  private readonly unanswered = new Set<() => void>()

  constructor(
    client: H7Client,
    ports: Ports,
    reads: Decoders,
    private readonly mock: MockServer,
  ) {
    super(client, ports, reads, { answerAfterBackMs: 30 })
    this.asks = new AskRules(mock.now)
    this.onEvent(({ session_id, event }) => this.asks.heard(session_id, event))
    this.onGone(() => this.over())
    // In place of the link's own `handle`: the link still waits for it as for a server's answer.
    const inside = this as unknown as { handle: (r: Request, attached?: Attached) => Promise<unknown> }
    const handle = inside.handle.bind(this)
    inside.handle = async (r, attached) => {
      mock.received.push(r)
      if (mock.silent.has(r.type)) return this.never()
      const late = mock.slow.get(r.type)
      if (late) await sleep(late)
      const no = mock.refuse.get(r.type)
      if (no) throw new ServerError(no.code, no.message)
      await mock.cleared(this, r)
      if (r.type === "session.agent") return mock.agent(r.session_id, r.agent_id)
      return handle(r, (reply) => {
        this.asks.opened(reply.session, reply.transcript)
        attached?.(reply)
        mock.follows(reply.session.session_id)
      })
    }
  }

  /** An answer that never comes: it fails once the link is over, as the client's own calls do. */
  never(): Promise<never> {
    return new Promise((_, reject) => this.unanswered.add(() => reject(new ServerError("unavailable", "the connection closed"))))
  }

  override close(): void {
    this.over()
    super.close()
  }

  private over() {
    for (const fail of this.unanswered) fail()
    this.unanswered.clear()
  }

  override async select(thread: string, pick: CatalogPick): Promise<void> {
    const { mode } = pick.options
    if (mode !== undefined) await this.mock.asks(() => modeRule(mode, this.mock.record(thread)))
    return super.select(thread, pick)
  }
}

export class MockServer {
  /** Why no connection opens; they do without. */
  down: OpenError | undefined
  /** What each page asked, in order. */
  readonly received: Request[] = []
  /** Types answered this many ms late: for races. */
  readonly slow = new Map<string, number>()
  /** Types refused, and why. */
  readonly refuse = new Map<string, { code: ErrorCode; message: string }>()
  /** Types that get no answer. */
  readonly silent = new Set<string>()
  /** Events each coming open plays right after its reply; first in, first out. */
  readonly after: Event[][] = []
  /** A message started a turn in thread `id`: a scene answers it. Without one the test does (`reply`). */
  onTurn: ((id: string, text: string) => void) | undefined
  /** The connections of the next this many messages drop once they are taken, before the reply. */
  cutSends = 0
  /** The mode new threads start in. */
  newMode = "default"
  /** The model they are on; none is known until the agent runs. */
  newModel: string | undefined = "opus"
  /** The reply to a message comes after its turn's first events, as it may from the server. */
  replyLast = false
  /** How the user answers the core's dialogs: yes, unless a test says otherwise. */
  confirm: (dialog: Dialog) => DialogAnswer | Promise<DialogAnswer> = () => "yes"
  /** Hears each answer the server took, after its reply: what the agent does next. */
  onAnswer: (answered: Answered) => void = () => {}
  /** Threads whose agent cannot run a changed input, as Codex. */
  readonly fixedInput = new Set<string>()
  readonly now: () => number
  /** The server's nodes and logs, once it is made. */
  gw: FakeGateway | undefined
  private readonly ready: Promise<FakeGateway>
  private readonly dialogs: Dialogs
  /** The threads in bypass mode that the user said may be written to. */
  private readonly bypass = new Set<string>()
  private readonly threads = new Map<string, Thread>()
  private readonly stored = new Map<string, { chat: Chat; log: Event[] }>()
  private readonly links = new Set<MockLink>()
  private readonly deltas = new Set<(d: Delta) => void>()
  private readonly waits: ((gw: FakeGateway) => void)[] = []
  /** Each thread's properties as they were last set, by its address and name. */
  private readonly set = new Map<string, string>()
  private made = 0
  private uis = 0

  constructor(private readonly options: MockOptions = {}) {
    this.now = options.now ?? Date.now
    this.dialogs = new Dialogs(this.now)
    this.ready = FakeGateway.create(NODE).then((gw) => {
      this.gw = gw
      for (const run of this.waits.splice(0)) run(gw)
      return gw
    })
    this.on((gw) => this.catalog(gw))
  }

  /** The core's dialogs that came up, in order. */
  get asked(): readonly Dialog[] {
    return this.dialogs.shown
  }

  // The page's side.

  /** Connects a window, as `connectWire` does for the page. */
  readonly connect = async (): Promise<SdkServer> => {
    if (this.down) throw this.down
    const gw = await this.ready
    const client = await fakeClient(gw, `desktop${++this.made}`, {
      dial: (...args) => (this.down ? Promise.reject(this.down) : gw.dial(...args)),
      ...(this.options.redials === undefined ? {} : { maxRedials: this.options.redials }),
    })
    const link = new MockLink(client, this.ports(gw), decoders, this)
    this.links.add(link)
    const close = link.close.bind(link)
    link.close = () => {
      this.links.delete(link)
      close()
    }
    return link
  }

  /** The requests of `type` that came. */
  requests<T extends Request["type"]>(type: T): Extract<Request, { type: T }>[] {
    return this.received.filter((m): m is Extract<Request, { type: T }> => m.type === type)
  }

  // What the test or the scene makes happen. A thread is named by its address, or by the last part of it.

  /** The addresses of the threads, oldest first. */
  ids(): string[] {
    return [...this.threads.keys()]
  }

  readonly address = (id: string) => (id.startsWith("h7://") ? id : `${NODE}/thread/${id}`)

  /** A new thread, its log `events`. Its address. */
  thread(change: Given = {}, events: readonly Played[] = []): string {
    const id = this.address(change.session_id ?? `new${++this.made}`)
    const info: SessionInfo = { rev: 1, title: "", pinned: false, cwd: "/work/demo", mode: "default", busy: false, waiting: false, attached_clients: 0, model: "opus", backend: { id: "claude", name: "Claude" }, since_ms: 1, ...change, session_id: id, chat_id: id }
    const thread: Thread = { info, log: [], agents: new Map(), queue: [], paused: false, nextQueued: 1, cost: 0, turns: 0 }
    this.threads.set(id, thread)
    this.on((gw) => createdIn(gw, id, info.cwd, info.title))
    const { backend } = info
    // An agent of the user's own config is in the catalog by its name there.
    if (backend && !Object.hasOwn(MODELS, backend.id)) this.on((gw) => gw.set(`${NODE}/catalog/main/provider/${backend.id}`, "Provider", "label", backend.name))
    for (const event of events) this.take(thread, event)
    // What `change` says holds over what the events made of it.
    thread.info = { ...thread.info, ...change, session_id: id, chat_id: id }
    if (change.queued) this.queueAs(thread, change.queued)
    this.show(thread)
    return id
  }

  /** A chat stored outside H7. */
  chat(chat: Partial<Chat> & { id: string }, events: readonly Played[] = []) {
    this.stored.set(chat.id, { chat: { title: "", cwd: "/work/demo", updated_at: Date.now(), pinned: false, ...chat }, log: events.filter((e): e is Event => e.kind !== "status") })
  }

  record(id: string): SessionInfo {
    const { info, queue, paused } = this.held(id)
    return { ...info, queued: queue.map((item) => (paused ? { ...item, waits: true } : { ...item })) }
  }

  log(id: string): readonly Event[] {
    return this.held(id).log
  }

  /** Plays events in thread `id`: into its log, its record and the windows on it. */
  play(id: string, ...events: Played[]) {
    const thread = this.held(id)
    for (const event of events) {
      this.take(thread, event)
      this.show(thread)
      if (event.kind === "turn_ended" && event.is_error && thread.queue.length > 0) this.pause(thread, "After the failed turn: the queued messages wait. Send one now to go on.")
      // The turn is over: the next message of the queue is one of its own.
      if (event.kind === "status" && !event.busy) this.sendNext(thread)
    }
  }

  /** What thread `id` took so far. */
  uses(id: string, { tokens, context, window, costUsd }: Used) {
    const address = this.address(id)
    const props = { tokens, context_tokens: context, context_window: window, cost_micro_usd: costUsd === undefined ? undefined : Math.round(costUsd * 1_000_000) }
    this.on((gw) => Object.entries(props).forEach(([prop, value]) => value !== undefined && gw.set(address, "Thread", prop, value, address)))
  }

  /** The agent's turn in thread `id` says `events` and ends, `failed` or well; the next queued message then goes. */
  reply(id: string, events: Played[] = [], failed = false) {
    this.play(id, ...events, ended(failed), { kind: "status", busy: false })
  }

  /** How many turns started in thread `id` or were stopped: another number means that the one a scene plays is over. */
  turn(id: string): number {
    return this.threads.get(this.address(id))?.turns ?? -1
  }

  /** Another window sends `text` to thread `id`: a turn starts, or it waits in the queue. */
  sendElsewhere(id: string, text: string, images = 0) {
    this.deliver(this.held(id), text, images)
  }

  /** Another window changes queued message `item` of thread `id`. Throws when it is not there. */
  changeQueue(id: string, item: string, op: QueueOp) {
    const thread = this.held(id)
    this.changed(thread, item, thread.queue.find((q) => q.id === item)?.rev ?? 0, op)
  }

  /** Subagent `agent_id`'s own events. */
  playAgent(id: string, agent_id: string, ...events: Event[]) {
    const { agents, info } = this.held(id)
    for (const event of events) {
      const own = agents.get(agent_id) ?? []
      agents.set(agent_id, [...own, event])
      this.tell(info.session_id, { kind: "agent_event", agent_id, index: own.length, event })
    }
  }

  /** The user answered an ask, in another window. */
  answer(id: string, request_id: string) {
    this.play(id, { kind: "approval_resolved", request_id })
  }

  /** The server asks something that is no thread's: a Prompt node. Its address. */
  prompt(question: string, options: readonly string[], id = `svc/plugins/prompt/p${++this.uis}`): string {
    const prompt = `${NODE}/${id}`
    this.on((gw) => {
      gw.set(prompt, "Prompt", "question", question)
      gw.set(prompt, "Prompt", "status", "open")
      gw.set(prompt, "Prompt", "choices", [...options])
    })
    return prompt
  }

  /** Changes a thread's record; the windows and the lists hear it. */
  update(id: string, change: Given) {
    const thread = this.held(id)
    thread.info = { ...thread.info, ...change, session_id: thread.info.session_id }
    if ("queued" in change) this.queueAs(thread, change.queued ?? [])
    this.show(thread)
  }

  /** Another window closed thread `id`. */
  closeThread(id: string) {
    const { info } = this.held(id)
    this.play(id, { kind: "ended", reason: "the thread was closed" })
    this.threads.delete(info.session_id)
    for (const key of [...this.set.keys()]) if (key.startsWith(info.session_id)) this.set.delete(key)
    this.on((gw) => {
      gw.remove(`${info.session_id}/selection/current`, "Selection", info.session_id)
      gw.remove(info.session_id, "Thread", info.session_id)
    })
  }

  /** The server says something: for the windows on `id`, or for all. */
  notice(text: string, id?: string) {
    this.on((gw) => gw.set(`${id ? this.address(id) : NODE}/notice/n${++this.uis}`, "Notice", "message", text))
  }

  /** Cuts every window off; they connect again, unless `down`. */
  drop() {
    void this.gw?.drop()
  }

  /** The server dies; none listens until `start`. */
  kill() {
    this.down = new OpenError("nothing_listens", "nothing listens (mock)")
    this.drop()
  }

  /** The server stops for an update, as it said it would: on purpose. */
  async stop() {
    this.on((gw) => gw.set(`${NODE}/server/main`, "Server", "update_ready", "0.6.1"))
    await sleep(5)
    this.kill()
  }

  /** The next server: it kept the threads, but no turn runs in them. */
  start() {
    this.down = undefined
    this.gw?.set(`${NODE}/server/main`, "Server", "update_ready", undefined)
    for (const thread of this.threads.values()) {
      const { waiting, busy } = thread.info
      for (const ask of thread.log.filter(isAsk)) if (waiting) this.take(thread, { kind: "approval_cancelled", request_id: ask.request_id })
      if (busy) thread.info = { ...thread.info, busy: false, waiting: false }
      thread.paused ||= thread.queue.length > 0
      this.show(thread)
    }
  }

  // The core's side.

  /** Asks the user what `rule` asks; fails with the core's words where it does not pass. */
  async asks(rule: () => Refused | Dialog | undefined): Promise<void> {
    const refuse = ({ message }: Refused) => new ServerError("forbidden", `refused by the desktop app: ${message}`)
    const ruling = rule()
    if (!ruling) return
    if ("code" in ruling) throw refuse(ruling)
    const no = await this.dialogs.confirm(ruling, (dialog) => this.confirm(dialog))
    // What it was about may be gone, or another by now.
    const now = no ?? rule()
    if (now && "code" in now) throw refuse(now)
    if (!no && now && now.about !== ruling.about) throw refuse({ code: "forbidden", message: "what the user said yes to has changed" })
  }

  /** What the core lets through of what the page asks. */
  async cleared(link: MockLink, r: Request): Promise<void> {
    if (r.type === "session.approve") await this.asks(() => link.asks.approve(r))
    let words = r.type === "session.send" || (r.type === "session.queue" && (r.op.kind === "edit" || r.op.kind === "send_now")) || (r.type === "session.approve" && Boolean(r.reason?.trim()))
    if (r.type === "session.answer") await this.asks(() => ((words = link.asks.answer(r) === true) ? undefined : (link.asks.answer(r) as Refused | undefined)))
    if (words && "session_id" in r && r.session_id !== undefined) await this.writes(r.session_id)
  }

  /** Asked before the page's words go to a thread in bypass mode, once. */
  private async writes(id: string): Promise<void> {
    const info = this.threads.get(id)?.info
    if (info?.mode !== "bypassPermissions") return void this.bypass.delete(id)
    if (this.bypass.has(id)) return
    let asked = false
    await this.asks(() => (asked ? undefined : ((asked = true), bypassDialog(info))))
    this.bypass.add(id)
  }

  /** The events that wait for the open of `id`. */
  follows(id: string) {
    const after = this.after.shift()
    if (after) this.play(id, ...after)
  }

  agent(id: string, agent_id: string) {
    const { log, agents } = this.held(id)
    const found = log.findLast((e): e is Extract<Event, { kind: "agent" }> => e.kind === "agent" && e.agent.id === agent_id)
    if (!found) throw new ServerError("not_found", `no agent ${agent_id}`)
    const events = agents.get(agent_id) ?? []
    return { agent: found.agent as Agent, events, more: false, next: events.length }
  }

  // The server's side.

  private on(run: (gw: FakeGateway) => void) {
    if (this.gw) run(this.gw)
    else this.waits.push(run)
  }

  private held(id: string): Thread {
    const thread = this.threads.get(this.address(id))
    if (!thread) throw new ServerError("not_found", `no thread ${id}`)
    return thread
  }

  /** An event that no log has, to the windows on `id`. */
  private tell(id: string, event: Event) {
    for (const link of this.links) (link as unknown as { emit: (m: object) => void }).emit({ type: "event", session_id: id, seq: 0, event })
  }

  /** The thread's nodes, as its record has it. */
  private show({ info, queue, paused }: Thread) {
    const id = info.session_id
    this.on((gw) => {
      const put = (node: string, type: string, props: Record<string, unknown>) => {
        for (const [prop, value] of Object.entries(props)) {
          const [key, now] = [`${node} ${prop}`, `${JSON.stringify(value)}`]
          if (this.set.get(key) === now || (value === undefined && !this.set.has(key))) continue
          this.set.set(key, now)
          gw.set(node, type, prop, value as never, id)
        }
      }
      const backend = info.backend?.id ?? "claude"
      const { cwd, model, effort, mode, pinned, title } = info
      put(id, "Thread", { cwd, backend, model, effort, mode, updated_ms: info.since_ms, pinned, title })
      put(id, "Thread", { queued: queue.map(({ rev, ...item }) => bin(QueuedMessageSchema, { ...item, rev: BigInt(rev) })), queue_paused: paused })
      put(id, "Thread", statusProps(info.waiting ? "waiting" : info.busy ? "running" : info.dormant ? "dormant" : "idle"))
      put(`${id}/selection/current`, "Selection", { provider: backend, model: model ?? "", options: { mode, ...(effort ? { effort } : {}) } })
    })
  }

  /** The models with their modes and efforts, and the commands. */
  private catalog(gw: FakeGateway) {
    const main = `${NODE}/catalog/main`
    const set = (node: string, type: string, props: Record<string, unknown>) => {
      for (const [prop, value] of Object.entries(props)) gw.set(node, type, prop, value as never)
    }
    const labels: Record<string, string> = { claude: "Claude Code", codex: "Codex CLI" }
    for (const [id, models] of Object.entries(MODELS)) {
      set(`${main}/provider/${id}`, "Provider", { label: labels[id], enabled: true, takes_over: true })
      Object.entries(models).forEach(([model, help], order) => this.model(id, model, help, order))
    }
    set(main, "Catalog", { commands: COMMANDS.map((one) => bin(CommandSchema, one)) })
  }

  /** The catalog lists `model` of agent `provider`, with its efforts and modes. */
  model(provider: string, model: string, help: string, order: number) {
    const option = (id: string, label: string, all: Record<string, string>, first: string) =>
      bin(OptionSchema, { id, label, enabled: true, source: "builtin", kind: OptionKind.CHOICE, choices: choices(all), default: first })
    const props = { label: model, help, order, default: order === 0, options: [option("effort", "Effort", EFFORTS, "high"), option("mode", "Mode", MODES, "default")] }
    this.on((gw) => Object.entries(props).forEach(([prop, value]) => gw.set(`${NODE}/catalog/main/provider/${provider}/model/${model}`, "Model", prop, value as never)))
  }

  /** `event` in the thread's log and record. */
  private take(thread: Thread, event: Played) {
    const change = (more: Partial<SessionInfo>) => (thread.info = { ...thread.info, ...more })
    const { info } = thread
    if (event.kind === "status") return void change({ busy: event.busy, ...(event.busy ? {} : { waiting: thread.log.some(isAsk) }), mode: event.mode ?? info.mode, model: event.model ?? info.model, effort: event.effort ?? info.effort, ...(event.busy !== info.busy && info.since_ms !== undefined ? { since_ms: Date.now() } : {}) })
    // Live output is in no log.
    if (event.kind === "text_delta" || event.kind === "thinking_delta" || event.kind === "tool_output") {
      const delta: Delta = { thread: info.session_id, text: event.text, ...(event.kind === "tool_output" ? { kind: "tool_output", id: event.id } : { kind: event.kind === "text_delta" ? "text" : "thinking" }) }
      for (const hear of this.deltas) hear(delta)
      return
    }
    const without = (gone: (e: Event) => boolean) => (thread.log = thread.log.filter((e) => !gone(e)))
    switch (event.kind) {
      case "approval_resolved":
      case "approval_cancelled":
        without((e) => isAsk(e) && e.request_id === event.request_id)
        change({ waiting: thread.log.some(isAsk) })
        break
      case "approval_needed":
      case "question":
        change({ waiting: true })
        thread.log.push(event)
        break
      case "agent":
        without((e) => e.kind === "agent" && e.agent.id === event.agent.id)
        thread.log.push(event)
        break
      case "user":
        if (!info.title) change({ title: event.text.split("\n").find((l) => l.trim())?.trim() ?? "" })
        thread.log.push(event)
        break
      case "turn_ended":
        this.uses(info.session_id, { context: event.context_used, window: event.context_window, costUsd: (thread.cost += event.cost_usd) })
        thread.log.push(event)
        break
      default:
        thread.log.push(event)
    }
    this.on((gw) => say(gw, event, info.session_id))
  }

  /** Makes the queue what a record says. */
  private queueAs(thread: Thread, queued: NonNullable<SessionInfo["queued"]>) {
    thread.queue = queued.map(({ id, rev, text, images = 0 }) => ({ id, rev, text, images }))
    thread.paused = queued.some((q) => q.waits)
    thread.nextQueued = Math.max(thread.nextQueued, ...queued.map(({ id }) => Number(/^q(\d+)$/.exec(id)?.[1] ?? 0) + 1))
  }

  private notes(thread: Thread, text: string) {
    this.play(thread.info.session_id, { kind: "notice", text, level: "info" })
  }

  private pause(thread: Thread, why: string) {
    if (thread.queue.length === 0) return
    thread.paused = true
    this.show(thread)
    this.notes(thread, why)
  }

  /** Takes a message: a turn starts, or while one runs it waits. Its id in the queue, if it waits. */
  private deliver(thread: Thread, text: string, images: number): string | undefined {
    if (!thread.info.busy) return void this.startTurn(thread, text)
    const item = { id: `q${thread.nextQueued++}`, rev: 1, text, images }
    thread.queue.push(item)
    thread.paused = false
    this.show(thread)
    return item.id
  }

  private startTurn(thread: Thread, text: string) {
    const { session_id } = thread.info
    thread.turns++
    thread.info = { ...thread.info, dormant: false }
    this.play(session_id, { kind: "user", text }, { kind: "status", busy: true })
    this.onTurn?.(session_id, text)
  }

  /** Starts the turn of the next queued message, if one goes. */
  private sendNext(thread: Thread) {
    if (thread.paused || thread.info.busy || thread.queue.length === 0) return
    const item = thread.queue.shift()!
    this.show(thread)
    this.startTurn(thread, item.text)
  }

  /** The turn ends, and the queue waits. */
  private interrupt(thread: Thread) {
    if (!thread.info.busy) return
    this.pause(thread, "Stopped: the queued messages wait. Send one now to go on.")
    thread.turns++
    for (const ask of thread.log.filter(isAsk)) this.play(thread.info.session_id, { kind: "approval_cancelled", request_id: ask.request_id })
    this.notes(thread, "interrupted")
    this.reply(thread.info.session_id)
  }

  /** A change to the queue, refused as the server does once the message went or changed. */
  private changed(thread: Thread, id: string, rev: number, op: QueueOp) {
    const { queue } = thread
    const at = queue.findIndex((q) => q.id === id && q.rev === rev)
    const item = queue[at]
    if (!item) throw new H7Error(QUEUE_CHANGED, `queued message ${id} was sent, withdrawn or changed since`)
    if (op.kind === "edit") queue[at] = { ...item, text: op.text, rev: rev + 1 }
    else queue.splice(at, 1)
    if (op.kind === "move") queue.splice(Math.min(op.to, queue.length), 0, item)
    if (op.kind === "send_now") {
      thread.paused = false
      if (!thread.info.busy) {
        this.show(thread)
        return this.startTurn(thread, item.text)
      }
      queue.unshift(item)
    }
    this.show(thread)
  }

  private ports(gw: FakeGateway): Ports {
    const taken = (thread: string, request_id: string, how: Partial<Answered>) => {
      const held = this.held(thread)
      const ask = held.log.find((e): e is AskEvent => isAsk(e) && e.request_id === request_id)
      if (!ask) throw new ServerError("not_found", "no such request")
      if (how.input !== undefined && this.fixedInput.has(thread)) throw new ServerError("bad_request", "codex cannot run a call with changed input")
      this.play(thread, { kind: "approval_resolved", request_id })
      setTimeout(() => this.onAnswer({ session_id: thread, ask, ...how }))
    }
    return {
      ...fakePorts([], gw),
      open: async ({ thread, chatId, cwd }) => {
        const id = thread ?? chatId
        if (id === undefined) return { thread: this.thread({ cwd, mode: this.newMode, model: this.newModel }) }
        if (!this.threads.has(id)) throw new ServerError("not_found", `no thread ${id}`)
        return { thread: id }
      },
      listChats: async (cwd, scope) => {
        const own = [...this.threads.values()].map(({ info }): Chat => ({ id: info.session_id, title: info.title, cwd: info.cwd, updated_at: info.since_ms ?? 0, pinned: info.pinned }))
        return [...own, ...[...this.stored.values()].map(({ chat }) => chat)].filter((chat) => scope === "all" || chat.cwd === cwd)
      },
      stored: {
        has: (id) => this.stored.has(id),
        thread: async () => undefined,
        open: async (id) => {
          const { chat, log } = this.stored.get(id)!
          return { session: { session_id: id, chat_id: id, rev: 0, title: chat.title, cwd: chat.cwd, pinned: false, mode: "default", busy: false, waiting: false, dormant: true, attached_clients: 1, since_ms: chat.updated_at }, transcript: [...log] }
        },
      },
      close: async (id) => this.closeThread(id),
      rename: async (id, title) => this.update(id, { title }),
      pin: async (id, pinned) => this.update(id, { pinned }),
      fork: async (id, title) => {
        const { info, log } = this.held(id)
        return this.thread({ cwd: info.cwd, model: info.model, title: title ?? info.title }, log)
      },
      send: async ({ thread, text, attachments, sendId, steer }) => {
        const held = this.held(thread)
        const cut = this.cutSends > 0
        if (cut) this.cutSends--
        const go = () => this.deliver(held, text, attachments.length)
        const reply = (item: string | undefined) => ({ ...(sendId ? { send_id: sendId, state: "accepted" as const } : {}), ...(item ? { item } : {}) })
        // Into the turn that runs; one with pictures waits as any other, so that they are not lost.
        if (steer && held.info.busy && attachments.length === 0) {
          this.play(thread, { kind: "user", text })
          return reply(undefined)
        }
        if (cut) {
          go()
          this.drop()
          return new Promise(() => {})
        }
        // Its row may overtake the reply.
        if (this.replyLast || held.info.busy) {
          const item = go()
          if (this.replyLast) await sleep(5)
          return reply(item)
        }
        setTimeout(go)
        return reply(undefined)
      },
      queue: async (thread, item, rev, op) => {
        this.changed(this.held(thread), item, rev, op)
        return {}
      },
      approve: async ({ thread, requestId, decision, input, reason, scope }) => taken(thread, requestId, { decision, ...(input === undefined ? {} : { input }), ...(reason ? { reason } : {}), ...(scope ? { scope } : {}) }),
      answer: async (thread, requestId, answers) => taken(thread, requestId, { answers }),
      interrupt: async (thread) => this.interrupt(this.held(thread)),
      select: async ({ thread, model, provider, options }) => {
        const { mode, effort } = options
        // As the server: another model begins with its own options.
        this.update(thread, { ...(model === undefined ? {} : { model, effort: undefined }), ...(provider ? { backend: { id: provider, name: provider } } : {}), ...(mode ? { mode } : {}), ...(effort ? { effort } : {}) })
      },
      accounts: async () => ACCOUNTS,
      useAccount: async ({ thread, account }) => {
        this.update(thread, { backend: { id: account, name: account } })
        return { moved: true, needsOk: [] }
      },
      swapBackend: async (thread, backend) => this.update(thread, { backend: { id: backend, name: backend } }),
      runCommand: async ({ name }) => ({ handled: COMMANDS.some((one) => one.name === name && one.source === "builtin") }),
      stop: async () => this.kill(),
      onDelta: (hear) => {
        this.deltas.add(hear)
        return () => this.deltas.delete(hear)
      },
    }
  }
}

/** A turn's end, with what one costs. */
const ended = (is_error: boolean): Event => ({ kind: "turn_ended", usage: { output_tokens: 420 }, cost_usd: 0.02, duration_ms: 1200, context_used: 8000, context_window: 200_000, ...(is_error ? { is_error } : {}) })
