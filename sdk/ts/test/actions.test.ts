import { expect, test } from "bun:test"

import { ACTIONS, type ActionId, actionCapability, availableActions, bindKeys, isActionId } from "../src/client/actions"
import { Capabilities } from "../src/client/caps"
import { CAPABILITIES } from "../src/gen/capabilities"

// Ids come from the generated registry; the tests never assert its contents.
const ids = Object.keys(ACTIONS) as ActionId[]
const madeUp = "no_such_service.no_such_action"

function anId(): ActionId {
  const id = ids[0]
  if (id === undefined) throw new Error("the generated action registry is empty")
  return id
}

function twoIds(): [ActionId, ActionId] {
  const [a, b] = ids
  if (a === undefined || b === undefined) throw new Error("the generated action registry has fewer than 2 ids")
  return [a, b]
}

test.each([
  ["a registry id", () => anId(), true],
  ["a made-up id", () => madeUp, false],
  ["an Object prototype name", () => "toString", false],
])("isActionId on %s", (_name, id, want) => {
  expect(isActionId(id())).toBe(want)
})

test("availableActions keeps every action when the server lists every capability", () => {
  expect(availableActions(Capabilities.from(CAPABILITIES))).toEqual(ids)
})

test("availableActions hides an action whose capability the server did not list", () => {
  const id = anId()
  const cap = actionCapability(id)
  expect(cap).not.toBeNull()
  const listed = Capabilities.from(CAPABILITIES.filter((c) => c !== cap))
  expect(availableActions(listed)).not.toContain(id)
})

test("bindKeys maps each key to its action", () => {
  const [a, b] = twoIds()
  const { byKey } = bindKeys({ [a]: ["x"], [b]: ["y"] } as Partial<Record<ActionId, string[]>>)
  expect([...byKey]).toEqual([
    ["x", a],
    ["y", b],
  ])
})

test("bindKeys reports ids it does not know instead of throwing", () => {
  const id = anId()
  const { byKey, unknown } = bindKeys({ [madeUp]: ["b"], [id]: ["c"] } as Partial<Record<ActionId, string[]>>)
  expect(unknown).toEqual([madeUp])
  expect(byKey.has("b")).toBe(false)
})

test("two keys bound to one action both map to it", () => {
  const id = anId()
  const { byKey, conflicts } = bindKeys({ [id]: ["ctrl+c", "esc"] } as Partial<Record<ActionId, string[]>>)
  expect(byKey.get("ctrl+c")).toBe(id)
  expect(byKey.get("esc")).toBe(id)
  expect(conflicts).toEqual([])
})

test("a key bound to two actions keeps the first and reports the conflict", () => {
  const [a, b] = twoIds()
  const { byKey, conflicts } = bindKeys({ [a]: ["ctrl+k"], [b]: ["ctrl+k"] } as Partial<Record<ActionId, string[]>>)
  expect(byKey.get("ctrl+k")).toBe(a)
  expect(conflicts).toEqual([{ key: "ctrl+k", kept: a, dropped: b }])
})
