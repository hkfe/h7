// Which keys answer a card, and what they do to an approval.

import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import { type Approval, approvalOptions } from "../src/state/cards"
import { APPROVAL_KEYS, approvalKey, boxEnter, type CardPress, type Focus, judge } from "../src/ui/answering"

const press = (key: string, more: Partial<CardPress> = {}): CardPress => ({ key, ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, isComposing: false, repeat: false, keyCode: 0, ...more })
const open = (key: string, focus: Focus, more: Partial<CardPress> = {}) => judge(press(key, more), focus, false, APPROVAL_KEYS)
const guarded = (key: string, focus: Focus) => judge(press(key), focus, true, APPROVAL_KEYS)

const bash: Approval = { kind: "approval", requestId: "r", tool: "Bash", input: { command: "ls" }, always: "Bash(ls:*)", scopes: ["session", "folder", "global"] }
const options = approvalOptions(bash)
const act = (key: string, choice = 0, editable = true) => approvalKey(key, { shows: "options", choice }, options, editable)

test("in the card, or with the focus nowhere, every key is the card's", () => {
  for (const focus of ["card", "none", "button"] as const) for (const key of ["1", "9", "y", "n", "e", "x", "Escape", "ArrowUp", "ArrowDown"]) expect(open(key, focus)).toBe("take")
  for (const focus of ["card", "none"] as const) expect(open("Enter", focus)).toBe("take")
})

test("a button that has the focus is pressed by Enter and Space itself", () => {
  expect(open("Enter", "button")).toBe("leave")
  expect(open(" ", "button")).toBe("leave")
})

test("the transcript keeps Enter, Esc and the keys that scroll it", () => {
  for (const key of ["1", "y", "n", "e"]) expect(open(key, "transcript")).toBe("take")
  for (const key of ["Enter", "Escape", "ArrowUp", "ArrowDown", " ", "x"]) expect(open(key, "transcript")).toBe("leave")
})

test("what is asked scrolls with its own keys, and the others still answer", () => {
  for (const key of ["ArrowUp", "ArrowDown", " "]) expect(open(key, "text")).toBe("leave")
  for (const key of ["1", "y", "Enter", "Escape"]) expect(open(key, "text")).toBe("take")
})

test("a button elsewhere keeps the keys that press it, and the card's numbers and letters still answer", () => {
  for (const key of ["1", "y", "n", "e"]) expect(open(key, "beside")).toBe("take")
  for (const key of ["Enter", "Escape", " ", "ArrowDown", "x"]) expect(open(key, "beside")).toBe("leave")
})

test("a key typed into a field elsewhere never answers, and starts the wait again", () => {
  for (const key of ["1", "y", " ", "Backspace"]) expect(open(key, "writing")).toBe("typed")
  for (const key of ["Enter", "Escape", "ArrowUp"]) expect(open(key, "writing")).toBe("leave")
  expect(open("a", "writing", { isComposing: true })).toBe("typed")
  expect(open("c", "writing", { ctrlKey: true })).toBe("leave")
})

test("a field of the card hands on only Esc, and not the one that ends a composition", () => {
  expect(open("Escape", "field")).toBe("take")
  for (const key of ["1", "y", "Enter", "ArrowUp"]) expect(open(key, "field")).toBe("leave")
  expect(open("Escape", "field", { isComposing: true })).toBe("leave")
  expect(open("Escape", "field", { keyCode: 229 })).toBe("leave")
})

test("elsewhere, and with ctrl, alt or cmd, no key answers", () => {
  for (const key of ["1", "y", "Enter", "Escape"]) {
    expect(open(key, "elsewhere")).toBe("leave")
    for (const held of ["ctrlKey", "altKey", "metaKey"] as const) expect(open(key, "card", { [held]: true })).toBe("leave")
  }
})

test("a key held down since before the card came answers nothing, on a button of it either", () => {
  for (const focus of ["none", "card", "button"] as const) for (const key of ["Enter", " ", "y", "1"]) expect(open(key, focus, { repeat: true })).toBe("drop")
  expect(open("ArrowDown", "card", { repeat: true })).toBe("take")
})

test("while it is guarded only the arrows count; an answer key is lost, any other character waits again", () => {
  for (const key of ["1", "9", "y", "n", "e", "Enter", "Escape"]) expect(guarded(key, "none")).toBe("leave")
  for (const key of ["x", " ", "Y", "0", "Backspace"]) expect(guarded(key, "none")).toBe("typed")
  for (const key of ["ArrowUp", "ArrowDown"]) expect(guarded(key, "none")).toBe("take")
  // A question answers to other characters.
  expect(judge(press("y"), "none", true, /^[1-9 ]$/)).toBe("typed")
  expect(judge(press(" "), "none", true, /^[1-9 ]$/)).toBe("leave")
})

test("a number is its option, y the first, n and Esc the last, Enter the highlighted one", () => {
  expect(options).toHaveLength(5)
  for (let n = 1; n <= 5; n++) expect(act(String(n))).toEqual({ do: "choose", at: n - 1 })
  for (const key of ["6", "9"]) expect(act(key)).toEqual({ do: "nothing" })
  expect(act("y", 3)).toEqual({ do: "choose", at: 0 })
  expect(act("n")).toEqual({ do: "choose", at: 4 })
  expect(act("Escape")).toEqual({ do: "choose", at: 4 })
  expect(act("Enter", 2)).toEqual({ do: "choose", at: 2 })
  for (const key of ["0", "x", "Y", " ", "Tab"]) expect(act(key)).toBeUndefined()
})

test("the arrows stop at both ends", () => {
  expect(act("ArrowUp", 0)).toEqual({ do: "move", at: 0 })
  expect(act("ArrowDown", 0)).toEqual({ do: "move", at: 1 })
  expect(act("ArrowDown", 4)).toEqual({ do: "move", at: 4 })
})

test("e opens the input, and does nothing to one that cannot be edited", () => {
  expect(act("e")).toEqual({ do: "edit" })
  expect(act("e", 0, false)).toEqual({ do: "nothing" })
})

test("with a box open only Esc is the card's: no number or letter answers beside it", () => {
  for (const shows of ["reason", "edit", "allow"] as const) {
    const key = (k: string) => approvalKey(k, { shows, choice: 1 }, options, true)
    expect(key("Escape")).toEqual({ do: "back" })
    for (const k of ["1", "y", "n", "e", "Enter", "ArrowDown"]) expect(key(k)).toBeUndefined()
  }
})

test("Enter sends a reason, shift+Enter is a line; in an edit it is the other way round, with ctrl or cmd", () => {
  expect(boxEnter(press("Enter"), false)).toBe("send")
  expect(boxEnter(press("Enter", { shiftKey: true }), false)).toBe("line")
  expect(boxEnter(press("Enter"), true)).toBe("line")
  for (const held of ["ctrlKey", "metaKey"] as const) for (const long of [true, false]) expect(boxEnter(press("Enter", { [held]: true }), long)).toBe("send")
  expect(boxEnter(press("a"), false)).toBeUndefined()
})

test("the Enter that opened a box, still held down, and the one that ends a composition send nothing", () => {
  expect(boxEnter(press("Enter", { repeat: true }), false)).toBe("nothing")
  expect(boxEnter(press("Enter", { repeat: true, ctrlKey: true }), true)).toBe("nothing")
  expect(boxEnter(press("Enter", { isComposing: true }), false)).toBeUndefined()
  expect(boxEnter(press("Enter", { keyCode: 229 }), false)).toBeUndefined()
})

test("the rows of a card restyle no answer of Claude's in the transcript, which has the same class", () => {
  const css = readFileSync(join(import.meta.dir, "../src/ui/approve.css"), "utf8")
  expect(css).toContain("button.answer {")
  expect(css.match(/(?<!button)\.answer(?![\w-])(?=[^*]*\{)/g)).toBeNull()
})
