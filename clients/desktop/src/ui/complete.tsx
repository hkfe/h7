// The `/` and `@` menu, right over the text box, which keeps the focus: the
// rows are options of a listbox the box points at (`menuAria`). The state is
// ../state/complete.ts, and the composer has the keys.

import { createEffect, createSignal, Index, on, onCleanup, onMount, Show } from "solid-js"

import type { App } from "../state/app"
import { countOf, type Entry, LIST, listHeight, type Menu, rowId } from "../state/complete"
import { oneLine } from "../view/unseen"
import { Key, Revealed } from "./marks"
import { read } from "./watch"

/** `choose`: row `at` was clicked, which is Enter on it. */
export function CompleteMenu(props: { app: App; choose: (at: number) => void }) {
  const { complete, composer, session } = props.app
  const menu = read(complete.watch, () => complete.menu)
  const cards = read(session.watch, () => session.cards.length > 0)
  const recalling = read(composer.watch, () => composer.recalling)
  // A card has the keys, and a message sent before is not one being typed.
  createEffect(() => {
    if (menu() && (cards() || recalling())) complete.close()
  })
  return <Show when={menu()}>{(shown) => <Shown menu={shown()} choose={props.choose} />}</Show>
}

function Shown(props: { menu: Menu; choose: (at: number) => void }) {
  let list!: HTMLDivElement
  let box!: HTMLDivElement
  const [view, setView] = createSignal({ seen: 0, below: false })
  const rows = () => [...list.querySelectorAll<HTMLElement>("[role=option]")]

  const measure = () => {
    const { top, bottom } = list.getBoundingClientRect()
    const at = rows().map((row) => row.getBoundingClientRect())
    // Half a row is none; a fraction of a pixel is not half a row.
    setView({ seen: at.filter((row) => row.top >= top - 1 && row.bottom <= bottom + 1).length, below: (at.at(-1)?.bottom ?? 0) > bottom + 1 })
  }
  /** Up to the top bar: how much that is changes with the text under the menu, and with the window. */
  const fit = () => {
    const { top, bottom } = box.getBoundingClientRect()
    const bar = document.querySelector(".topbar")?.getBoundingClientRect().bottom ?? 0
    list.style.maxHeight = `${listHeight(bottom, bottom - top - list.offsetHeight, bar)}px`
  }
  const reveal = (menu: Menu) => {
    const row = rows()[Math.max(0, menu.at)]
    // The first of a group comes with its heading.
    const heading = row?.previousElementSibling
    if (heading?.classList.contains("complete-group")) heading.scrollIntoView({ block: "nearest" })
    row?.scrollIntoView({ block: "nearest" })
    measure()
  }
  onMount(() => {
    const again = () => {
      fit()
      reveal(props.menu)
    }
    const sized = new ResizeObserver(again)
    const foot = box.closest(".foot")
    if (foot) sized.observe(foot)
    window.addEventListener("resize", again)
    onCleanup(() => {
      sized.disconnect()
      window.removeEventListener("resize", again)
    })
  })
  // After the rows are drawn.
  createEffect(
    on(
      () => props.menu,
      (menu) => {
        fit()
        reveal(menu)
      },
    ),
  )

  return (
    <div class="complete">
      <div class="complete-box" ref={box}>
        <div class="complete-list" ref={list} role="listbox" id={LIST} aria-label={props.menu.kind === "file" ? "Files" : "Commands"} hidden={props.menu.entries.length === 0} onScroll={measure}>
          <Index each={props.menu.entries}>
            {(entry, at) => (
              <>
                <Show when={entry().group}>
                  <div class="complete-group" role="presentation" aria-hidden="true">
                    {entry().group}
                  </div>
                </Show>
                <div
                  class="complete-row"
                  role="option"
                  id={rowId(at)}
                  aria-selected={at === props.menu.at}
                  data-current={at === props.menu.at ? "" : undefined}
                  // The text box keeps the focus.
                  onMouseDown={(event) => event.preventDefault()}
                  onClick={() => props.choose(at)}
                >
                  <Name entry={entry()} file={props.menu.kind === "file"} />
                  <span class="complete-does" title={oneLine(entry().does)}>
                    {oneLine(entry().does)}
                  </span>
                  <span class="complete-source">{oneLine(entry().source)}</span>
                </div>
              </>
            )}
          </Index>
        </div>
        <Show when={props.menu.note}>
          <p class="complete-note" role="status">
            {props.menu.note}
          </p>
        </Show>
        <Show when={props.menu.entries.length > 0}>
          <footer class="complete-foot" onMouseDown={(event) => event.preventDefault()}>
            <span class="complete-count">{countOf(props.menu, view().seen, view().below)}</span>
            <Key name="tab" /> <span>complete</span>
            <Show when={props.menu.kind === "command"}>
              <Key name="enter" /> <span>run</span>
            </Show>
            <Key name="esc" /> <span>close</span>
          </footer>
        </Show>
      </div>
    </div>
  )
}

/** `/fork`, or a file with its folder dim. A name is a path or goes to Claude: what does not show in it is written out. */
function Name(props: { entry: Entry; file: boolean }) {
  const cut = () => (props.file ? props.entry.name.lastIndexOf("/") + 1 : 0)
  return (
    <span class="complete-name" data-file={props.file ? "" : undefined} title={props.file ? props.entry.name : undefined}>
      <Show when={cut() > 0}>
        <span class="complete-folder">
          <Revealed text={props.entry.name.slice(0, cut())} exact />
        </span>
      </Show>
      <span class="complete-base">
        <Revealed text={props.entry.name.slice(cut())} exact />
      </span>
    </span>
  )
}
