// What the cards that take an answer have in common (./ask.tsx,
// ./question.tsx, ./trust.tsx): their rows, when they take a key, and what
// became of the answer.

import { type Accessor, createEffect, createSignal, For, type JSX, on, onCleanup, onMount, Show } from "solid-js"

import type { Asks, Sent } from "../state/asks"
import { type Focus, judge, writes } from "./answering"
import { Key, Revealed } from "./marks"
import { tick } from "./watch"

/** Whether what is in front still takes no answer (see `Asks.guardLeft`). */
export function createGuard(asks: Asks): Accessor<boolean> {
  const rev = tick(asks.watch)
  const [guarded, setGuarded] = createSignal(true)
  createEffect(() => {
    rev()
    let timer: ReturnType<typeof setTimeout>
    const look = () => {
      const left = asks.guardLeft()
      setGuarded(left > 0)
      if (left > 0) timer = setTimeout(look, left)
    }
    look()
    onCleanup(() => clearTimeout(timer))
  })
  return guarded
}

/**
 * Whether a part of what scrolls in `body` is below the fold: the card says
 * so, as a Mac shows no scroll bar. Call `look` when the body scrolls, or
 * holds something else.
 */
export function createFold(body: () => HTMLElement) {
  const [more, setMore] = createSignal(false)
  const look = () => {
    const { scrollHeight, scrollTop, clientHeight } = body()
    setMore(scrollHeight - scrollTop - clientHeight > 2)
  }
  onMount(() => {
    look()
    const watch = new ResizeObserver(look)
    watch.observe(body())
    onCleanup(() => watch.disconnect())
  })
  return { more, look }
}

/**
 * The part of a card's answers that scrolls when it does not fit; what
 * became of the answer stays in sight under it. `of`: changes when it holds
 * something else; `more`: what is said when a part is below the fold;
 * `name`: for one that no answer is in, which the keyboard must reach.
 */
export function AnswersBody(props: { of: unknown; more: string; name?: string; children: JSX.Element }) {
  let body!: HTMLDivElement
  const { more, look } = createFold(() => body)
  // Once the page has what changed.
  createEffect(on(() => props.of, () => queueMicrotask(look), { defer: true }))
  return (
    <div class="answers-body" tabindex={props.name === undefined ? undefined : 0} role={props.name === undefined ? undefined : "group"} aria-label={props.name} ref={body} onScroll={look}>
      {props.children}
      <Show when={more()}>
        <p class="card-more">{props.more}</p>
      </Show>
    </div>
  )
}

/**
 * Fields take what is typed; a menu, a list or a panel over the card has the
 * keys while it is open. A plugin's view (./surfaces.tsx) is beside the
 * card, which has the keys but while the user is in that view.
 */
const FIELD = "input, textarea, select, [contenteditable]"
const OVER = '.picker, [role="menu"], [role="dialog"]'

const covered = () => [...document.querySelectorAll(OVER)].some((one) => !one.matches(".surface"))

function focusOf(target: HTMLElement, card: Element | null | undefined): Focus {
  const inside = !!card?.contains(target)
  if (target.matches(FIELD)) return inside ? "field" : "writing"
  if (inside) return target.closest("button, a") ? "button" : target.closest(".card-body, .answers-body[tabindex]") ? "text" : "card"
  if (target === document.body || target === document.documentElement) return "none"
  if (target.closest(".surface")) return "elsewhere"
  if (target.closest(".transcript")) return "transcript"
  return target.matches("button, a") ? "beside" : "elsewhere"
}

/**
 * Hands the card inside `element` its keys: those pressed in it or with the
 * focus nowhere, and its numbers and letters from the transcript or a button
 * elsewhere too. Never one typed into a field elsewhere, held down, or with
 * ctrl, alt or cmd, nor any while something lies over the card
 * (./answering.ts has the rules). `take` says whether it took the key. A
 * character it did not take, and one typed elsewhere, starts the guard again;
 * so does one that is not in `answers` while the guard holds.
 */
export function onCardKey(asks: Asks, element: () => HTMLElement | undefined, take: (key: string) => boolean, answers = /^[1-9 ]$/) {
  const current = () => element()?.querySelector<HTMLElement>(".answer[data-current]")
  const keydown = (e: KeyboardEvent) => {
    // The window listens, not the card: that the sidebar covers it does not stop the keys by itself.
    if (e.defaultPrevented || element()?.closest("[inert]")) return
    const target = e.target instanceof HTMLElement ? e.target : document.body
    const focus = focusOf(target, element()?.closest(".card"))
    if (focus !== "writing" && focus !== "field" && covered()) return
    switch (judge(e, focus, asks.guardLeft() > 0, answers)) {
      case "typed":
        return asks.typed()
      case "drop":
        return e.preventDefault()
      case "take":
        if (take(e.key)) {
          e.preventDefault()
          // The focus goes along with the highlight: Enter presses the row that has both.
          if (target.closest(".answer")) current()?.focus()
        } else if (focus !== "field" && writes(e.key)) asks.typed()
    }
  }
  window.addEventListener("keydown", keydown)
  onCleanup(() => window.removeEventListener("keydown", keydown))
  onMount(() => {
    asks.shown()
    // Only when nothing has it: what the user types in is never left.
    if (document.activeElement === document.body) current()?.focus({ preventScroll: true })
  })
}

/** An answer's words; `rule`: those that keep a rule, around it (`ruleIn`). A rule is a command or a path, so all of it shows. */
export function Label(props: { text: string; rule?: [before: string, rule: string, after: string] }) {
  return (
    <Show when={props.rule} fallback={<Revealed text={props.text} />}>
      {(rule) => (
        <>
          {rule()[0]}
          <Revealed text={rule()[1]} exact />
          {rule()[2]}
        </>
      )}
    </Show>
  )
}

/** A numbered answer; `note`: what it means, under it; `aim`: it got the focus, so the highlight comes to it. */
export function AnswerRow(props: { n: number; label: string; rule?: [before: string, rule: string, after: string]; note?: string; hint?: string; current: boolean; ticked?: boolean; off?: boolean; aim: () => void; choose: () => void }) {
  return (
    <button type="button" class="answer" data-current={props.current ? "" : undefined} aria-pressed={props.ticked} aria-disabled={props.off} onFocus={() => props.aim()} onClick={() => props.choose()}>
      <span class="answer-n">{props.n}</span>
      <Show when={props.ticked !== undefined}>
        <span class="answer-tick" data-on={props.ticked ? "" : undefined} />
      </Show>
      <span class="answer-text">
        <span class="answer-label">
          <Label text={props.label} rule={props.rule} />
        </span>
        <Show when={props.note}>
          {(note) => (
            <span class="answer-note">
              <Revealed text={note()} />
            </span>
          )}
        </Show>
      </span>
      <Show when={props.hint}>
        <kbd class="answer-hint">{props.hint}</kbd>
      </Show>
    </button>
  )
}

/** Under a box that was opened to write in: send it, or go back to the options. Not `disabled` while `off`: the focus would be lost. */
export function AnswerButtons(props: { yes: string; off: boolean; go: () => void; back: () => void }) {
  return (
    <div class="answer-buttons">
      <button type="button" class="button" aria-disabled={props.off} onClick={() => props.off || props.go()}>
        {props.yes}
      </button>
      <button type="button" class="button" aria-disabled={props.off} onClick={() => props.off || props.back()}>
        Back
      </button>
    </div>
  )
}

/** What the keys under a card do. */
export function CardKeys(props: { keys: readonly (readonly [key: string, does: string])[] }) {
  return (
    <p class="card-keys">
      <For each={props.keys}>
        {([key, does]) => (
          <span>
            <Key name={key} /> {does}
          </span>
        )}
      </For>
    </p>
  )
}

/** Where the answer is, or why the last one did not count. Always there, or a screen reader would not hear it change. */
export function SentNote(props: { sent: Sent }) {
  const text = () => ({ open: props.sent.said?.text ?? "", sending: "Sending the answer", dialog: "Answer in the system's dialog" })[props.sent.stage]
  return (
    <p class="answer-said" role="status" data-kind={props.sent.stage === "open" ? props.sent.said?.kind : props.sent.stage}>
      {text()}
    </p>
  )
}
