// The option picker and the settings form: what a key sends. Inputs are
// plain objects of the generated catalog types; the list and form rules
// themselves are tested in sdk/ts.

import { describe, expect, test } from "bun:test"

import { type DecodedOption, type ModelEntry, type Option, OptionKind, type Selection, Warnings } from "@h7/client"

import { char, ctrl, key } from "../src/input/key"
import { OptionPicker, SettingsForm } from "../src/state/options"

const THREAD = "h7://o/n/thread/t1"

const choice = (value: string, label = value) => ({ $typeName: "h7.svc.catalog.Choice" as const, value, label, help: "" })

function option(o: Partial<Omit<Option, "kind">> & { id: string; kind?: OptionKind | "unknown" }): DecodedOption {
  return { $typeName: "h7.svc.catalog.Option", label: o.id, help: "", kind: OptionKind.CHOICE, choices: [], enabled: true, source: "builtin", ...o }
}

function model(provider: string, id: string, more: Partial<ModelEntry> = {}): ModelEntry {
  const address = `h7://o/n/catalog/main/provider/${provider}/model/${id}`
  return { id, provider, address, label: id, help: "", default: false, order: 0, hidden: false, options: [], enabled: true, ...more }
}

const effort = option({ id: "effort", choices: [choice("a"), choice("b"), choice("c")], value: "b" })

describe("option picker", () => {
  test("a thread option pick sends catalog.select with the option in the options map", () => {
    const picker = OptionPicker.forThreadOption(effort, THREAD)
    picker.key(key("down"))
    expect(picker.key(key("enter"))).toEqual({
      kind: "send",
      calls: [{ method: "select", request: { thread: THREAD, options: { effort: "c" } } }],
    })
  })

  test("a setting pick sends catalog.set with the id and value", () => {
    const picker = OptionPicker.forSetting(option({ id: "theme", choices: [choice("x"), choice("y")] }))
    picker.key(char("y"))
    expect(picker.key(key("enter"))).toEqual({ kind: "send", calls: [{ method: "set", request: { id: "theme", value: "y" } }] })
  })

  test("a model pick sends catalog.select with the provider and model", () => {
    const models = [model("p1", "m1"), model("p2", "m1"), model("p2", "m2")]
    const picker = OptionPicker.forModels(models, THREAD)
    picker.key(key("down"))
    expect(picker.key(key("enter"))).toEqual({
      kind: "send",
      calls: [{ method: "select", request: { thread: THREAD, provider: "p2", model: "m1" } }],
    })
  })

  test("the thread's current value is the starting row", () => {
    const selection: Selection = { provider: "p2", model: "m2", options: {} }
    const models = [model("p1", "m1"), model("p2", "m1"), model("p2", "m2")]
    const cases: [OptionPicker, unknown][] = [
      [OptionPicker.forThreadOption(effort, THREAD), { thread: THREAD, options: { effort: "b" } }],
      [OptionPicker.forModels(models, THREAD, selection), { thread: THREAD, provider: "p2", model: "m2" }],
    ]
    for (const [picker, request] of cases) {
      expect(picker.key(key("enter"))).toEqual({ kind: "send", calls: [{ method: "select", request } as never] })
    }
  })

  test("a disabled choice cannot be picked and gives the server's reason", () => {
    const cases: [OptionPicker, object][] = [
      [OptionPicker.forModels([model("p1", "m1", { enabled: false, reason: "Sign in first" })], THREAD), { kind: "refused", reason: "Sign in first" }],
      [OptionPicker.forThreadOption(option({ id: "mode", choices: [choice("a")], enabled: false, reason: "Busy" }), THREAD), { kind: "refused", reason: "Busy" }],
      [OptionPicker.forThreadOption(option({ id: "mode", choices: [choice("a")], enabled: false }), THREAD), { kind: "refused" }],
    ]
    for (const [picker, refusal] of cases) expect(picker.key(key("enter"))).toStrictEqual(refusal as never)
  })

  test("esc closes the picker without a call", () => {
    expect(OptionPicker.forThreadOption(effort, THREAD).key(key("escape"))).toEqual({ kind: "close" })
  })
})

describe("settings form", () => {
  test("saving sends one catalog.set per changed setting, in the server's order", () => {
    const form = new SettingsForm([
      option({ id: "name", kind: OptionKind.TEXT, value: "old" }),
      option({ id: "beta", kind: OptionKind.TOGGLE, value: "false" }),
    ])
    form.key(key("down"))
    form.key(key("enter"))
    form.key(key("up"))
    form.key(key("enter"))
    for (const _ of "old") form.key(key("backspace"))
    form.key(char("n"))
    form.key(key("enter"))
    expect(form.key(ctrl("s"))).toEqual({
      kind: "send",
      calls: [
        { method: "set", request: { id: "name", value: "n" } },
        { method: "set", request: { id: "beta", value: "true" } },
      ],
    })
  })

  test("an emptied field sends the empty string, which clears the setting", () => {
    const form = new SettingsForm([option({ id: "name", kind: OptionKind.TEXT, value: "ab", default: "zz" })])
    form.key(key("enter"))
    form.key(key("backspace"))
    form.key(key("backspace"))
    form.key(key("enter"))
    expect(form.key(ctrl("s"))).toEqual({ kind: "send", calls: [{ method: "set", request: { id: "name", value: "" } }] })
  })

  test("a thread form sends one catalog.select with every change", () => {
    const form = new SettingsForm([effort, option({ id: "mode", choices: [choice("x"), choice("y")] })], { thread: THREAD })
    form.key(key("enter"))
    form.key(key("down"))
    form.key(key("enter"))
    form.key(key("down"))
    form.key(key("enter"))
    form.key(key("down"))
    form.key(key("enter"))
    expect(form.key(ctrl("s"))).toEqual({
      kind: "send",
      calls: [{ method: "select", request: { thread: THREAD, options: { effort: "c", mode: "y" } } }],
    })
  })

  test("a disabled setting gives the server's reason and nothing to save", () => {
    const form = new SettingsForm([option({ id: "beta", kind: OptionKind.TOGGLE, enabled: false, reason: "Managed by the admin" })])
    expect(form.key(key("enter"))).toEqual({ kind: "refused", reason: "Managed by the admin" })
    expect(form.key(ctrl("s"))).toEqual({ kind: "none" })
  })

  test("an unknown kind is not editable and is reported through Warnings", () => {
    const warnings = new Warnings()
    const raw = { ...option({ id: "color" }), kind: 99 as OptionKind }
    const form = new SettingsForm([raw], { warnings })
    form.key(key("enter"))
    form.key(char("x"))
    form.key(key("enter"))
    expect(form.form.editing).toBeUndefined()
    expect(form.key(ctrl("s"))).toEqual({ kind: "none" })
    expect(warnings.current().map((w) => w.kind)).toEqual(["unknown_option_kind"])
  })
})
