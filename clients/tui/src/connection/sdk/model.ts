// State-tree nodes (Plan 8 tree.toml, plus the Thread properties of Plan
// 12's contract with Plan 9) as the TUI's model types. A property a node
// does not have yet reads as empty.

import type { LogEntry, Prop, ReplicaNode } from "@h7/client"

import type { Agent, AgentState, Level, SessionInfo, UiPiece, ViewNode, ViewSurface } from "../../protocol"
import type { ViewMessage } from "../port"
import type { LogRecord } from "./types"

const text = (p: Prop | undefined): string => (typeof p === "string" ? p : "")
const num = (p: Prop | undefined): number => (typeof p === "number" ? p : typeof p === "bigint" ? Number(p) : 0)
const opt = (p: Prop | undefined): string | undefined => (typeof p === "string" && p !== "" ? p : undefined)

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
  return info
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

/** A View node's body (`{ surface, tree }`) as a mount; none for a body without both. */
export function viewMount(node: ReplicaNode, rev: number): Extract<ViewMessage, { type: "view.mount" }> | undefined {
  const body = node.props.get("body")
  if (!body || typeof body !== "object" || Array.isArray(body) || body instanceof Uint8Array) return undefined
  const b = body as { readonly [key: string]: Prop }
  if (!b.surface || !b.tree) return undefined
  return { type: "view.mount", view: node.address, window: 0, surface: b.surface as unknown as ViewSurface, rev, tree: b.tree as unknown as ViewNode }
}

export function toRecord(thread: string, e: LogEntry): LogRecord {
  return { thread, seq: e.seq, kind: e.kind, actor: e.actor, timeMs: e.timeMs, payload: e.payload }
}
