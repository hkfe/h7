import { expect, test } from "bun:test"

import { type ClientWarning, Warnings } from "../src/client/warnings"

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
