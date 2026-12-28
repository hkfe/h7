// The plugins' floats and screens (state/surfaces.ts), drawn over
// the thread, never over the foot, where a card waits. A screen fills the
// room, a float is in the middle of it; the one on top has the keys, and
// what is under it is out of reach.

import { createEffect, createMemo, For, on, onCleanup, onMount, Show } from "solid-js"

import type { App } from "../state/app"
import { digit } from "../state/models"
import { knownOf, type Surface } from "../state/surfaces"
import { viewKey } from "../view/collections"
import { entriesOf } from "../view/list"
import { oneLine } from "../view/unseen"
import { composes, isScroll, pluginKey, resizeOf, typesIn, windowKey, withCommand } from "./keys"
import { giveBack } from "./panel"
import { aboveFoot, floatWidth } from "./room"
import { scrollBox } from "./scroll"
import { View } from "./view"
import { read, tick } from "./watch"

/** Whether nothing has the keys: then they go to the page as a whole. */
const nobody = () => document.activeElement === null || document.activeElement === document.body

/** What in a view can have the keys: its lists and tables, its fields, its buttons. */
const STOPS = "[tabindex], input, textarea, select, button, a"

export function Surfaces(props: { app: App }) {
  const { app } = props
  const rev = tick(app.viewsWatch)
  const ids = createMemo(() => (rev(), app.surfaces.open.map(({ view }) => view)), [], { equals: (a, b) => a.join() === b.join() })
  const top = createMemo(() => ids().at(-1))
  /** Gives the keys to a view, by its id. */
  const enter = new Map<string, () => void>()
  const viewing = read(app.session.watch, () => app.session.viewing)
  const cards = read(app.session.watch, () => app.cardWaits)
  const picks = read(app.asks.watch, () => app.cardWaits)
  /** A card shows and has the keys; on a subagent's page none does. */
  const waits = createMemo(() => (cards() || picks()) && viewing() === undefined)
  /** What had the keys before the first view opened. */
  let before: Element | null = null
  let room!: HTMLDivElement

  // Once what is new is in the page, and what closed is out of it.
  createEffect(
    on(top, (now, was) => {
      if (now === undefined) {
        // Unless something else has them by now.
        if (was !== undefined && nobody()) giveBack(before)
        return
      }
      if (was === undefined) before = document.activeElement
      if (!waits()) enter.get(now)?.()
    }),
  )
  createEffect(
    on(waits, (now, was) => {
      const at = top()
      if (at === undefined || was === undefined) return
      if (!now) return void (nobody() && enter.get(at)?.())
      const held = document.activeElement
      // As with the text box: what the user types in is never left.
      if (!(held instanceof HTMLElement) || !room.contains(held) || typesIn(held)) return
      held.blur()
      // A card that is still to be drawn takes them itself.
      document.querySelector<HTMLElement>(".card .answer[data-current]")?.focus({ preventScroll: true })
    }),
  )

  /** A press beside a float closes it, but not on the menu, which copies from it, or on a card, whose answer may not cost what was typed. A screen has nothing beside it. */
  const outside = (event: PointerEvent) => {
    const at = app.surfaces.top
    if (at?.surface.kind === "float" && !(event.target as Element).closest(".float, .context-menu, .card")) app.surfaces.close(at.view)
  }
  onMount(() => document.addEventListener("pointerdown", outside))
  onCleanup(() => document.removeEventListener("pointerdown", outside))

  return (
    <Show when={ids().length > 0}>
      <div
        class="float-room surface-room"
        ref={(element) => {
          room = element
          onMount(() => aboveFoot(element))
        }}
      >
        <For each={ids()}>
          {(id) => {
            // The last one known: while it goes it may be read once more.
            const view = createMemo<Surface>((was) => (rev(), (app.views.get(id) as Surface | undefined) ?? was!))
            onCleanup(() => enter.delete(id))
            return <SurfaceView app={app} id={id} view={view()} top={id === top()} reach={(focus) => enter.set(id, focus)} waits={waits()} />
          }}
        </For>
      </div>
    </Show>
  )
}

function SurfaceView(props: { app: App; id: string; view: Surface; top: boolean; waits: boolean; reach: (focus: () => void) => void }) {
  const { app, id } = props
  const { surfaces } = app
  const known = knownOf(props.view)!
  const screen = known.kind === "screen"
  let root!: HTMLDivElement
  let body!: HTMLDivElement
  const title = () => oneLine(props.view.surface.title ?? "") || known.name
  const footer = () => {
    const { surface } = props.view
    return surface.kind === "float" ? oneLine(surface.footer ?? "") : ""
  }
  const height = () => {
    const { surface } = props.view
    return surface.kind === "float" && surface.height ? `${Math.min(200, surface.height)}lh` : undefined
  }

  const stops = () => [...root.querySelectorAll<HTMLElement>(STOPS)].filter((stop) => stop.tabIndex >= 0 && !(stop as HTMLButtonElement).disabled)
  /** The keys go to the first field or list; to a row of tabs only when there is nothing else. */
  const enter = () => {
    const inside = stops().filter((stop) => body.contains(stop))
    const first = inside.find((stop) => !stop.matches('[role="tablist"]')) ?? inside[0] ?? root
    first.focus({ preventScroll: true })
  }
  props.reach(enter)

  // The selected row stays in sight, and what had the keys may be gone with a redraw.
  let selected = ""
  /** Whether it has a field of a Form. */
  let asks = false
  createEffect(
    on(
      () => props.view,
      () => {
        const rows = [...body.querySelectorAll('[aria-selected="true"]')]
        const now = rows.map((row) => row.id).join()
        // Another one: a redraw does not take back what the user scrolled.
        if (now !== selected) for (const row of rows) row.scrollIntoView({ block: "nearest" })
        selected = now
        // A Form that comes, as the filter of /plugins, is what is typed in next.
        const field = body.querySelector<HTMLElement>("input, textarea, select")
        if (props.top && !props.waits) {
          if (nobody()) enter()
          else if (field && !asks && root.contains(document.activeElement)) field.focus()
        }
        asks = field !== null
      },
    ),
  )

  /** The path of the node with the focus; none when it is on no node. */
  const focused = (target: Element): number[] | undefined => {
    const path = target.closest<HTMLElement>("[data-path]")?.dataset.path
    if (path === undefined) return undefined
    return path === "" ? [] : path.split(".").map(Number)
  }

  /** Round at the ends. */
  const step = (back: boolean) => {
    const all = stops()
    const at = all.indexOf(document.activeElement as HTMLElement)
    const next = back ? (at <= 0 ? all.at(-1) : all[at - 1]) : (all[at + 1] ?? all[0])
    ;(next ?? root).focus()
  }

  /** Chooses row `n` of the list, as its rows are numbered: by its id, as the core lets no place through. */
  const place = (n: number): boolean => {
    const { tree, surface } = props.view
    if (!known.keys.includes("enter") || !surface.keys?.includes(String(n))) return false
    const at = [...(tree.c ?? []).keys()].find((i) => tree.c![i]!.t === "List")
    const item = at === undefined ? undefined : entriesOf(tree.c![at]!.p.items).find((one) => one.index === n - 1 && !one.heading)
    if (item) {
      surfaces.act(id, { path: [at!], set: { selected: item.id }, event: { event: "select", value: item.id } })
      surfaces.press(id, "enter")
    }
    return true
  }

  /** What the keys do in the view: true when the key is its own. */
  const takes = (e: KeyboardEvent, target: HTMLElement): boolean => {
    const typing = typesIn(target)
    const save = withCommand(e, "s")
    const key = save ? "ctrl+s" : pluginKey(e)
    if (key === undefined) return false
    const button = target.closest("button, a, summary") !== null
    // Enter and Space press it, and nothing else is a button's.
    if (button && (key === "enter" || key === "space")) return false
    // An open choice, a line break: a control's own keys.
    const control = target.matches("input, select, textarea")
    if (control && key !== "enter" && key !== "tab" && key !== "shift+tab" && !save) return false
    if (key === "enter" && target.matches("textarea, select")) return false
    if (surfaces.hears(props.view, key)) {
      // Held down it would go on into what comes next.
      if (!e.repeat) surfaces.press(id, key)
      return true
    }
    if (known.elsewhere && !control && props.view.surface.keys?.includes(key)) {
      if (!e.repeat) app.tells.tell(known.elsewhere, "warn")
      return true
    }
    if (key === "tab" || key === "shift+tab") return step(key !== "tab"), true
    if (key === "enter" && e.repeat) return true
    const n = control ? undefined : digit(e)
    if (n !== undefined && !e.repeat && place(n)) return true
    // What has the focus first, then the rest of the view: from the tabs, down moves in their table.
    const { tree } = props.view
    const did = viewKey(tree, key, { focus: focused(target) }) ?? (typing ? undefined : viewKey(tree, key))
    if (did) {
      surfaces.act(id, did)
      if (did.focus) focusOn(did.focus)
      return true
    }
    // Nothing to move in it: it scrolls.
    const asked = windowKey(e, false, typing)
    if (asked && isScroll(asked) && !control) return scrollBox(body, asked), true
    if ((key === "up" || key === "down") && !control) return scrollBox(body, key === "up" ? "line-up" : "line-down"), true
    // A letter meant for nothing here must not reach what is under it.
    return !typing && e.key.length === 1
  }

  const focusOn = (path: readonly number[]) => {
    const at = root.querySelector<HTMLElement>(`[data-path="${path.join(".")}"]`)
    ;(at && !at.matches("[tabindex]") ? (at.querySelector<HTMLElement>("input, textarea, select, button") ?? at) : at)?.focus()
  }

  const onKey = (e: KeyboardEvent) => {
    // The Enter that ends a word of an input method is no Enter.
    if (composes(e) || e.defaultPrevented) return
    const target = e.target as HTMLElement
    // A key of the window's opens something of its own in this place, unless it scrolls or sizes the text.
    // `?` is the list of keys, unless the plugin asked for it.
    const own = pluginKey(e)
    const asked = own?.length === 1 && !typesIn(target) && surfaces.hears(props.view, own) ? undefined : windowKey(e, false, typesIn(target))
    if (asked && !isScroll(asked) && resizeOf(asked) === undefined) return surfaces.closeAll()
    if (pluginKey(e) === "esc") {
      if (!e.repeat) surfaces.close(id)
    } else if (!takes(e, target)) {
      // A control's own key does nothing outside it.
      if (typesIn(target) || (target.closest("button, select") && !asked)) e.stopPropagation()
      return
    }
    e.preventDefault()
    // One Esc closes one thing.
    e.stopPropagation()
  }

  const Close = () => (
    <button type="button" class="button" onClick={() => surfaces.close(id)}>
      Close
    </button>
  )
  const Title = () => <h2 class="surface-title">{title()}</h2>
  return (
    <div class={`surface ${known.kind}`} data-view={id} role="dialog" aria-label={title()} tabindex="-1" inert={!props.top} ref={root} onKeyDown={onKey}>
      <Show when={screen || props.view.surface.title}>
        <header class="surface-head">
          <Title />
          <Show when={screen}>
            <Close />
          </Show>
        </header>
      </Show>
      <div class="float-view" ref={body} style={props.view.surface.kind === "float" ? { width: floatWidth(props.view as Extract<Surface, { surface: { kind: "float" } }>), height: height() } : undefined}>
        <View view={props.view} label={title()} box={() => body} most={known.most} act={(did) => surfaces.act(id, did)} />
      </div>
      <Show when={!screen}>
        <footer class="float-foot">
          <span>{footer()}</span>
          <Close />
        </footer>
      </Show>
    </div>
  )
}
