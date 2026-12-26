// A question card's keys, its steps along the top and what its foot says of
// the keys: apart from the drawing (./question.tsx) so that tests can read
// it. The keys are the TUI's (clients/tui/src/state/app.ts), but Tab, which
// moves the focus here: left and right go between the questions.

import type { Questions, Step } from "../state/questions"

/** Takes option `at`, as its number does: a multi-select ticks it, `Other` opens to write in, else it is the answer. */
export function pick(q: Questions, at: number): Step {
  q.cursor = at
  const question = q.current()
  if (!question?.multi_select || at >= question.options.length) return q.choose()
  q.toggle()
  return "stay"
}

/** What `key` does, on a card that takes answers; none when it is not the card's. The box of `Other` has its own keys. */
export function questionKey(q: Questions, key: string): Step | undefined {
  if (q.typing !== undefined) return key === "Escape" ? q.type("escape") : undefined
  const count = q.reviewing() ? 2 : q.choices()
  if (/^[1-9]$/.test(key)) return Number(key) <= count ? pick(q, Number(key) - 1) : undefined
  switch (key) {
    case "ArrowUp":
    case "ArrowDown":
      q.moveBy(key === "ArrowUp" ? -1 : 1)
      return "stay"
    case "ArrowLeft":
    case "ArrowRight":
      q.go(key === "ArrowLeft" ? -1 : 1)
      return "stay"
    case " ":
      q.toggle()
      return "stay"
    case "Enter":
      return q.choose()
    case "Escape":
      return "cancel"
  }
  return undefined
}

/** A question's short name, as Claude gave it. */
export const nameOf = (q: Questions, i: number) => q.questions[i]?.header || `Question ${i + 1}`

export interface StepMark {
  name: string
  /** The one shown. */
  now: boolean
  answered: boolean
}

/** Each question, then the review; none for a single question. */
export function stepsOf(q: Questions): StepMark[] {
  if (q.questions.length < 2) return []
  return [...q.questions.map((_, i) => ({ name: nameOf(q, i), now: i === q.index, answered: q.answered(i) })), { name: "Submit", now: q.reviewing(), answered: false }]
}

/** The keys that count now, each with what it does. */
export function keysOf(q: Questions): [key: string, does: string][] {
  const several = q.questions.length > 1
  if (q.typing !== undefined) return [["enter", several ? "save" : "send"], ["esc", "back"]]
  if (q.reviewing()) return [["←", "back to the questions"], ["esc", "cancel"]]
  const keys: [string, string][] = []
  const count = Math.min(9, q.choices())
  const multi = q.current()?.multi_select === true
  if (count > 0) keys.push([count > 1 ? `1-${count}` : "1", multi ? "tick" : "choose"])
  if (multi) keys.push(["enter", several ? "next" : "send"])
  if (several) keys.push(["← →", "other questions"])
  keys.push(["esc", "cancel"])
  return keys
}

/** An answer in the user's own words is one line, as in the TUI: pasted lines are joined. */
export const ownWords = (text: string) => text.replace(/\r\n?|\n/g, " ").replace(/\p{Cc}/gu, "")
