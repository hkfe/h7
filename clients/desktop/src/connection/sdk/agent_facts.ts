// What the logs say of a thread's subagents. The server writes a subagent's
// start and its end in the log of the one that started it, with their times
// and what came of it. The tree has less, and some of it is not so: the entry
// that makes the subagent's own thread takes its name away and sets it to
// `idle` while it works, and one that ended is `running` again once the server
// writes down what it used. So where a log says it, the log counts.

import { fromBinary } from "@bufbuild/protobuf"
import { AgentEndedEventSchema, AgentReopenedEventSchema, AgentStartedEventSchema, AgentStatus, ChildDoneEventSchema, ChildSpawnedEventSchema, TierEventSchema, TurnEndedEventSchema, TurnStatus } from "@h7/client/pb/h7/svc/thread_pb"

import { threadOf } from "./model"
import type { LogRecord } from "./types"

export type How = "done" | "failed" | "stopped"

type Entry =
  | { kind: "started"; child: string; name: string; background: boolean }
  /** Started through H7, not by the coding agent itself. */
  | { kind: "spawned"; child: string; name: string; queued: boolean }
  | { kind: "reopened"; child: string }
  | { kind: "ended"; child: string; how: How; result: string }

const ENDED: Partial<Record<AgentStatus, How>> = { [AgentStatus.COMPLETED]: "done", [AgentStatus.STOPPED]: "stopped", [AgentStatus.INTERRUPTED]: "stopped" }

/** How one ended, by its status in the tree or in `thread.child_done`; none while it has not. `dropped`: it waited for a place when the server stopped. */
export const OVER: Readonly<Record<string, How>> = { done: "done", ended: "done", failed: "failed", refused: "failed", stopped: "stopped", dropped: "stopped" }

/** What a log entry says of a subagent; none for the others, and for one that cannot be read. */
function agentEntry({ kind, payload }: LogRecord): Entry | undefined {
  try {
    switch (kind) {
      case "thread.agent_started": {
        const { child, description, background } = fromBinary(AgentStartedEventSchema, payload)
        return { kind: "started", child, name: description, background }
      }
      case "thread.agent_reopened":
        return { kind: "reopened", child: fromBinary(AgentReopenedEventSchema, payload).child }
      case "thread.agent_ended": {
        const { child, status, result } = fromBinary(AgentEndedEventSchema, payload)
        return { kind: "ended", child, how: ENDED[status] ?? "failed", result }
      }
      case "thread.child_spawned": {
        const { child, title, queued } = fromBinary(ChildSpawnedEventSchema, payload)
        return { kind: "spawned", child, name: title, queued }
      }
      case "thread.child_done": {
        const { child, status } = fromBinary(ChildDoneEventSchema, payload)
        return { kind: "ended", child, how: OVER[status] ?? "failed", result: status === "refused" ? "H7 could not start it" : "" }
      }
    }
  } catch {
    // An entry this window cannot read says nothing.
  }
  return undefined
}

/** What ends those that ran in a thread's coding agent, though nothing is written of each: that agent stopped, or its turn was interrupted. */
function cutOf({ kind, payload }: LogRecord): "stopped" | "interrupted" | undefined {
  try {
    if (kind === "thread.tier") return fromBinary(TierEventSchema, payload).tier === "hot" ? undefined : "stopped"
    if (kind === "thread.turn_ended") return fromBinary(TurnEndedEventSchema, payload).status === TurnStatus.INTERRUPTED ? "interrupted" : undefined
  } catch {
    // As above.
  }
  return undefined
}

/** The one that started the subagent at `address`: a thread or another subagent. */
export const starterOf = (address: string) => address.split("/").slice(0, -2).join("/")

/** An end is written to two logs, and not at the very same time. */
const SAME_MS = 1000

/** Only one that works writes these in its own log. */
const WORKS = new Set(["turn_started", "text", "thinking", "tool_call", "tool_result", "approval_needed", "question", "usage", "user_message"].map((kind) => `thread.${kind}`))

export interface Fact {
  name?: string
  /** When it started, by the server's clock. */
  started?: number
  queued?: boolean
  spawned?: boolean
  /** It goes on when the turn that started it ends. */
  background?: boolean
  /** None while it works, and while no log read so far says that it ended. */
  end?: { at: number; how: How; result: string }
  /** When it went on after an end: that end, and any before, is past. */
  wentOn?: number
}

export class AgentFacts {
  /** By the subagent's address. */
  private readonly facts = new Map<string, Fact>()
  /** The subagent that the entry read last in a log says ended. */
  private readonly justEnded = new Map<string, string>()
  /** Where a subagent's own log says that it ended. */
  private readonly ownEnd = new Map<string, bigint>()
  /** When a thread's coding agent last stopped, and when a turn of its was last interrupted. */
  private readonly cuts = { stopped: new Map<string, number>(), interrupted: new Map<string, number>() }

  get(address: string): Readonly<Fact> {
    return this.facts.get(address) ?? {}
  }

  /** It was stopped with the coding agent it ran in, or with its turn. Nobody wrote down when. */
  stopped(address: string): boolean {
    const { started, wentOn, spawned, background } = this.get(address)
    return started !== undefined && !spawned && this.cutOff(starterOf(address), Math.max(started, wentOn ?? 0), background === false)
  }

  /** `at` or one over it was cut off after `since`; `turn`: an interrupted turn counts too. */
  private cutOff(at: string, since: number, turn: boolean): boolean {
    if ((this.cuts.stopped.get(at) ?? 0) > since || (turn && (this.cuts.interrupted.get(at) ?? 0) > since)) return true
    const { spawned, background } = this.get(at)
    return !spawned && threadOf(at) !== at && this.cutOff(starterOf(at), since, turn && background === false)
  }

  /** Takes in one entry of a thread's or a subagent's log, in their order; a log may be read again from its start. The subagent it says something of; the log's own address when it is about all in it. */
  heard(record: LogRecord): string | undefined {
    const { thread: log, kind, seq } = record
    const at = Number(record.timeMs)
    const entry = agentEntry(record)
    const before = this.justEnded.get(log)
    this.justEnded.delete(log)
    const cut = entry ? undefined : cutOf(record)
    if (cut) {
      this.cuts[cut].set(log, at)
      return log
    }
    if (!entry) {
      // One H7 started has its end in the other log only.
      const again = (kind === "thread.turn_started" && this.facts.get(log)?.spawned) || (WORKS.has(kind) && this.stopped(log))
      if (!again && (!WORKS.has(kind) || (this.ownEnd.get(log) ?? seq) >= seq)) return undefined
      this.goOn(log, at)
      return log
    }
    const fact = this.of(entry.child)
    switch (entry.kind) {
      case "started":
        if (entry.name) fact.name = entry.name
        fact.background = entry.background
        fact.started ??= at
        // The same one, by another run of the coding agent.
        if (at > fact.started + SAME_MS) this.goOn(entry.child, at)
        break
      case "spawned":
        if (entry.name) fact.name = entry.name
        fact.spawned = true
        fact.queued = entry.queued
        if (!entry.queued) fact.started ??= at
        break
      case "ended":
        this.justEnded.set(log, entry.child)
        if (log === entry.child) this.ownEnd.set(log, seq)
        // Not one from before it went on. It stands in two logs, a moment
        // apart; and when the coding agent stops, the server ends once more
        // what it had set to `running` for a word on its use.
        if (at > (fact.wentOn ?? 0) && (!fact.end || (at > fact.end.at + SAME_MS && entry.how !== "stopped"))) fact.end = { at, how: entry.how, result: entry.result }
        break
      case "reopened":
        // Right after its end the server only writes down what it used. If it does go on, its own log says so.
        if (before !== entry.child) this.goOn(entry.child, at)
    }
    return entry.child
  }

  /** The tree still had its name. */
  named(address: string, name: string): void {
    this.of(address).name ??= name
  }

  forget(under: string): void {
    for (const map of [this.facts, this.justEnded, this.ownEnd, this.cuts.stopped, this.cuts.interrupted]) for (const key of map.keys()) if (key === under || key.startsWith(`${under}/`)) map.delete(key)
  }

  private of(address: string): Fact {
    let fact = this.facts.get(address)
    if (!fact) this.facts.set(address, (fact = {}))
    return fact
  }

  private goOn(address: string, at: number) {
    const fact = this.of(address)
    if (at <= (fact.wentOn ?? 0) || at < (fact.end?.at ?? 0)) return
    fact.wentOn = at
    fact.end = undefined
  }
}
