// The open thread: your messages, Claude's replies (Markdown), its
// thinking (folded), tool calls as compact rows that open, sub-agents,
// todos, goals, and a working line while a turn runs. It keeps to the
// bottom while you are there; scrolled up, it stays put and offers a way
// back down.

import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, onMount, Show, Switch } from "solid-js"

import { useCore } from "../core/store"
import { laneOf } from "./lane"
import { Markdown } from "./Markdown"
import type { Item } from "./timeline"
import { ToolRow } from "./ToolRow"
import { duration } from "./tools"

type Of<K extends Item["kind"]> = Extract<Item, { kind: K }>

/** How close to the bottom still counts as at the bottom, px. */
const STICK_PX = 48

export function Transcript() {
  const core = useCore()
  const lane = laneOf(core)
  let scroller: HTMLDivElement | undefined
  const [atBottom, setAtBottom] = createSignal(true)

  const items = () => lane.timeline.items
  const empty = () => !core.thread() || (items().length === 0 && !lane.busy())

  const toBottom = (smooth = false) => {
    if (!scroller) return
    if (smooth && typeof scroller.scrollTo === "function") scroller.scrollTo({ top: scroller.scrollHeight, behavior: "smooth" })
    else scroller.scrollTop = scroller.scrollHeight
  }
  const onScroll = () => {
    if (!scroller) return
    setAtBottom(scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < STICK_PX)
  }

  // A new thread opens at its end.
  createEffect(
    on(
      () => core.thread()?.session.session_id,
      () => {
        setAtBottom(true)
        queueMicrotask(() => toBottom())
      },
    ),
  )

  // Anything new: follow it down, if we were at the bottom.
  onMount(() => {
    if (!scroller || typeof MutationObserver === "undefined") return
    const observer = new MutationObserver(() => {
      if (atBottom()) toBottom()
    })
    observer.observe(scroller, { childList: true, subtree: true, characterData: true })
    onCleanup(() => observer.disconnect())
  })

  return (
    <div class="conv-transcript" ref={scroller} onScroll={onScroll}>
      <Announcer />
      <Show when={!empty()} fallback={<Start />}>
        {/* Not a live region: a streaming reply redraws its last block on
            each piece, which a log would read out again every time. What is
            worth hearing is said once, by the announcer. */}
        <div class="conv-column" role="log" aria-label="Messages" aria-live="off">
          <For each={items()}>{(item) => <Row item={item} />}</For>
          <Queue />
          <Show when={lane.busy()}>
            <Working />
          </Show>
        </div>
      </Show>
      <Show when={!atBottom() && !empty()}>
        <button type="button" class="conv-jump" onClick={() => toBottom(true)}>
          Jump to latest
        </button>
      </Show>
    </div>
  )
}

/** Markdown as words to hear: no fences, emphasis marks or link targets. */
export function spoken(text: string): string {
  return text
    .replace(/^\s*```.*$/gm, "")
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/[*_`#>~]+/g, "")
    .replace(/\s+/g, " ")
    .trim()
}

/**
 * The transcript's one live region, read by screen readers: a reply once
 * it is complete (never its pieces as they stream), the start and end of
 * a turn, the session's end. What was there when a thread opened is not
 * read out.
 */
function Announcer() {
  const core = useCore()
  const lane = laneOf(core)
  const [said, setSaid] = createSignal("")
  const say = (text: string) => {
    // Cleared first, so the same words twice are read twice.
    setSaid("")
    queueMicrotask(() => setSaid(text))
  }
  const heard = new Set<number>()
  let last: unknown
  createEffect(() => {
    const items = lane.timeline.items
    void items.length
    const whole = items !== last
    last = items
    if (whole) heard.clear()
    const news: string[] = []
    for (const item of items) {
      if (item.kind === "assistant" && item.live) continue
      if (heard.has(item.key)) continue
      heard.add(item.key)
      if (whole) continue
      if (item.kind === "assistant") news.push(spoken(item.text))
      else if (item.kind === "turn") news.push(item.error ? "Turn failed." : `Worked for ${duration(item.ms)}.`)
      else if (item.kind === "ended") news.push("Session ended.")
    }
    if (news.length > 0) say(news.join(" "))
  })
  createEffect(
    on(lane.busy, (busy, before) => {
      if (busy && before === false) say("Working")
    }),
  )
  return (
    // A polite live region with no status role: the shell's connection status is the page's one role="status".
    <div class="conv-sr" aria-live="polite" aria-atomic="true">
      {said()}
    </div>
  )
}

function Start() {
  const core = useCore()
  return (
    <div class="conv-start">
      <h2>Start a chat</h2>
      <p>
        New chats start in <code>{core.info()?.cwd ?? "this folder"}</code>.
      </p>
    </div>
  )
}

function Row(props: { item: Item }) {
  const core = useCore()
  const cwd = () => core.thread()?.session.cwd ?? core.info()?.cwd ?? ""
  return (
    <Switch>
      <Match when={props.item.kind === "user" && (props.item as Of<"user">)}>{(item) => <UserMessage text={item().text} />}</Match>
      <Match when={props.item.kind === "assistant" && (props.item as Of<"assistant">)}>
        {(item) => (
          <div class="conv-assistant" classList={{ "is-live": item().live }}>
            <Markdown text={item().text} />
          </div>
        )}
      </Match>
      <Match when={props.item.kind === "thinking" && (props.item as Of<"thinking">)}>{(item) => <Thinking item={item()} />}</Match>
      <Match when={props.item.kind === "tool" && (props.item as Of<"tool">)}>{(item) => <ToolRow tool={item()} cwd={cwd()} />}</Match>
      <Match when={props.item.kind === "agent" && (props.item as Of<"agent">)}>{(item) => <AgentRow item={item()} />}</Match>
      <Match when={props.item.kind === "todos" && (props.item as Of<"todos">)}>{(item) => <Todos item={item()} />}</Match>
      <Match when={props.item.kind === "goal" && (props.item as Of<"goal">)}>
        {(item) => (
          <div class="conv-meta" data-tone={item().state === "met" ? "ok" : undefined}>
            Goal {item().state === "set" ? "set" : item().state}: {item().condition}
            {item().reason ? ` (${item().reason})` : ""}
          </div>
        )}
      </Match>
      <Match when={props.item.kind === "turn" && (props.item as Of<"turn">)}>
        {(item) => (
          <div class="conv-turn" data-tone={item().error ? "err" : undefined}>
            {item().error ? "Turn failed" : "Worked"} for {duration(item().ms)}
          </div>
        )}
      </Match>
      <Match when={props.item.kind === "ended" && (props.item as Of<"ended">)}>
        {(item) => <div class="conv-meta">Session ended{item().reason ? `: ${item().reason}` : ""}</div>}
      </Match>
    </Switch>
  )
}

/** Long messages fold after this many lines. */
const USER_FOLD = 14

function UserMessage(props: { text: string }) {
  const [open, setOpen] = createSignal(false)
  const long = () => props.text.split("\n").length > USER_FOLD || props.text.length > 1600
  return (
    <div class="conv-user">
      <div class="conv-user-body" classList={{ "is-folded": long() && !open() }}>
        {props.text}
      </div>
      <Show when={long()}>
        <button type="button" class="conv-more" aria-expanded={open()} onClick={() => setOpen(!open())}>
          {open() ? "Show less" : "Show all"}
        </button>
      </Show>
    </div>
  )
}

function Thinking(props: { item: Of<"thinking"> }) {
  const [open, setOpen] = createSignal(false)
  const label = () => (props.item.live ? "Thinking" : props.item.ms ? `Thought for ${duration(props.item.ms)}` : "Thought")
  return (
    <div class="conv-thinking" classList={{ "is-open": open(), "is-live": props.item.live }}>
      <button type="button" class="conv-fold" aria-expanded={open()} onClick={() => setOpen(!open())}>
        <span class="conv-chev" aria-hidden="true" />
        {label()}
      </button>
      <Show when={open()}>
        <div class="conv-thinking-body">
          <Markdown text={props.item.text} />
        </div>
      </Show>
    </div>
  )
}

function AgentRow(props: { item: Of<"agent"> }) {
  const a = () => props.item.agent
  const state = () => ({ running: "Running", waiting: "Waiting", done: "Done", failed: "Failed" })[a().state]
  return (
    <div class="conv-agent" data-state={a().state}>
      <span class="conv-dot" data-kind="agent" aria-hidden="true" />
      <span class="conv-agent-name">{a().name || a().kind}</span>
      <span class="conv-agent-action">{a().state === "running" ? (a().action ?? "") : (a().result?.split("\n")[0] ?? "")}</span>
      <span class="conv-agent-state">
        {state()}
        {a().tools > 0 ? ` · ${a().tools} tool${a().tools === 1 ? "" : "s"}` : ""}
      </span>
    </div>
  )
}

function Todos(props: { item: Of<"todos"> }) {
  const done = () => props.item.todos.filter((t) => t.status === "completed").length
  return (
    <div class="conv-todos">
      <div class="conv-todos-head">
        Todos <span>{`${done()} of ${props.item.todos.length} done`}</span>
      </div>
      <ul>
        <For each={props.item.todos}>
          {(todo) => (
            <li data-status={todo.status}>
              <span class="conv-check" aria-hidden="true" />
              <span class="conv-sr">{todo.status === "completed" ? "Done: " : todo.status === "in_progress" ? "Doing: " : "To do: "}</span>
              {todo.status === "in_progress" ? (todo.active_form ?? todo.content) : todo.content}
            </li>
          )}
        </For>
      </ul>
    </div>
  )
}

/** Messages sent while the turn ran, until the server plays them. */
function Queue() {
  const core = useCore()
  const lane = laneOf(core)
  const list = () => lane.queued(core.thread()?.session.session_id)
  return (
    <For each={list()}>
      {(q) => (
        <div class="conv-user is-queued">
          <div class="conv-user-body">{q.text}</div>
          <div class="conv-queued-tag">Queued, sends when this turn ends</div>
        </div>
      )}
    </For>
  )
}

/** 12s, 6m 29s: whole seconds, for a clock that ticks each second. */
export function clock(ms: number): string {
  const s = Math.floor(Math.max(0, ms) / 1000)
  return s < 60 ? `${s}s` : `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, "0")}s`
}

function Working() {
  const core = useCore()
  const lane = laneOf(core)
  const [now, setNow] = createSignal(Date.now())
  const timer = setInterval(() => setNow(Date.now()), 1000)
  onCleanup(() => clearInterval(timer))
  const elapsed = createMemo(() => {
    const start = lane.turnStart()
    return start === undefined ? undefined : Math.max(0, now() - start)
  })
  const tokens = () => lane.timeline.tokens
  return (
    <div class="conv-working">
      <span class="conv-pulse" aria-hidden="true" />
      <span>Working</span>
      {/* A clock that ticks each second: seen, never announced. */}
      <Show when={elapsed() !== undefined && elapsed()! >= 1000}>
        <span class="conv-working-meta" aria-hidden="true">
          {clock(elapsed()!)}
        </span>
      </Show>
      <Show when={tokens() > 0}>
        <span class="conv-working-meta">{tokens().toLocaleString()} tokens</span>
      </Show>
      <span class="conv-working-hint">
        <kbd>Esc</kbd> to stop
      </span>
    </div>
  )
}
