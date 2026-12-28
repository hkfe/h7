// State-tree nodes (Plan 8 tree.toml, plus the Thread properties of Plan
// 12's contract with Plan 9) as the TUI's model types. A property a node
// does not have yet reads as empty.

import { fromBinary } from "@bufbuild/protobuf"
import type { LogEntry, Prop, ReplicaNode } from "@h7/client"
import { QueuedMessageSchema } from "@h7/client/pb/h7/svc/tree_pb"

import type { Agent, AgentState, Chip, Level, Queued, SessionInfo, UiPiece } from "../../model"
import type { ThreadUsage } from "../port"
import type { LogRecord } from "./types"

const text = (p: Prop | undefined): string => (typeof p === "string" ? p : "")
const num = (p: Prop | undefined): number => (typeof p === "number" ? p : typeof p === "bigint" ? Number(p) : 0)
const opt = (p: Prop | undefined): string | undefined => (typeof p === "string" && p !== "" ? p : undefined)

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

export function sessionInfo(node: ReplicaNode, rev: number, attached: number): SessionInfo {
  const p = node.props
  const status = text(p.get("status"))
  const info: SessionInfo = {
    session_id: node.address,
    rev,
    title: text(p.get("title")),
    pinned: p.get("pinned") === true,
    cwd: text(p.get("cwd")),
    mode: text(p.get("mode")) || "default",
    busy: status === "running",
    waiting: status === "waiting",
    attached_clients: attached,
  }
  const chat = opt(p.get("chat_id"))
  if (chat) info.chat_id = chat
  const name = opt(p.get("name"))
  if (name) info.name = name
  const model = opt(p.get("model"))
  if (model) info.model = model
  const since = num(p.get("updated_ms"))
  if (since) info.since_ms = since
  if (status === "idle" || status === "dormant") info.dormant = status === "dormant"
  const queued = queuedOf(node)
  if (queued.length > 0) info.queued = queued
  return info
}

/**
 * A Thread's send queue (tree 1.3 `queued`, first first). While the queue
 * is paused (`queue_paused`: after an interrupt, a failed turn or a
 * restart) every message waits for a send now. An item that cannot be
 * read is left out.
 */
export function queuedOf(node: ReplicaNode): Queued[] {
  const list = node.props.get("queued")
  if (!Array.isArray(list)) return []
  const waits = node.props.get("queue_paused") === true
  const out: Queued[] = []
  for (const raw of list as readonly Prop[]) {
    if (!(raw instanceof Uint8Array)) continue
    try {
      const m = fromBinary(QueuedMessageSchema, raw)
      const q: Queued = { id: m.id, rev: Number(m.rev), text: m.text }
      if (m.images > 0) q.images = m.images
      if (waits) q.waits = true
      out.push(q)
    } catch {
      // Not a QueuedMessage: a newer server's shape this window cannot read.
    }
  }
  return out
}

/** A u64 property as a number; none when unset. */
const count = (p: Prop | undefined): number | undefined => (typeof p === "number" ? p : typeof p === "bigint" ? Number(p) : undefined)

/** A Thread node's context and cost (tree 1.1); the cost is kept in millionths of a dollar. */
export function threadUsage(node: ReplicaNode): ThreadUsage {
  const p = node.props
  const usage: ThreadUsage = {}
  const used = count(p.get("context_tokens"))
  if (used !== undefined) usage.contextTokens = used
  const window = count(p.get("context_window"))
  if (window !== undefined) usage.contextWindow = window
  const micro = count(p.get("cost_micro_usd"))
  if (micro !== undefined) usage.costUsd = micro / 1_000_000
  return usage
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

export function noticePiece(node: ReplicaNode): Extract<UiPiece, { kind: "notice" }> {
  const p = node.props
  const next = text(p.get("next"))
  const code = text(p.get("code"))
  const head = code ? `${text(p.get("message"))} [${code}]` : text(p.get("message"))
  return { kind: "notice", text: next ? `${head}\n${next}` : head, level: level(text(p.get("level"))) }
}

export function toRecord(thread: string, e: LogEntry): LogRecord {
  return { thread, seq: e.seq, kind: e.kind, actor: e.actor, timeMs: e.timeMs, payload: e.payload }
}
