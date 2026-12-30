// The model's button in the box where the user writes, and the list it opens: the models
// plugin's float (state/models.ts), over the thread, never over the foot,
// where a card waits. Its rows are drawn here in columns, not as a View.

import { createEffect, createMemo, createUniqueId, Index, on, onCleanup, onMount, Show } from "solid-js"

import type { App } from "../state/app"
import { type PickList, pickList, pickModel } from "../state/models"
import type { FloatView } from "../view/store"
import { oneLine } from "../view/unseen"
import { shortModel } from "../view/words"
import { isScroll, resizeOf, windowKey } from "./keys"
import { Icon } from "./marks"
import { giveBack } from "./panel"
import { aboveFoot } from "./room"
import { read, tick } from "./watch"

/** How long the keys wait for the next list after one closed: the effort's follows the model's. */
const NEXT_MS = 200

/** `opus 5.5 high`: the model and effort of the thread, or on the home screen the model of the next one. Only a thread has a list of models: on the home screen it is started first. */
export function ModelButton(props: { app: App }) {
  const { app } = props
  const { composer, models, session } = app
  const info = read(session.watch, () => session.info)
  const busy = read(composer.watch, () => composer.busy)
  const connected = read(app.watch, () => app.status === "connected")
  const model = read(session.watch, () => oneLine(shortModel(session.model)))
  const effort = () => oneLine(info()?.effort ?? "")
  const press = async () => {
    if (models.float) return models.close()
    if (session.info || (await composer.startEarly())) await pickModel(app)
  }
  return (
    <button
      type="button"
      class="model"
      aria-haspopup="dialog"
      aria-label={model() || effort() ? `Model: ${[model(), effort()].filter(Boolean).join(" ")}` : undefined}
      disabled={!info() && (busy() || !connected())}
      // Enter still held from the list would open it again.
      onKeyDown={(e) => e.repeat && e.preventDefault()}
      onClick={() => void press()}
    >
      <span class="model-name">{model() || "Model"}</span>
      <Show when={effort()}>
        <span class="model-effort">{effort()}</span>
      </Show>
      <Icon name="fold" small />
    </button>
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

/** A list too long for its room ends in the middle of a row, never after a head or between two rows: so it is seen to go on. */
function cutInRow(view: HTMLElement) {
  view.style.maxHeight = ""
  const { scrollHeight, clientHeight } = view
  if (scrollHeight <= clientHeight) return
  const top = view.getBoundingClientRect().top - view.scrollTop
  const middles = [...view.querySelectorAll(".pick-row")].map((row) => (row.getBoundingClientRect().top + row.getBoundingClientRect().bottom) / 2 - top)
  const last = middles.findLast((middle) => middle <= clientHeight)
  if (last !== undefined && last > clientHeight / 2) view.style.maxHeight = `${Math.round(last)}px`
}

function List(props: { app: App; view: () => FloatView }) {
  const { models } = props.app
  let room!: HTMLDivElement
  let rows!: HTMLDivElement
  let close!: HTMLButtonElement
  const pick = createMemo<PickList | undefined>((last) => pickList(props.view()) ?? last, undefined)
  const title = createMemo(() => pick()?.title)
  const items = () => pick()?.items ?? []
  /** The id of the row at `at`, for a screen reader. */
  const ids = createUniqueId()
  const at = () => pick()?.at ?? -1
  const surface = () => props.view().surface
  const list = () => room.querySelector<HTMLElement>('[role="listbox"]')
  /** A press beside it closes it; not on its button, which does so itself, or in the menu that copies. */
  const outside = (event: PointerEvent) => {
    if (!(event.target as Element).closest(".float, button.model, .context-menu")) models.close()
  }
  onMount(() => document.addEventListener("pointerdown", outside))
  onCleanup(() => document.removeEventListener("pointerdown", outside))
  onMount(() => aboveFoot(room))
  /** The height of the list for its room, and the selected row in sight. */
  const fit = () => {
    cutInRow(rows)
    list()?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: "nearest" })
  }
  // After that one, which gives the room its height.
  onMount(() => {
    const fits = new ResizeObserver(fit)
    fits.observe(room)
    onCleanup(() => fits.disconnect())
  })
  // The effort's list may take the place of the model's within one draw.
  createEffect(on(title, () => list()?.focus({ preventScroll: true })))
  createEffect(on(props.view, fit))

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
    <div class="float-room model-room" ref={room}>
      <div class="float" role="dialog" aria-label={title() === "agent" ? "Choose the coding agent" : title() === "effort" ? "Choose the effort" : "Choose the model"} onKeyDown={onKey}>
        <div class="float-view" ref={rows}>
          <div class="pick" role="listbox" tabindex="0" aria-label={title()} aria-activedescendant={at() < 0 ? undefined : `${ids}-${at()}`}>
            <Index each={items()}>
              {(row, i) => (
                <Show
                  when={!row().heading}
                  fallback={
                    <div class="pick-head" role="presentation">
                      {oneLine(row().name)}
                    </div>
                  }
                >
                  {/* The second click of two meets the list that came after the first. */}
                  <div class="pick-row" role="option" id={`${ids}-${i}`} aria-selected={i === at()} onClick={(e) => e.detail < 2 && void models.choose(row().id)}>
                    <span class="pick-n">{row().n}</span>
                    <span class="pick-name">{oneLine(row().name)}</span>
                    <span class="pick-about">{oneLine(row().about)}</span>
                    <span class="pick-tick">
                      <Show when={row().inUse}>
                        <span class="said">in use</span>
                        <Icon name="tick" />
                      </Show>
                    </span>
                  </div>
                </Show>
              )}
            </Index>
          </div>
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
