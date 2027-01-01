import { expect, test } from "bun:test"

import { Catalog } from "../src/client/catalog"
import { OptionPick, type PickCatalog, type PickRequest, type PickTarget, pickTargetFor } from "../src/client/pick"
import { H7Error } from "../src/errors"
import { apply, CATALOG, choiceOption, model, modelAt, newReplica, provider, selection, set, THREAD } from "./support/catalog"

/** Two providers that both offer "m1", a thread on b/m1 with effort high, and a theme setting. */
function setup() {
  const replica = newReplica()
  const catalog = new Catalog(replica)
  apply(replica, [
    ...provider("a", { order: 1 }),
    ...provider("b", { order: 2 }),
    ...model("a", "m1", { order: 1 }),
    ...model("b", "m1", { order: 1, options: [choiceOption("effort", ["low", "high", "max"])] }),
    ...selection("b", "m1", { effort: "high" }),
    set(CATALOG, "Catalog", "settings", [choiceOption("theme", ["dark", "light"], { value: "dark" })]),
  ])
  return { replica, catalog }
}

const EFFORT: PickTarget = { kind: "option", thread: THREAD, id: "effort" }
const THEME: PickTarget = { kind: "setting", id: "theme" }
const MODEL: PickTarget = { kind: "model", thread: THREAD }

test.each([
  ["actions.pick_effort", "effort", ["low", "high", "max"]],
  ["actions.pick_model", "", [modelAt("a", "m1"), modelAt("b", "m1")]],
] as const)("the pick action %s opens the server's picker for the thread", (action, title, values) => {
  const { catalog } = setup()
  const target = pickTargetFor(action, THREAD)
  const pick = target && OptionPick.open(catalog, target)
  expect([pick?.title, pick?.list.choices.map((c) => c.value)]).toEqual([title, [...values]])
})

test("a pick action opens nothing when the current model has no such option", () => {
  const { catalog } = setup()
  const target = pickTargetFor("actions.pick_mode", THREAD)
  expect(target && OptionPick.open(catalog, target)).toBeUndefined()
})

test.each(["actions.open_settings", "actions.send"] as const)("the action %s opens no picker", (action) => {
  expect(pickTargetFor(action, THREAD)).toBeUndefined()
})

/** A catalog that records each call and answers with `fail` when given. */
function recorder(fail?: H7Error) {
  const calls: PickRequest[] = []
  const catalog: PickCatalog = {
    select: async (request) => {
      calls.push({ method: "select", request })
      if (fail) throw fail
      return {} as Awaited<ReturnType<PickCatalog["select"]>>
    },
    set: async (request) => {
      calls.push({ method: "set", request })
      if (fail) throw fail
      return {} as Awaited<ReturnType<PickCatalog["set"]>>
    },
  }
  return { calls, catalog }
}

test("a pick sends the call its target means", async () => {
  const { catalog } = setup()
  const cases: { name: string; target: PickTarget; value: string; want: PickRequest }[] = [
    { name: "thread option", target: EFFORT, value: "max", want: { method: "select", request: { thread: THREAD, options: { effort: "max" } } } },
    { name: "setting", target: THEME, value: "light", want: { method: "set", request: { id: "theme", value: "light" } } },
    { name: "model", target: MODEL, value: modelAt("a", "m1"), want: { method: "select", request: { thread: THREAD, provider: "a", model: "m1" } } },
    { name: "model of the agent in use", target: MODEL, value: modelAt("b", "m1"), want: { method: "select", request: { thread: THREAD, provider: "b", model: "m1", keepLogin: true } } },
  ]
  for (const c of cases) {
    const { calls, catalog: server } = recorder()
    const result = await OptionPick.open(catalog, c.target)?.send(c.value, server)
    expect([c.name, result, calls]).toEqual([c.name, { ok: true }, [c.want]])
  }
})

test("the picker starts on the value in use", () => {
  const { catalog } = setup()
  const cases: { name: string; target: PickTarget; want: string }[] = [
    { name: "thread option", target: EFFORT, want: "high" },
    { name: "setting", target: THEME, want: "dark" },
    { name: "model", target: MODEL, want: modelAt("b", "m1") },
  ]
  for (const c of cases) {
    const pick = OptionPick.open(catalog, c.target)
    expect([c.name, pick?.current, pick?.list.highlighted()?.value]).toEqual([c.name, c.want, c.want])
  }
})

test("a value that is not a listed model sends nothing", async () => {
  const { catalog } = setup()
  const { calls, catalog: server } = recorder()
  expect(await OptionPick.open(catalog, MODEL)?.send(modelAt("gone", "m1"), server)).toBeUndefined()
  expect(calls).toEqual([])
})

test("a model of a disabled provider is refused with the provider's reason", () => {
  const { replica, catalog } = setup()
  apply(replica, provider("a", { order: 1, enabled: false, reason: "Not signed in" }))
  const pick = OptionPick.open(catalog, MODEL)
  pick?.list.moveBy(-1)
  expect(pick?.list.enter()).toEqual({ kind: "refused", reason: "Not signed in" })
})

test("a refused call gives the server's error unchanged", async () => {
  const { catalog } = setup()
  const error = new H7Error("h7/catalog_disabled", "effort is fixed for this model", { next: "pick another model" })
  const { catalog: server } = recorder(error)
  expect(await OptionPick.open(catalog, EFFORT)?.send("max", server)).toEqual({ ok: false, error })
})

test("after the server's new list, a choice it removed cannot be picked", () => {
  const { replica, catalog } = setup()
  const pick = OptionPick.open(catalog, EFFORT)
  pick?.list.moveBy(1)
  expect(pick?.list.highlighted()?.value).toBe("max")
  apply(replica, model("b", "m1", { order: 1, options: [choiceOption("effort", ["low", "high"])] }))
  const next = pick?.rebuilt(catalog)
  expect(next?.list.choices.map((c) => c.value)).toEqual(["low", "high"])
  expect(next?.list.enter()).toEqual({ kind: "chosen", id: "effort", value: "low" })
})

test("after the server's new list, the value in use and the reason are the new ones", () => {
  const { replica, catalog } = setup()
  const pick = OptionPick.open(catalog, THEME)
  apply(replica, [set(CATALOG, "Catalog", "settings", [choiceOption("theme", ["dark", "light"], { value: "light", enabled: false, reason: "Set by the admin" })])])
  const next = pick?.rebuilt(catalog)
  expect([next?.current, next?.reason, next?.list.enter()]).toEqual(["light", "Set by the admin", { kind: "refused", reason: "Set by the admin" }])
})

test("after the server's new list, a picker whose option is gone gives nothing", () => {
  const { replica, catalog } = setup()
  const pick = OptionPick.open(catalog, THEME)
  apply(replica, [set(CATALOG, "Catalog", "settings", [])])
  expect(pick?.rebuilt(catalog)).toBeUndefined()
})
