// No thread shown: the mark, why the last open failed or the thread went
// (`app.session.problem`), and the latest chats of `app.threads.recent()`,
// which alt+1-4 open too. Nothing to write in yet, so a line says where
// threads start for now.

import { createEffect, createMemo, For, onCleanup, onMount, Show } from "solid-js"

import type { App } from "../state/app"
import { chatTitle } from "../state/threads"
import { oneLine, straight } from "../view/unseen"
import { ago, base } from "../view/words"
import { Key, Logo } from "./marks"
import { nowEvery, read } from "./watch"

export function Home(props: { app: App; pickChat: () => void }) {
  const { session, threads, watch } = props.app
  const problem = read(session.watch, () => session.problem)
  const notices = read(session.watch, () => session.notices)
  const connected = read(watch, () => props.app.status === "connected")
  const chats = read(threads.watch, () => threads.chats)
  const recent = createMemo(() => (chats(), threads.recent()))
  const now = nowEvery(30_000)

  // Again after each reconnect: only chats this connection named can be opened.
  createEffect(() => {
    if (connected()) void threads.loadChats()
  })

  const open = (at: number) => {
    const chat = recent().chats[at]
    if (chat) void session.open(threads.chatTarget(chat))
  }

  // By the key's place: with alt held, macOS types another character.
  const onKey = (event: KeyboardEvent) => {
    const digit = /^Digit([1-4])$/.exec(event.code)
    if (!digit || !event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || event.defaultPrevented) return
    event.preventDefault()
    open(Number(digit[1]) - 1)
  }
  onMount(() => window.addEventListener("keydown", onKey))
  onCleanup(() => window.removeEventListener("keydown", onKey))

  return (
    <section class="home">
      <Logo width={208} />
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
          </p>
        )}
      </For>
      <p class="quiet">Pick a thread to watch it here. For now, threads are started and answered in the terminal window.</p>
      <Show when={recent().chats.length > 0}>
        <div class="recent">
          <header>
            <h2>{recent().inFolder ? "Recent in this folder" : "Recent chats"}</h2>
            <span>
              <Key name={recent().chats.length > 1 ? `alt+1-${recent().chats.length}` : "alt+1"} /> to open
            </span>
          </header>
          <For each={recent().chats}>
            {(chat, at) => (
              <button type="button" class="button-row" title={oneLine(chat.cwd)} onClick={() => open(at())}>
                <span class="recent-n">{at() + 1}</span>
                <span class="recent-title">{chatTitle(chat)}</span>
                <Show when={chat.pinned}>
                  <span class="recent-pin">pinned</span>
                </Show>
                <Show when={!recent().inFolder && chat.cwd}>
                  <span class="recent-folder">{base(chat.cwd)}</span>
                </Show>
                <span class="leader" />
                <span class="recent-time">{ago(chat.updated_at, now())}</span>
              </button>
            )}
          </For>
        </div>
      </Show>
    </section>
  )
}
