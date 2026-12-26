// The sidebar: at its top the chat list, a new thread and the button that
// hides it; the swarms and the threads of `app.threads.side()`, or in their
// place the threads at work or the chats no thread has; at the bottom the
// ways to those two, and the user with the server's version and the keys.
// Under the shown thread are its subagents; a click on one shows its page.
//
// Each list is one stop for Tab. In it the arrows, Home and End move and
// Enter opens; ctrl+b (./window.tsx) goes to them from anywhere and back, as
// the TUI's list.

import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, onMount, Show, Switch } from "solid-js"

import type { App, LinkStatus } from "../state/app"
import { type Filter, type Group, type Line, linesOf, type Mark, moved, nextTick, type SideView, since, startOf } from "../state/threads"
import { oneLine } from "../view/unseen"
import { listStep, NEW_THREAD } from "./keys"
import { Backend, Icon, Logo } from "./marks"
import { SideMenu } from "./side_menu"
import { read, tick } from "./watch"

/** What each mark says to a screen reader. */
const MARKS: Record<Mark, string> = {
  needs: "needs you",
  working: "working",
  done: "done",
  idle: "idle",
  failed: "failed",
  stopped: "stopped",
  dormant: "dormant",
}

/** What the threads' filter shows. */
const FILTERS: Record<Filter, string> = { all: "All", needs: "Needs you", folder: "This folder" }

/** A list that takes the place of the sections. */
type Other = Exclude<SideView, "main">
const OTHERS: Record<Other, string> = { progress: "In progress", archived: "Archived" }
const ARCHIVED = "Chats not open in H7"

const LINKS: Record<LinkStatus, string> = {
  connected: "Connected",
  reconnecting: "Reconnecting",
  stopped: "Server stopped",
  gone: "No connection",
}

/** Where it is kept that the swarms are folded away. */
const FOLDED = "h7.sidebar.swarms-folded"

function keptFolded(): boolean {
  try {
    return localStorage.getItem(FOLDED) === "1"
  } catch {
    return false
  }
}

function keepFolded(folded: boolean) {
  try {
    if (folded) localStorage.setItem(FOLDED, "1")
    else localStorage.removeItem(FOLDED)
  } catch {
    // Then it holds for this window only.
  }
}

/** The key of the row that is shown now. */
const currentOf = (lines: Line[]) => lines.find((line) => "current" in line && line.current)?.key

/** The lines of each list. */
interface Lists {
  swarms: Line[]
  threads: Line[]
  other: Line[]
}
const NO_LINES: Lists = { swarms: [], threads: [], other: [] }

export interface SidebarProps {
  app: App
  pickChat: () => void
  /** A row was opened; `pressed`: with the pointer. */
  chosen: (pressed: boolean) => void
  /** Given a function that puts the keys on the list: on the current row, or where ctrl+b starts. */
  reach: (focus: (on: "current" | "start") => void) => void
  hide: () => void
  /** Opens or closes the list of keys. */
  showKeys: () => void
}

export function Sidebar(props: SidebarProps) {
  const { app } = props
  const { session, threads } = app
  /** What takes the keys where there is no row. */
  let first!: HTMLButtonElement
  let back: HTMLButtonElement | undefined
  /** The buttons at the bottom that open a list. */
  const ways: Partial<Record<Other, HTMLButtonElement>> = {}
  /** The row elements, by key. */
  const elements = new Map<string, HTMLElement>()

  const status = read(app.watch, () => app.status)
  const version = read(app.watch, () => app.serverVersion)
  const listed = read(threads.watch, () => threads.listed)
  /** What stands in place of the archived chats while there are none. */
  const noChats = read(threads.watch, () => (threads.chats ? "Nothing archived" : (threads.chatsProblem ?? "Loading the chats")))
  const info = read(session.watch, () => session.info)
  const opening = read(session.watch, () => session.switching)
  const agents = read(session.watch, () => session.agents)
  const viewing = read(session.watch, () => session.viewing)
  const [view, setView] = createSignal<SideView>("main")
  const other = () => {
    const at = view()
    return at === "main" ? undefined : at
  }
  const [filter, setFilter] = createSignal<Filter>("all")
  const [folded, setFolded] = createSignal(keptFolded())
  const changed = tick(threads.watch)
  const side = createMemo(() => (changed(), threads.side(filter())))
  /** There are threads, but the filter hides them. */
  const hides = createMemo(() => (changed(), filter() !== "all" && threads.side("all").threads.length > 0))
  /** The thread whose finished subagents are unfolded. */
  const [unfolded, setUnfolded] = createSignal<string>()
  /** The row the keys are on. */
  const [cursor, setCursor] = createSignal<string>()
  const [now, setNow] = createSignal(Date.now())

  const [name, setName] = createSignal("")
  onMount(() => void app.native.accountName?.().then((said) => setName(oneLine(said)), () => {}))
  const user = () => name() || "You"

  const focused = () => [...elements].find(([, element]) => element === document.activeElement)?.[0]
  /** The row that had the keys before the rows moved: an element that moves or goes loses the focus. */
  let held: string | undefined
  /** The list it was in. */
  let heldIn: keyof Lists | undefined
  /** The lines of each list in sight. Where its head says it all, a group has no line of its own. */
  const lists = createMemo<Lists>((before) => {
    held = focused()
    heldIn = (Object.keys(before) as (keyof Lists)[]).find((name) => before[name].some((line) => line.key === held))
    const sessionId = info()?.session_id
    const shown = {
      sessionId,
      opening: opening(),
      agents: agents(),
      viewing: viewing(),
      unfolded: sessionId !== undefined && unfolded() === sessionId,
    }
    const rows = (groups: Group[]) => linesOf(groups, shown).filter((line) => line.kind !== "group")
    const at = other()
    if (at) return { swarms: [], threads: [], other: rows([side()[at]]) }
    const { swarms, threads: groups } = side()
    return { swarms: folded() ? [] : rows([swarms]), threads: filter() === "needs" ? rows(groups) : linesOf(groups, shown), other: [] }
  }, NO_LINES)
  const lines = createMemo(() => [...lists().swarms, ...lists().threads, ...lists().other])
  const byKey = createMemo(() => new Map(lines().map((line) => [line.key, line])))
  /** The row Tab stops at in a list: the one the keys are on, else the current one. */
  const stopOf = (list: Line[]) => list.find((line) => line.key === cursor())?.key ?? currentOf(list) ?? startOf(list)

  const focus = (key: string | undefined) => {
    if (key === undefined) return (other() ? back : first)?.focus()
    setCursor(key)
    elements.get(key)?.focus()
  }

  props.reach((on) => focus(on === "current" ? stopOf(lines()) : startOf(lines())))

  createEffect(
    on(lists, () => {
      if (held === undefined || focused() !== undefined) return
      // It may be in another list by now; if it is gone, the keys stay in the list it was in.
      focus(byKey().has(held) ? held : (stopOf(heldIn ? lists()[heldIn] : []) ?? stopOf(lines())))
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
    // It is no archived chat any more: it shows among the threads.
    if (view() === "archived") setView("main")
    if (line.kind === "thread") void session.open(line.row.target)
    else if (line.kind === "agent") session.view(line.id)
    props.chosen(pressed)
    // What is typed next is for the thread, not for its row; a card that waits there has the keys itself.
    if (line.kind === "thread") app.composer.focus()
  }

  /** Shows a list in the place of the sections, or those again; the keys go with it. */
  const go = (to: SideView) => {
    const from = other()
    setView(to)
    if (to !== "main") focus(stopOf(lines()))
    else if (from) ways[from]?.focus()
  }

  const fold = () => {
    setFolded(!folded())
    keepFolded(folded())
  }

  const newThread = (swarm: boolean) => {
    // First: under the sidebar of a narrow window nothing takes the keys.
    props.chosen(true)
    if (swarm) app.newSwarm()
    else app.newThread()
  }

  const onKey = (event: KeyboardEvent) => {
    // A menu that is open has it first.
    if (event.key !== "Escape" || event.defaultPrevented || event.isComposing || !other()) return
    event.preventDefault()
    // One Esc closes one thing.
    event.stopPropagation()
    go("main")
  }

  /** One line, by its key: the element stays while what it says changes. */
  const Row = (row: { key: string; stop: string | undefined }) => {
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
    let element: HTMLElement | undefined
    // In another section by now, it has a new element.
    onCleanup(() => elements.get(row.key) === element && elements.delete(row.key))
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
            ref={(made) => elements.set(row.key, (element = made))}
            data-mark={mark()}
            data-current={current() ? "" : undefined}
            data-depth={thread() || all() ? undefined : "sub"}
            data-all={all() ? "" : undefined}
            aria-current={current() ? "true" : undefined}
            aria-expanded={finished()?.open}
            tabindex={row.stop === row.key ? 0 : -1}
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
            <Backend name={thread()?.row.backend ?? ""} />
            <span class="thread-time">{time() === undefined ? "" : since(time()!, now())}</span>
          </button>
        </Match>
      </Switch>
    )
  }

  /** The rows of one list; one stop for Tab. */
  const List = (list: { name: string; lines: Line[] }) => {
    const stop = createMemo(() => stopOf(list.lines))
    const onListKey = (event: KeyboardEvent) => {
      const step = listStep(event)
      if (step === undefined) return
      event.preventDefault()
      event.stopPropagation()
      focus(moved(list.lines, stop(), step))
    }
    return (
      <nav class="side-list" aria-label={list.name} aria-keyshortcuts="Control+B Meta+B" onKeyDown={onListKey}>
        <For each={list.lines.map((line) => line.key)}>{(key) => <Row key={key} stop={stop()} />}</For>
      </nav>
    )
  }

  const NewThread = (button: { icon: "compose" | "plus"; ref?: (element: HTMLButtonElement) => void }) => (
    <button type="button" class="side-icon" ref={(element) => button.ref?.(element)} aria-label="New thread" title={`New thread (${NEW_THREAD.name})`} aria-keyshortcuts={NEW_THREAD.aria} onClick={() => newThread(false)}>
      <Icon name={button.icon} />
    </button>
  )

  /** At the bottom: opens a list, and closes it again. */
  const Way = (way: { to: Other; title?: string; count?: number }) => (
    <button type="button" class="button-row" ref={(element) => (ways[way.to] = element)} title={way.title} aria-expanded={view() === way.to} onClick={() => go(view() === way.to ? "main" : way.to)}>
      <span class="side-way">{OTHERS[way.to]}</span>
      <Show when={way.count !== undefined}>
        <span class="side-count">{way.count}</span>
      </Show>
      <Icon name="next" />
    </button>
  )

  /** With no swarm yet: what one is for. */
  const Card = () => (
    <div class="side-card">
      <div class="side-tiles" aria-hidden="true">
        <span>
          <Icon name="flag" />
        </span>
        <span>
          <Icon name="swarm" />
        </span>
        <span>
          <Icon name="loop" />
        </span>
      </div>
      <p>Use swarms to tackle long-horizon goals and persistent tasks.</p>
      <button type="button" onClick={() => newThread(true)}>
        Create swarm
      </button>
    </div>
  )

  const Sections = () => {
    const swarms = () => side().swarms.rows
    return (
      <>
        <header class="side-section">
          <h2>Swarms</h2>
          {/* Folded away, one that needs the user is still orange. */}
          <Show when={folded() && swarms().length > 0}>
            <span class="side-note" data-tone={swarms().some((row) => row.mark === "needs") ? "needs" : undefined}>
              {swarms().length}
            </span>
          </Show>
          <button type="button" class="side-icon" aria-label="Show the swarms" aria-expanded={!folded()} title={folded() ? "Show the swarms" : "Hide the swarms"} onClick={fold}>
            <Icon name="sliders" />
          </button>
          {/* The card with its own button is away. */}
          <Show when={folded() || swarms().length > 0}>
            <button type="button" class="side-icon" aria-label="New swarm" title="New swarm" onClick={() => newThread(true)}>
              <Icon name="plus" />
            </button>
          </Show>
        </header>
        <Show when={!folded()}>
          <Show when={swarms().length > 0} fallback={<Card />}>
            <List name="Swarms" lines={lists().swarms} />
          </Show>
        </Show>
        <header class="side-section">
          <h2>Threads</h2>
          <Show when={filter() !== "all"}>
            <span class="side-note">{FILTERS[filter()]}</span>
          </Show>
          <SideMenu
            class="side-icon"
            label="Filter the threads"
            title="Filter the threads"
            name="Threads to show"
            items={(Object.keys(FILTERS) as Filter[]).map((id) => ({ id, label: FILTERS[id], current: id === filter() }))}
            choose={(id) => setFilter(id as Filter)}
          >
            <Icon name="filter" />
          </SideMenu>
          <NewThread icon="plus" />
        </header>
        <Show when={side().threads.length > 0} fallback={<Show when={listed()}><p class="side-none">{hides() ? "No threads match" : "No threads yet"}</p></Show>}>
          <List name="Threads" lines={lists().threads} />
        </Show>
      </>
    )
  }

  const OtherList = (list: { at: Other }) => (
    <>
      <header class="side-section" title={list.at === "archived" ? ARCHIVED : undefined}>
        <h2>
          <button type="button" class="side-back" ref={(element) => (back = element)} aria-label={`Back from ${OTHERS[list.at]}`} onClick={() => go("main")}>
            <Icon name="back" />
            {OTHERS[list.at]}
          </button>
        </h2>
      </header>
      <Show when={side()[list.at].rows.length > 0} fallback={<p class="side-none">{list.at === "progress" ? "Nothing in progress" : noChats()}</p>}>
        <List name={OTHERS[list.at]} lines={lists().other} />
      </Show>
    </>
  )

  return (
    <aside class="sidebar" onKeyDown={onKey}>
      <header class="side-head">
        <Logo width={26} />
        <button type="button" class="side-icon" aria-label="Open a chat" title="Open a chat (ctrl+r)" aria-keyshortcuts="Control+R Meta+R" onClick={() => props.pickChat()}>
          <Icon name="search" />
        </button>
        <NewThread icon="compose" ref={(element) => (first = element)} />
        <button type="button" class="side-icon side-hide" aria-label="Hide the sidebar" title="Hide the sidebar" onClick={() => props.hide()}>
          <Icon name="sidebar" />
        </button>
      </header>
      <div class="side-scroll">
        <Show when={other()} fallback={<Sections />}>
          {(at) => <OtherList at={at()} />}
        </Show>
      </div>
      <div class="side-ways">
        <Way to="progress" count={side().progress.rows.length} />
        <Way to="archived" title={ARCHIVED} />
      </div>
      <footer class="side-foot">
        <SideMenu
          class="button-row side-user"
          title="The server and the keys"
          name="The server and the keys"
          items={[{ id: "keys", label: "Keys", note: "What each key does" }]}
          choose={() => props.showKeys()}
          head={
            <p class="side-server">
              <span class="side-version">h7-server {version()}</span>
              <span>{LINKS[status()]}</span>
            </p>
          }
        >
          <span class="side-avatar" data-link={status()} aria-hidden="true">
            {[...user()][0]!.toUpperCase()}
            <Show when={status() !== "connected"}>
              <span class="link-dot" />
            </Show>
          </span>
          <span class="side-name">{user()}</span>
          <Show when={status() !== "connected"}>
            <span class="side-link">{LINKS[status()]}</span>
          </Show>
        </SideMenu>
      </footer>
    </aside>
  )
}

/** `line` when it is of `kind`. */
function as<K extends Line["kind"]>(line: Line, kind: K): Extract<Line, { kind: K }> | undefined {
  return line.kind === kind ? (line as Extract<Line, { kind: K }>) : undefined
}
