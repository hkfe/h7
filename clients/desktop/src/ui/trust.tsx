// The server's question whether to trust a folder, in the place of the
// cards. Its caller is `keyed` by the question's id.

import { createEffect, createMemo, createSignal, For, on, Show } from "solid-js"

import type { App } from "../state/app"
import { AnswerRow, CardKeys, createGuard, onCardKey, SentNote } from "./answer"
import { Revealed } from "./marks"
import { read } from "./watch"

export function TrustCard(props: { app: App; id: string }) {
  const { asks } = props.app
  const pick = read(asks.watch, () => asks.picks.find((pick) => pick.uiId === props.id))
  const guarded = createGuard(asks)
  const ready = () => !guarded() && pick()?.stage === "open"
  // It opens on what holds now: an Enter meant for something else trusts nothing.
  const [at, setAt] = createSignal(1)
  let root!: HTMLDivElement
  // The focus goes along with the highlight, or Enter would press the row left behind.
  createEffect(
    on(at, () => {
      const held = document.activeElement
      if (held?.closest(".answer") && root.contains(held)) root.querySelector<HTMLElement>(".answer[data-current]")?.focus()
    }, { defer: true }),
  )
  // Asked anew under the same id, it is another question: the core counts its first second again too.
  const asked = createMemo(() => pick()?.title)
  createEffect(
    on(asked, (title) => {
      if (title === undefined) return
      setAt(1)
      asks.shown()
    }, { defer: true }),
  )
  const answer = (value: 0 | 1 | null) => {
    const now = pick()
    if (ready() && now) asks.trust(now, value)
  }
  onCardKey(asks, () => root, (key) => {
    // As on the other cards a number is the answer; a yes is asked again in the system's dialog.
    if (key === "1" || key === "2") answer(key === "1" ? 0 : 1)
    else if (key === "ArrowUp" || key === "ArrowDown") setAt(key === "ArrowUp" ? 0 : 1)
    else if (key === "Enter") answer(at() === 0 ? 0 : 1)
    else if (key === "Escape") answer(null)
    else return false
    return true
  })
  return (
    <Show when={pick()}>
      {(pick) => (
        <section class="card" data-kind="trust" aria-label="H7 asks whether to trust a folder">
          <div class="answers" ref={root}>
            <p class="card-question">
              <Revealed text={pick().title} />
            </p>
            <div role="group" aria-label="Answers">
              <For each={pick().options}>
                {(option, i) => (
                  <AnswerRow n={i() + 1} label={option.label} note={option.description} hint={option.current ? "current" : undefined} current={at() === i()} off={!ready()} aim={() => setAt(i())} choose={() => answer(i() === 0 ? 0 : 1)} />
                )}
              </For>
            </div>
            <SentNote sent={pick()} />
            <CardKeys keys={[["1-2", "answer"], ["enter", "choose"], ["esc", "close"]]} />
          </div>
        </section>
      )}
    </Show>
  )
}
