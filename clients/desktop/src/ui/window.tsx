// The window: the sidebar, and beside it the home screen, a thread or one
// of its subagents. It also has the window's keys (./keys.ts), which go to it
// last: an open menu, a card, a panel and the chat list hear them before.

import { createEffect, createMemo, createSignal, Match, on, onCleanup, Show, Switch } from "solid-js"

import type { App } from "../state/app"
import { nextWaiting, pickThread, stepThread } from "../state/pick"
import type { Start } from "../state/start"
import { resize } from "../state/zoom"
import { AgentView } from "./agent"
import { guardDrops } from "./attachments"
import { ChatPicker } from "./chats"
import { ContextMenu } from "./context"
import { Foot } from "./foot"
import { Home } from "./home"
import { beside, closesPicker, isScroll, placeOf, reloads, resizeOf, typesIn, type WindowKey, windowKey } from "./keys"
import { Lacks } from "./lacks"
import { ModelFloat } from "./model"
import { giveBack } from "./panel"
import { transcriptReach } from "./reach"
import { scrollBox } from "./scroll"
import { Segments } from "./segments"
import { Shortcuts } from "./shortcuts"
import { Sidebar } from "./sidebar"
import { Surfaces } from "./surfaces"
import { TaskPanel } from "./tasks"
import { TellLine } from "./tells"
import { AgentBar, TopBar } from "./topbar"
import { TranscriptView } from "./transcript"
import { read } from "./watch"

/** The width up to which style.css puts the sidebar over the thread. */
const NARROW = "(max-width: 759px)"

/** Whether media `query` holds, as it changes. */
function matches(query: string): () => boolean {
  const media = matchMedia(query)
  const [now, setNow] = createSignal(media.matches)
  const changed = () => setNow(media.matches)
  media.addEventListener("change", changed)
  onCleanup(() => media.removeEventListener("change", changed))
  return now
}

/** Whether the keys are in a box inside `main`, other than the chat, that scrolls up and down itself: a long command to approve, say. */
function scrollsItself(target: EventTarget | null, main: HTMLElement): boolean {
  if (!(target instanceof Element) || typesIn(target)) return false
  for (let at: Element | null = target; at && at !== main && main.contains(at); at = at.parentElement) {
    if (at.matches(".transcript")) return false
    if (at.scrollHeight > at.clientHeight && /auto|scroll/.test(getComputedStyle(at).overflowY)) return true
  }
  return false
}

/** Before the first connection: that it is made, or why it failed and a button that tries again. */
function Connecting(props: { start: Start }) {
  const failed = read(props.start.watch, () => props.start.failed)
  return (
    <div class="start" data-link={failed() === undefined ? "connecting" : "gone"}>
      <Show
        when={failed()}
        fallback={
          <p role="status">
            <span class="mark" data-mark="working" />
            Connecting to h7-server
          </p>
        }
      >
        {(reason) => (
          <div class="gone" role="alert">
            <h1>No connection to h7-server</h1>
            <p>{reason()}</p>
            <button type="button" class="button" onClick={() => void props.start.begin()}>
              Try again
            </button>
          </div>
        )}
      </Show>
    </div>
  )
}

/** `keyed` by its caller: `app` never changes. */
function Connected(props: { app: App; start: Start }) {
  const { app } = props
  const { session } = app
  const [picking, setPicking] = createSignal(false)
  /** The panel over the thread. */
  const [panel, setPanel] = createSignal<"tasks" | "keys">()
  /** The subagent whose page was opened from the tasks: Esc there goes back to them, as in the TUI. */
  let fromTasks: string | undefined
  /** Where the keys start in the tasks. */
  const [taskAt, setTaskAt] = createSignal<string>()
  /** The sidebar, over the thread, in a window too narrow for both. */
  const [side, setSide] = createSignal(false)
  const status = read(app.watch, () => app.status)
  const page = read(session.watch, () => session.page)
  const viewing = read(session.watch, () => session.viewing)
  createEffect(
    on(viewing, (now) => {
      if (now !== fromTasks) fromTasks = undefined
    }),
  )
  const narrow = matches(NARROW)
  /** Over the thread: what it covers is out of reach. */
  const covers = () => side() && narrow()
  // What lay over a card is gone: a key meant for that must not answer it, as in the TUI.
  const float = read(app.viewsWatch, () => app.models.float !== undefined || app.surfaces.top !== undefined)
  createEffect(on(createMemo(() => picking() || covers() || panel() !== undefined || float()), (over) => over || app.asks.shown(), { defer: true }))
  /** What takes the place of plugins' floats and screens closes them. */
  const closeViews = () => {
    app.models.close()
    app.surfaces.closeAll()
  }
  let main!: HTMLElement
  let toList!: (on: "current" | "start") => void
  /** What had the keys before they went to the threads. */
  let before: Element | null = null
  const openSide = (on: "current" | "start") => {
    before = document.activeElement
    setSide(true)
    toList(on)
  }
  /** `back`: the keys go where they were, else to what was asked for. */
  const closeSide = (back: boolean) => {
    if (!side()) return
    setSide(false)
    if (narrow()) leaveSide(back ? before : null)
  }
  /** The keys go from the sidebar to `to`, else to the chat. */
  const leaveSide = (to: Element | null) => {
    // Its row may be hidden by now, and the home screen has no chat to take them.
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur()
    giveBack(to)
  }
  /** ctrl+b: to the threads, and back to what had the keys. */
  const toThreads = () => {
    if (narrow()) return side() ? closeSide(true) : openSide("start")
    if (document.activeElement?.closest(".sidebar")) return leaveSide(before)
    before = document.activeElement
    toList("start")
  }
  const pickChat = () => {
    closeSide(true)
    closeViews()
    setPanel(undefined)
    setPicking(true)
  }
  app.pickChat = pickChat
  const toggle = (which: "tasks" | "keys") => {
    closeSide(true)
    closeViews()
    setPicking(false)
    setTaskAt(undefined)
    setPanel(panel() === which ? undefined : which)
  }

  /** What each key does while nothing is open over the thread. */
  const act = (key: WindowKey) => {
    if (isScroll(key)) {
      const reach = transcriptReach()
      if (reach) return reach.scroll(key)
      const home = main.querySelector<HTMLElement>(":scope > .home")
      return home ? scrollBox(home, key) : undefined
    }
    if (key === "threads") return toThreads()
    // The sidebar over the thread would hide what comes.
    closeSide(false)
    // So would a screen, which lies over the whole thread.
    app.surfaces.closeAll()
    const place = placeOf(key)
    if (place !== undefined) pickThread(app, place)
    else if (key === "waiting") nextWaiting(app)
    else if (key === "next-thread" || key === "previous-thread") stepThread(app, key === "next-thread" ? 1 : -1)
    else if (key === "back") {
      const from = fromTasks
      session.view(undefined)
      if (from === undefined) return
      setTaskAt(from)
      setPanel("tasks")
    }
    else {
      const other = beside(session.agents, viewing()!, key === "next" ? 1 : -1)
      if (other) session.view(other.id)
    }
  }

  const keydown = (e: KeyboardEvent) => {
    const pressed = windowKey(e, viewing() !== undefined, typesIn(e.target))
    const by = resizeOf(pressed)
    // In a plain browser it is the browser's.
    if (by !== undefined && app.native.zoom) {
      e.preventDefault()
      return void resize(app, by)
    }
    // The chat list hears its keys itself while the focus is in it; the focus may have left it.
    if (picking()) {
      if (!closesPicker(e)) return
      e.preventDefault()
      return void setPicking(false)
    }
    // Whatever has the key already (a menu) keeps it. ctrl+r is stopped by `stay` below.
    if (e.defaultPrevented && pressed !== "chats") return
    if (covers() && e.key === "Escape" && !e.isComposing) {
      e.preventDefault()
      return closeSide(true)
    }
    // The one that is open, also when the keys have left it.
    if ((panel() || app.models.float) && e.key === "Escape" && !e.isComposing) {
      e.preventDefault()
      return panel() ? void setPanel(undefined) : app.models.close()
    }
    // But a card that has them, whose Esc is its own.
    const view = app.surfaces.top
    if (view && e.key === "Escape" && !e.isComposing && !(e.target as Element).closest?.(".card")) {
      e.preventDefault()
      return app.surfaces.close(view.view)
    }
    if (pressed === undefined) {
      // What had the keys went away: the arrows and the space bar scroll the chat all the same,
      // but with a card there they are the card's.
      if (e.target === document.body && !panel() && !document.querySelector(".card .answer") && ["ArrowUp", "ArrowDown", " "].includes(e.key)) transcriptReach()?.focus()
      return
    }
    // A box that scrolls has its own page keys, and a panel is one.
    if (isScroll(pressed) && (panel() || covers() || scrollsItself(e.target, main))) return
    e.preventDefault()
    // Held down, a key scrolls on and steps on, but opens and closes nothing again.
    if (e.repeat && !isScroll(pressed) && pressed !== "previous" && pressed !== "next") return
    if (pressed === "chats") return pickChat()
    if (pressed === "tasks" || pressed === "keys") return toggle(pressed)
    if (pressed === "new-thread") {
      setPanel(undefined)
      closeViews()
      closeSide(false)
      return app.newThread()
    }
    // Under a panel nothing changes.
    if (!panel()) act(pressed)
  }
  // On the window: Solid's own handlers are on the document, and one that stops a key stops it before here.
  window.addEventListener("keydown", keydown)
  // Before anything else hears it: a reload would lose the thread, whoever has the keys.
  const stay = (e: KeyboardEvent) => reloads(e) && e.preventDefault()
  window.addEventListener("keydown", stay, { capture: true })
  onCleanup(() => {
    window.removeEventListener("keydown", keydown)
    window.removeEventListener("keydown", stay, { capture: true })
  })

  return (
    <div class="window" data-link={status()} data-side={side() ? "open" : undefined}>
      {/* What was chosen there is what the user wants to see. */}
      <Sidebar
        app={app}
        pickChat={pickChat}
        chosen={(pressed) => {
          setPicking(false)
          setPanel(undefined)
          closeViews()
          closeSide(false)
          // WebKit gives a pressed button no focus, other webviews do: the thread's card takes the keys in all.
          if (pressed && document.activeElement?.closest(".sidebar")) (document.activeElement as HTMLElement).blur()
        }}
        reach={(focus) => (toList = focus)}
        showKeys={() => toggle("keys")}
        keysShown={panel() === "keys"}
      />
      <Show when={side()}>
        <div class="scrim" onClick={() => closeSide(true)} />
      </Show>
      <main class="main" ref={main} inert={covers()} data-inside={viewing() === undefined ? undefined : ""}>
        <Show when={viewing()} keyed fallback={<TopBar app={app} side={side()} openSide={() => openSide("current")} />}>
          {(id) => <AgentBar app={app} id={id} side={side()} openSide={() => openSide("current")} />}
        </Show>
        <Lacks start={props.start} />
        <Segments app={app} bar="winbar" />
        {/* Keyed: a thread opened again is drawn anew, from its new page. */}
        <Switch fallback={<Home app={app} pickChat={pickChat} />}>
          <Match when={viewing()} keyed>
            {(id) => <AgentView app={app} id={id} />}
          </Match>
          <Match when={page()} keyed>
            {(shown) => <TranscriptView app={app} page={shown} />}
          </Match>
        </Switch>
        <TellLine tells={app.tells} />
        <Foot app={app} start={props.start} />
        <Show when={picking()}>
          <ChatPicker app={app} close={() => setPicking(false)} />
        </Show>
        {/* One switch: the panel that goes gives the keys back before the next one takes them. */}
        <Switch>
          <Match when={panel() === "tasks"}>
            <TaskPanel app={app} at={taskAt()} opens={(id) => (fromTasks = id)} close={() => setPanel(undefined)} />
          </Match>
          <Match when={panel() === "keys"}>
            <Shortcuts close={() => setPanel(undefined)} />
          </Match>
        </Switch>
        <Surfaces app={app} />
        <ModelFloat app={app} />
      </main>
      <ContextMenu app={app} />
    </div>
  )
}

export function Window(props: { start: Start }) {
  onCleanup(guardDrops())
  const app = read(props.start.watch, () => props.start.app)
  return (
    <Show when={app()} keyed fallback={<Connecting start={props.start} />}>
      {(app) => <Connected app={app} start={props.start} />}
    </Show>
  )
}
