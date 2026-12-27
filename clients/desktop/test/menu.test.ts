// A button's menu: how its keys move and where it goes; and what stands
// beside the mode.

import { expect, test } from "bun:test"

import { MODES, type ModeChange, type Refusal } from "../src/state/asks"
import { type Box, menuStep, placed } from "../src/ui/menus"
import { MODE_MEANS, modeSays } from "../src/ui/says"
import { modeName } from "../src/view/words"

const LABELS = MODES.map(modeName)

test("the arrows go round, Home and End to the ends", () => {
  expect(LABELS).toEqual(["default", "plan mode", "accept edits", "auto mode"])
  expect(menuStep("ArrowDown", 0, LABELS)).toBe(1)
  expect(menuStep("ArrowDown", 3, LABELS)).toBe(0)
  expect(menuStep("ArrowUp", 0, LABELS)).toBe(3)
  expect(menuStep("ArrowUp", 2, LABELS)).toBe(1)
  expect(menuStep("Home", 2, LABELS)).toBe(0)
  expect(menuStep("End", 0, LABELS)).toBe(3)
})

test("with the focus on no row, down is the first and up the last", () => {
  expect(menuStep("ArrowDown", -1, LABELS)).toBe(0)
  expect(menuStep("ArrowUp", -1, LABELS)).toBe(3)
  expect(menuStep("a", -1, LABELS)).toBe(2)
})

test("a letter goes to the next row that begins with it, and no other key is the menu's", () => {
  expect(menuStep("a", 0, LABELS)).toBe(2)
  expect(menuStep("A", 2, LABELS)).toBe(3)
  expect(menuStep("a", 3, LABELS)).toBe(2)
  // The only one: it stays.
  expect(menuStep("p", 1, LABELS)).toBe(1)
  for (const key of ["x", " ", "1", "Enter", "Escape", "Tab", "F5", "ArrowLeft"]) expect(menuStep(key, 0, LABELS)).toBeUndefined()
  expect(menuStep("ArrowDown", -1, [])).toBeUndefined()
})

const box = (left: number, top: number, width: number, height: number): Box => ({ left, top, right: left + width, bottom: top + height })
const MENU = { width: 340, height: 230 }

test("the menu goes over its button, its words where the button's begin", () => {
  expect(placed(box(326, 870, 50, 18), MENU, box(288, 0, 1152, 900))).toEqual({ left: -17, side: "above", height: 856 })
})

test("it stays inside the window: 640 by 400, at either side, and one narrower than it", () => {
  const room = box(0, 0, 640, 400)
  const foot = placed(box(38, 374, 50, 18), MENU, room)
  expect(foot).toEqual({ left: -17, side: "above", height: 360 })
  expect(4 + placed(box(4, 374, 50, 18), MENU, room).left).toBe(8)
  // At the right edge it ends 8px before it.
  expect(600 + placed(box(600, 374, 30, 18), MENU, room).left + MENU.width).toBe(632)
  expect(100 + placed(box(100, 374, 30, 18), MENU, box(0, 0, 300, 400)).left).toBe(8)
})

test("at the top it goes under its button; where it fits on neither side, it scrolls on the wider", () => {
  const room = box(0, 0, 640, 400)
  expect(placed(box(300, 10, 50, 18), MENU, room)).toMatchObject({ side: "below", height: 358 })
  expect(placed(box(300, 120, 50, 18), { width: 340, height: 900 }, room)).toMatchObject({ side: "below", height: 248 })
  expect(placed(box(300, 280, 50, 18), { width: 340, height: 900 }, room)).toMatchObject({ side: "above", height: 266 })
  expect(placed(box(0, 5, 50, 18), MENU, box(0, 0, 100, 20)).height).toBe(0)
})

test("each mode says what it means, and the one without approvals is not among them", () => {
  expect(Object.keys(MODE_MEANS)).toEqual([...MODES])
  expect(MODES as readonly string[]).not.toContain("bypassPermissions")
})

test("beside the mode: the dialog while it is up, then quietly why nothing changed", () => {
  const no = (kind: Refusal["kind"]): ModeChange => ({ to: "auto", stage: "open", said: { kind, text: "the state's words" } })
  expect(modeSays({ stage: "open" })).toBe("")
  expect(modeSays({ to: "plan", stage: "sending" })).toBe("")
  expect(modeSays({ to: "auto", stage: "dialog" })).toBe("Answer in the system's dialog")
  expect(modeSays(no("declined"))).toBe("You said no: the mode stays as it is.")
  expect(modeSays(no("early"))).toContain("too soon")
  expect(modeSays(no("gone"))).toContain("thread is closed")
  expect(modeSays(no("link"))).toContain("No connection")
  for (const kind of ["busy", "refused", "large"] as const) expect(modeSays(no(kind))).toBe("the state's words")
})
