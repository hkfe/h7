// The sidebar: `New thread` and `Open a chat`, the threads in the groups of
// `app.threads.groups()` with the recent chats last, and the server's version. Under the shown thread,
// its subagents; a click on one shows its page. The buttons of what does
// not work yet are left out.
//
// The list is one stop for Tab. In it the arrows, Home and End move and
// Enter opens; ctrl+b goes to it from anywhere and back, as the TUI's list.

import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, onMount, Show, Switch } from "solid-js"

import type { App } from "../state/app"
import { type Line, linesOf, type Mark, moved, nextTick, since, startOf } from "../state/threads"
import { oneLine } from "../view/unseen"
import { NEW_THREAD } from "./keys"
import { Key, Logo } from "./marks"
import { read } from "./watch"

/** What each mark says to a screen reader. */
const MARKS: Record<Mark, string> = {
  needs: "needs you",
  working: "working",
  done: "done",
  idle: "idle",
  failed: "failed",
  dormant: "dormant",
}

export interface SidebarProps {
  app: App
  pickChat: () => void
  /** A row was opened; `pressed`: with the pointer. */
  chosen: (pressed: boolean) => void
  /** Given a function that puts the keys on the list: on the current row, or where ctrl+b starts. */
  reach: (focus: (on: "current" | "start") => void) => void
}

export function Sidebar(props: SidebarProps) {
  const { app } = props
  const { session, threads } = app
  let list: HTMLElement | undefined
  let first!: HTMLButtonElement
  /** The row elements, by key. */
  const elements = new Map<string, HTMLElement>()

  const status = read(app.watch, () => app.status)
  const version = read(app.watch, () => app.serverVersion)
  const listed = read(threads.watch, () => threads.listed)
  const info = read(session.watch, () => session.info)
  const opening = read(session.watch, () => session.switching)
  const agents = read(session.watch, () => session.agents)
  const viewing = read(session.watch, () => session.viewing)
  const groups = read(threads.watch, () => threads.groups())
  /** The thread whose finished subagents are unfolded. */
  const [unfolded, setUnfolded] = createSignal<string>()
  /** The row the keys are on. */
  const [cursor, setCursor] = createSignal<string>()
  const [now, setNow] = createSignal(Date.now())

  const inList = () => !!list?.contains(document.activeElement)
  let wasInList = false
  const lines = createMemo(() => {
    // Before the rows move: an element that moves or goes loses the focus.
    wasInList = inList()
    const sessionId = info()?.session_id
    return linesOf(groups(), {
      sessionId,
      opening: opening(),
      agents: agents(),
      viewing: viewing(),
      unfolded: sessionId !== undefined && unfolded() === sessionId,
    })
  })
  const byKey = createMemo(() => new Map(lines().map((line) => [line.key, line])))
  /** The row Tab stops at: the one the keys are on, else the current one. */
  const stop = createMemo(() => {
    const at = cursor()
    if (at !== undefined && byKey().has(at)) return at
    return lines().find((line) => "current" in line && line.current)?.key ?? startOf(lines())
  })

  const focus = (key: string | undefined) => {
    if (key === undefined) return
    setCursor(key)
    elements.get(key)?.focus()
  }

  props.reach((on) => {
    const key = on === "current" ? stop() : startOf(lines())
    if (key === undefined) first.focus()
    else focus(key)
  })

  createEffect(
    on(lines, () => {
      if (wasInList && !inList()) focus(stop())
    }),
  )

  // Times count by the second only while a row is that young.
  createEffect(() => {
    const timer = setTimeout(() => setNow(Date.now()), nextTick(lines(), now()))
    onCleanup(() => clearTimeout(timer))
  })
  createEffect(on(lines, () => setNow(Date.now()), { defer: true }))

  // Again after each reconnect, since only chats this connection named can
  // be opened, and when the user comes back: Claude Code makes chats too.
  const loadChats = () => status() === "connected" && void threads.loadChats()
  createEffect(loadChats)
  onMount(() => window.addEventListener("focus", loadChats))
  onCleanup(() => window.removeEventListener("focus", loadChats))

  const open = (line: Line, pressed: boolean) => {
    setCursor(line.key)
    if (line.kind === "all") return props.pickChat()
    if (line.kind === "finished") return void setUnfolded(line.open ? undefined : info()?.session_id)
    if (line.kind === "thread") void session.open(line.row.target)
    else if (line.kind === "agent") session.view(line.id)
    props.chosen(pressed)
    // What is typed next is for the thread, not for its row; a card that waits there has the keys itself.
    if (line.kind === "thread") app.composer.focus()
  }

  const onListKey = (event: KeyboardEvent) => {
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
    const steps: Record<string, number> = { ArrowDown: 1, ArrowUp: -1, Home: -Infinity, End: Infinity }
    const step = steps[event.key]
    if (step === undefined) return
    event.preventDefault()
    event.stopPropagation()
    focus(moved(lines(), stop(), step))
  }

  const onKey = (event: KeyboardEvent) => {
    if (event.key.toLowerCase() !== "b" || !event.ctrlKey || event.altKey || event.metaKey || event.shiftKey || event.defaultPrevented) return
    event.preventDefault()
    if (inList()) (document.activeElement as HTMLElement).blur()
    else focus(startOf(lines()))
  }
  onMount(() => window.addEventListener("keydown", onKey))
  onCleanup(() => window.removeEventListener("keydown", onKey))

  /** One line, by its key: the element stays while what it says changes. */
  const Row = (row: { key: string }) => {
    // A line that goes is read once more before its element does.
    const line = createMemo<Line>((last) => byKey().get(row.key) ?? last, byKey().get(row.key)!)
    const group = () => as(line(), "group")
    const thread = () => as(line(), "thread")
    const agent = () => as(line(), "agent")
    const finished = () => as(line(), "finished")
    const all = () => as(line(), "all")
    const mark = (): Mark => thread()?.row.mark ?? agent()?.mark ?? finished()?.mark ?? "idle"
    const title = () => thread()?.row.title ?? agent()?.title ?? finished()?.title ?? all()?.title ?? ""
    // A subagent's row has one line: what it does shows when pointed at.
    const note = () => thread()?.row.note ?? ""
    const hint = () => (thread() ? [title(), note(), oneLine(thread()!.row.target.cwd)] : [title(), agent()?.note]).filter(Boolean).join("\n")
    const time = () => thread()?.row.since ?? agent()?.since
    const current = () => thread()?.current ?? agent()?.current ?? false
    onCleanup(() => elements.delete(row.key))
    return (
      <Switch>
        <Match when={group()}>
          {(g) => (
            <h2 class="group" data-tone={g().tone}>
              <span class="group-name">{g().label}</span>
              <span class="group-count">{g().count}</span>
            </h2>
          )}
        </Match>
        <Match when={!group()}>
          <button
            type="button"
            class="thread button-row"
            ref={(element) => elements.set(row.key, element)}
            data-mark={mark()}
            data-current={current() ? "" : undefined}
            data-depth={thread() || all() ? undefined : "sub"}
            data-all={all() ? "" : undefined}
            aria-current={current() ? "true" : undefined}
            aria-expanded={finished()?.open}
            tabindex={stop() === row.key ? 0 : -1}
            title={hint()}
            onFocus={() => setCursor(row.key)}
            onClick={(e) => open(line(), e.detail > 0)}
          >
            <Show when={!all()}>
              <span class="mark" role="img" aria-label={MARKS[mark()]} />
            </Show>
            <span class="thread-body">
              <span class="thread-title">{title()}</span>
              <Show when={note()}>
                <span class="thread-note">{note()}</span>
              </Show>
            </span>
            <span class="thread-time">{time() === undefined ? "" : since(time()!, now())}</span>
          </button>
        </Match>
      </Switch>
    )
  }

  return (
    <aside class="sidebar">
      <header class="side-head">
        <Logo width={26} />
      </header>
      <div class="side-actions">
        <button
          type="button"
          class="button-row"
          ref={first}
          title={`New thread (${NEW_THREAD.name})`}
          aria-keyshortcuts={NEW_THREAD.aria}
          onClick={() => {
            // First: under the sidebar of a narrow window nothing takes the keys.
            props.chosen(true)
            app.newThread()
          }}
        >
          <svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.3" aria-hidden="true">
            <path d="M7 2v10M2 7h10" />
          </svg>
          <span>New thread</span>
          <Key name="/clear" />
        </button>
        <button type="button" class="button-row" onClick={() => props.pickChat()}>
          <svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.3" aria-hidden="true">
            <path d="M2 3.5h10M2 7h10M2 10.5h6" />
          </svg>
          <span>Open a chat</span>
          <Key name="ctrl+r" />
        </button>
      </div>
      <nav class="side-list" aria-label="Threads" aria-keyshortcuts="Control+B" ref={list} onKeyDown={onListKey}>
        <For each={lines().map((line) => line.key)}>{(key) => <Row key={key} />}</For>
        <Show when={listed() && lines().length === 0}>
          <p class="quiet">No threads yet</p>
        </Show>
      </nav>
      <footer class="side-foot" data-link={status()}>
        <span class="link-dot" role="img" aria-label={status()} />
        <span>h7-server {version()}</span>
      </footer>
    </aside>
  )
}

/** `line` when it is of `kind`. */
function as<K extends Line["kind"]>(line: Line, kind: K): Extract<Line, { kind: K }> | undefined {
  return line.kind === kind ? (line as Extract<Line, { kind: K }>) : undefined
}
