import { expect, test } from "bun:test"

import { decodeCommand, decodeOption } from "../src/client/option"
import type { Prop } from "../src/client/tolerant"
import { Warnings } from "../src/client/warnings"
import { OptionKind } from "../src/gen/pb/h7/svc/catalog_pb"
import { choiceOption, commandBytes, optionBytes } from "./support/catalog"

const AT = "h7://you/laptop/catalog/main"

test("an encoded Option decodes with every field as sent", () => {
  const w = new Warnings()
  const o = decodeOption(
    choiceOption("effort", ["low", "high"], { label: "Effort", help: "How hard it thinks", value: "high", default: "low", enabled: false, reason: "busy", source: "provider:codex" }),
    w,
    AT,
  )
  expect(o).toMatchObject({
    id: "effort",
    label: "Effort",
    help: "How hard it thinks",
    kind: OptionKind.CHOICE,
    value: "high",
    default: "low",
    enabled: false,
    reason: "busy",
    source: "provider:codex",
  })
  expect(o?.choices.map((c) => c.value)).toEqual(["low", "high"])
  expect(w.current()).toEqual([])
})

test("a dict-shaped Option reads the schema's field names and ignores unknown keys", () => {
  const w = new Warnings()
  const item: Prop = {
    id: "mode",
    label: "Mode",
    help: "",
    kind: "choice",
    choices: [{ value: "plan", label: "Plan", help: "Think first", extra: 1 }],
    default: "plan",
    enabled: true,
    source: "builtin",
    future_field: "x",
  }
  const o = decodeOption(item, w, AT)
  expect(o).toMatchObject({ id: "mode", label: "Mode", kind: OptionKind.CHOICE, default: "plan", enabled: true, source: "builtin" })
  expect(o?.value).toBeUndefined()
  expect(o?.reason).toBeUndefined()
  expect(o?.choices.map((c) => [c.value, c.label, c.help])).toEqual([["plan", "Plan", "Think first"]])
  expect(w.current()).toEqual([])
})

test("a kind given as a number or as an enum name is accepted", () => {
  const cases: [Prop, OptionKind][] = [
    [OptionKind.TOGGLE, OptionKind.TOGGLE],
    ["toggle", OptionKind.TOGGLE],
    ["TEXT", OptionKind.TEXT],
    ["OPTION_KIND_NUMBER", OptionKind.NUMBER],
    ["option_kind_choice", OptionKind.CHOICE],
  ]
  for (const [kind, want] of cases) {
    const w = new Warnings()
    expect(decodeOption({ id: "x", kind }, w, AT)?.kind).toBe(want)
    expect(w.current()).toEqual([])
  }
})

test("an unknown kind is kept as unknown and raises unknown_option_kind", () => {
  const cases: [string, Prop, string][] = [
    ["a dict with a new kind name", { id: "dial", label: "Dial", kind: "slider" }, "slider"],
    ["a dict with a new kind number", { id: "dial", label: "Dial", kind: 9 }, "9"],
    ["a dict with no kind", { id: "dial", label: "Dial" }, "(none)"],
    ["bytes with a new kind number", optionBytes({ id: "dial", label: "Dial", kind: 9 as OptionKind }), "9"],
    ["bytes with the unspecified kind", optionBytes({ id: "dial", label: "Dial" }), "OPTION_KIND_UNSPECIFIED"],
  ]
  for (const [name, item, detail] of cases) {
    const w = new Warnings()
    const o = decodeOption(item, w, AT)
    expect(o?.kind, name).toBe("unknown")
    expect(o?.id, name).toBe("dial")
    expect(o?.label, name).toBe("Dial")
    expect(w.current(), name).toEqual([{ kind: "unknown_option_kind", address: AT, detail }])
  }
})

test("a value not among the choices is kept and raises unknown_choice", () => {
  const w = new Warnings()
  const o = decodeOption(choiceOption("effort", ["low", "high"], { value: "max" }), w, AT)
  expect(o?.value).toBe("max")
  expect(w.current()).toEqual([{ kind: "unknown_choice", address: AT, detail: "effort=max" }])
})

test("an item that cannot be decoded is skipped with bad_value", () => {
  const cases: [string, Prop][] = [
    ["corrupt bytes", Uint8Array.of(0xff, 0xff, 0xff)],
    ["a string", "effort"],
    ["a number", 3],
    ["null", null],
    ["a list", []],
    ["a dict with no id", { label: "Effort" }],
  ]
  for (const [name, item] of cases) {
    const w = new Warnings()
    expect(decodeOption(item, w, AT), name).toBeUndefined()
    expect(w.current(), name).toEqual([{ kind: "bad_value", address: AT, detail: "Option" }])
  }
})

test("decoding never throws without a Warnings", () => {
  expect(decodeOption("nope")).toBeUndefined()
  expect(decodeOption({ id: "x", kind: "slider" })?.kind).toBe("unknown")
  expect(decodeCommand(Uint8Array.of(0xff))).toBeUndefined()
})

test("a Command decodes from bytes and from a dict with args_hint", () => {
  const want = { name: "review", description: "Review the diff", argsHint: "[path]", source: "plugin:review" }
  const w = new Warnings()
  expect(decodeCommand(commandBytes(want), w, AT)).toMatchObject(want)
  expect(decodeCommand({ name: "review", description: "Review the diff", args_hint: "[path]", source: "plugin:review", more: true }, w, AT)).toMatchObject(want)
  expect(w.current()).toEqual([])
})

test("a Command that cannot be decoded is skipped with bad_value", () => {
  for (const item of [Uint8Array.of(0xff, 0xff), "review", { description: "no name" }] as Prop[]) {
    const w = new Warnings()
    expect(decodeCommand(item, w, AT)).toBeUndefined()
    expect(w.current()).toEqual([{ kind: "bad_value", address: AT, detail: "Command" }])
  }
})
