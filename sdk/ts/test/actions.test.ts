import { expect, test } from "bun:test"

import { ACTIONS, type ActionId, actionInfo, bindKeys, isActionId } from "../src/client/actions"

// Any two ids from the generated registry; the tests never assert its contents.
const ids = Object.keys(ACTIONS) as ActionId[]
const [first, second] = ids as [ActionId, ActionId]
const madeUp = "no_such_service.no_such_action"

test("isActionId accepts a registry id and rejects a made-up one", () => {
  expect(isActionId(first)).toBe(true)
  expect(isActionId(madeUp)).toBe(false)
  expect(isActionId("toString")).toBe(false)
})

test("actionInfo carries the registry's label and help for the id", () => {
  const info = actionInfo(first)
  expect(info.id).toBe(first)
  expect(info.label).toBe(ACTIONS[first].label)
  expect(info.help).toBe(ACTIONS[first].doc)
})

test("bindKeys maps keys to their actions and reports unknown ids without throwing", () => {
  const map = { [first]: ["a"], [madeUp]: ["b"], [second]: ["c"] } as Partial<Record<ActionId, string[]>>
  const { byKey, unknown } = bindKeys(map)
  expect(byKey.get("a")).toBe(first)
  expect(byKey.get("c")).toBe(second)
  expect(byKey.has("b")).toBe(false)
  expect(unknown).toEqual([madeUp])
})

test("two keys bound to one action both map to it", () => {
  const { byKey, unknown } = bindKeys({ [first]: ["ctrl+c", "esc"] } as Partial<Record<ActionId, string[]>>)
  expect(byKey.get("ctrl+c")).toBe(first)
  expect(byKey.get("esc")).toBe(first)
  expect(unknown).toEqual([])
})
