// Where the plugins' UI stands in the window (spec 9.6): in the
// thread's place (a screen, or the list of them), a sidebar at the right,
// the status line, toasts over the foot, and in the thread. What shows is
// decided in src/state/plugin_ui.ts, and a tree is drawn by ./plugin_ui.tsx.
//
// The window always says which plugin something is from, in its own words and
// its own place, and what a plugin shows never covers a card or the box.

import { createEffect, createMemo, ErrorBoundary, For, type JSX, on, onCleanup, onMount, Show } from "solid-js"

import type { AccentView, MountView, UiSlot } from "@h7/client"

import type { App } from "../state/app"
import { LIST, MAX_ENTRIES, MAX_PLACED, PANELS } from "../state/plugin_ui"
import { accentLook } from "../view/accent"
import { answers, label } from "../view/plugin_ui"
import type { Item, Transcript } from "../view/transcript"
import { straight } from "../view/unseen"
import { Icon } from "./marks"
import { Notes } from "./notes"
import { giveBack } from "./panel"
import { UiLine, UiTree, type UiWith } from "./plugin_ui"
import { read, tick } from "./watch"

/** The elements of the mounts that are drawn, by address: the list takes the user to one. */
const drawn = new Map<string, HTMLElement>()

const FIELDS = 'button, input, select, textarea, [role="listbox"], [role="tree"]'
const firstField = (box: HTMLElement | undefined) => [...(box?.querySelectorAll<HTMLElement>(FIELDS) ?? [])].find((one) => !one.matches("[disabled]"))

const titleOf = (mount: MountView) => label(mount.title || mount.id)
const from = (one: { pluginName: string }) => `plugin ${label(one.pluginName)}`

/** Each of `mounts` with an element of its own for as long as it is mounted, though the plugin draws it anew. */
function Each(props: { mounts: readonly MountView[]; children: (mount: () => MountView) => JSX.Element }) {
  const addresses = createMemo(() => props.mounts.map((mount) => mount.address))
  return (
    <For each={addresses()}>
      {(address) => {
        const mount = createMemo<MountView>((was) => props.mounts.find((one) => one.address === address) ?? was!)
        return props.children(mount)
      }}
    </For>
  )
}

/** A mount's tree, and under it why the plugin's last draw failed. */
function Drawing(props: { app: App; mount: MountView }) {
  const { app } = props
  let box!: HTMLDivElement
  const settings = read(app.pluginUi.watch, () => app.pluginUi.settings())
  const ui: UiWith = {
    get mount() {
      return props.mount
    },
    settings,
    openLink: app.native.openLink,
    tells: app.tells,
    act: (event) => app.pluginUi.act(props.mount, event),
  }
  const note = read(app.pluginUi.watch, () => app.pluginUi.note(props.mount.address))
  onMount(() => {
    const { address } = props.mount
    drawn.set(address, box)
    onCleanup(() => drawn.get(address) === box && drawn.delete(address))
  })
  return (
    <div class="ui-drawing" ref={box}>
      <ErrorBoundary
        fallback={(_, again) => {
          // What it draws next may be fine.
          createEffect(on(() => props.mount, again, { defer: true }))
          return <p class="ui-none">This could not be drawn.</p>
        }}
      >
        <UiTree with={ui} />
      </ErrorBoundary>
      <Show when={props.mount.problem}>
        <p class="ui-problem">{`Could not draw again: ${label(props.mount.problem)}`}</p>
      </Show>
      <Show when={note()}>
        <p class="ui-problem" role="alert">
          {note()}
        </p>
      </Show>
    </div>
  )
}

const By = (props: { mount: MountView }) => <span class="ui-by">{from(props.mount)}</span>

const Close = (props: { name: string; close: () => void }) => (
  <button type="button" class="side-icon" aria-label={props.name} title={props.name} onClick={() => props.close()}>
    <Icon name="close" />
  </button>
)

// In the thread's place

/** `what`: the list, or a mount. `keyed` by its caller. */
export function PluginPage(props: { app: App; what: string }) {
  const { app } = props
  const ui = app.pluginUi
  let page!: HTMLElement
  const mount = read(ui.watch, () => (props.what === LIST ? undefined : ui.mount(props.what)))
  const asked = ui.asked
  onMount(() => {
    if (asked) (firstField(page.querySelector<HTMLElement>(".ui-page-body") ?? undefined) ?? page).focus({ preventScroll: true })
  })
  return (
    <section class="ui-page" ref={page} tabindex={-1} aria-label={mount() ? titleOf(mount()!) : PANELS}>
      <header class="ui-page-head">
        <h1>{mount() ? titleOf(mount()!) : PANELS}</h1>
        <Show when={mount()}>{(shown) => <By mount={shown()} />}</Show>
        <Close name={ui.fromList ? "Back to the list" : "Close"} close={() => ui.back()} />
      </header>
      <div class="ui-page-body">
        <Show when={mount()} fallback={<Show when={props.what === LIST}><List app={app} /></Show>}>
          {(shown) => <Drawing app={app} mount={shown()} />}
        </Show>
      </div>
    </section>
  )
}

const SLOTS: Record<Exclude<UiSlot, "screen" | "status">, string> = { sidebar: "Sidebar", toast: "Toast", decoration: "In the thread", card: "Card" }

/** Every screen that is listed, what else is there to look at or answer, and the palettes and words. */
function List(props: { app: App }) {
  const { app } = props
  const ui = app.pluginUi
  const rev = tick(ui.watch)
  const screens = createMemo(() => (rev(), ui.mounts("screen").filter((mount) => mount.show === "listed").slice(0, MAX_ENTRIES)))
  const others = createMemo(() => {
    rev()
    const toasts = ui.shownToasts()
    const thread = app.session.info?.session_id
    return ui
      .mounts()
      .filter((mount) => mount.slot === "sidebar" || (answers(mount.root) && (mount.slot === "toast" ? toasts.includes(mount) : (mount.slot === "card" || mount.slot === "decoration") && mount.target === thread)))
      .slice(0, MAX_ENTRIES)
  })
  const accents = (kind: AccentView["kind"]) => createMemo(() => (rev(), ui.accents().filter((accent) => accent.kind === kind).slice(0, MAX_ENTRIES)))
  const [palettes, words] = [accents("palette"), accents("words")]
  /** To where it shows, if it does and takes the keys; else it has the thread's place. */
  const go = (mount: MountView) => {
    const field = firstField(drawn.get(mount.address))
    if (!field) return ui.open(mount.address)
    ui.leave()
    field.focus()
  }
  const step = (event: KeyboardEvent & { currentTarget: HTMLElement }) => {
    const by = { ArrowDown: 1, ArrowUp: -1 }[event.key]
    if (by === undefined || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
    event.preventDefault()
    const rows = [...event.currentTarget.querySelectorAll<HTMLElement>("button")]
    rows[Math.min(rows.length - 1, Math.max(0, rows.indexOf(document.activeElement as HTMLElement) + by))]?.focus()
  }
  const Entries = (list: { title: string; mounts: readonly MountView[]; slots?: boolean }) => (
    <Show when={list.mounts.length > 0}>
      <h2>{list.title}</h2>
      <Each mounts={list.mounts}>
        {(mount) => (
          <button type="button" class="button-row ui-entry" onClick={() => (list.slots ? go(mount()) : ui.open(mount().address))}>
            <span>{titleOf(mount())}</span>
            <Show when={list.slots}>
              <span class="ui-by">{SLOTS[mount().slot as keyof typeof SLOTS]}</span>
            </Show>
            <By mount={mount()} />
          </button>
        )}
      </Each>
    </Show>
  )
  const Accents = (list: { title: string; accents: readonly AccentView[] }) => (
    <Show when={list.accents.length > 0}>
      <h2>{list.title}</h2>
      <For each={list.accents}>
        {(accent) => {
          const unreadable = accent.kind === "palette" && accentLook(accent.colors) === undefined
          return (
            <button type="button" class="button-row ui-entry" aria-pressed={(rev(), ui.isPicked(accent))} disabled={unreadable} title={unreadable ? "Its text could not be read" : undefined} onClick={() => ui.pick(accent)}>
              <span>{label(accent.label || accent.id)}</span>
              <span class="ui-by">{(rev(), ui.isPicked(accent)) ? "In use" : unreadable ? "Its text could not be read" : ""}</span>
              <span class="ui-by">{from(accent)}</span>
            </button>
          )
        }}
      </For>
    </Show>
  )
  return (
    <div class="ui-entries" onKeyDown={step}>
      <Show when={(rev(), ui.any)} fallback={<p class="ui-none">No plugin shows anything here.</p>}>
        <Entries title="Screens" mounts={screens()} />
        <Entries title="In the window" mounts={others()} slots />
        <Accents title="Palettes" accents={palettes()} />
        <Accents title="Words while the agent works" accents={words()} />
      </Show>
    </div>
  )
}

// Beside the thread

/** What stands outside the page answers Esc by giving the keys back to the chat. */
const escapes = (event: KeyboardEvent & { currentTarget: HTMLElement }) => {
  if (event.key !== "Escape" || event.isComposing || event.defaultPrevented) return
  event.preventDefault()
  ;(document.activeElement as HTMLElement | null)?.blur()
  giveBack(null)
}

function Box(props: { app: App; mount: MountView; close?: () => void }) {
  return (
    <section class="ui-box" aria-label={`${titleOf(props.mount)}, ${from(props.mount)}`} onKeyDown={escapes}>
      <header>
        <h2>{titleOf(props.mount)}</h2>
        <By mount={props.mount} />
        <Show when={props.close}>{(close) => <Close name="Close" close={close()} />}</Show>
      </header>
      <Drawing app={props.app} mount={props.mount} />
    </section>
  )
}

/** Its caller shows it where there is room; without it the mounts are in the list. */
export function PluginSidebar(props: { app: App }) {
  const { pluginUi } = props.app
  const mounts = read(pluginUi.watch, () => pluginUi.mounts("sidebar").slice(0, MAX_PLACED))
  return (
    <aside class="ui-side" aria-label="Plugins">
      <Each mounts={mounts()}>{(mount) => <Box app={props.app} mount={mount()} />}</Each>
    </aside>
  )
}

/** For the line under the box; it has the room that all else there leaves. */
export function PluginStatus(props: { app: App }) {
  const { pluginUi, session } = props.app
  const [mounts, thread] = [tick(pluginUi.watch), tick(session.watch)]
  const shown = createMemo(() => (mounts(), thread(), pluginUi.status().slice(0, 8)))
  return (
    <span class="ui-status">
      <Each mounts={shown()}>
        {(mount) => (
          <span title={`${titleOf(mount())}, ${from(mount())}${mount().problem ? `. Could not draw again: ${label(mount().problem)}` : ""}`}>
            <UiLine root={mount().root} />
          </span>
        )}
      </Each>
    </span>
  )
}

/** Right above the foot, as ./tells.tsx: a card is never covered. */
export function PluginToasts(props: { app: App }) {
  const { pluginUi } = props.app
  const shown = read(pluginUi.watch, () => pluginUi.shownToasts())
  return (
    <div class="ui-toasts" role="status">
      <Each mounts={shown()}>
        {(mount) => {
          const { address } = mount()
          return (
            <div
              onPointerEnter={() => pluginUi.hold(address, true)}
              onPointerLeave={(event) => !event.currentTarget.contains(document.activeElement) && pluginUi.hold(address, false)}
              onFocusIn={() => pluginUi.hold(address, true)}
              onFocusOut={() => pluginUi.hold(address, false)}
            >
              <Box app={props.app} mount={mount()} close={() => pluginUi.dismissToast(address)} />
            </div>
          )
        }}
      </Each>
      <Notes app={props.app} />
    </div>
  )
}

// In the thread

const InThread = (props: { app: App; mounts: readonly MountView[] }) => (
  <Each mounts={props.mounts}>
    {(mount) => (
      <div class="ui-placed" data-copy="none">
        <Show
          when={mount().slot === "card"}
          fallback={
            <div class="ui-decor" onKeyDown={escapes}>
              <Drawing app={props.app} mount={mount()} />
              <By mount={mount()} />
            </div>
          }
        >
          <Box app={props.app} mount={mount()} />
        </Show>
      </div>
    )}
  </Each>
)

/** The decorations and cards after `items`, in the thread shown only. */
export function PlacedAfter(props: { app: App; of: Transcript; items: readonly Item[] }) {
  const { pluginUi, session } = props.app
  const rev = tick(pluginUi.watch)
  const mounts = createMemo(() => {
    rev()
    if (session.page?.transcript !== props.of) return []
    const { after } = pluginUi.placed(props.of)
    return after.size === 0 ? [] : props.items.flatMap((item) => after.get(item) ?? [])
  })
  return <InThread app={props.app} mounts={mounts()} />
}

/** The cards at the end of the thread. */
export function PlacedLast(props: { app: App; of: Transcript }) {
  const { pluginUi } = props.app
  const mounts = read(pluginUi.watch, () => pluginUi.placed(props.of).end)
  return <InThread app={props.app} mounts={mounts()} />
}

// For the whole window

/** The palette and the stillness on the page, and what the idle screen hears. Draws nothing. */
export function PluginWindow(props: { app: App }) {
  const { pluginUi } = props.app
  const root = document.documentElement
  const palette = read(pluginUi.watch, () => pluginUi.accent("palette"))
  createEffect(() => {
    const picked = palette()
    const look = picked && accentLook(picked.colors)
    if (!look) return
    for (const [name, value] of Object.entries(look.vars)) root.style.setProperty(name, value)
    root.style.setProperty("color-scheme", look.scheme)
    onCleanup(() => {
      for (const name of [...Object.keys(look.vars), "color-scheme"]) root.style.removeProperty(name)
    })
  })
  const still = read(pluginUi.watch, () => pluginUi.still)
  createEffect(() => {
    root.toggleAttribute("data-still", still())
    onCleanup(() => root.toggleAttribute("data-still", false))
  })
  // The key that ends an idle screen does nothing else: nobody saw what it would do.
  const input = (event: Event) => {
    if (!pluginUi.input() || event.type !== "keydown") return
    event.preventDefault()
    event.stopImmediatePropagation()
  }
  const kinds = ["keydown", "pointerdown", "wheel", "paste"]
  for (const kind of kinds) window.addEventListener(kind, input, { capture: true })
  onCleanup(() => {
    for (const kind of kinds) window.removeEventListener(kind, input, { capture: true })
  })
  return null
}

/** How long the line of a running turn has the same word of a plugin's. */
const WORD_MS = 4000

/** `generic`, or the picked plugin's word of the moment in its place. */
export function wordOf(app: App, generic: string, elapsed: number): string {
  const words = app.pluginUi.accent("words")?.words
  if (!words || words.length === 0) return generic
  const word = straight(label(words[Math.floor(Math.max(0, elapsed) / WORD_MS) % words.length]!)).trim()
  return word === "" ? generic : word.slice(0, 60)
}
