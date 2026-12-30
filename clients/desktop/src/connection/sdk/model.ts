// State-tree nodes (Plan 8 tree.toml, plus the Thread properties of Plan
// 12's contract with Plan 9) as the page's model types (src/protocol.ts),
// as the TUI reads them (clients/tui/src/connection/sdk/model.ts). A property a node
// does not have yet reads as empty.

import { fromBinary } from "@bufbuild/protobuf"
import type { LogEntry, Prop, ReplicaNode } from "@h7/client"
import { QueuedMessageSchema } from "@h7/client/pb/h7/svc/tree_pb"

import type { Agent, AgentState, Level, Queued, SessionInfo, UiPiece } from "../../protocol"
import type { LogRecord } from "./types"

const text = (p: Prop | undefined): string => (typeof p === "string" ? p : "")
const num = (p: Prop | undefined): number => (typeof p === "number" ? p : typeof p === "bigint" ? Number(p) : 0)
const opt = (p: Prop | undefined): string | undefined => (typeof p === "string" && p !== "" ? p : undefined)

/** The thread an address is under: h7://o/n/thread/1/agent/7 is under h7://o/n/thread/1. */
export function threadOf(address: string): string | undefined {
  const m = /^(h7:\/\/[^/]+\/[^/]+\/thread\/[^/]+)(\/|$)/.exec(address)
  return m?.[1]
}

/** What a Thread node does not carry, from elsewhere: its folder (its first entry, thread.created) and its mode (the catalog's selection). */
export interface Known {
  cwd?: string
  mode?: string
  /** Its coding agent's name, when that is not Claude Code: that one is the usual, and rows do not name it. */
  agent?: string
}

export function sessionInfo(node: ReplicaNode, rev: number, attached: number, known: Known = {}): SessionInfo {
  const p = node.props
  const status = text(p.get("status"))
  const info: SessionInfo = {
    session_id: node.address,
    rev,
    title: text(p.get("title")),
    pinned: p.get("pinned") === true,
    cwd: known.cwd ?? text(p.get("cwd")),
    mode: known.mode ?? (text(p.get("mode")) || "default"),
    // A turn that waits for an answer is still a turn: Stop ends it, and so does a plain no.
    busy: status === "running" || status === "waiting",
    waiting: status === "waiting",
    attached_clients: attached,
  }
  // A 0.6 thread is its own chat: the Recent list (listChats) names it by its address.
  info.chat_id = opt(p.get("chat_id")) ?? node.address
  const backend = text(p.get("backend"))
  if (known.agent) info.backend = { id: backend, name: known.agent }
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
 * The messages that wait in a thread's send queue, first to go first. While
 * the queue is paused (after an interrupt, a failed turn or a restart) each
 * waits for a send now. An item that cannot be read is left out.
 */
export function queuedOf(node: ReplicaNode): Queued[] {
  const list = node.props.get("queued")
  if (!Array.isArray(list)) return []
  const waits = node.props.get("queue_paused") === true
  const out: Queued[] = []
  for (const raw of list as readonly Prop[]) {
    if (!(raw instanceof Uint8Array)) continue
    try {
      const { id, rev, text, images } = fromBinary(QueuedMessageSchema, raw)
      out.push({ id, rev: Number(rev), text, ...(images > 0 ? { images } : {}), ...(waits ? { waits } : {}) })
    } catch {
      // A newer server's shape, which this window cannot read.
    }
  }
  return out
}

function agentState(status: string): AgentState {
  if (status === "waiting") return "waiting"
  if (status === "done" || status === "ended") return "done"
  if (status === "failed") return "failed"
  return "running"
}

export function agentInfo(node: ReplicaNode, n: number): Agent {
  const p = node.props
  return {
    id: node.address.split("/").at(-1) ?? node.address,
    n,
    name: text(p.get("name")) || "agent",
    kind: "agent",
    state: agentState(text(p.get("status"))),
    started_at: 0,
    tools: 0,
    tokens: num(p.get("tokens")),
    todos: [],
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
