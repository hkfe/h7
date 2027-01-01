// A question of the server's that is not a thread's ask (`tree.Prompt`), such as a plugin's install, in the place of the cards; one
// without choices has a box for the answer. Its caller is `keyed` by the
// question's id.

import { createEffect, createMemo, createSignal, ErrorBoundary, For, on, onMount, Show } from "solid-js"

import type { App } from "../state/app"
import { AnswerRow, CardKeys, createGuard, onCardKey, SentNote } from "./answer"
import { boxEnter } from "./answering"
import { Revealed } from "./marks"
import { UiTree } from "./plugin_ui"
import { label } from "../view/plugin_ui"
import { read } from "./watch"

export function PromptCard(props: { app: App; id: string }) {
  const { asks } = props.app
  const prompt = read(asks.watch, () => asks.prompts.find((prompt) => prompt.uiId === props.id))
  const guarded = createGuard(asks)
  const ready = () => !guarded() && prompt()?.stage === "open"
  const count = () => prompt()?.options.length ?? 0
  // It opens on the last choice, mostly the one that does nothing: an Enter meant for something else then changes nothing.
  // With a preview it opens on the first, which the plugin shows then.
  const first = () => (prompt()?.preview ? 0 : count() - 1)
  const [at, setAt] = createSignal(first())
  const highlighted = createMemo(() => (prompt()?.preview ? at() : undefined))
  createEffect(
    on(highlighted, (at) => {
      const now = prompt()
      if (at !== undefined && now) asks.highlight(now, at)
    }),
  )
  const { pluginUi } = props.app
  const preview = read(pluginUi.watch, () => {
    const from = prompt()?.preview
    return from && pluginUi.mounts().find(({ id, pluginName }) => id === from.mount && pluginName === from.plugin)
  })
  let root!: HTMLDivElement
  // The focus goes along with the highlight, or Enter would press the row left behind.
  createEffect(
    on(at, () => {
      const held = document.activeElement
      if (held?.closest(".answer") && root.contains(held)) root.querySelector<HTMLElement>(".answer[data-current]")?.focus()
    }, { defer: true }),
  )
  // Asked anew under the same id, it is another question: the core counts its first second again too.
  const asked = createMemo(() => prompt()?.title)
  createEffect(
    on(asked, (title) => {
      if (title === undefined) return
      setAt(first())
      asks.shown()
    }, { defer: true }),
  )
  const answer = (value: number | null) => {
    const now = prompt()
    if (ready() && now) asks.answerPrompt(now, value)
  }
  const send = () => {
    const now = prompt()
    if (ready() && now) asks.sendPrompt(now)
  }
  const boxKey = (e: KeyboardEvent) => {
    const does = boxEnter(e, false)
    if (does === "send" || does === "nothing") e.preventDefault()
    if (does === "send") send()
  }
  let box: HTMLTextAreaElement | undefined
  // As the first row of the others: only when nothing has the focus.
  onMount(() => document.activeElement === document.body && box?.focus({ preventScroll: true }))
  onCardKey(asks, () => root, (key) => {
    const n = Number(key)
    // As on the other cards a number is the answer; one that lasts is asked again in the system's dialog.
    if (Number.isInteger(n) && n >= 1 && n <= Math.min(count(), 9)) answer(n - 1)
    else if (key === "Escape") answer(null)
    else if (count() === 0) return false
    else if (key === "ArrowUp") setAt(Math.max(0, at() - 1))
    else if (key === "ArrowDown") setAt(Math.min(count() - 1, at() + 1))
    else if (key === "Enter") answer(at())
    else return false
    return true
  })
  return (
    <Show when={prompt()}>
      {(prompt) => (
        <section class="card" data-kind="prompt" aria-label="H7 asks">
          <div class="answers" ref={root}>
            <p class="card-question">
              <Revealed text={prompt().title} />
            </p>
            <Show
              when={count() > 0}
              fallback={
                <>
                  <label class="answer-field">
                    Your answer
                    <textarea ref={box} rows="2" readonly={prompt().stage !== "open"} value={prompt().text} onKeyDown={boxKey} onInput={(e) => asks.writePrompt(prompt(), e.currentTarget.value)} />
                  </label>
                  <div class="answer-buttons">
                    <button type="button" class="button" aria-disabled={!ready() || prompt().text.trim() === ""} onClick={send}>
                      Send
                    </button>
                  </div>
                </>
              }
            >
              <div role="group" aria-label="Answers">
                <For each={prompt().options}>
                  {(option, i) => (
                    <>
                      <Show when={option.group !== undefined && option.group !== prompt().options[i() - 1]?.group}>
                        <p class="answer-group">{label(option.group!)}</p>
                      </Show>
                      <AnswerRow n={i() + 1} label={option.label} current={at() === i()} off={!ready()} aim={() => setAt(i())} choose={() => answer(i())} />
                    </>
                  )}
                </For>
              </div>
              {/* To look at only: what the user does here answers the question. */}
              <Show when={preview()}>
                {(mount) => (
                  <div class="answer-preview" role="group" aria-label={label(mount().title || mount().id)}>
                    <ErrorBoundary fallback={<p class="ui-none">This could not be drawn.</p>}>
                      <UiTree
                        with={{
                          get mount() {
                            return mount()
                          },
                        }}
                      />
                    </ErrorBoundary>
                  </div>
                )}
              </Show>
            </Show>
            <SentNote sent={prompt()} />
            <CardKeys keys={count() === 0 ? [["enter", "send"], ["shift+enter", "new line"], ["esc", "close"]] : [[count() > 1 ? `1-${Math.min(count(), 9)}` : "1", "answer"], ["enter", "choose"], ["esc", "close"]]} />
          </div>
        </section>
      )}
    </Show>
  )
}
