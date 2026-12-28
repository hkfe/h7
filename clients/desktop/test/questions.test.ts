// Answering questions one at a time: the TUI's tests
// (clients/tui/test/picker.test.ts), without what draws them, and those of
// what is not as there: looking back, and leaving `Other` with a click.

import { expect, test } from "bun:test"

import { Questions } from "../src/state/questions"

const options = ["A", "B", "C"].map((label) => ({ label, description: "" }))
const one = { question: "One?", header: "H", multi_select: false, options }
const many = { question: "Many?", header: "H", multi_select: true, options }
const where = { question: "Where?", header: "Location", multi_select: false, options: [{ label: "here", description: "" }] }

test("single and multi-select answers, then the review", () => {
  const q = new Questions("r", [one, many])
  q.moveBy(1)
  expect(q.choose()).toBe("stay")
  q.toggle()
  q.moveBy(2)
  q.toggle()
  expect(q.choose()).toBe("stay")
  expect(q.reviewing()).toBe(true)
  expect(q.answers).toEqual({ "One?": "B", "Many?": "A, C" })
  // Back to change one, then on to the review again.
  q.go(-1)
  expect(q.index).toBe(1)
  q.go(1)
  q.moveBy(1)
  expect(q.choose()).toBe("cancel")
  q.moveBy(-1)
  expect(q.choose()).toBe("submit")
})

test("Other takes a typed answer; one question goes at once", () => {
  const q = new Questions("r", [where])
  q.moveBy(5)
  expect(q.cursor).toBe(1)
  expect(q.choose()).toBe("stay")
  expect(q.typing).toBe("")
  for (const c of "only $X") q.type(c)
  q.type("backspace")
  expect(q.typing).toBe("only $")
  expect(q.type("escape")).toBe("stay")
  expect(q.typing).toBeUndefined()
  q.choose()
  expect(q.typing).toBe("")
  for (const c of "there") q.type(c)
  expect(q.type("enter")).toBe("submit")
  expect(q.answers).toEqual({ "Where?": "there" })
})

test("nothing but spaces in Other is no answer", () => {
  const q = new Questions("r", [where])
  q.moveBy(1)
  q.choose()
  q.typing = "  "
  expect(q.type("enter")).toBe("stay")
  expect(q.answers).toEqual({})
  // With no box open, a key does nothing.
  expect(q.type("enter")).toBe("stay")
})

test("what was typed into Other is there again when it is opened again", () => {
  const q = new Questions("r", [where, one])
  q.moveBy(1)
  q.choose()
  q.typing = " there "
  q.type("enter")
  expect(q.index).toBe(1)
  q.go(-1)
  expect(q.typed(0)).toBe("there")
  q.moveBy(1)
  q.choose()
  expect(q.typing).toBe("there")
})

// What is typed into a cut question's `Other` would answer the cut text.
test("a cut question has no Other", () => {
  const q = new Questions("r", [where], true)
  expect(q.choices()).toBe(1)
  q.moveBy(5)
  expect(q.cursor).toBe(0)
  expect(q.choose()).toBe("submit")
  expect(q.typing).toBeUndefined()
  expect(q.answers).toEqual({ "Where?": "here" })
})

test("ticks survive a move, count as the answer, and the review needs every answer", () => {
  const q = new Questions("r", [many, one])
  q.moveBy(1)
  q.toggle()
  // Back on the first step does not move, so it keeps the ticks.
  q.go(-1)
  expect([...q.ticked]).toEqual([1])
  // Moving on keeps the ticks as the answer; back again shows them.
  q.go(1)
  expect(q.answers).toEqual({ "Many?": "B" })
  q.go(-1)
  expect([...q.ticked]).toEqual([1])
  // Past the second question to the review: Submit goes to it instead.
  q.go(1)
  q.go(1)
  expect(q.reviewing()).toBe(true)
  expect(q.choose()).toBe("stay")
  expect(q.index).toBe(1)
  q.moveBy(2)
  expect(q.choose()).toBe("stay")
  expect(q.choose()).toBe("submit")
  expect(q.answers).toEqual({ "Many?": "B", "One?": "C" })
})

test("a single multi-select question keeps its ticks when there is nowhere to go", () => {
  const q = new Questions("r", [many])
  q.moveBy(1)
  q.toggle()
  q.moveBy(-1)
  q.go(1)
  expect(q.choose()).toBe("submit")
  expect(q.answers).toEqual({ "Many?": "B" })
})

test("a multi-select with nothing ticked takes the highlighted option", () => {
  const q = new Questions("r", [many])
  q.moveBy(1)
  q.toggle()
  q.toggle()
  expect(q.choose()).toBe("submit")
  expect(q.answers).toEqual({ "Many?": "B" })
})

test("a multi-select answer typed into Other keeps the ticked options", () => {
  const q = new Questions("r", [many])
  q.toggle()
  q.moveBy(2)
  q.toggle()
  q.moveBy(1)
  expect(q.choose()).toBe("stay")
  for (const c of "D") q.type(c)
  expect(q.type("enter")).toBe("submit")
  expect(q.answers).toEqual({ "Many?": "A, C, D" })
})

test("looking back at a multi-select changes nothing of its answer", () => {
  const q = new Questions("r", [many, one])
  q.toggle()
  q.moveBy(9)
  q.choose()
  q.typing = "foo"
  q.type("enter")
  expect(q.answers).toEqual({ "Many?": "A, foo" })
  q.go(-1)
  q.go(1)
  expect(q.answers).toEqual({ "Many?": "A, foo" })
  // Enter on it, in place of the step.
  q.go(-1)
  expect(q.choose()).toBe("stay")
  expect(q.answers).toEqual({ "Many?": "A, foo" })
  // Other ticks, the same words.
  q.go(-1)
  q.toggle()
  q.moveBy(1)
  q.toggle()
  q.go(1)
  expect(q.answers).toEqual({ "Many?": "B, foo" })
})

test("a multi-select with every tick taken back has no answer", () => {
  const q = new Questions("r", [many, one])
  q.toggle()
  q.go(1)
  q.go(-1)
  q.toggle()
  q.go(1)
  expect(q.answered(0)).toBe(false)
  // The one Enter took is ticked, so that a look back keeps it.
  q.go(-1)
  q.choose()
  q.go(-1)
  expect([...q.ticked]).toEqual([0])
  q.go(1)
  expect(q.answers).toEqual({ "Many?": "A" })
})

test("Other emptied is no answer any more", () => {
  const empty = (q: Questions) => {
    q.go(-1)
    q.moveBy(9)
    q.choose()
    q.typing = " "
    expect(q.type("enter")).toBe("stay")
    expect(q.typed(0)).toBeUndefined()
  }
  for (const first of [many, where]) {
    const q = new Questions("r", [first, one])
    q.moveBy(9)
    q.choose()
    q.typing = "foo"
    q.type("enter")
    expect(q.answered(0)).toBe(true)
    empty(q)
    expect(q.answered(0)).toBe(false)
  }
})

test("a step pressed while Other is open keeps what was typed, for that question only", () => {
  const q = new Questions("r", [where, one])
  q.moveBy(1)
  q.choose()
  q.typing = "long answer"
  q.go(1)
  // The next question has no box open, and no answer.
  expect(q.typing).toBeUndefined()
  expect(q.answers).toEqual({})
  q.go(-1)
  expect(q.typing).toBe("long answer")
  expect(q.cursor).toBe(1)
  // Esc lets go of it, as in the TUI.
  q.type("escape")
  q.go(1)
  q.go(-1)
  expect(q.typing).toBeUndefined()
  q.moveBy(1)
  q.choose()
  expect(q.typing).toBe("")
})

test("a question may be called anything, also what every object has", () => {
  for (const name of ["constructor", "toString", "__proto__"]) {
    const q = new Questions("r", [one, { ...one, question: name }])
    q.choose()
    expect(q.answered(1)).toBe(false)
    expect(q.answers[name]).toBeUndefined()
    q.go(1)
    expect(q.choose()).toBe("stay")
    expect(q.index).toBe(1)
    q.choose()
    expect(q.choose()).toBe("submit")
    // As ./asks.ts sends them.
    expect(JSON.stringify({ ...q.answers })).toBe(`{"One?":"A","${name}":"A"}`)
  }
})
