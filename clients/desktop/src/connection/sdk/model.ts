// State-tree nodes (Plan 8 tree.toml, plus the Thread properties of Plan
// 12's contract with Plan 9) as the page's model types (src/model.ts),
// as the TUI reads them (clients/tui/src/connection/sdk/model.ts). A property a node
// does not have yet reads as empty.

import { fromBinary } from "@bufbuild/protobuf"
import { type LogEntry, problemOf, type Prop, type ReplicaNode, type ThreadRow } from "@h7/client"
import { type Problem as PbProblem, ProblemSchema } from "@h7/client/pb/h7/svc/problems_pb"
import { QueuedMessageSchema } from "@h7/client/pb/h7/svc/tree_pb"

import type { Level, Queued, SessionInfo, UiPiece } from "../../model"
import { shownProblem } from "../problem"
import { loginFrom } from "./catalog"
import type { LogRecord } from "./types"

const text = (p: Prop | undefined): string => (typeof p === "string" ? p : "")
const num = (p: Prop | undefined): number => (typeof p === "number" ? p : typeof p === "bigint" ? Number(p) : 0)
const opt = (p: Prop | undefined): string | undefined => (typeof p === "string" && p !== "" ? p : undefined)

/** The thread an address is under: h7://o/n/thread/1/agent/7 is under h7://o/n/thread/1. */
export function threadOf(address: string): string | undefined {
  const m = /^(h7:\/\/[^/]+\/[^/]+\/thread\/[^/]+)(\/|$)/.exec(address)
  return m?.[1]
}

/** What a Thread node does not carry, from elsewhere: its folder (its first entry, thread.created), and its mode and effort (the catalog's selection). */
export interface Known {
  cwd?: string
  mode?: string
  effort?: string
  /** Its coding agent's name, when that is not Claude Code: that one is the usual, and rows do not name it. */
  agent?: string
  /** The name of the added account it is on. */
  account?: string
}

/** `row`: the thread as the SDK reads it (SdkServer.threadRow), by the server's typed properties. */
export function sessionInfo(node: ReplicaNode, row: Pick<ThreadRow, "state" | "busy" | "needsYou" | "heat">, rev: number, attached: number, known: Known = {}): SessionInfo {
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
    busy: row.state === "running" || row.state === "waiting",
    waiting: row.needsYou,
    attached_clients: attached,
  }
  // Its turn is over, and a subagent of it still works.
  if (row.busy && !info.busy) info.works = true
  // A thread is its own chat: the Recent list (listChats) names it by its address.
  info.chat_id = opt(p.get("chat_id")) ?? node.address
  const backend = loginFrom(p) ?? ""
  if (known.agent) info.backend = { id: backend, name: known.agent, ...(known.account ? { account: known.account } : {}) }
  const name = opt(p.get("name"))
  if (name) info.name = name
  const model = opt(p.get("model"))
  if (model) info.model = model
  if (known.effort) info.effort = known.effort
  const since = num(p.get("updated_ms"))
  if (since) info.since_ms = since
  // A parked thread (an older server's dormant one) runs nothing.
  if (row.heat === "parked" || status === "dormant") info.dormant = true
  else if (status === "idle") info.dormant = false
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
 * A Notice node's `problem` (error codes spec 9.3): the message's bytes, or
 * a record of its fields. None from an older server: the code says it then.
 */
function problemProp(prop: Prop | undefined): PbProblem | undefined {
  if (prop instanceof Uint8Array) {
    try {
      return fromBinary(ProblemSchema, prop)
    } catch {
      return undefined
    }
  }
  if (prop === null || typeof prop !== "object" || Array.isArray(prop)) return undefined
  const r = prop as { readonly [key: string]: Prop }
  const wait = r.retry_after_ms
  // The SDK reads an enum by its number or its name.
  return { ...r, next: text(r.next), from: text(r.from) || "server", retryAfterMs: typeof wait === "number" || typeof wait === "bigint" ? BigInt(wait) : undefined } as unknown as PbProblem
}

export function noticePiece(node: ReplicaNode): Extract<UiPiece, { kind: "notice" }> {
  const p = node.props
  const next = text(p.get("next"))
  const code = text(p.get("code"))
  const message = text(p.get("message"))
  if (code) return { kind: "notice", ...shownProblem(problemOf({ code, message, next, problem: problemProp(p.get("problem")) })) }
  return { kind: "notice", text: next ? `${message}\n${next}` : message, level: level(text(p.get("level"))) }
}

export function toRecord(thread: string, e: LogEntry): LogRecord {
  return { thread, seq: e.seq, kind: e.kind, actor: e.actor, timeMs: e.timeMs, payload: e.payload }
}
