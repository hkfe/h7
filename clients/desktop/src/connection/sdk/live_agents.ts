// The subagents of the thread shown, as the page lists them: which there are,
// what each does and what it used are in the tree, when it started and what
// came of it in the logs (./agent_facts.ts). Each is told again as it changes,
// and one whose page was opened has its own log followed.

import type { LogEntry, ReplicaNode } from "@h7/client"

import type { Agent, AgentResult, Event } from "../../protocol"
import { ServerError } from "../client"
import { AgentFacts, type How, OVER, starterOf } from "./agent_facts"
import { AgentLogs } from "./agent_logs"
import type { Host } from "./host"
import { threadOf, toRecord } from "./model"
import type { Decoders } from "./types"

/** How long an open waits for the logs that say what its subagents came to. */
const LOGS_MS = 1500
/** The tree may be behind the log by less than this. */
const BEHIND_MS = 2000

const isAgent = (node: ReplicaNode | undefined): node is ReplicaNode => node?.type === "Agent" || node?.type === "Workflow"

/** A subagent's page. */
interface Page {
  /** What its log had when it was opened, then the number of the next event. */
  events: Event[]
  next: number
  live: boolean
  /** Fails the request that opened it. */
  fail: (why: string) => void
}

export class LiveAgents {
  /** The thread the window shows. */
  private thread: string | undefined
  private readonly facts = new AgentFacts()
  private readonly logs: AgentLogs
  /** Each subagent's number in its thread, which it keeps. */
  private readonly numbers = new Map<string, number>()
  private readonly counts = new Map<string, number>()
  /** The subagent of each id, by thread and id. */
  private readonly ids = new Map<string, string>()
  /** What the page was told of each last. */
  private readonly told = new Map<string, { json: string; tools: number; overSince?: number }>()
  private readonly pages = new Map<string, Page>()
  /** Subagents a log had something of, not told yet. */
  private news = new Set<string>()

  constructor(
    private readonly host: Host,
    private readonly decoders: Decoders,
    private readonly timeoutMs: number,
  ) {
    this.logs = new AgentLogs(host.client, (address, entries, reset) => this.read(address, entries, reset))
  }

  /**
   * What the page calls the subagent at `address`: the id of the call that
   * started it, as that call's row knows it. Where two have the same, the
   * second has its whole path.
   */
  idOf(address: string): string {
    const thread = threadOf(address) ?? ""
    const id = address.slice(address.lastIndexOf("/") + 1)
    const key = `${thread} ${id}`
    const has = this.ids.get(key)
    if (has === undefined) this.ids.set(key, address)
    if (has === undefined || has === address) return id
    const path = address.slice(thread.length + 1)
    this.ids.set(`${thread} ${path}`, address)
    return path
  }

  // ------------------------------------------------------- the thread shown

  /** An entry of a thread's own log; `tell` once the batch is through. The subagent it is about. */
  heard(log: string, entry: LogEntry): string | undefined {
    const about = this.facts.heard(toRecord(log, entry))
    if (about !== undefined) this.news.add(about)
    return about
  }

  tell(): void {
    const { news } = this
    this.news = new Set()
    for (const address of news) {
      this.emit(address)
      // Of all that run in it.
      if (address === this.thread) for (const node of this.nodesOf(address)) this.emit(node.address)
    }
  }

  /** `thread` is about to show: reads what its subagents say of those they started, then calls `ready`. At once when there is none. */
  prepare(thread: string, ready: () => void): void {
    const leads = new Set(this.nodesOf(thread).map(({ address }) => starterOf(address)))
    leads.delete(thread)
    const unread = [...leads].filter((address) => !this.logs.isRead(address))
    let left = unread.length
    if (left === 0) return ready()
    const timer = setTimeout(() => {
      left = 0
      ready()
    }, LOGS_MS)
    for (const address of unread) {
      this.logs.touch(address, () => {
        if (left === 0 || --left > 0) return
        clearTimeout(timer)
        ready()
      })
    }
  }

  /**
   * The window shows `thread` from now on. Its transcript, with each
   * subagent where it ended or, while it works, at the end: so the page
   * knows which had ended before the user's last message. `users`: where in
   * the transcript each of the user's messages is, and when it was sent.
   */
  show(thread: string | undefined, transcript: readonly Event[] = [], users: readonly { index: number; at: number }[] = []): Event[] {
    const before = this.thread
    this.thread = thread
    for (const page of this.pages.values()) page.fail("the thread was opened again")
    this.pages.clear()
    this.told.clear()
    if (before !== undefined && before !== thread) this.leave(before)
    if (thread === undefined) return []
    const nodes = this.nodesOf(thread)
    const started = new Map(nodes.map((node) => [node.address, this.startOf(node)]))
    nodes.sort((a, b) => started.get(a.address)! - started.get(b.address)! || a.address.length - b.address.length || (a.address < b.address ? -1 : 1))
    const at = new Map<number, Event[]>()
    for (const node of nodes) {
      const agent = this.record(node)
      const index = users.find((user) => agent.ended_at !== undefined && user.at > agent.ended_at)?.index ?? transcript.length
      at.set(index, [...(at.get(index) ?? []), { kind: "agent", agent }])
      this.note(node, agent)
      // It ended and the tree says that it asks: its own log knows whether it went on.
      if (agent.state !== "waiting" && node.props.get("status") === "waiting") this.logs.touch(node.address)
    }
    const all: Event[] = []
    for (let i = 0; i <= transcript.length; i++) {
      all.push(...(at.get(i) ?? []))
      if (i < transcript.length) all.push(transcript[i]!)
    }
    return all
  }

  /** `thread` does not show, or its open failed. */
  leave(thread: string): void {
    this.logs.leave(thread)
    this.facts.forget(thread)
  }

  /** A subagent's node changed. */
  changed(node: ReplicaNode): void {
    const { address } = node
    if (this.thread === undefined || threadOf(address) !== this.thread || !isAgent(node)) return
    const name = node.props.get("name")
    if (typeof name === "string" && name !== "") this.facts.named(address, name)
    const lead = starterOf(address)
    if (lead !== this.thread) this.logs.touch(lead, this.logs.isRead(lead) ? undefined : () => this.lead(lead))
    if (this.pages.has(address)) this.logs.touch(address)
    this.verify(node)
    this.emit(address)
  }

  /** The tree has it no more. */
  removed(address: string): void {
    this.told.delete(address)
    this.pages.get(address)?.fail("it is gone")
    this.pages.delete(address)
    this.logs.drop(address)
  }

  // ------------------------------------------------------- a subagent's page

  /** Subagent `id` with what its log has; from then on its page is told what comes. */
  open(thread: string, id: string): Promise<AgentResult> {
    const address = this.ids.get(`${thread} ${id}`)
    const node = address === undefined ? undefined : this.host.node(address)
    if (address === undefined || !isAgent(node)) throw new ServerError("not_found", `no agent ${id}`)
    this.pages.get(address)?.fail("it was opened again")
    return new Promise((resolve, reject) => {
      const page: Page = {
        events: [],
        next: 0,
        live: false,
        fail: (why) => {
          clearTimeout(timer)
          if (!page.live) reject(new ServerError("unavailable", why))
        },
      }
      const failed = (code: "unavailable" | "deadline_exceeded", why: string) => {
        if (this.pages.get(address) !== page || page.live) return
        clearTimeout(timer)
        this.pages.delete(address)
        reject(new ServerError(code, why))
      }
      const timer = setTimeout(() => failed("deadline_exceeded", `its log did not come in ${this.timeoutMs / 1000} s`), this.timeoutMs)
      this.logs.drop(address)
      this.pages.set(address, page)
      this.logs.touch(address, (why) => {
        if (why !== undefined) return failed("unavailable", why)
        if (this.pages.get(address) !== page) return
        clearTimeout(timer)
        page.live = true
        page.next = page.events.length
        resolve({ agent: this.record(this.host.node(address) ?? node), events: page.events, more: false, next: page.next })
      })
    })
  }

  // ------------------------------------------------------------- the inside

  /** Entries of a subagent's log. */
  private read(address: string, entries: readonly LogEntry[], reset: boolean): void {
    // It comes again from its start.
    const opened = this.pages.get(address)
    if (reset && opened && !opened.live) opened.events = []
    for (const entry of entries) {
      const about = this.heard(address, entry)
      const page = this.pages.get(address)
      if (!page) continue
      const events = this.decoders.decode(toRecord(address, entry))
      // It ended: what still ran in it gets no result.
      if (entry.kind === "thread.agent_ended" && about === address) events.push({ kind: "turn_ended", usage: {}, cost_usd: 0, duration_ms: 0, context_used: 0, context_window: 0, is_error: false })
      for (const event of events) {
        if (!page.live) page.events.push(event)
        else if (this.thread !== undefined) this.host.event(this.thread, { kind: "agent_event", agent_id: this.idOf(address), index: page.next++, event })
      }
    }
    this.tell()
  }

  /** What `lead` says of those it started is known: they show, with their names. */
  private lead(lead: string): void {
    if (this.thread === undefined) return
    for (const { address } of this.nodesOf(this.thread)) if (starterOf(address) === lead) this.emit(address)
  }

  private nodesOf(thread: string): ReplicaNode[] {
    return [...this.host.ofType("Agent"), ...this.host.ofType("Workflow")].filter(({ address }) => threadOf(address) === thread)
  }

  /**
   * One that ended does something, as the tree has it. The tree may only be
   * behind, so its own log is read, which says whether it went on.
   */
  private verify(node: ReplicaNode): void {
    const told = this.told.get(node.address)
    if (told?.overSince === undefined || Date.now() - told.overSince < BEHIND_MS) return
    if (node.props.get("status") === "waiting" || count(node, "tools") > told.tools) this.logs.touch(node.address)
  }

  /** Tells the page of a subagent of the thread shown, if that is news. */
  private emit(address: string): void {
    const node = this.host.node(address)
    if (this.thread === undefined || threadOf(address) !== this.thread || !isAgent(node)) return
    const lead = starterOf(address)
    // Its name comes with that log.
    if (lead !== this.thread && !this.logs.isRead(lead) && this.facts.get(address).name === undefined) return
    const agent = this.record(node)
    if (this.note(node, agent)) this.host.event(this.thread, { kind: "agent", agent })
  }

  /** Keeps what the page is told. False if it knows. */
  private note(node: ReplicaNode, agent: Agent): boolean {
    const json = JSON.stringify(agent)
    const last = this.told.get(node.address)
    const overSince = agent.state === "running" || agent.state === "waiting" ? undefined : (last?.overSince ?? Date.now())
    this.told.set(node.address, { json, tools: count(node, "tools"), ...(overSince === undefined ? {} : { overSince }) })
    return last?.json !== json
  }

  /** How it ended; none while it works. `idle` it is while it works, too, but for one H7 started that had one more turn after its end. */
  private howOf(address: string, status: string): How | undefined {
    const { end, wentOn, spawned } = this.facts.get(address)
    if (end) return end.how
    if (this.facts.stopped(address)) return "stopped"
    if (wentOn === undefined) return OVER[status]
    return spawned && status === "idle" ? "done" : undefined
  }

  private startOf(node: ReplicaNode): number {
    return count(node, "started_ms") || (this.facts.get(node.address).started ?? 0)
  }

  /** Its number: one starts after the one that started it. */
  private numberOf(address: string): number {
    const known = this.numbers.get(address)
    if (known !== undefined) return known
    const thread = threadOf(address) ?? ""
    const lead = starterOf(address)
    if (lead !== thread) this.numberOf(lead)
    const n = (this.counts.get(thread) ?? 0) + 1
    this.counts.set(thread, n)
    this.numbers.set(address, n)
    return n
  }

  private record(node: ReplicaNode): Agent {
    const { address, props } = node
    const fact = this.facts.get(address)
    const lead = starterOf(address)
    const text = (prop: string) => {
      const value = props.get(prop)
      return typeof value === "string" ? value : ""
    }
    const how = this.howOf(address, text("status"))
    const agent: Agent = {
      id: this.idOf(address),
      n: this.numberOf(address),
      name: text("name") || fact.name || (node.type === "Workflow" ? "workflow" : "agent"),
      kind: node.type === "Workflow" ? "workflow" : "agent",
      // The page tells one that was stopped by its result.
      state: how === "stopped" ? "failed" : (how ?? (text("status") === "waiting" ? "waiting" : "running")),
      started_at: this.startOf(node),
      tools: count(node, "tools"),
      tokens: count(node, "tokens"),
      todos: [],
    }
    if (lead !== threadOf(address)) agent.parent = this.idOf(lead)
    if (fact.end) agent.ended_at = Math.max(fact.end.at, agent.started_at)
    const result = how === "stopped" ? "stopped" : (fact.end?.result ?? "")
    if (result) agent.result = result
    const action = how ? "" : text("status") === "queued" ? "Waits for a free place" : text(node.type === "Workflow" ? "phase" : "action")
    if (action) agent.action = action
    return agent
  }
}

function count(node: ReplicaNode, prop: string): number {
  const value = node.props.get(prop)
  return typeof value === "number" || typeof value === "bigint" ? Number(value) : 0
}
