// The answers of a question card: one question at a time, with an `Other`
// to write into, and with several their steps along the top and a last one
// to review them. src/state/questions.ts has the steps, ./steps.ts the keys
// and the words, ./ask.tsx the card around it.

import { createEffect, createMemo, For, on, onCleanup, onMount, Show } from "solid-js"

import type { App } from "../state/app"
import type { Asking } from "../state/cards"
import { AnswerButtons, AnswerRow, AnswersBody, CardKeys, createGuard, onCardKey, SentNote } from "./answer"
import { boxEnter } from "./answering"
import { boxKey } from "./keys"
import { Revealed } from "./marks"
import { keysOf, nameOf, ownWords, pick, questionKey, stepsOf } from "./steps"
import { read, tick } from "./watch"

const MORE = "There is more: scroll down to read all of it."

/** The keys a card takes, also while an answer is on its way: the page must not scroll with them. */
const TAKEN = /^(Arrow\w+|Escape|Enter|[1-9 ])$/

export function QuestionAnswers(props: { app: App; card: Asking }) {
  const { card } = props
  const { asks, session } = props.app
  const several = card.questions.length > 1
  const answering = read(asks.watch, () => asks.of(card))
  // The questions change in place.
  const rev = tick(asks.watch)
  const q = () => (rev(), answering().questions!)
  const index = createMemo(() => q().index)
  const typing = createMemo(() => q().typing !== undefined)
  const guarded = createGuard(asks)
  const leaving = read(session.watch, () => asks.leaving)
  const ready = () => !guarded() && !leaving() && answering().stage === "open"
  let root!: HTMLDivElement
  let field: HTMLTextAreaElement | undefined

  const aim = (at: number) => q().cursor !== at && asks.step(card, (q) => void (q.cursor = at))
  const choose = (at: number) => void (ready() && asks.step(card, (q) => pick(q, at)))
  const onward = () => void (ready() && asks.step(card, (q) => q.choose()))
  const save = () => void (ready() && asks.step(card, (q) => q.type("enter")))
  onCardKey(asks, () => root, (key) => {
    if (answering().stage !== "open" || leaving()) return TAKEN.test(key)
    let taken = false
    asks.step(card, (q) => {
      const step = questionKey(q, key)
      taken = step !== undefined
      return step
    })
    return taken
  })

  // The focus goes along: into the box as it opens, else to the highlighted
  // answer. But only from inside the card, or when nothing has it.
  const current = () => root.querySelector<HTMLElement>(".answer[data-current]")
  const intoField = () => {
    field?.focus()
    field?.setSelectionRange(field.value.length, field.value.length)
  }
  createEffect(
    on(
      [index, typing],
      () => {
        const held = document.activeElement
        if (typing()) intoField()
        else if (held === document.body || root.contains(held)) current()?.focus()
      },
      { defer: true },
    ),
  )
  createEffect(
    on(
      createMemo(() => q().cursor),
      () => {
        const row = current()
        if (document.activeElement?.closest(".answer") && root.contains(document.activeElement)) row?.focus()
        else row?.scrollIntoView({ block: "nearest" })
      },
      { defer: true },
    ),
  )
  onMount(() => {
    if (typing() && document.activeElement === document.body) intoField()
    // The second press of a double click is not for what the first one brought up.
    let pressed = index()
    const click = (e: MouseEvent) => {
      if (e.detail > 1 && index() !== pressed) e.stopPropagation()
      else pressed = index()
    }
    root.addEventListener("click", click, { capture: true })
    onCleanup(() => root.removeEventListener("click", click, { capture: true }))
  })

  /** On a multi-select Enter goes on, as in the TUI: the row that has the focus would tick itself. */
  const enter = (e: KeyboardEvent) => {
    // The composer's, which hears it at the window.
    if (boxKey(e) === "steer") return
    if (e.key !== "Enter" || !(e.target as Element).closest(".answer") || !q().current()?.multi_select) return
    e.preventDefault()
    if (!e.repeat && !e.ctrlKey && !e.metaKey && !e.altKey) onward()
  }
  const written = (e: KeyboardEvent) => {
    const does = boxEnter(e, false)
    if (!does) return
    e.preventDefault()
    if (does === "send") save()
  }
  const write = (box: HTMLTextAreaElement) => {
    const text = ownWords(box.value)
    if (text !== box.value) {
      const at = ownWords(box.value.slice(0, box.selectionEnd)).length
      box.value = text
      box.setSelectionRange(at, at)
    }
    asks.step(card, (q) => void (q.typing = text))
  }

  return (
    <div class="answers" ref={root}>
      <Show when={several}>
        <nav class="steps" aria-label="Questions">
          <For each={card.questions.map((_, i) => i).concat(card.questions.length)}>
            {(i) => {
              const step = () => stepsOf(q())[i]!
              return (
                <button type="button" class="step" aria-current={step().now ? "step" : undefined} data-answered={step().answered ? "" : undefined} onClick={() => asks.step(card, (q) => q.go(i - q.index))}>
                  <i class="step-mark" />
                  <span class="step-name">
                    <Revealed text={step().name} />
                  </span>
                  <Show when={step().answered}>
                    <span class="said">, answered</span>
                  </Show>
                </button>
              )
            }}
          </For>
        </nav>
      </Show>
      <Show
        when={q().current()}
        fallback={
          <>
            <AnswersBody of={rev()} more={MORE} name="Your answers">
              <h3 class="card-question">Review your answers</h3>
              <dl class="review">
                <For each={card.questions}>
                  {(question, i) => (
                    <div>
                      <dt>
                        <Revealed text={nameOf(q(), i())} />
                      </dt>
                      <dd>
                        <Show when={q().answered(i())} fallback={<span class="quiet">No answer yet</span>}>
                          <Revealed text={q().answers[question.question]!} />
                        </Show>
                      </dd>
                    </div>
                  )}
                </For>
              </dl>
            </AnswersBody>
            <div role="group" aria-label="Answers">
              <AnswerRow n={1} label="Submit answers" hint={q().cursor === 0 ? "enter" : undefined} current={q().cursor === 0} off={!ready()} aim={() => aim(0)} choose={() => choose(0)} />
              <AnswerRow n={2} label="Cancel" hint={q().cursor === 1 ? "enter" : "esc"} current={q().cursor === 1} off={!ready()} aim={() => aim(1)} choose={() => choose(1)} />
            </div>
          </>
        }
      >
        {(question) => (
          <>
            <AnswersBody of={rev()} more={MORE}>
              <h3 class="card-question">
                <Revealed text={question().question} />
              </h3>
              <div role="group" aria-label="Answers" onKeyDown={enter}>
                <For each={question().options}>
                  {(option, at) => (
                    <AnswerRow
                      n={at() + 1}
                      label={option.label}
                      note={option.description}
                      current={q().cursor === at()}
                      ticked={question().multi_select ? q().ticked.has(at()) : undefined}
                      off={!ready()}
                      aim={() => aim(at())}
                      choose={() => choose(at())}
                    />
                  )}
                </For>
                <Show when={!card.cut && !typing()}>
                  <AnswerRow
                    n={question().options.length + 1}
                    label={q().typed(q().index) ?? "Other"}
                    note="Type your own answer"
                    current={q().cursor === question().options.length}
                    off={!ready()}
                    aim={() => aim(question().options.length)}
                    choose={() => choose(question().options.length)}
                  />
                </Show>
              </div>
              <Show when={typing()}>
                <label class="answer-field">
                  Your own answer
                  <textarea ref={field} rows="2" value={q().typing ?? ""} onKeyDown={written} onInput={(e) => write(e.currentTarget)} />
                </label>
              </Show>
            </AnswersBody>
            <Show when={typing()}>
              <AnswerButtons yes={several ? "Save" : "Send"} off={!ready()} go={save} back={() => asks.step(card, (q) => q.type("escape"))} />
            </Show>
            {/* A multiple choice is ticked, so it needs something to go on with. Not without a tick: only Enter takes the highlighted one, which it can be seen to be on. */}
            <Show when={question().multi_select && !typing()}>
              <div class="answer-buttons">
                <button type="button" class="button" aria-disabled={!ready() || !q().hasPicked()} onClick={() => q().hasPicked() && onward()}>
                  {several ? "Next" : "Send"}
                </button>
                <Show when={!q().hasPicked()}>
                  <span class="quiet">Tick at least one</span>
                </Show>
              </div>
            </Show>
          </>
        )}
      </Show>
      <Show when={card.cut}>
        <p class="card-cut">These questions were too large to send whole: what shows is not all of them.</p>
      </Show>
      <SentNote sent={answering()} />
      <CardKeys keys={keysOf(q())} />
    </div>
  )
}
