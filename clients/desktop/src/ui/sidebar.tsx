// The sidebar: at its top the chat list, a new thread and the button that
// hides it; the swarms and the threads of `app.threads.side()`, or in their
// place the threads at work or the chats no thread has; at the bottom the
// ways to those two, and the user with the server's version and the keys.
// A thread's subagents are in the sidebar on the right (./swarm.tsx): here
// its row says how many work.
//
// Each list is one stop for Tab. In it the arrows, Home and End move and
// Enter opens; ctrl+b (./window.tsx) goes to them from anywhere and back, as
// the TUI's list.

import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, onMount, Show, Switch } from "solid-js"

import type { App, LinkStatus } from "../state/app"
import { actionsOf, actOn, type ChatAction } from "../state/chat_actions"
import { activeOf } from "../state/swarm"
import { type Filter, type Group, type Line, linesOf, type Mark, moved, nextTick, type SideView, since, startOf } from "../state/threads"
import { oneLine } from "../view/unseen"
import { copyKey, listStep, NEW_THREAD } from "./keys"
import { Backend, Icon, Logo } from "./marks"
import { PANELS } from "../state/plugin_ui"
import { type SideItem, SideMenu } from "./side_menu"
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

/** Up to so many threads that wait say what for. */
const FEW = 6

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
  /** Shows the plugins' panels (H7 0.6). */
  showPanels: () => void
  showSettings: () => void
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
  const update = read(app.control.watch, () => app.control.update)
  /** What the menu at the bottom does. */
  const serverItems = (): SideItem[] => [
    ...(app.settings.can ? [{ id: "settings", label: "Settings", note: "H7's and its plugins'" }] : []),
    ...(panels() ? [{ id: "panels", label: PANELS, note: "What plugins show, palettes and words" }] : []),
    { id: "keys", label: "Keys", note: "What each key does" },
    ...(status() === "connected" && app.control.canStop
      ? [update() === undefined ? { id: "stop", label: "Stop the server", note: "Every chat stops, and is kept" } : { id: "stop", label: "Update now", note: `Stops the server for H7 ${update()}, without waiting for the chats` }]
      : []),
  ]
  const listed = read(threads.watch, () => threads.listed)
  /** What stands in place of the archived chats while there are none. */
  const noChats = read(threads.watch, () => (threads.chats ? "Nothing archived" : (threads.chatsProblem ?? "Loading the chats")))
  const panels = read(app.pluginUi.watch, () => app.pluginUi.any)
  const info = read(session.watch, () => session.info)
  const opening = read(session.watch, () => session.switching)
  const agents = read(session.watch, () => activeOf(session.agents))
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
    const shown = { sessionId: info()?.session_id, opening: opening(), agents: agents() }
    const rows = (groups: Group[]) => linesOf(groups, shown).filter((line) => line.kind !== "group")
    const at = other()
    if (at) return { swarms: [], threads: [], other: rows([side()[at]]) }
    const { swarms, threads: groups } = side()
    return { swarms: folded() ? [] : rows([swarms]), threads: filter() === "needs" ? rows(groups) : linesOf(groups, shown), other: [] }
  }, NO_LINES)
  const lines = createMemo(() => [...lists().swarms, ...lists().threads, ...lists().other])
  const byKey = createMemo(() => new Map(lines().map((line) => [line.key, line])))
  /** Too many wait to say of each what for: only the current row does. */
  const manyWait = createMemo(() => lines().filter((line) => line.kind === "thread" && line.row.mark === "needs").length > FEW)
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
    if (line.kind !== "thread") return props.pickChat()
    // It is no archived chat any more: it shows among the threads.
    if (view() === "archived") setView("main")
    void session.open(line.row.target)
    props.chosen(pressed)
    // What is typed next is for the thread, not for its row; a card that waits there has the keys itself.
    app.composer.focus()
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
    const all = () => as(line(), "all")
    const mark = (): Mark => thread()?.row.mark ?? "idle"
    const title = () => thread()?.row.title ?? all()?.title ?? ""
    const said = () => thread()?.row.note ?? ""
    // What a thread does changes all the time: among the others it shows when pointed at.
    const note = () => ((mark() === "working" && !other()) || (mark() === "needs" && manyWait() && !current()) ? "" : said())
    const hint = () => [title(), said(), oneLine(thread()?.row.target.cwd ?? "")].filter(Boolean).join("\n")
    const time = () => thread()?.row.since
    const current = () => thread()?.current ?? false
    const works = () => thread()?.agents ?? 0
    let element: HTMLElement | undefined
    let showMenu: (() => void) | undefined
    const actions = createMemo(() => {
      const row = thread()?.row
      // Whether it is the chat shown says whether it can be closed.
      return info(), row ? actionsOf(app, row) : []
    })
    const act = (action: ChatAction) => {
      const row = thread()?.row
      if (!row) return
      if (action === "rename" || action === "fork") {
        // Another chat shows, among the threads; under the sidebar of a narrow window.
        if (view() === "archived") setView("main")
        props.chosen(true)
      }
      void actOn(app, row, action)
    }
    const onRowKey = (event: KeyboardEvent) => {
      // The menu's own: the list must not move too.
      if (event.defaultPrevented) return event.stopPropagation()
      if (copyKey(event) !== "menu" || event.target !== element || actions().length === 0) return
      event.preventDefault()
      showMenu?.()
    }
    const onRowMenu = (event: MouseEvent) => {
      if (actions().length === 0) return
      event.preventDefault()
      event.stopPropagation()
      showMenu?.()
    }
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
          <div class="thread-row" data-menu={actions().length > 0 ? "" : undefined} onKeyDown={onRowKey} onContextMenu={onRowMenu}>
            <button
              type="button"
              class="thread button-row"
              ref={(made) => elements.set(row.key, (element = made))}
              data-mark={mark()}
              data-current={current() ? "" : undefined}
              data-all={all() ? "" : undefined}
              aria-current={current() ? "true" : undefined}
              tabindex={row.stop === row.key ? 0 : -1}
              title={hint()}
              onFocus={() => setCursor(row.key)}
              onClick={(e) => open(line(), e.detail > 0)}
            >
              <Show when={!all()}>
                <span class="mark" role="img" aria-label={MARKS[mark()]} />
              </Show>
              <span class="thread-title">{title()}</span>
              <Backend name={thread()?.row.backend ?? ""} />
              <Show when={works() > 0}>
                <span class="thread-agents">{works() === 1 ? "1 agent" : `${works()} agents`}</span>
              </Show>
              <Show when={thread()?.row.pinned}>
                <span class="thread-pin">pinned</span>
              </Show>
              <span class="thread-time">{time() === undefined ? "" : since(time()!, now())}</span>
              <Show when={note()}>
                <span class="thread-note">{note()}</span>
              </Show>
            </button>
            <Show when={actions().length > 0}>
              <SideMenu
                class="side-icon thread-more"
                label={`What to do with ${title()}`}
                title="Rename, pin, fork, close"
                name={title()}
                items={actions()}
                choose={(id) => act(id as ChatAction)}
                tabindex={-1}
                reach={(show) => (showMenu = show)}
                back={() => element?.focus({ preventScroll: true })}
              >
                <Icon name="more" />
              </SideMenu>
            </Show>
          </div>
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

  /** At the bottom: opens a list, and closes it again. */
  const Way = (way: { to: Other; title?: string; count?: number }) => (
    <button type="button" class="button-row" ref={(element) => (ways[way.to] = element)} title={way.title} aria-expanded={view() === way.to} onClick={() => go(view() === way.to ? "main" : way.to)}>
      {OTHERS[way.to]}
      <Show when={way.count}>
        <span class="side-count">{way.count}</span>
      </Show>
    </button>
  )

  /** On a new machine: what a swarm is, and the way to the first. */
  const NoSwarm = () => (
    <div class="side-first">
      <p>One task, split between many agents.</p>
      <button type="button" class="button-row" onClick={() => newThread(true)}>
        <Icon name="plus" />
        Start a swarm
      </button>
    </div>
  )

  const Sections = () => {
    const swarms = () => side().swarms.rows
    /** Nothing at all yet: then there is room to say what a swarm is. */
    const isNew = () => listed() && swarms().length === 0 && side().threads.length === 0 && !hides()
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
          <Show when={swarms().length > 0}>
            <button type="button" class="side-icon" aria-label="Show the swarms" aria-expanded={!folded()} title={folded() ? "Show the swarms" : "Hide the swarms"} onClick={fold}>
              <Icon name={folded() ? "next" : "fold"} />
            </button>
          </Show>
          {/* On a new machine the button for it is below. */}
          <Show when={!isNew()}>
            <button type="button" class="side-icon" aria-label="New swarm" title="New swarm" onClick={() => newThread(true)}>
              <Icon name="plus" />
            </button>
          </Show>
        </header>
        <Show when={isNew()}>
          <NoSwarm />
        </Show>
        <Show when={!folded() && swarms().length > 0}>
          <List name="Swarms" lines={lists().swarms} />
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
        <button type="button" class="side-icon" ref={first} aria-label="New thread" title={`New thread (${NEW_THREAD.name})`} aria-keyshortcuts={NEW_THREAD.aria} onClick={() => newThread(false)}>
          <Icon name="compose" />
        </button>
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
          items={serverItems()}
          choose={(id) => (id === "stop" ? void app.control.stop() : id === "settings" ? props.showSettings() : id === "panels" ? props.showPanels() : props.showKeys())}
          head={
            <p class="side-server">
              <span class="side-version">h7-server {version()}</span>
              <span>{LINKS[status()]}</span>
              <Show when={status() === "connected" && update()}>{(version) => <span>H7 {version()} is ready: it switches once no chat is working</span>}</Show>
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
          <Show when={status() === "connected" && update()}>
            {(version) => <span class="side-link" title={`H7 ${version()} is ready: it switches once no chat is working`}>Update ready</span>}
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
