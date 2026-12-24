// How changes are told, and what a page keeps when its thread opens again.

import { expect, test } from "bun:test"

import { MORE_ROWS, Page } from "../src/state/page"
import { Watch } from "../src/state/watch"
import { OPEN_ROWS } from "../src/view/tools"
import { Transcript } from "../src/view/transcript"

test("a watch tells every listener until it stops, also one that stops while told", () => {
  const watch = new Watch()
  watch.changed()
  const told: string[] = []
  const offA = watch.on(() => (told.push("a"), offA(), offB()))
  const offB = watch.on(() => told.push("b"))
  watch.on(() => told.push("c"))
  watch.changed()
  watch.changed()
  expect(told).toEqual(["a", "c", "c"])
})

test("a page opened again keeps the open rows and the place, and is its own from then on", () => {
  const old = new Page(new Transcript())
  old.toggle("tool:1")
  expect(old.rowsShown("tool:1")).toBe(OPEN_ROWS)
  old.showMore("tool:1")
  old.showMore("tool:1")
  old.place = { at: "block", key: "user:2", offset: 8 }
  const page = Page.after(old, new Transcript())
  expect(page.isOpen("tool:1")).toBe(true)
  expect(page.place).toEqual(old.place)
  expect([page.rowsShown("tool:1"), page.rowsShown("tool:2")]).toEqual([2 * MORE_ROWS, OPEN_ROWS])
  page.showMore("tool:1")
  expect(old.rowsShown("tool:1")).toBe(2 * MORE_ROWS)
  page.toggle("tool:1")
  expect([page.isOpen("tool:1"), old.isOpen("tool:1")]).toEqual([false, true])
})
