// The open thread's events as the rows the transcript draws: messages,
// thinking, tool calls with their output and result, agents, todos, goals
// and the end of each turn. `apply` takes one event at a time, so a live
// thread costs one step per event however long its transcript; a stream
// of deltas grows one row in place, and the full `text` that follows
// replaces what the deltas said.
//
// Pure: no DOM, no Solid. The transcript keeps a Timeline in a store and
// calls `apply` inside `produce`, so only the rows an event touches redraw.

import type { Agent, Event, GoalState, Todo } from "../protocol"

export type Item =
  | { kind: "user"; key: number; text: string }
  | { kind: "assistant"; key: number; text: string; live: boolean }
  | { kind: "thinking"; key: number; text: string; live: boolean; ms?: number }
  | {
      kind: "tool"
      key: number
      id: string
      name: string
      input: unknown
      /** What it printed while it ran (`tool_output`). */
      output: string
      result?: { output: string; isError: boolean }
      /** The turn ended without a result. */
      ended: boolean
      /** An approval for it is pending (the card itself is the controls lane's). */
      asking: boolean
    }
  | { kind: "agent"; key: number; agent: Agent }
  | { kind: "todos"; key: number; todos: Todo[] }
  | { kind: "goal"; key: number; condition: string; state: GoalState; reason?: string }
  | { kind: "turn"; key: number; ms: number; error: boolean }
  | { kind: "ended"; key: number; reason: string }

export interface Timeline {
  items: Item[]
  /** A turn is running. */
  busy: boolean
  /** Output tokens of the running turn, as `usage` said. */
  tokens: number
  /** The next row's key. */
  next: number
  /** Approval request ids to the tool call they are for. */
  asks: Record<string, string>
}

export function timeline(busy = false): Timeline {
  return { items: [], busy, tokens: 0, next: 1, asks: {} }
}

/** The thread's events, in order, from nothing. */
export function build(events: readonly Event[], busy = false): Timeline {
  const t = timeline(busy)
  for (const e of events) apply(t, e)
  return t
}

function lastLive<K extends "assistant" | "thinking">(t: Timeline, kind: K): Extract<Item, { kind: K }> | undefined {
  for (let i = t.items.length - 1; i >= 0; i--) {
    const item = t.items[i]!
    if (item.kind === "user") return undefined
    if (item.kind === kind && (item as { live: boolean }).live) return item as Extract<Item, { kind: K }>
  }
  return undefined
}

function tool(t: Timeline, id: string): Extract<Item, { kind: "tool" }> | undefined {
  for (let i = t.items.length - 1; i >= 0; i--) {
    const item = t.items[i]!
    if (item.kind === "tool" && item.id === id) return item
  }
  return undefined
}

/** Streaming rows stop streaming; tools that never finished are marked so. */
function settle(t: Timeline) {
  for (const item of t.items) {
    if ((item.kind === "assistant" || item.kind === "thinking") && item.live) item.live = false
    if (item.kind === "tool" && !item.result && !item.ended) item.ended = true
    if (item.kind === "tool" && item.asking) item.asking = false
  }
}

/** Adds one event to `t`, in place. */
export function apply(t: Timeline, e: Event): void {
  const push = (item: Item) => void t.items.push(item)
  switch (e.kind) {
    case "user":
      t.tokens = 0
      return push({ kind: "user", key: t.next++, text: e.text })
    case "text_delta": {
      const live = lastLive(t, "assistant")
      if (live && t.items[t.items.length - 1] === live) live.text += e.text
      else push({ kind: "assistant", key: t.next++, text: e.text, live: true })
      return
    }
    case "text": {
      const live = lastLive(t, "assistant")
      if (live) {
        live.text = e.text
        live.live = false
      } else push({ kind: "assistant", key: t.next++, text: e.text, live: false })
      return
    }
    case "thinking_delta": {
      const live = lastLive(t, "thinking")
      if (live && t.items[t.items.length - 1] === live) live.text += e.text
      else push({ kind: "thinking", key: t.next++, text: e.text, live: true })
      return
    }
    case "thinking": {
      const live = lastLive(t, "thinking")
      if (live) {
        live.text = e.text || live.text
        live.live = false
        live.ms = e.duration_ms
      } else push({ kind: "thinking", key: t.next++, text: e.text, live: false, ms: e.duration_ms })
      return
    }
    case "tool_call": {
      const known = tool(t, e.id)
      if (known) known.input = e.input
      else push({ kind: "tool", key: t.next++, id: e.id, name: e.name, input: e.input, output: "", ended: false, asking: false })
      return
    }
    case "tool_output": {
      const known = tool(t, e.id)
      if (known) known.output += e.text
      return
    }
    case "tool_result": {
      const known = tool(t, e.id)
      if (known) {
        known.result = { output: e.output, isError: e.is_error }
        known.asking = false
      }
      return
    }
    case "approval_needed": {
      if (!e.tool_use_id) return
      t.asks[e.request_id] = e.tool_use_id
      const known = tool(t, e.tool_use_id)
      if (known) known.asking = true
      return
    }
    case "approval_resolved":
    case "approval_cancelled": {
      const id = t.asks[e.request_id]
      if (id === undefined) return
      delete t.asks[e.request_id]
      const known = tool(t, id)
      if (known) known.asking = false
      return
    }
    case "usage":
      t.tokens = e.output_tokens
      return
    case "status":
      t.busy = e.busy
      return
    case "session_updated":
      t.busy = e.session.busy
      return
    case "turn_ended":
      settle(t)
      t.busy = false
      return push({ kind: "turn", key: t.next++, ms: e.duration_ms, error: e.is_error === true })
    case "ended":
      settle(t)
      t.busy = false
      return push({ kind: "ended", key: t.next++, reason: e.reason })
    case "agent": {
      const known = t.items.find((i): i is Extract<Item, { kind: "agent" }> => i.kind === "agent" && i.agent.id === e.agent.id)
      if (known) known.agent = e.agent
      else push({ kind: "agent", key: t.next++, agent: e.agent })
      return
    }
    case "todos": {
      // One list per turn, updated where it first showed.
      for (let i = t.items.length - 1; i >= 0; i--) {
        const item = t.items[i]!
        if (item.kind === "user") break
        if (item.kind === "todos") {
          item.todos = e.todos
          return
        }
      }
      return push({ kind: "todos", key: t.next++, todos: e.todos })
    }
    case "goal":
      return push({ kind: "goal", key: t.next++, condition: e.condition, state: e.state, reason: e.reason })
    // The controls lane's (questions, notices), a sub-agent's own events
    // (its summary row is enough), and what the transcript does not show.
    case "question":
    case "notice":
    case "agent_event":
    case "started":
      return
  }
}
