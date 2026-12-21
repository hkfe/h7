// The sidebar's threads: a "New chat" button, then one row per thread
// (live sessions and this folder's stored chats), pinned first, then the
// newest. A row says whether its thread works, waits for you or has news.
// Keyboard: the list is one tab stop; Up/Down/Home/End move, Enter opens,
// F2 renames the open thread. Alt+N (anywhere) starts a new chat and
// Alt+Up/Down open the previous or next thread.

import { createEffect, createMemo, createSignal, For, onCleanup, onMount, Show, untrack } from "solid-js"

import { useCore } from "../core/store"
import { type Entry, laneOf } from "./lane"
import { ago } from "./tools"

function state(entry: Entry): { label: string; tone: "work" | "wait" | "news" | "idle" } {
  if (entry.waiting) return { label: "Needs you", tone: "wait" }
  if (entry.busy) return { label: "Working", tone: "work" }
  if (entry.unread) return { label: "New reply", tone: "news" }
  return { label: entry.at ? ago(entry.at) : "", tone: "idle" }
}

const folder = (cwd: string) => cwd.replaceAll("\\", "/").replace(/\/+$/, "").split("/").pop() ?? cwd

export function ThreadList() {
  const core = useCore()
  const lane = laneOf(core)
  // The row that takes the list's tab stop, by key: rows come and go
  // and an index would then name another.
  const [focusKey, setFocusKey] = createSignal<string | undefined>()
  // The session being renamed: a rename belongs to the thread it began on.
  const [renaming, setRenaming] = createSignal<string | undefined>()
  let list: HTMLUListElement | undefined

  const openId = () => core.thread()?.session.session_id
  const isOpen = (entry: Entry) => entry.session !== undefined && entry.session.session_id === openId()
  const openAt = () => lane.entries().findIndex(isOpen)

  // Focus follows the open thread when it changes.
  createEffect(() => {
    const at = openAt()
    if (at >= 0) setFocusKey(untrack(lane.entries)[at]!.key)
  })
  /** The row with the tab stop: the chosen one while it is listed, else the first. */
  const stop = createMemo(() => {
    const key = focusKey()
    const entries = lane.entries()
    return entries.some((e) => e.key === key) ? key : entries[0]?.key
  })

  const rows = () => [...(list?.querySelectorAll<HTMLElement>("[role=option]") ?? [])]
  const move = (to: number) => {
    const count = lane.entries().length
    if (count === 0) return
    const at = Math.max(0, Math.min(count - 1, to))
    setFocusKey(lane.entries()[at]!.key)
    rows()[at]?.focus()
  }

  const open = (entry: Entry) => void lane.openEntry(entry)

  const onKey = (e: KeyboardEvent, entry: Entry, i: number) => {
    if (renaming()) return
    switch (e.key) {
      case "ArrowDown":
        e.preventDefault()
        return move(i + 1)
      case "ArrowUp":
        e.preventDefault()
        return move(i - 1)
      case "Home":
        e.preventDefault()
        return move(0)
      case "End":
        e.preventDefault()
        return move(lane.entries().length - 1)
      case "Enter":
      case " ":
        e.preventDefault()
        return open(entry)
      case "F2":
        if (isOpen(entry)) {
          e.preventDefault()
          setRenaming(openId())
        }
        return
    }
  }

  // Alt+N, Alt+Up, Alt+Down: anywhere on the page.
  onMount(() => {
    const global = (e: KeyboardEvent) => {
      if (!e.altKey || e.ctrlKey || e.metaKey) return
      // A text field keeps its keys (the rename box above all: switching
      // threads under it would end the rename), except the composer's.
      if (renaming() || typing(e.target)) return
      if (e.key === "n" || e.key === "N") {
        e.preventDefault()
        void lane.newChat().then(() => document.querySelector<HTMLTextAreaElement>(".conv-composer textarea")?.focus())
      } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        const entries = lane.entries()
        if (entries.length === 0) return
        e.preventDefault()
        const at = openAt()
        const next = at < 0 ? 0 : Math.max(0, Math.min(entries.length - 1, at + (e.key === "ArrowDown" ? 1 : -1)))
        open(entries[next]!)
      }
    }
    document.addEventListener("keydown", global)
    onCleanup(() => document.removeEventListener("keydown", global))
  })

  return (
    <div class="conv-side">
      <button type="button" class="conv-new" onClick={() => void lane.newChat()} aria-keyshortcuts="Alt+N" title="New chat (Alt+N)">
        <span aria-hidden="true" class="conv-new-plus">
          +
        </span>
        New chat
      </button>
      <Show when={lane.entries().length > 0} fallback={<p class="conv-empty">No chats yet</p>}>
        <ul class="conv-threads" role="listbox" aria-label="Chats" ref={list}>
          <For each={lane.entries()}>
            {(entry, i) => {
              const s = () => state(entry)
              return (
                <li
                  role="option"
                  class="conv-thread"
                  classList={{ "is-open": isOpen(entry) }}
                  aria-selected={isOpen(entry)}
                  tabindex={entry.key === stop() ? 0 : -1}
                  data-tone={s().tone}
                  onClick={() => {
                    setFocusKey(entry.key)
                    open(entry)
                  }}
                  onDblClick={() => isOpen(entry) && setRenaming(openId())}
                  onKeyDown={(e) => onKey(e, entry, i())}
                  onFocus={() => setFocusKey(entry.key)}
                >
                  <Show when={renaming() !== undefined && renaming() === entry.session?.session_id} fallback={<span class="conv-thread-title">{entry.title}</span>}>
                    <Rename
                      value={entry.title === "New chat" ? "" : entry.title}
                      done={(name) => {
                        setRenaming(undefined)
                        // The session this rename began on, not the open one.
                        const id = entry.session?.session_id
                        if (id && name !== undefined && name.trim() && name.trim() !== entry.title) void lane.rename(id, name)
                        if (isOpen(entry)) queueMicrotask(() => rows()[i()]?.focus())
                      }}
                    />
                  </Show>
                  <span class="conv-thread-meta">
                    <Show when={s().tone !== "idle"}>
                      <span class="conv-thread-dot" aria-hidden="true" />
                    </Show>
                    <span class="conv-thread-state">{s().label}</span>
                    <Show when={entry.cwd && entry.cwd !== lane.cwd()}>
                      <span class="conv-thread-folder" title={entry.cwd}>
                        {folder(entry.cwd)}
                      </span>
                    </Show>
                  </span>
                  <Show when={isOpen(entry) && !renaming()}>
                    <button
                      type="button"
                      class="conv-thread-rename"
                      tabindex={-1}
                      aria-label="Rename chat (F2)"
                      title="Rename (F2)"
                      onClick={(e) => {
                        e.stopPropagation()
                        setRenaming(openId())
                      }}
                    >
                      Rename
                    </button>
                  </Show>
                </li>
              )
            }}
          </For>
        </ul>
      </Show>
    </div>
  )
}

/** True for a text field other than the composer's. */
function typing(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false
  if (target.closest(".conv-composer")) return false
  return target.closest("input, textarea, select, [contenteditable]:not([contenteditable=false])") !== null
}

function Rename(props: { value: string; done: (name: string | undefined) => void }) {
  let input: HTMLInputElement | undefined
  let finished = false
  const finish = (name: string | undefined) => {
    if (finished) return
    finished = true
    props.done(name)
  }
  onMount(() => {
    input?.focus()
    input?.select()
  })
  return (
    <input
      ref={input}
      class="conv-rename"
      value={props.value}
      aria-label="Chat name"
      placeholder="Name this chat"
      maxLength={120}
      onClick={(e) => e.stopPropagation()}
      onKeyDown={(e) => {
        e.stopPropagation()
        if (e.key === "Enter") {
          e.preventDefault()
          finish(e.currentTarget.value)
        } else if (e.key === "Escape") {
          e.preventDefault()
          finish(undefined)
        }
      }}
      onBlur={(e) => finish(e.currentTarget.value)}
    />
  )
}
