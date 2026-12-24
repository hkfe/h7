// The model's button in the top bar, and the list it opens: the models
// plugin's float (state/models.ts), drawn over the thread, never over the
// foot, where a card waits.

import { createEffect, createMemo, on, onCleanup, onMount, Show } from "solid-js"

import type { App } from "../state/app"
import { pickList, pickModel } from "../state/models"
import type { FloatView } from "../view/store"
import { oneLine } from "../view/unseen"
import { shortModel } from "../view/words"
import { isScroll, resizeOf, windowKey } from "./keys"
import { giveBack } from "./panel"
import { View } from "./view"
import { read, tick } from "./watch"

/** How long the keys wait for the next list after one closed: the effort's follows the model's. */
const NEXT_MS = 200

/** `opus 5.5 high`: the thread's model and effort. */
export function ModelButton(props: { app: App }) {
  const { session } = props.app
  const info = read(session.watch, () => session.info)
  return (
    <Show when={info()}>
      {(shown) => {
        const says = () => [shortModel(shown().model), shown().effort].filter(Boolean).join(" ")
        return (
          <button
            type="button"
            class="model"
            aria-haspopup="dialog"
            aria-label={says() ? `Model: ${oneLine(says())}` : undefined}
            // Enter still held from the list would open it again.
            onKeyDown={(e) => e.repeat && e.preventDefault()}
            onClick={() => (props.app.models.float ? props.app.models.close() : void pickModel(props.app))}
          >
            {oneLine(says()) || "Model"}
          </button>
        )
      }}
    </Show>
  )
}

/** The float while it is open. */
export function ModelFloat(props: { app: App }) {
  const { app } = props
  const rev = tick(app.viewsWatch)
  const float = createMemo(() => (rev(), app.models.float))
  const open = createMemo(() => float() !== undefined)
  /** The float drawn: while it goes, still the last. */
  const drawn = createMemo((last: FloatView | undefined) => float() ?? last, undefined)
  /** What had the keys before the first of the lists. */
  let before: Element | null = null
  let back: ReturnType<typeof setTimeout> | undefined
  const keysBack = () => {
    back = undefined
    // Unless something else has them by now.
    if (document.activeElement === null || document.activeElement === document.body) giveBack(before)
  }
  // Before the list is drawn, and so before it takes the keys.
  createEffect(
    on(open, (now, was) => {
      if (now) {
        clearTimeout(back)
        // Still waiting: `before` is from the list before this one.
        if (back === undefined) before = document.activeElement
        back = undefined
      } else if (was) back = setTimeout(keysBack, NEXT_MS)
    }),
  )
  onCleanup(() => clearTimeout(back))
  return <Show when={open()}>{<List app={app} view={() => drawn()!} />}</Show>
}

function List(props: { app: App; view: () => FloatView }) {
  const { models } = props.app
  let room!: HTMLDivElement
  let close!: HTMLButtonElement
  const title = createMemo(() => pickList(props.view())?.title)
  const surface = () => props.view().surface
  const list = () => room.querySelector<HTMLElement>('[role="listbox"]')
  /** A press beside it closes it; not on its button, which does so itself, or in the menu that copies. */
  const outside = (event: PointerEvent) => {
    if (!(event.target as Element).closest(".float, button.model, .context-menu")) models.close()
  }
  onMount(() => document.addEventListener("pointerdown", outside))
  onCleanup(() => document.removeEventListener("pointerdown", outside))
  onMount(() => {
    // The foot's height is its card's and the composer's: the list stays above it.
    const foot = room.parentElement?.querySelector(".foot")
    if (!foot) return
    const above = () => void (room.style.bottom = `${foot.getBoundingClientRect().height}px`)
    above()
    const watching = new ResizeObserver(above)
    watching.observe(foot)
    onCleanup(() => watching.disconnect())
  })
  // The effort's list may take the place of the model's within one draw.
  createEffect(on(title, () => list()?.focus({ preventScroll: true })))
  // The selected row stays in sight.
  createEffect(on(props.view, () => list()?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: "nearest" })))

  const onKey = (e: KeyboardEvent) => {
    if (e.isComposing) return
    // A key of the window's opens something of its own in this place, unless it scrolls or sizes the text.
    const asked = windowKey(e, false)
    if (asked && !isScroll(asked) && resizeOf(asked) === undefined) return models.close()
    if (e.key === "Tab") (e.target === close ? list() : close)?.focus()
    // On the button only Esc is the list's: Enter and Space press it.
    else if (e.target === close && e.key !== "Escape") return e.stopPropagation()
    else if (!models.key(e)) return
    e.preventDefault()
    e.stopPropagation()
  }
  return (
    <div class="float-room" ref={room}>
      <div class="float" role="dialog" aria-label={title() === "effort" ? "Choose the effort" : "Choose the model"} onKeyDown={onKey}>
        <div class="float-view" style={{ width: `${Math.min(200, Math.max(24, surface().width ?? 64))}ch` }}>
          <View
            view={props.view()}
            label={title()}
            choose={(_path, id, e) => {
              // The second click of two meets the list that came after the first.
              if (e.detail < 2) void models.choose(id)
            }}
          />
        </div>
        <footer class="float-foot">
          <span>{oneLine(surface().footer ?? "")}</span>
          <button type="button" class="button" ref={close} onClick={() => models.close()}>
            Close
          </button>
        </footer>
      </div>
    </div>
  )
}
