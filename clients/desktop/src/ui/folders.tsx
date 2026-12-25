// Under the box where the user writes: the folder the thread works in. Until
// its first message it is a button that opens a menu of the known folders,
// with the system's dialog as its last row; then it only says it. The state
// is ../state/folders.ts.

import { createEffect, createSignal, For, onCleanup, Show } from "solid-js"

import type { App } from "../state/app"
import { oneLine } from "../view/unseen"
import { base } from "../view/words"
import { stepped } from "./keys"
import { shortPath } from "./says"
import { read } from "./watch"

/** Drawn before the folder's name. */
function FolderMark() {
  return (
    <svg class="folder-mark" width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" aria-hidden="true">
      <path d="M1.5 11.5v-9h4l1.3 1.7h5.7v7.3z" />
    </svg>
  )
}

/** The folder of the thread shown, or of the next one. */
export function Folder(props: { app: App }) {
  const { session } = props.app
  const cwd = read(session.watch, () => (session.unsaid ? undefined : session.info?.cwd))
  return (
    <Show when={cwd()} fallback={<FolderChoice app={props.app} />}>
      {(at) => (
        <span class="folder folder-is" title={oneLine(at())}>
          <FolderMark />
          <span class="folder-says">{shortPath(at())}</span>
        </span>
      )}
    </Show>
  )
}

function FolderChoice(props: { app: App }) {
  const { composer, folders, session, threads } = props.app
  let place!: HTMLSpanElement
  let opener!: HTMLButtonElement
  let menu: HTMLDivElement | undefined
  const folder = read(threads.watch, () => folders.current())
  const problem = read(folders.watch, () => folders.problem)
  const picking = read(folders.watch, () => folders.picking)
  const starting = read(session.watch, () => session.starting)
  /** The first message is looked at: it goes to the folder that shows. */
  const busy = read(composer.watch, () => composer.busy)
  /** The rows, as they were when the menu opened: they do not move under the pointer. */
  const [rows, setRows] = createSignal<readonly string[]>()

  const items = () => [...(menu?.querySelectorAll<HTMLElement>("button") ?? [])]
  /** `back`: the keys go to the folder's name again. */
  const close = (back: boolean) => {
    setRows(undefined)
    if (back) opener.focus()
  }
  const pick = async () => {
    close(false)
    const was = folder()
    await folders.pick()
    // Whatever came of it, the words are next; not if a chat shows by now.
    if (session.info && !session.unsaid) return
    if (folder() !== was) moved()
    composer.focus()
  }
  /** A thread is in one folder for good: one in which nothing was said gives way to another. */
  const moved = () => {
    const to = folders.current()
    if (session.info && to !== undefined && to !== session.info.cwd) void composer.startEarly(to)
  }
  const toggle = () => {
    if (rows()) return close(true)
    const known = folders.list()
    if (known.length === 0) return void pick()
    setRows(known)
    items()[0]?.focus()
  }
  const choose = (cwd: string) => {
    close(false)
    folders.choose(cwd)
    // Why the last thread did not start was about another folder.
    if (session.problem !== undefined) session.dismiss()
    moved()
    composer.focus()
  }

  const onKey = (event: KeyboardEvent) => {
    if (!rows()) return
    if (event.key === "Escape") close(true)
    // Tab goes on from the folder's name.
    else if (event.key === "Tab") return close(true)
    else {
      const to = stepped(event.key, items().indexOf(document.activeElement as HTMLElement), items().length)
      if (to === undefined) return
      items()[to]?.focus()
    }
    event.preventDefault()
    // The window's own Esc must not hear it.
    event.stopPropagation()
  }

  createEffect(() => {
    if (!rows()) return
    const outside = (event: Event) => {
      if (!place.contains(event.target as Node)) close(false)
    }
    // By focus too: a key of the window's may take it away.
    document.addEventListener("pointerdown", outside)
    document.addEventListener("focusin", outside)
    onCleanup(() => {
      document.removeEventListener("pointerdown", outside)
      document.removeEventListener("focusin", outside)
    })
  })

  return (
    <div class="folder">
      <p class="folder-starts" role="status">
        <Show when={starting()}>
          {(cwd) => (
            <>
              <span class="mark" data-mark="working" />
              Starting a thread in {shortPath(cwd())}
            </>
          )}
        </Show>
      </p>
      <Show when={starting() === undefined}>
        <span class="folder-at" ref={place} onKeyDown={onKey}>
          <button
            type="button"
            class="folder-name"
            ref={opener}
            title={folder() === undefined ? undefined : oneLine(folder()!)}
            aria-label={folder() === undefined ? undefined : `Folder ${oneLine(folder()!)}, choose another`}
            aria-haspopup="menu"
            aria-expanded={rows() !== undefined}
            disabled={picking() || busy()}
            onClick={toggle}
          >
            <FolderMark />
            <span class="folder-says">{folder() === undefined ? "Choose a folder" : shortPath(folder()!)}</span>
            <svg width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor" stroke-width="1.3" aria-hidden="true">
              <path d="M2 3.5 5 6.5l3-3" />
            </svg>
          </button>
          <Show when={rows()}>
            {(known) => (
              <div class="folder-menu" role="menu" aria-label="Folder of the new thread" ref={menu}>
                <For each={known()}>
                  {(cwd) => (
                    <button type="button" class="button-row" role="menuitemradio" aria-checked={cwd === folder()} tabindex={-1} title={oneLine(cwd)} onClick={() => choose(cwd)}>
                      <span class="folder-base">{base(cwd)}</span>
                      <span class="folder-path">{shortPath(cwd)}</span>
                    </button>
                  )}
                </For>
                <button type="button" class="button-row folder-other" role="menuitem" tabindex={-1} onClick={() => void pick()}>
                  Another folder…
                </button>
              </div>
            )}
          </Show>
        </span>
      </Show>
      {/* The core's words, as after too many dialogs were declined. */}
      <p class="folder-problem" role="status">
        {problem()}
      </p>
    </div>
  )
}
