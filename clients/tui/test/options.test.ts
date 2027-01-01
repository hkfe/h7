// The option picker and the settings form: which step each key gives, and
// which SDK call a save uses. Inputs are plain objects of the generated
// catalog types. The list, form and pick rules themselves (filtering,
// refusals, what a pick sends, rebuilding from a new list) are tested in
// sdk/ts.

import { describe, expect, test } from "bun:test"

import { type DecodedOption, type ModelEntry, type Option, OptionKind, type PickSource, type Selection, SettingLayer } from "@h7/client"
import { catalog, type Transport } from "@h7/client/gen"

import { char, ctrl, key, type Key } from "../src/input/key"
import { OptionPicker, type OptionStep, SettingsForm } from "../src/state/options"
import { optionScreen } from "../src/ui/options"
import { plain } from "../src/view/text"

const THREAD = "h7://o/n/thread/t1"

const choice = (value: string, label = value) => ({ $typeName: "h7.svc.catalog.Choice" as const, value, label, help: "" })

function option(o: Partial<Omit<Option, "kind">> & { id: string; kind?: OptionKind | "unknown" }): DecodedOption {
  return { $typeName: "h7.svc.catalog.Option", label: o.id, help: "", kind: OptionKind.CHOICE, choices: [], enabled: true, source: "builtin", layers: [], ...o }
}

function model(provider: string, id: string, more: Partial<ModelEntry> = {}): ModelEntry {
  const address = `h7://o/n/catalog/main/provider/${provider}/model/${id}`
  return { id, provider, address, label: id, help: "", default: false, order: 0, hidden: false, options: [], enabled: true, ...more }
}

const effort = option({ id: "effort", choices: [choice("a"), choice("b"), choice("c")], value: "b" })

/** A catalog view whose thread options are `options`. */
const source = (options: DecodedOption[]): PickSource => ({
  effortOptions: () => options,
  settings: () => [],
  models: () => [],
  selection: (): Selection | undefined => undefined,
})

/** Presses each key and gives the step of the last one. */
const press = (target: { key(k: Key): OptionStep }, keys: Key[]): OptionStep => {
  let step: OptionStep = { kind: "none" }
  for (const k of keys) step = target.key(k)
  return step
}

describe("option picker", () => {
  test("enter gives the highlighted value as a pick", () => {
    const models = [model("p1", "m1"), model("p2", "m1"), model("p2", "m2")]
    const cases: { name: string; picker: OptionPicker; keys: Key[]; want: OptionStep }[] = [
      { name: "thread option", picker: OptionPicker.forThreadOption(effort, THREAD), keys: [key("down"), key("enter")], want: { kind: "pick", value: "c" } },
      { name: "filtered setting", picker: OptionPicker.forSetting(option({ id: "theme", choices: [choice("x"), choice("y")] })), keys: [char("y"), key("enter")], want: { kind: "pick", value: "y" } },
      { name: "model", picker: OptionPicker.forModels(models, THREAD), keys: [key("down"), key("enter")], want: { kind: "pick", value: models[1]!.address } },
      { name: "page up", picker: OptionPicker.forThreadOption(effort, THREAD), keys: [key("end"), key("pageup"), key("enter")], want: { kind: "pick", value: "a" } },
    ]
    for (const c of cases) expect([c.name, press(c.picker, c.keys)]).toEqual([c.name, c.want])
  })

  test("esc closes the picker", () => {
    expect(OptionPicker.forThreadOption(effort, THREAD).key(key("escape"))).toEqual({ kind: "close" })
  })

  test("a refused pick is kept until the next key", () => {
    const picker = OptionPicker.forThreadOption(option({ id: "mode", choices: [choice("a")], enabled: false, reason: "Busy" }), THREAD)
    const step = picker.key(key("enter"))
    expect([step, picker.refusal]).toEqual([{ kind: "refused", reason: "Busy" }, { kind: "refused", reason: "Busy" }])
    picker.key(key("down"))
    expect(picker.refusal).toBeUndefined()
  })

  test("after adopt, enter picks from the server's new list", () => {
    const picker = OptionPicker.forThreadOption(effort, THREAD)
    picker.key(key("down"))
    expect(picker.adopt(source([option({ id: "effort", choices: [choice("a"), choice("b")], value: "b" })]))).toBe(true)
    expect(picker.key(key("enter"))).toEqual({ kind: "pick", value: "a" })
  })

  test("adopt reports an option the server removed, so the picker closes", () => {
    const picker = OptionPicker.forThreadOption(effort, THREAD)
    expect(picker.adopt(source([]))).toBe(false)
  })
})

describe("settings form", () => {
  test("ctrl+s gives save only when something changed and no field is open", () => {
    const fresh = () => new SettingsForm([option({ id: "name", kind: OptionKind.TEXT, value: "old" })])
    const cases: { name: string; keys: Key[]; want: OptionStep }[] = [
      { name: "nothing changed", keys: [ctrl("s")], want: { kind: "none" } },
      { name: "field open", keys: [key("enter"), char("x"), ctrl("s")], want: { kind: "none" } },
      { name: "field kept", keys: [key("enter"), char("x"), key("enter"), ctrl("s")], want: { kind: "save" } },
    ]
    for (const c of cases) expect([c.name, press(fresh(), c.keys)]).toEqual([c.name, c.want])
  })

  test("esc closes the form only when no field is open", () => {
    const form = new SettingsForm([option({ id: "name", kind: OptionKind.TEXT, value: "old" })])
    expect([press(form, [key("enter"), key("escape")]), form.form.editing]).toEqual([{ kind: "none" }, undefined])
    expect(form.key(key("escape"))).toEqual({ kind: "close" })
  })

  test("with unsaved edits, esc or ctrl+c asks first and the second one closes", () => {
    // Each row: the keys after one edit is kept, then the step of the last; ctrl+c is `close()`.
    const cases: { name: string; steps: ("esc" | "ctrl+c" | "down")[]; want: OptionStep[] }[] = [
      { name: "esc twice", steps: ["esc", "esc"], want: [{ kind: "none" }, { kind: "close" }] },
      { name: "ctrl+c twice", steps: ["ctrl+c", "ctrl+c"], want: [{ kind: "none" }, { kind: "close" }] },
      { name: "esc then ctrl+c", steps: ["esc", "ctrl+c"], want: [{ kind: "none" }, { kind: "close" }] },
      { name: "another key between keeps the form", steps: ["esc", "down", "esc"], want: [{ kind: "none" }, { kind: "none" }, { kind: "none" }] },
    ]
    for (const c of cases) {
      const form = new SettingsForm([option({ id: "beta", kind: OptionKind.TOGGLE, value: "false" })])
      form.key(key("enter"))
      const got = c.steps.map((s) => (s === "ctrl+c" ? form.close() : form.key(key(s === "esc" ? "escape" : "down"))))
      expect([c.name, got]).toEqual([c.name, c.want])
    }
  })

  test("with no edits, ctrl+c closes at once", () => {
    expect(new SettingsForm([option({ id: "beta", kind: OptionKind.TOGGLE, value: "false" })]).close()).toEqual({ kind: "close" })
  })

  test("a refused change is kept until the next key", () => {
    const form = new SettingsForm([option({ id: "beta", kind: OptionKind.TOGGLE, enabled: false, reason: "Managed by the admin" })])
    form.key(key("enter"))
    expect(form.refusal).toEqual({ kind: "refused", reason: "Managed by the admin" })
    form.key(key("down"))
    expect(form.refusal).toBeUndefined()
  })

  test("save uses one select for a thread form and one set per change for settings", async () => {
    const cases: { name: string; thread?: string; want: string[] }[] = [
      { name: "thread form", thread: THREAD, want: ["select"] },
      { name: "settings", want: ["set", "set"] },
    ]
    for (const c of cases) {
      const methods: string[] = []
      const transport: Transport = {
        call: async (_service, method) => {
          methods.push(method)
          return new Uint8Array()
        },
        stream: async function* () {},
        subscribe: () => () => {},
        fire: () => {},
        invoke: async () => new Uint8Array(),
        listen: () => () => {},
      }
      const form = new SettingsForm([option({ id: "one", kind: OptionKind.TOGGLE, value: "false" }), option({ id: "two", kind: OptionKind.TOGGLE, value: "false" })], c.thread === undefined ? {} : { thread: c.thread })
      press(form, [key("enter"), key("down"), key("enter")])
      await form.save(new catalog.CatalogClient(transport))
      expect([c.name, methods]).toEqual([c.name, c.want])
    }
  })
})

describe("the settings form", () => {
  test("a value set for this chat or by this repo says where it comes from", () => {
    const form = new SettingsForm([
      option({ id: "notes/style", kind: OptionKind.TEXT, value: "long", origin: SettingLayer.THREAD, source: "plugin:notes" }),
      option({ id: "notes/depth", kind: OptionKind.TEXT, value: "2", origin: SettingLayer.FOLDER, source: "plugin:notes" }),
      option({ id: "notes/days", kind: OptionKind.TEXT, value: "7", origin: SettingLayer.GLOBAL, source: "plugin:notes" }),
    ])
    const rows = optionScreen(form, "Settings", 80, 20).lines.map(plain)
    const row = (id: string) => rows.find((r) => r.includes(id)) ?? ""
    expect(row("notes/style")).toContain("plugin:notes · this chat")
    expect(row("notes/depth")).toContain("plugin:notes · this repo")
    expect(row("notes/days")).toContain("plugin:notes")
    expect(row("notes/days")).not.toContain("·")
  })
  test("a form for one chat saves for it and resets its values to global", async () => {
    const style = option({ id: "notes/style", kind: OptionKind.TEXT, value: "long", origin: SettingLayer.THREAD, source: "plugin:notes", layers: [{ $typeName: "h7.svc.catalog.LayerValue", layer: SettingLayer.THREAD, value: "long" }] })
    const days = option({ id: "notes/days", kind: OptionKind.TEXT, value: "7", origin: SettingLayer.GLOBAL, source: "plugin:notes" })
    // A form for no chat has neither key.
    expect(new SettingsForm([style, days]).key(ctrl("g"))).toEqual({ kind: "none" })
    const form = new SettingsForm([style, days], { chat: THREAD })
    // The selected setting is set for this chat: reset it there.
    expect(form.key(ctrl("g"))).toEqual({ kind: "reset_chat", id: "notes/style" })
    expect(form.resetChat("notes/style")).toEqual({ id: "notes/style", value: "", layer: SettingLayer.THREAD, thread: THREAD })
    // One only global has nothing to reset for this chat.
    form.key(key("down"))
    expect(form.key(ctrl("g"))).toEqual({ kind: "none" })
    // Nothing edited: nothing to save.
    expect(form.key(ctrl("t"))).toEqual({ kind: "none" })
    form.key(key("up"))
    form.key(key("enter"))
    form.key(char("s"))
    form.key(key("enter"))
    form.key(key("down"))
    form.key(key("enter"))
    form.key(char("1"))
    form.key(key("enter"))
    expect(form.key(ctrl("t"))).toEqual({ kind: "save_chat" })
    const sent: unknown[] = []
    const results = await form.saveChat({ set: async (r) => sent.push(r) })
    // Only the setting a thread may set goes, in the thread layer; the other edit is not sent.
    expect(sent).toEqual([{ id: "notes/style", value: "longs", layer: SettingLayer.THREAD, thread: THREAD }])
    expect(results.map((r) => r.id)).toEqual(["notes/style"])
  })
})
