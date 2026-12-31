import { expect, test } from "bun:test"

import { type ClientWarning, Warnings, WARNINGS_KEPT } from "../src/client/warnings"

function collect(w: Warnings): ClientWarning[] {
  const got: ClientWarning[] = []
  w.emitted.connect((x) => got.push(x))
  return got
}

const knob: ClientWarning = { kind: "unknown_option_kind", address: "catalog/settings", detail: "slider" }

test("the same warning raised twice fires once", () => {
  const w = new Warnings()
  const got = collect(w)
  w.warn(knob)
  w.warn({ ...knob })
  expect(got).toEqual([knob])
})

test("warnings that differ in kind, address or detail each fire", () => {
  const w = new Warnings()
  const got = collect(w)
  const distinct: ClientWarning[] = [
    knob,
    { ...knob, kind: "unknown_choice" },
    { ...knob, address: "catalog/commands" },
    { kind: knob.kind, detail: knob.detail },
    { ...knob, address: "" },
    { ...knob, detail: "dial" },
  ]
  for (const x of distinct) w.warn(x)
  expect(got).toEqual(distinct)
})

test("reset lets a warning that already fired fire again", () => {
  const w = new Warnings()
  const got = collect(w)
  w.warn(knob)
  w.reset()
  w.warn(knob)
  expect(got).toEqual([knob, knob])
})

test("a warning raised before anyone connects reaches a later subscriber once", () => {
  const w = new Warnings()
  w.warn(knob)
  const late: ClientWarning[] = []
  w.connect((x) => late.push(x))
  const next: ClientWarning = { kind: "unknown_node", address: "catalog/providers/x", detail: "gauge" }
  w.warn(knob)
  w.warn(next)
  expect(late).toEqual([knob, next])
  expect(w.current()).toEqual([knob, next])
})

test("reset clears the warnings kept for later subscribers", () => {
  const w = new Warnings()
  w.warn(knob)
  w.reset()
  const late: ClientWarning[] = []
  w.connect((x) => late.push(x))
  expect(late).toEqual([])
  expect(w.current()).toEqual([])
})

test("a warning goes on to the sink once, even after a reset raises it again", () => {
  const sink = new Warnings()
  const got = collect(sink)
  const w = new Warnings(sink)
  w.warn(knob)
  w.reset()
  w.warn(knob)
  expect(got).toEqual([knob])
})

test("a warning about a node under plugin/<name> names the plugin", () => {
  const w = new Warnings()
  const mount = "h7://you/laptop/plugin/git%20tools/ui/status"
  w.warn({ kind: "unknown_ui_component", address: mount, detail: "map" })
  w.warn({ kind: "bad_value", address: "h7://you/laptop/plugin/usage", detail: "UiNode" })
  w.warn({ kind: "unknown_ui_slot", address: mount, detail: "dock", plugin: "other" })
  expect(w.current().map((x) => x.plugin)).toEqual(["git tools", "usage", "other"])
  // Not under a plugin: none.
  w.warn(knob)
  expect(w.current()[3]?.plugin).toBeUndefined()
})

test("a Warnings keeps at most WARNINGS_KEPT; the oldest is forgotten and can fire again", () => {
  const w = new Warnings()
  const got = collect(w)
  for (let i = 0; i <= WARNINGS_KEPT; i++) w.warn({ ...knob, detail: `k${i}` })
  expect(w.current().length).toBe(WARNINGS_KEPT)
  expect(w.current()[0]?.detail).toBe("k1")
  w.warn({ ...knob, detail: "k0" })
  expect(got.length).toBe(WARNINGS_KEPT + 2)
})
