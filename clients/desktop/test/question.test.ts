// A question card's keys, steps and words (src/ui/steps.ts), played as its
// component plays them. The answers' own rules are src/state/questions.ts's.

import { expect, test } from "bun:test"

import type { Question } from "../src/protocol"
import { Questions, type Step } from "../src/state/questions"
import { keysOf, nameOf, ownWords, pick, questionKey, stepsOf } from "../src/ui/steps"

const ask = (question: string, labels: string[], multi_select = false, header = ""): Question => ({ question, header, multi_select, options: labels.map((label) => ({ label, description: "" })) })
const PROVIDER = ask("Which provider?", ["Stripe", "Adyen"], false, "Provider")
const COUNTRIES = ask("Which countries?", ["Germany", "France", "Spain"], true, "Countries")

const asked = (questions: Question[], cut = false) => new Questions("r", questions, cut)
/** Presses `keys` one after another; what the last one did. */
const press = (q: Questions, ...keys: string[]) => keys.map((key) => questionKey(q, key)).at(-1)
const write = (q: Questions, text: string): Step => {
  q.typing = text
  return q.type("enter")
}

test("a number answers a single choice, and Enter the highlighted one", () => {
  const byNumber = asked([PROVIDER])
  expect(press(byNumber, "2")).toBe("submit")
  expect(byNumber.answers).toEqual({ "Which provider?": "Adyen" })
  const byEnter = asked([PROVIDER])
  expect(press(byEnter, "ArrowDown", "Enter")).toBe("submit")
  expect(byEnter.answers).toEqual({ "Which provider?": "Adyen" })
})

test("on a multi-select a number and Space tick, and Enter goes on", () => {
  const q = asked([COUNTRIES])
  expect(press(q, "3", "1")).toBe("stay")
  expect([...q.ticked].sort()).toEqual([0, 2])
  // The highlight is where the last number was.
  expect(press(q, " ")).toBe("stay")
  expect([...q.ticked]).toEqual([2])
  expect(press(q, "1", "Enter")).toBe("submit")
  expect(q.answers).toEqual({ "Which countries?": "Germany, Spain" })
  const none = asked([COUNTRIES])
  expect(press(none, "ArrowDown", "Enter")).toBe("submit")
  expect(none.answers).toEqual({ "Which countries?": "France" })
})

test("left and right go between the questions, and the review sends only once each is answered", () => {
  const q = asked([PROVIDER, COUNTRIES])
  press(q, "ArrowRight", "2", "ArrowRight")
  expect(q.reviewing()).toBe(true)
  // The ticks left behind are the answer; the first question has none, so it comes up.
  expect(press(q, "1")).toBe("stay")
  expect(q.index).toBe(0)
  expect(press(q, "1")).toBe("stay")
  expect(q.index).toBe(1)
  expect(press(q, "ArrowRight", "Enter")).toBe("submit")
  expect(q.answers).toEqual({ "Which provider?": "Stripe", "Which countries?": "France" })
  // Neither end is left, and `Cancel` dismisses.
  press(q, "ArrowRight")
  expect(q.reviewing()).toBe(true)
  expect(press(q, "2")).toBe("cancel")
})

test("Other opens to write in, Esc closes only that, and the words are the answer", () => {
  const q = asked([PROVIDER])
  expect(press(q, "3")).toBe("stay")
  expect(q.typing).toBe("")
  // The box has the other keys: none of them answers.
  for (const key of ["1", "Enter", "ArrowDown", "ArrowRight", " "]) expect(questionKey(q, key)).toBeUndefined()
  expect(q.answers).toEqual({})
  expect(press(q, "Escape")).toBe("stay")
  expect(q.typing).toBeUndefined()
  press(q, "3")
  expect(write(q, "  Mollie ")).toBe("submit")
  expect(q.answers).toEqual({ "Which provider?": "Mollie" })
  expect(press(q, "Escape")).toBe("cancel")
})

test("a multi-select sends its ticks, then the user's own words", () => {
  const q = asked([COUNTRIES])
  press(q, "2", "4")
  expect(write(q, "Italy")).toBe("submit")
  expect(q.answers).toEqual({ "Which countries?": "France, Italy" })
})

test("cut questions have no Other, by number, by arrow or by click", () => {
  const q = asked([PROVIDER], true)
  expect(questionKey(q, "3")).toBeUndefined()
  press(q, "ArrowDown", "ArrowDown", "ArrowDown")
  expect(q.cursor).toBe(1)
  expect(pick(q, 2)).toBe("stay")
  expect(q.typing).toBeUndefined()
  expect(keysOf(q)[0]).toEqual(["1-2", "choose"])
})

test("a key that is not the card's is left alone", () => {
  const q = asked([PROVIDER])
  for (const key of ["4", "9", "0", "y", "n", "e", "Tab", "PageDown", "a"]) expect(questionKey(q, key)).toBeUndefined()
  expect(q.answers).toEqual({})
})

test("the steps say which question shows and which have an answer; one question has none", () => {
  expect(stepsOf(asked([PROVIDER]))).toEqual([])
  const q = asked([PROVIDER, ask("And then?", ["Yes"])])
  press(q, "1")
  expect(stepsOf(q)).toEqual([
    { name: "Provider", now: false, answered: true },
    { name: "Question 2", now: true, answered: false },
    { name: "Submit", now: false, answered: false },
  ])
  press(q, "1")
  expect(stepsOf(q).map((step) => step.now)).toEqual([false, false, true])
  expect(nameOf(q, 1)).toBe("Question 2")
})

test("the foot names the keys that count now", () => {
  const said = (q: Questions) => keysOf(q).map((key) => key.join(" "))
  expect(said(asked([PROVIDER]))).toEqual(["1-3 choose", "esc cancel"])
  expect(said(asked([COUNTRIES]))).toEqual(["1-4 tick", "enter send", "esc cancel"])
  const q = asked([PROVIDER, COUNTRIES])
  expect(said(q)).toEqual(["1-3 choose", "← → other questions", "esc cancel"])
  press(q, "3")
  expect(said(q)).toEqual(["enter save", "esc back"])
  press(q, "Escape", "ArrowRight", "ArrowRight")
  expect(said(q)).toEqual(["← back to the questions", "esc cancel"])
  // Only nine options have a number of one key.
  expect(said(asked([ask("Which?", Array.from({ length: 12 }, (_, i) => `${i}`))]))[0]).toBe("1-9 choose")
})

test("own words are one line, without controls", () => {
  expect(ownWords("one\r\ntwo\nthree\rfour")).toBe("one two three four")
  expect(ownWords("a\u001bb\tc")).toBe("abc")
  expect(ownWords("héllo ✓")).toBe("héllo ✓")
})
