// The window: the sidebar, and beside it the home screen, a thread or one
// of its subagents. It also has the window's keys (./keys.ts), which go to it
// last: an open menu, a card, a panel and the chat list hear them before.

import { createEffect, createMemo, createSignal, Match, on, onCleanup, Show, Switch } from "solid-js"

import type { App } from "../state/app"
import { PluginKeys } from "../state/plugin_keys"
import { LIST } from "../state/plugin_ui"
import { nextWaiting, pickThread, stepThread } from "../state/pick"
import type { Start } from "../state/start"
import { isOver } from "../state/tasks"
import { resize } from "../state/zoom"
import { AgentView } from "./agent"
import { AgentsPage, newPage, type PageKept } from "./agents_page"
import { guardDrops } from "./attachments"
import { ChatPicker } from "./chats"
import { ContextMenu } from "./context"
import { Foot } from "./foot"
import { Home } from "./home"
import { beside, closesPicker, isScroll, OWN_KEYS, placeOf, pluginKey, reloads, resizeOf, typesIn, type WindowKey, windowKey } from "./keys"
import { Lacks } from "./lacks"
import { ModelFloat } from "./model"
import { giveBack } from "./panel"
import { PackGuide } from "./pack_guide"
import { PluginLog } from "./plugin_log"
import { PluginPage, PluginSidebar, PluginToasts, PluginWindow } from "./plugin_places"
import { transcriptReach } from "./reach"
import { scrollBox } from "./scroll"
import { SettingsPanel } from "./settings"
import { Shortcuts } from "./shortcuts"
import { Sidebar } from "./sidebar"
import { SwarmPanel } from "./swarm"
import { TaskPanel } from "./tasks"
import { TellLine } from "./tells"
import { AgentBar, TopBar } from "./topbar"
import { TranscriptView } from "./transcript"
import { read } from "./watch"

/** The width up to which style.css puts the sidebar over the thread. */
const NARROW = "(max-width: 759px)"

/** The width from which the agents' sidebar has room beside the thread. */
const ROOMY = "(min-width: 1100px)"

/** The same while the sidebar on the left is hidden: less by its width. */
const ROOMY_ALONE = "(min-width: 830px)"

/** That there is room for the plugins' sidebar beside both. */
const WIDEST = "(min-width: 1400px)"

/** Where it is kept that the sidebar is hidden. */
const HIDDEN = "h7.sidebar.hidden"

function keptHidden(): boolean {
  try {
    return localStorage.getItem(HIDDEN) === "1"
  } catch {
    return false
  }
}

function keepHidden(hidden: boolean) {
  try {
    if (hidden) localStorage.setItem(HIDDEN, "1")
    else localStorage.removeItem(HIDDEN)
  } catch {
    // Then it holds for this window only.
  }
}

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
  const [panel, setPanel] = createSignal<"tasks" | "keys" | "settings" | "log" | "pack">()
  /** The subagent whose page was opened from the tasks: Esc there goes back to them, as in the TUI. */
  let fromTasks: string | undefined
  /** Where the keys start in the tasks. */
  const [taskAt, setTaskAt] = createSignal<string>()
  /** The sidebar, over the thread, in a window too narrow for both. */
  const [side, setSide] = createSignal(false)
  /** The user hid the sidebar of a wide window. */
  const [hidden, setHidden] = createSignal(keptHidden())
  const status = read(app.watch, () => app.status)
  const page = read(session.watch, () => session.page)
  const viewing = read(session.watch, () => session.viewing)
  createEffect(
    on(viewing, (now) => {
      if (now !== fromTasks) fromTasks = undefined
    }),
  )
  const narrow = matches(NARROW)
  const sideShown = () => (narrow() ? side() : !hidden())
  const [wide, wideAlone] = [matches(ROOMY), matches(ROOMY_ALONE)]
  const widest = matches(WIDEST)
  const roomy = createMemo(() => (hidden() ? wideAlone() : wide()))
  const thread = read(session.watch, () => session.info?.session_id)
  const agents = read(session.watch, () => session.agents)
  /** The threads in which a subagent worked while they were shown: there the agents' sidebar comes by itself. */
  const [swarmed, setSwarmed] = createSignal<ReadonlySet<string>>(new Set())
  createEffect(() => {
    const id = thread()
    if (id !== undefined && !swarmed().has(id) && agents().some((agent) => !isOver(agent))) setSwarmed(new Set([...swarmed(), id]))
  })
  /** What the user chose, by thread: to show the agents or to hide them. */
  const [swarmChoice, setSwarmChoice] = createSignal<ReadonlyMap<string, boolean>>(new Map())
  /** What they opened and closed in it, by thread. */
  const [folds, setFolds] = createSignal<ReadonlyMap<string, ReadonlyMap<string, boolean>>>(new Map())
  /** Without the room it lies over the thread, and only once asked for. */
  const [swarmOver, setSwarmOver] = createSignal(false)
  const swarmShown = createMemo(() => {
    const id = thread()
    if (id === undefined || agents().length === 0) return false
    return roomy() ? (swarmChoice().get(id) ?? swarmed().has(id)) : swarmOver()
  })
  createEffect(on([thread, roomy], () => setSwarmOver(false), { defer: true }))
  const swarmCovers = () => swarmShown() && !roomy()
  /** The page of all agents has the thread's place, and that of their sidebar. */
  const [allAgents, setAllAgents] = createSignal(false)
  /** How it was left, by thread. */
  const pages = new Map<string, PageKept>()
  const pageOf = (id: string) => {
    if (!pages.has(id)) pages.set(id, newPage())
    return pages.get(id)!
  }
  /** The subagent whose page was opened from it: Esc there goes back to it. */
  let fromAll: string | undefined
  /** On the way back to it. */
  let toAll = false
  createEffect(
    on(
      [thread, viewing],
      ([id, agent], before) => {
        setAllAgents(toAll && id === before?.[0])
        toAll = false
        if (agent !== fromAll) fromAll = undefined
      },
      { defer: true },
    ),
  )
  const openAllAgents = () => {
    setSwarmOver(false)
    setAllAgents(true)
  }
  /** Back to what it was opened over; the keys go to the sidebar that comes again, else to the chat. */
  const closeAllAgents = () => {
    // Else Esc would go to and fro between the two.
    fromAll = undefined
    swarmAsked = true
    setAllAgents(false)
    if (!swarmShown()) leaveSide(null)
  }
  let swarmAsked = false
  /** What had the keys before the agents' sidebar lay over it. */
  let beforeSwarm: Element | null = null
  const showSwarm = (shown: boolean) => {
    if (shown === swarmShown()) return
    swarmAsked = shown
    const inside = document.activeElement?.closest(".swarm")
    if (roomy()) setSwarmChoice(new Map(swarmChoice()).set(thread()!, shown))
    else {
      if (shown) {
        closeSide(false)
        beforeSwarm = document.activeElement
      }
      setSwarmOver(shown)
    }
    if (!shown && (inside || !roomy())) leaveSide(roomy() ? null : beforeSwarm)
  }
  /** Over the thread: what it covers is out of reach. */
  const covers = () => (side() && narrow()) || swarmCovers()
  // What lay over a card is gone: a key meant for that must not answer it, as in the TUI.
  const listed = read(app.models.watch, () => app.models.list !== undefined)
  createEffect(on(createMemo(() => picking() || covers() || panel() !== undefined || listed()), (over) => over || app.asks.shown(), { defer: true }))
  /** What takes the place of the list of models or of a plugin's page closes them. */
  const closeViews = () => {
    app.models.close()
    app.pluginUi.leave()
  }
  let main!: HTMLElement
  let toList!: (on: "current" | "start") => void
  /** What had the keys before they went to the threads. */
  let before: Element | null = null
  const openSide = (on: "current" | "start") => {
    setSwarmOver(false)
    before = document.activeElement
    if (narrow()) setSide(true)
    else setSideHidden(false)
    toList(on)
  }
  const setSideHidden = (hide: boolean) => {
    setHidden(hide)
    keepHidden(hide)
  }
  const hideSide = () => {
    if (narrow()) return closeSide(true)
    const at = document.activeElement
    // The agents may come into the room it leaves: not asked for, they take no keys.
    swarmAsked = false
    setSideHidden(true)
    // WebKit gives a pressed button no focus, and takes it from what had it.
    if (!at || at === document.body || at.closest(".sidebar")) leaveSide(before)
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
  // The window became narrow or wide: the keys stay on nothing that went with it.
  createEffect(on(narrow, () => document.activeElement?.closest(sideShown() ? ".side-open" : ".sidebar") && leaveSide(null), { defer: true }))
  /** ctrl+b: to the threads, and back to what had the keys. */
  const toThreads = () => {
    if (!sideShown()) return openSide("start")
    if (narrow()) return closeSide(true)
    if (document.activeElement?.closest(".sidebar")) return leaveSide(before)
    before = document.activeElement
    toList("start")
  }
  const pickChat = () => {
    setSwarmOver(false)
    closeSide(true)
    closeViews()
    setPanel(undefined)
    setPicking(true)
  }
  app.pickChat = pickChat
  const toggle = (which: "tasks" | "keys" | "settings" | "log" | "pack") => {
    setSwarmOver(false)
    closeSide(true)
    closeViews()
    setPicking(false)
    setTaskAt(undefined)
    setPanel(panel() === which ? undefined : which)
  }

  /** What a plugin shows in the thread's place, or the list of it. */
  const plugin = read(app.pluginUi.watch, () => app.pluginUi.page)
  const sided = read(app.pluginUi.watch, () => app.pluginUi.mounts("sidebar").length > 0)
  /** Their sidebar only comes where the thread keeps its room beside it. */
  const pluginSide = createMemo(() => sided() && !allAgents() && (swarmShown() && roomy() ? widest() : roomy()))
  const openPanels = () => {
    const shown = app.pluginUi.page === LIST
    setSwarmOver(false)
    closeSide(true)
    setPicking(false)
    setPanel(undefined)
    closeViews()
    if (!shown) app.pluginUi.open()
  }

  app.intents.places = {
    clear: () => {
      setSwarmOver(false)
      closeSide(true)
      setPicking(false)
      setPanel(undefined)
      setAllAgents(false)
      app.models.close()
    },
    show: (which) => panel() !== which && toggle(which),
    panel,
  }
  createEffect(on(panel, () => app.intents.look(), { defer: true }))

  /** From a subagent's page to where it was opened. */
  const leaveAgent = () => {
    const from = fromTasks
    toAll = fromAll !== undefined
    session.view(undefined)
    if (from === undefined) return
    setTaskAt(from)
    setPanel("tasks")
  }

  /** What each key does while nothing is open over the thread. */
  const act = (key: WindowKey) => {
    if (isScroll(key)) {
      const reach = transcriptReach()
      if (reach) return reach.scroll(key)
      const home = main.querySelector<HTMLElement>(":scope > .home, .agents-rows")
      return home ? scrollBox(home, key) : undefined
    }
    if (key === "threads") return toThreads()
    // A sidebar over the thread would hide what comes.
    setSwarmOver(false)
    closeSide(false)
    // So would a plugin's page.
    app.pluginUi.leave()
    // They go to a thread: its chat shows, also of the one that is open.
    if (key !== "back" && key !== "previous" && key !== "next") setAllAgents(false)
    const place = placeOf(key)
    if (place !== undefined) pickThread(app, place)
    else if (key === "waiting") nextWaiting(app)
    else if (key === "next-thread" || key === "previous-thread") stepThread(app, key === "next-thread" ? 1 : -1)
    else if (key === "back") leaveAgent()
    else {
      const other = beside(session.agents, viewing()!, key === "next" ? 1 : -1)
      if (!other) return
      if (fromAll !== undefined) pageOf(thread()!).cursor = fromAll = other.id
      session.view(other.id)
    }
  }

  // The plugins' keys: what neither the window nor what has the keys took. Under a panel nothing runs.
  const pluginKeys = new PluginKeys(app.pluginUi, app.tells, OWN_KEYS)
  const pluginRows = read(app.pluginUi.watch, () => pluginKeys.rows())
  onCleanup(() => pluginKeys.stop())
  /** The key they took last, while it is held down: it does nothing again, and is no text. */
  let held: string | undefined
  const pluginPress = (e: KeyboardEvent): boolean => {
    if (e.repeat || panel() || app.models.list || covers()) return false
    const key = pluginKey(e, e.getModifierState("AltGraph"))
    if (key === undefined) return false
    const target = e.target instanceof Element ? e.target : undefined
    const box = !plugin() && !allAgents() && (target === document.body || target?.closest(".composer") != null)
    if (!pluginKeys.press(key, box)) return false
    held = e.code
    e.preventDefault()
    return true
  }
  /** The next key of a chord, before a text box writes it. */
  const chord = (e: KeyboardEvent) => {
    if (e.repeat && held !== undefined && e.code === held) {
      e.preventDefault()
      return e.stopImmediatePropagation()
    }
    if (!e.repeat) held = undefined
    if (!pluginKeys.waits || e.isComposing) return
    if (picking() || panel()) return pluginKeys.stop()
    if (e.key === "Escape") pluginKeys.stop()
    else if (!pluginPress(e)) return
    e.preventDefault()
    e.stopImmediatePropagation()
  }

  const keydown = (e: KeyboardEvent) => {
    const pressed = windowKey(e, viewing() !== undefined && !allAgents(), typesIn(e.target))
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
      return swarmCovers() ? showSwarm(false) : closeSide(true)
    }
    // The one that is open, also when the keys have left it.
    if ((panel() || app.models.list) && e.key === "Escape" && !e.isComposing) {
      e.preventDefault()
      return panel() ? void setPanel(undefined) : app.models.close()
    }
    // But a card that has them, whose Esc is its own.
    if (plugin() && e.key === "Escape" && !e.isComposing && !(e.target as Element).closest?.(".card, .composer")) {
      e.preventDefault()
      return app.pluginUi.back()
    }
    if (allAgents() && e.key === "Escape" && !e.isComposing && !(e.target as Element).closest?.(".card")) {
      e.preventDefault()
      return closeAllAgents()
    }
    if (pressed === undefined) {
      if (pluginPress(e)) return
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
    if (pressed === "tasks" || pressed === "keys" || pressed === "settings") return toggle(pressed)
    if (pressed === "panels") return openPanels()
    if (pressed === "new-thread") {
      setPanel(undefined)
      closeViews()
      setSwarmOver(false)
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
  window.addEventListener("keydown", chord, { capture: true })
  onCleanup(() => {
    window.removeEventListener("keydown", keydown)
    window.removeEventListener("keydown", stay, { capture: true })
    window.removeEventListener("keydown", chord, { capture: true })
  })

  return (
    <div class="window" data-link={status()} data-side={narrow() ? (side() ? "open" : undefined) : hidden() ? "hidden" : undefined} data-agents={allAgents() ? "page" : swarmShown() ? (roomy() ? "beside" : "over") : undefined}>
      {/* What was chosen there is what the user wants to see. */}
      <Sidebar
        app={app}
        pickChat={pickChat}
        chosen={(pressed) => {
          setPicking(false)
          setPanel(undefined)
          setAllAgents(false)
          closeViews()
          closeSide(false)
          // WebKit gives a pressed button no focus, other webviews do: the thread's card takes the keys in all.
          if (pressed && document.activeElement?.closest(".sidebar")) (document.activeElement as HTMLElement).blur()
        }}
        reach={(focus) => (toList = focus)}
        hide={hideSide}
        showKeys={() => toggle("keys")}
        showPanels={openPanels}
        showSettings={() => toggle("settings")}
      />
      <Show when={side()}>
        <div class="scrim" onClick={() => closeSide(true)} />
      </Show>
      <main class="main" ref={main} inert={covers()} data-inside={viewing() === undefined || allAgents() ? undefined : ""}>
        <Show when={!allAgents() && viewing()} keyed fallback={<TopBar app={app} side={sideShown()} openSide={() => openSide("current")} swarm={swarmShown() || allAgents()} showSwarm={() => showSwarm(true)} />}>
          {(id) => <AgentBar app={app} id={id} side={sideShown()} openSide={() => openSide("current")} swarm={swarmShown()} showSwarm={() => showSwarm(true)} back={leaveAgent} />}
        </Show>
        <Lacks start={props.start} />
        {/* Keyed: a thread opened again is drawn anew, from its new page. */}
        <Switch fallback={<Home app={app} pickChat={pickChat} />}>
          <Match when={plugin()} keyed>
            {(what) => <PluginPage app={app} what={what} />}
          </Match>
          <Match when={allAgents()}>
            <AgentsPage
              app={app}
              kept={pageOf(thread()!)}
              opened={(id) => {
                fromAll = id
                session.view(id)
                setAllAgents(false)
              }}
              close={closeAllAgents}
            />
          </Match>
          <Match when={viewing()} keyed>
            {(id) => <AgentView app={app} id={id} />}
          </Match>
          <Match when={page()} keyed>
            {(shown) => <TranscriptView app={app} page={shown} />}
          </Match>
        </Switch>
        <TellLine tells={app.tells} />
        <PluginToasts app={app} />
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
            <Shortcuts plugins={pluginRows()} close={() => setPanel(undefined)} />
          </Match>
          <Match when={panel() === "settings"}>
            <SettingsPanel app={app} close={() => setPanel(undefined)} />
          </Match>
          <Match when={panel() === "log"}>
            <PluginLog app={app} close={() => setPanel(undefined)} />
          </Match>
          <Match when={panel() === "pack"}>
            <PackGuide close={() => setPanel(undefined)} />
          </Match>
        </Switch>
        <ModelFloat app={app} />
      </main>
      <Show when={pluginSide()}>
        <PluginSidebar app={app} />
      </Show>
      <PluginWindow app={app} />
      <Show when={swarmCovers()}>
        <div class="swarm-scrim" onClick={() => showSwarm(false)} />
      </Show>
      <Show when={!allAgents() && swarmShown() && thread()} keyed>
        {(id) => (
          <SwarmPanel
            app={app}
            asked={swarmAsked}
            chosen={folds().get(id) ?? new Map()}
            choose={(key, open) => setFolds(new Map(folds()).set(id, new Map(folds().get(id)).set(key, open)))}
            // As with a thread chosen on the left: what lay over it goes.
            opened={() => {
              setPicking(false)
              setPanel(undefined)
              closeViews()
              if (swarmCovers()) showSwarm(false)
            }}
            expand={openAllAgents}
            close={() => showSwarm(false)}
          />
        )}
      </Show>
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
