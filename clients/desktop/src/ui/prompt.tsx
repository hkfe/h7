// A question with choices of the server's that is not a thread's ask (H7
// 0.6 `tree.Prompt`), such as a plugin's install, in the place of the cards
// and drawn as the question whether to trust a folder (./trust.tsx). Its
// caller is `keyed` by the question's id.

import { createEffect, createMemo, createSignal, For, on, Show } from "solid-js"

import type { App } from "../state/app"
import { AnswerRow, CardKeys, createGuard, onCardKey, SentNote } from "./answer"
import { Revealed } from "./marks"
import { read } from "./watch"

export function PromptCard(props: { app: App; id: string }) {
  const { asks } = props.app
  const prompt = read(asks.watch, () => asks.prompts.find((prompt) => prompt.uiId === props.id))
  const guarded = createGuard(asks)
  const ready = () => !guarded() && prompt()?.stage === "open"
  const count = () => prompt()?.options.length ?? 0
  // It opens on the last choice, mostly the one that does nothing: an Enter meant for something else then changes nothing.
  const [at, setAt] = createSignal(count() - 1)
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
      setAt(count() - 1)
      asks.shown()
    }, { defer: true }),
  )
  const answer = (value: number | null) => {
    const now = prompt()
    if (ready() && now) asks.answerPrompt(now, value)
  }
  onCardKey(asks, () => root, (key) => {
    const n = Number(key)
    // As on the other cards a number is the answer; one that lasts is asked again in the system's dialog.
    if (Number.isInteger(n) && n >= 1 && n <= Math.min(count(), 9)) answer(n - 1)
    else if (key === "ArrowUp") setAt(Math.max(0, at() - 1))
    else if (key === "ArrowDown") setAt(Math.min(count() - 1, at() + 1))
    else if (key === "Enter") answer(at())
    else if (key === "Escape") answer(null)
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
            <div role="group" aria-label="Answers">
              <For each={prompt().options}>
                {(option, i) => <AnswerRow n={i() + 1} label={option.label} current={at() === i()} off={!ready()} aim={() => setAt(i())} choose={() => answer(i())} />}
              </For>
            </div>
            <SentNote sent={prompt()} />
            <CardKeys keys={[[count() > 1 ? `1-${Math.min(count(), 9)}` : "1", "answer"], ["enter", "choose"], ["esc", "close"]]} />
          </div>
        </section>
      )}
    </Show>
  )
}
