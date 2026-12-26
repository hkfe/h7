// The window: the sidebar, and beside it the home screen, a thread or one
// of its subagents. It also has the window's keys (./keys.ts).

import { createEffect, createMemo, createSignal, Match, on, onCleanup, Show, Switch } from "solid-js"

import type { App } from "../state/app"
import type { Start } from "../state/start"
import { AgentView } from "./agent"
import { guardDrops } from "./attachments"
import { ChatPicker } from "./chats"
import { Foot } from "./foot"
import { Home } from "./home"
import { beside, closesPicker, reloads, startsThread, windowKey } from "./keys"
import { Segments } from "./segments"
import { Sidebar } from "./sidebar"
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
  /** The sidebar, over the thread, in a window too narrow for both. */
  const [side, setSide] = createSignal(false)
  const status = read(app.watch, () => app.status)
  const page = read(session.watch, () => session.page)
  const viewing = read(session.watch, () => session.viewing)
  const narrow = matches(NARROW)
  /** Over the thread: what it covers is out of reach. */
  const covers = () => side() && narrow()
  // What lay over a card is gone: a key meant for that must not answer it, as in the TUI.
  createEffect(on(createMemo(() => picking() || covers()), (over) => over || app.asks.shown(), { defer: true }))
  let main!: HTMLElement
  let toList!: (on: "current" | "start") => void
  /** What had the keys before the sidebar came over the thread. */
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
    if (!narrow()) return
    // The row that had them is hidden now.
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur()
    const to = back && before instanceof HTMLElement && before !== document.body && before.isConnected ? before : main.querySelector<HTMLElement>(".transcript")
    to?.focus({ preventScroll: true })
  }
  const pickChat = () => {
    closeSide(true)
    setPicking(true)
  }
  app.pickChat = pickChat

  const keydown = (e: KeyboardEvent) => {
    const pressed = windowKey(e, viewing() !== undefined)
    // The chat list hears its keys itself while the focus is in it; the focus may have left it.
    if (picking()) {
      if (!closesPicker(e)) return
      e.preventDefault()
      return void setPicking(false)
    }
    // Whatever has the key already (a menu) keeps it.
    if (e.defaultPrevented && pressed !== "chats") return
    if (startsThread(e)) {
      e.preventDefault()
      closeSide(false)
      return app.newThread()
    }
    // The sidebar's own key (./sidebar.tsx), but here it must be shown first.
    if (e.key.toLowerCase() === "b" && e.ctrlKey && narrow()) {
      e.preventDefault()
      return side() ? closeSide(true) : openSide("start")
    }
    if (covers() && e.key === "Escape") {
      // This only: no card may have it too.
      e.preventDefault()
      return closeSide(true)
    }
    if (pressed === "chats") return pickChat()
    // A letter typed into a field is the field's.
    if (e.target instanceof HTMLElement && e.target.matches("input, textarea, [contenteditable]")) return
    if (pressed === "back") session.view(undefined)
    else if (pressed === "previous" || pressed === "next") {
      const other = beside(session.agents, viewing()!, pressed === "next" ? 1 : -1)
      if (other) session.view(other.id)
    } else return
    e.preventDefault()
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
          closeSide(false)
          // WebKit gives a pressed button no focus, other webviews do: the thread's card takes the keys in all.
          if (pressed && document.activeElement?.closest(".sidebar")) (document.activeElement as HTMLElement).blur()
        }}
        reach={(focus) => (toList = focus)}
      />
      <Show when={side()}>
        <div class="scrim" onClick={() => closeSide(true)} />
      </Show>
      <main class="main" ref={main} inert={covers()} data-inside={viewing() === undefined ? undefined : ""}>
        <Show when={viewing()} keyed fallback={<TopBar app={app} side={side()} openSide={() => openSide("current")} />}>
          {(id) => <AgentBar app={app} id={id} side={side()} openSide={() => openSide("current")} />}
        </Show>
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
        <Foot app={app} start={props.start} />
        <Show when={picking()}>
          <ChatPicker app={app} close={() => setPicking(false)} />
        </Show>
      </main>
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
