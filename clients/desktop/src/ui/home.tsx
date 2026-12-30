// No thread shown: the mark, why the last open failed or the thread went
// (`app.session.problem`), and the latest chats of `app.threads.recent()`,
// which alt+1-4 (cmd on a Mac) open too. The composer under it (./foot.tsx)
// starts a new thread with its first message, in the folder said under it
// (./folders.tsx).

import { createEffect, createMemo, For, onCleanup, onMount, Show } from "solid-js"

import type { App } from "../state/app"
import { backendName, chatTitle } from "../state/threads"
import { oneLine, straight } from "../view/unseen"
import { ago, base } from "../view/words"
import { recentAt, recentName } from "./keys"
import { Backend, Key, Logo } from "./marks"
import { ClearNotice } from "./notice"
import { nowEvery, read } from "./watch"

export function Home(props: { app: App; pickChat: () => void }) {
  const { composer, folders, session, threads, watch } = props.app
  const problem = read(session.watch, () => session.problem)
  const notices = read(session.watch, () => session.notices)
  const connected = read(watch, () => props.app.status === "connected")
  const chats = read(threads.watch, () => threads.chats)
  const folder = read(threads.watch, () => threads.folder)
  const recent = createMemo(() => (chats(), folder(), threads.recent()))
  const now = nowEvery(30_000)
  /** Where the next thread starts, once the chats are known: until then it may change, and the core may not know it. */
  const next = read(threads.watch, () => (threads.chatsListed ? folders.current() : undefined))

  // Again after each reconnect: only chats this connection named can be opened.
  createEffect(() => {
    if (connected()) void threads.loadChats()
  })

  /** On a new machine there is no folder to start in yet. */
  const nowhere = read(threads.watch, () => threads.chatsListed && folders.current() === undefined)

  // Whether to trust it is asked before anything is written for it.
  createEffect(() => {
    const cwd = next()
    if (cwd !== undefined) void props.app.meet(cwd)
  })

  const open = (at: number) => {
    const chat = recent().chats[at]
    if (chat) void session.open(threads.chatTarget(chat))
  }

  const onKey = (event: KeyboardEvent) => {
    // As in the TUI, not once something is written.
    const at = event.defaultPrevented || composer.draft.text !== "" ? undefined : recentAt(event)
    if (at === undefined) return
    event.preventDefault()
    open(at)
  }
  onMount(() => window.addEventListener("keydown", onKey))
  onCleanup(() => window.removeEventListener("keydown", onKey))

  return (
    <section class="home">
      <Logo width={91} />
      <Show when={problem()}>
        {(why) => (
          <p class="problem" role="alert">
            {why()}
          </p>
        )}
      </Show>
      <For each={notices()}>
        {(notice) => (
          <p class="notice" data-level={notice.level} role="status">
            {straight(notice.text)}
            <ClearNotice app={props.app} id={notice.id} />
          </p>
        )}
      </For>
      <Show when={nowhere()}>
        <p class="notice">Choose a folder under the box, then write what Claude should do there.</p>
      </Show>
      <Show when={recent().chats.length > 0}>
        <div class="recent">
          <header>
            <h2>{recent().inFolder ? "Recent in this folder" : "Recent chats"}</h2>
            <span>
              <Key name={recentName(recent().chats.length)} /> to open
            </span>
          </header>
          <For each={recent().chats}>
            {(chat, at) => (
              <button type="button" class="button-row" title={oneLine(chat.cwd)} onClick={() => open(at())}>
                <span class="recent-n">{at() + 1}</span>
                <span class="recent-title">{chatTitle(chat)}</span>
                <Backend name={backendName(chat)} />
                <Show when={chat.pinned}>
                  <span class="recent-pin">pinned</span>
                </Show>
                <Show when={!recent().inFolder && chat.cwd}>
                  <span class="recent-folder">{base(chat.cwd)}</span>
                </Show>
                <span class="recent-time">{ago(chat.updated_at, now())}</span>
              </button>
            )}
          </For>
        </div>
      </Show>
    </section>
  )
}
