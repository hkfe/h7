// `Open a chat`: every stored chat, with a filter by title, folder or agent. It
// asks for the list when it opens (`app.threads.loadChats`), and opens one
// with `app.session.open`. It takes the keys while it is there (arrows,
// Enter, Esc) and stops them from going on to the window's.

import { createEffect, createMemo, createSignal, For, on, onCleanup, onMount, Show } from "solid-js"

import type { App } from "../state/app"
import { backendName, chatTitle, matching, sameFolder } from "../state/threads"
import { oneLine } from "../view/unseen"
import { ago, base } from "../view/words"
import { closesPicker } from "./keys"
import { Backend, Key } from "./marks"
import { nowEvery, read } from "./watch"

/** `2w ago`, but `now` and `yesterday` as they are. */
const when = (time: number, now: number) => ago(time, now).replace(/^\d.*/, "$& ago")

/** The most rows drawn: past it, the filter finds the rest. */
const MOST = 200

export function ChatPicker(props: { app: App; close: () => void }) {
  const { session, threads, watch } = props.app
  let picker!: HTMLDivElement
  let input!: HTMLInputElement
  let list!: HTMLDivElement
  const before = document.activeElement

  const chats = read(threads.watch, () => threads.chats)
  const problem = read(threads.watch, () => threads.chatsProblem)
  const connected = read(watch, () => props.app.status === "connected")
  const [filter, setFilter] = createSignal("")
  const [chosen, setChosen] = createSignal<string>()
  const now = nowEvery(30_000)
  /** Some are on another agent than Claude Code: only then is there one to filter by. */
  const others = createMemo(() => chats()?.some((chat) => backendName(chat)) === true)
  const fields = () => (others() ? "title, folder or agent" : "title or folder")
  const found = createMemo(() => matching(chats() ?? [], filter()))
  const rows = createMemo(() => found().slice(0, MOST))
  /** The chosen row: by its chat, so a list that comes meanwhile does not move the choice to another. */
  const at = createMemo(() => Math.max(0, rows().findIndex((chat) => chat.id === chosen())))

  // Again after a reconnect: only chats this connection named can be opened.
  createEffect(() => {
    if (connected()) void threads.loadChats()
  })
  const outside = (event: PointerEvent) => {
    if (!picker.contains(event.target as Node)) props.close()
  }
  onMount(() => {
    input.focus()
    document.addEventListener("pointerdown", outside)
  })
  onCleanup(() => document.removeEventListener("pointerdown", outside))
  // Back where the keys were, unless something else took them meanwhile.
  onCleanup(() => {
    const active = document.activeElement
    if (before instanceof HTMLElement && (!active || active === document.body || active === input)) before.focus()
  })
  createEffect(on([at, rows], ([row]) => list.children[row]?.scrollIntoView({ block: "nearest" })))

  const open = (row: number) => {
    const chat = rows()[row]
    if (!chat) return
    props.close()
    void session.open(threads.chatTarget(chat))
  }
  const move = (step: number) => setChosen(rows()[Math.min(rows().length - 1, Math.max(0, at() + step))]?.id)

  const onKey = (event: KeyboardEvent) => {
    event.stopPropagation()
    // Enter and Esc while an input method composes a character are its own.
    if (event.isComposing) return
    if (event.key === "ArrowDown") move(1)
    else if (event.key === "ArrowUp") move(-1)
    else if (event.key === "PageDown") move(10)
    else if (event.key === "PageUp") move(-10)
    else if (event.key === "Enter") open(at())
    else if (closesPicker(event)) props.close()
    else return
    event.preventDefault()
  }

  const said = () => {
    if (chats() === undefined) return problem() ? `Could not list the chats: ${problem()}` : "Looking for chats"
    if (found().length === 0) return filter().trim() ? `No chat has that in its ${fields()}` : "No chats yet"
    if (found().length > MOST) return `The first ${MOST}: type to find the others`
    // Other agents keep chats of their own, which H7 does not list.
    return others() ? "Claude Code's chats, and other agents' made in H7, from every folder" : "Claude Code's chats and H7's, from every folder"
  }

  return (
    <div class="picker" ref={picker} role="dialog" aria-label="Open a chat" onKeyDown={onKey}>
      <header class="picker-head">
        <h2>Chats</h2>
        <span>{chats() ? found().length : ""}</span>
      </header>
      <div class="picker-list" role="listbox" id="picker-list" aria-label="Chats" ref={list}>
        <For each={rows()}>
          {(chat, row) => (
            <div
              class="picker-row"
              role="option"
              id={`picker-${row()}`}
              aria-selected={row() === at()}
              data-current={row() === at() ? "" : undefined}
              title={oneLine(chat.cwd)}
              // The filter keeps the keys.
              onMouseDown={(event) => event.preventDefault()}
              onClick={() => open(row())}
            >
              <span class="picker-title">{chatTitle(chat)}</span>
              <Backend name={backendName(chat)} />
              <Show when={chat.pinned}>
                <span class="picker-pin">pinned</span>
              </Show>
              <span class="picker-folder">{sameFolder(chat.cwd, threads.folder) ? "here" : base(chat.cwd)}</span>
              <span class="picker-time">{when(chat.updated_at, now())}</span>
            </div>
          )}
        </For>
      </div>
      <footer class="picker-foot" data-others={others() ? "" : undefined}>
        <span class="quiet" role="status">
          {said()}
        </span>
        <span class="hints">
          <Key name="enter" /> open
        </span>
        <span class="hints">
          <Key name="esc" /> cancel
        </span>
      </footer>
      <input
        class="picker-filter"
        ref={input}
        type="text"
        role="combobox"
        aria-expanded="true"
        aria-controls="picker-list"
        aria-activedescendant={rows().length > 0 ? `picker-${at()}` : undefined}
        aria-label={`Filter by ${fields()}`}
        placeholder={`Type to filter by ${fields()}`}
        autocomplete="off"
        spellcheck={false}
        value={filter()}
        onInput={(event) => {
          setFilter(event.currentTarget.value)
          setChosen(undefined)
        }}
      />
    </div>
  )
}
