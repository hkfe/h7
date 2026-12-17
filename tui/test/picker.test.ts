import { expect, test } from "bun:test"

import type { Chat } from "../src/protocol"
import { ago, chatPicker } from "../src/state/picker"
import { Questions } from "../src/state/questions"

const chat = (id: string, title: string): Chat => ({ id, title, cwd: "/work/demo", updated_at: Date.now(), pinned: false })

test("typing filters and resets the selection", () => {
  const picker = chatPicker([chat("a1", "Fix login"), chat("b2", "Plan release"), chat("c3", "Login page")])
  picker.moveBy(2)
  expect(picker.chosen()?.id).toBe("c3")
  picker.moveBy(5)
  expect(picker.chosen()?.id).toBe("c3")
  for (const c of "login") picker.typeChar(c)
  expect(picker.visible().map((c) => c.id)).toEqual(["a1", "c3"])
  expect(picker.chosen()?.id).toBe("a1")
  expect(picker.chosenIndex()).toBe(0)
  picker.backspace()
  expect(picker.filter).toBe("logi")
})

test("a chat's H7 name replaces its title in the filter", () => {
  const picker = chatPicker([{ ...chat("a1", "Fix login"), name: "Mine" }])
  picker.typeChar("m")
  expect(picker.visible().length).toBe(1)
})

test("ages are short words", () => {
  const now = Date.now()
  expect(ago(now - 20_000, now)).toBe("now")
  expect(ago(now - 300_000, now)).toBe("5m")
  expect(ago(now - 7_200_000, now)).toBe("2h")
  expect(ago(now - 100_000_000, now)).toBe("yesterday")
  expect(ago(now - 200_000_000, now)).toBe("2d")
  expect(ago(now - 30 * 86_400_000, now)).toBe("4w")
})

test("single and multi-select answers, then the review", () => {
  const options = ["A", "B", "C"].map((label) => ({ label, description: "" }))
  const q = new Questions("r", [
    { question: "One?", header: "H", multi_select: false, options },
    { question: "Many?", header: "H", multi_select: true, options },
  ])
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
  const q = new Questions("r", [{ question: "Where?", header: "Location", multi_select: false, options: [{ label: "here", description: "" }] }])
  q.moveBy(5)
  expect(q.cursor).toBe(1)
  expect(q.choose()).toBe("stay")
  expect(q.typing).toBe("")
  for (const c of "only $X") q.type(c)
  q.type("backspace")
  expect(q.type("escape")).toBe("stay")
  expect(q.typing).toBeUndefined()
  q.choose()
  expect(q.typing).toBe("")
  for (const c of "there") q.type(c)
  expect(q.type("enter")).toBe("submit")
  expect(q.answers).toEqual({ "Where?": "there" })
})

// T4a-8: what is typed into a cut question's `Other` would answer the cut
// text; cut questions offer their options and Esc only.
test("a cut question has no Other", () => {
  const q = new Questions("r", [{ question: "Where?", header: "Location", multi_select: false, options: [{ label: "here", description: "" }] }], true)
  expect(q.choices()).toBe(1)
  q.moveBy(5)
  expect(q.cursor).toBe(0)
  expect(q.choose()).toBe("submit")
  expect(q.typing).toBeUndefined()
  expect(q.answers).toEqual({ "Where?": "here" })
})
