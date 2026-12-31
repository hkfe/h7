import { create, fromBinary, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import { afterEach, describe, expect, test } from "bun:test"

import { Address } from "../src/address"
import { ChoiceList, type ChangeResult, type ChoiceResult, type FormOption, OptionForm, saveSettings, selectOptions } from "../src/client/form"
import { Rpc } from "../src/client/rpc"
import { Warnings } from "../src/client/warnings"
import { CatalogClient } from "../src/gen/catalog"
import {
  type Option,
  OptionKind,
  OptionSchema,
  SelectReplySchema,
  SelectRequestSchema,
  SetReplySchema,
  SetRequestSchema,
} from "../src/gen/pb/h7/svc/catalog_pb"
import { CallSchema, ReplySchema } from "../src/gen/pb/h7/svc/common_pb"
import { TestPeer } from "../src/testing/peer"
import { Dialer } from "../src/wire/dialer"
import { newSeed, signerFromSeed } from "../src/wire/keys"

const NODE = Address.parse("h7://you/laptop")
const ME = NODE.child("client", "tui-1")

const option = (init: MessageInitShape<typeof OptionSchema>): Option => create(OptionSchema, { label: init.id, enabled: true, source: "builtin", ...init })
const choice = (value: string, label = value, help = "") => ({ value, label, help })

const effort = (more: MessageInitShape<typeof OptionSchema> = {}): Option =>
  option({ id: "effort", kind: OptionKind.CHOICE, choices: [choice("low", "Low"), choice("high", "High", "Thinks longer"), choice("max", "Max")], value: "high", ...more })

const settings = (): Option[] => [
  option({ id: "bell", kind: OptionKind.TOGGLE, value: "false" }),
  option({ id: "theme", kind: OptionKind.CHOICE, choices: [choice("dark"), choice("light")], value: "dark" }),
  option({ id: "name", kind: OptionKind.TEXT, value: "box" }),
  option({ id: "width", kind: OptionKind.NUMBER, value: "80" }),
]

const typeText = (form: OptionForm, text: string) => {
  while (form.editing?.text) form.backspace()
  for (const c of text) form.typeChar(c)
}

/** Selects the option `id` with moveBy only. */
const goTo = (form: OptionForm, id: string) => {
  form.moveBy(-form.options.length)
  form.moveBy(form.options.findIndex((o) => o.id === id))
}

describe("ChoiceList", () => {
  test("it starts on the current value, else on the default", () => {
    const cases: { name: string; opt: Option; want: string }[] = [
      { name: "value", opt: effort(), want: "high" },
      { name: "default", opt: effort({ value: undefined, default: "max" }), want: "max" },
      { name: "neither", opt: effort({ value: undefined }), want: "low" },
    ]
    for (const c of cases) expect([c.name, new ChoiceList(c.opt).highlighted()?.value]).toEqual([c.name, c.want])
  })

  test("enter gives the highlighted choice", () => {
    const list = new ChoiceList(effort())
    list.moveBy(1)
    expect(list.enter()).toEqual({ kind: "chosen", id: "effort", value: "max" })
  })

  test("the filter matches label, value or help in any case", () => {
    const cases: { typed: string; want: string[] }[] = [
      { typed: "LOW", want: ["low"] },
      { typed: "max", want: ["max"] },
      { typed: "longer", want: ["high"] },
      { typed: "zzz", want: [] },
    ]
    for (const c of cases) {
      const list = new ChoiceList(effort())
      for (const ch of c.typed) list.typeChar(ch)
      expect([c.typed, list.choices.map((x) => x.value)]).toEqual([c.typed, c.want])
    }
  })

  test("backspace widens the filter again", () => {
    const list = new ChoiceList(effort())
    for (const ch of "lo") list.typeChar(ch)
    list.backspace()
    list.backspace()
    expect(list.choices.map((x) => x.value)).toEqual(["low", "high", "max"])
  })

  test("a filter that matches nothing gives nothing on enter", () => {
    const list = new ChoiceList(effort())
    for (const ch of "zzz") list.typeChar(ch)
    expect(list.enter()).toBeUndefined()
  })

  test("a disabled option or choice is refused, with a reason only when the server sent one", () => {
    const models = [
      { id: "a", label: "A" },
      { id: "b", label: "B", enabled: false, reason: "needs a paid plan" },
      { id: "c", label: "C", enabled: false },
    ]
    const cases: { name: string; list: ChoiceList; moves: number; want: ChoiceResult | undefined }[] = [
      { name: "option with reason", list: new ChoiceList(effort({ enabled: false, reason: "set by the workspace" })), moves: 0, want: { kind: "refused", reason: "set by the workspace" } },
      { name: "option without reason", list: new ChoiceList(effort({ enabled: false })), moves: 0, want: { kind: "refused" } },
      { name: "choice with reason", list: ChoiceList.fromModels("model", models, "a"), moves: 1, want: { kind: "refused", reason: "needs a paid plan" } },
      { name: "choice without reason", list: ChoiceList.fromModels("model", models, "a"), moves: 2, want: { kind: "refused" } },
    ]
    for (const c of cases) {
      c.list.moveBy(c.moves)
      expect([c.name, c.list.enter()]).toEqual([c.name, c.want])
    }
  })

  test("a list over models starts on the current model and chooses by id", () => {
    const list = ChoiceList.fromModels("model", [{ id: "a", label: "A" }, { id: "b", label: "B", help: "fast" }], "b")
    expect(list.highlighted()).toEqual({ value: "b", label: "B", help: "fast" })
    expect(list.enter()).toEqual({ kind: "chosen", id: "model", value: "b" })
  })
})

describe("OptionForm", () => {
  test("each kind gives its edit through its own action", () => {
    const cases: { kind: string; id: string; act: (form: OptionForm) => void; want: string }[] = [
      { kind: "toggle", id: "bell", act: (f) => f.activate(), want: "true" },
      { kind: "choice", id: "theme", act: (f) => { f.activate(); f.moveBy(1); f.commit() }, want: "light" },
      { kind: "text", id: "name", act: (f) => { f.activate(); typeText(f, "laptop"); f.commit() }, want: "laptop" },
      { kind: "number", id: "width", act: (f) => { f.activate(); typeText(f, "120"); f.commit() }, want: "120" },
    ]
    for (const c of cases) {
      const form = new OptionForm(settings())
      goTo(form, c.id)
      c.act(form)
      expect([c.kind, form.changes()]).toEqual([c.kind, [{ id: c.id, value: c.want }]])
    }
  })

  test("a list is typed as its items, comma separated, and kept one item per line", () => {
    const form = new OptionForm([option({ id: "tags", kind: OptionKind.TEXT, list: true, value: "a\nb" })])
    form.activate()
    expect(form.editing?.text).toBe("a, b")
    typeText(form, "a, b , ,c")
    form.commit()
    expect(form.changes()).toEqual([{ id: "tags", value: "a\nb\nc" }])
  })

  test("a list of choices is typed too, not picked", () => {
    const form = new OptionForm([effort({ list: true, value: "low" })])
    form.activate()
    expect(form.picking).toBeUndefined()
    typeText(form, "low, max")
    form.commit()
    expect(form.changes()).toEqual([{ id: "effort", value: "low\nmax" }])
  })

  test("a secret is disabled: enter gives the server's reason", () => {
    const form = new OptionForm([option({ id: "token", kind: OptionKind.TEXT, secret: true, enabled: false, reason: "set it in secrets.toml" })])
    expect(form.activate()).toEqual({ kind: "refused", reason: "set it in secrets.toml" })
  })

  test("a number is kept as typed, with no local check", () => {
    const form = new OptionForm(settings())
    goTo(form, "width")
    form.activate()
    typeText(form, "wide")
    expect(form.commit()).toBeUndefined()
    expect(form.changes()).toEqual([{ id: "width", value: "wide" }])
  })

  test("an emptied text field commits the empty string, which clears the option", () => {
    const form = new OptionForm(settings())
    goTo(form, "name")
    form.activate()
    typeText(form, "")
    form.commit()
    expect(form.changes()).toEqual([{ id: "name", value: "" }])
  })

  test("current is the edit, else the server's value, else the default", () => {
    const opts = [option({ id: "a", kind: OptionKind.TEXT, value: "v", default: "d" }), option({ id: "b", kind: OptionKind.TEXT, default: "d" })]
    const form = new OptionForm(opts)
    expect(opts.map((o) => form.current(o))).toEqual(["v", "d"])
    form.activate()
    typeText(form, "e")
    form.commit()
    expect(form.current(form.options[0]!)).toBe("e")
  })

  test("a toggle with no value flips from its default", () => {
    const form = new OptionForm([option({ id: "bell", kind: OptionKind.TOGGLE, default: "true" })])
    form.activate()
    expect(form.changes()).toEqual([{ id: "bell", value: "false" }])
  })

  test("setting the server's value again leaves no change", () => {
    const form = new OptionForm(settings())
    form.activate()
    form.activate()
    expect(form.changes()).toEqual([])
  })

  test("a disabled option is refused with the server's reason and opens nothing", () => {
    const form = new OptionForm([option({ id: "theme", kind: OptionKind.CHOICE, choices: [choice("dark")], enabled: false, reason: "set by the workspace" })])
    expect(form.activate()).toEqual({ kind: "refused", reason: "set by the workspace" })
    expect(form.picking).toBeUndefined()
  })

  test("enter on a choice list that matches nothing keeps it open", () => {
    const form = new OptionForm(settings())
    goTo(form, "theme")
    form.activate()
    for (const c of "zzz") form.typeChar(c)
    form.commit()
    expect(form.picking?.filter).toBe("zzz")
    expect(form.changes()).toEqual([])
  })

  test("an unknown kind is read-only and raises a warning", () => {
    const warnings = new Warnings()
    const form = new OptionForm([option({ id: "color", kind: 9 as OptionKind, value: "red" })], { warnings })
    form.activate()
    form.typeChar("x")
    form.commit()
    expect(form.editing).toBeUndefined()
    expect(form.picking).toBeUndefined()
    expect(form.changes()).toEqual([])
    expect(warnings.current()).toEqual([{ kind: "unknown_option_kind", detail: "9" }])
  })

  test("cancel drops what was typed", () => {
    const form = new OptionForm(settings())
    goTo(form, "name")
    form.activate()
    typeText(form, "laptop")
    form.cancel()
    expect(form.editing).toBeUndefined()
    expect(form.changes()).toEqual([])
  })

  test("reset puts back the server's value for the selected option", () => {
    const form = new OptionForm(settings())
    form.activate()
    form.reset()
    expect(form.changes()).toEqual([])
  })

  test("changes come in the server's order, not the edit order", () => {
    const form = new OptionForm(settings())
    goTo(form, "width")
    form.activate()
    typeText(form, "1")
    form.commit()
    goTo(form, "bell")
    form.activate()
    expect(form.changes().map((c) => c.id)).toEqual(["bell", "width"])
  })

  test("moveBy moves in an open choice list", () => {
    const form = new OptionForm(settings())
    goTo(form, "theme")
    form.activate()
    form.moveBy(1)
    expect(form.selected).toBe("theme")
    expect(form.picking?.highlighted()?.value).toBe("light")
  })

  test("the selection moves only inside the list and stays while typing", () => {
    const form = new OptionForm(settings())
    form.moveBy(-5)
    expect(form.selected).toBe("bell")
    form.moveBy(99)
    expect(form.selected).toBe("width")
    form.activate()
    form.moveBy(-1)
    expect(form.selected).toBe("width")
  })

  test("adopt keeps an edit only while its option exists, is editable and differs from the server", () => {
    const edited = () => {
      const form = new OptionForm(settings())
      goTo(form, "name")
      form.activate()
      typeText(form, "laptop")
      form.commit()
      return form
    }
    const name = (more: MessageInitShape<typeof OptionSchema>) => option({ id: "name", kind: OptionKind.TEXT, value: "box", ...more })
    const cases: { name: string; list: Option[]; kept: boolean }[] = [
      { name: "unchanged", list: [name({})], kept: true },
      { name: "gone", list: [], kept: false },
      { name: "disabled", list: [name({ enabled: false, reason: "locked" })], kept: false },
      { name: "unknown kind", list: [name({ kind: 9 as OptionKind })], kept: false },
      { name: "server now holds it", list: [name({ value: "laptop" })], kept: false },
    ]
    for (const c of cases) {
      const form = edited()
      form.adopt(c.list)
      expect([c.name, form.changes().length === 1]).toEqual([c.name, c.kept])
    }
  })

  test("adopt closes an open editor whose option went away", () => {
    const form = new OptionForm(settings())
    goTo(form, "theme")
    form.activate()
    form.adopt(settings().filter((o) => o.id !== "theme"))
    expect(form.picking).toBeUndefined()
    expect(form.selected).toBe("bell")
  })

  test("adopt keeps an open editor whose option is still there", () => {
    const form = new OptionForm(settings())
    goTo(form, "name")
    form.activate()
    typeText(form, "lap")
    form.adopt(settings())
    expect(form.editing).toEqual({ id: "name", text: "lap" })
  })

  test("an open choice list offers only the choices of the server's new list", () => {
    const form = new OptionForm(settings())
    goTo(form, "theme")
    form.activate()
    form.moveBy(1)
    const theme = option({ id: "theme", kind: OptionKind.CHOICE, choices: [choice("dark"), choice("dim")], value: "dark" })
    form.adopt(settings().map((o) => (o.id === "theme" ? theme : o)))
    expect(form.picking?.choices.map((c) => c.value)).toEqual(["dark", "dim"])
    form.commit()
    expect(form.changes()).toEqual([])
  })

  test("a rebuilt choice list keeps its filter and its highlighted value", () => {
    const form = new OptionForm([effort()])
    form.activate()
    form.typeChar("h")
    form.adopt([effort({ choices: [choice("low", "Low"), choice("xhigh", "Extra high"), choice("high", "High")] })])
    expect(form.picking?.filter).toBe("h")
    expect(form.picking?.highlighted()?.value).toBe("high")
  })

  test("decoded Options with an unknown kind are read-only and raise no second warning", () => {
    const warnings = new Warnings()
    const decoded: FormOption[] = [{ ...settings()[2]!, id: "color", kind: "unknown" }, ...settings()]
    const form = new OptionForm(decoded, { warnings })
    form.activate()
    form.typeChar("x")
    form.commit()
    form.adopt(decoded)
    expect(form.changes()).toEqual([])
    expect(warnings.current()).toEqual([])
  })
})

// The server side: the generated CatalogClient over a real Rpc and link to a TestPeer.

type Answer = { ok: true } | { code: string; message: string; next: string }

interface Server {
  catalog: CatalogClient
  sets: { id: string; value: string }[]
  selects: { thread: string; options: Record<string, string> }[]
  close(): Promise<void>
}

let open: Server | undefined

afterEach(async () => {
  await open?.close()
  open = undefined
})

/** A catalog service on a TestPeer; `answer` decides each call's reply, and may hold it until a promise settles. */
async function catalogServer(answer: (method: string, id: string) => Answer | Promise<Answer>): Promise<Server> {
  const peer = await TestPeer.create(NODE)
  const sets: Server["sets"] = []
  const selects: Server["selects"] = []
  peer.handler = {
    onEnvelope: (env, p) => {
      if (env.kind !== "call" || env.to.toString() !== NODE.child("svc", "catalog").toString()) return
      const call = fromBinary(CallSchema, env.payload)
      const method = call.target.case === "method" ? call.target.value : ""
      let id = ""
      let ok = new Uint8Array()
      if (method === "set") {
        const req = fromBinary(SetRequestSchema, call.args)
        sets.push({ id: req.id, value: req.value })
        id = req.id
        ok = toBinary(SetReplySchema, create(SetReplySchema, {}))
      } else if (method === "select") {
        const req = fromBinary(SelectRequestSchema, call.args)
        selects.push({ thread: req.thread, options: { ...req.options } })
        id = Object.keys(req.options)[0] ?? ""
        ok = toBinary(SelectReplySchema, create(SelectReplySchema, {}))
      }
      void Promise.resolve(answer(method, id)).then((a) => {
        const result = "ok" in a ? { case: "ok" as const, value: ok } : { case: "error" as const, value: { code: a.code, message: a.message, next: a.next, cause: "", details: new Uint8Array() } }
        p.reply(env, "reply", toBinary(ReplySchema, create(ReplySchema, { result })))
      })
    },
  }
  let rpc: Rpc | undefined
  const dialer = new Dialer({ endpoint: "mem:", addr: ME, signer: await signerFromSeed(newSeed()), dial: peer.dial, deliver: (e) => rpc?.deliver(e) ?? true })
  rpc = new Rpc({ send: (e) => dialer.send(e), local: ME, node: NODE, gen: dialer.gen })
  await dialer.start()
  const live = rpc
  open = {
    catalog: new CatalogClient(live),
    sets,
    selects,
    close: async () => {
      live.close()
      await dialer.close()
      await peer.drop()
    },
  }
  return open
}

const BAD = { code: "h7/catalog_bad_value", message: "width must be a whole number from 40 to 400", next: "type a number such as 120" }

const errorOf = (r: ChangeResult | undefined) => (r && !r.ok ? { code: r.error.code, message: r.error.message, next: r.error.next } : undefined)

/** A form with edits to bell (true) and width (`width`). */
const editedSettings = (width: string) => {
  const form = new OptionForm(settings())
  form.activate()
  goTo(form, "width")
  form.activate()
  typeText(form, width)
  form.commit()
  return form
}

describe("saveSettings", () => {
  test("a plugin's secret goes to secrets.set_plugin, never catalog.set, and the form forgets it", async () => {
    const token = option({ id: "weather/token", kind: OptionKind.TEXT, secret: true, source: "plugin:weather" })
    const form = new OptionForm([token])
    form.activate()
    expect(form.editing?.text).toBe("")
    typeText(form, "k-123")
    form.commit()
    const sets: unknown[] = []
    const secrets: string[] = []
    const results = await saveSettings(form, {
      set: async (c) => void sets.push(c),
      setSecret: async (plugin, key, value) => void secrets.push(`${plugin} ${key} ${value}`),
    })
    expect([sets, secrets]).toEqual([[], ["weather token k-123"]])
    expect(results).toEqual([{ id: "weather/token", value: "", ok: true }])
    expect(form.changes()).toEqual([])
  })

  test("a secret with nowhere to go fails without its value", async () => {
    const form = new OptionForm([option({ id: "weather/token", kind: OptionKind.TEXT, secret: true, source: "plugin:weather" })])
    form.activate()
    typeText(form, "k-123")
    form.commit()
    const [r] = await saveSettings(form, { set: async () => {} })
    expect([r?.ok, r?.value]).toEqual([false, ""])
  })

  test("it sends each change with catalog.set in the server's order", async () => {
    const server = await catalogServer(() => ({ ok: true }))
    const results = await saveSettings(editedSettings("120"), server.catalog)
    expect(server.sets).toEqual([{ id: "bell", value: "true" }, { id: "width", value: "120" }])
    expect(results).toEqual([{ id: "bell", value: "true", ok: true }, { id: "width", value: "120", ok: true }])
  })

  test("a refused change carries the server's error unchanged and its edit stays", async () => {
    const server = await catalogServer((_, id) => (id === "width" ? BAD : { ok: true }))
    const form = editedSettings("wide")
    const results = await saveSettings(form, server.catalog)
    expect(results[0]).toEqual({ id: "bell", value: "true", ok: true })
    expect(errorOf(results[1])).toEqual(BAD)
    expect(form.changes()).toEqual([{ id: "bell", value: "true" }, { id: "width", value: "wide" }])
  })

  test("an edit made again while its save is in flight stays after the server's new list", async () => {
    let arrived!: () => void
    const sent = new Promise<void>((r) => {
      arrived = r
    })
    let release!: () => void
    const held = new Promise<Answer>((r) => {
      release = () => r({ ok: true })
    })
    const server = await catalogServer(() => {
      arrived()
      return held
    })
    const form = new OptionForm(settings())
    goTo(form, "name")
    form.activate()
    typeText(form, "laptop")
    form.commit()
    const saving = saveSettings(form, server.catalog)
    await sent
    form.activate()
    typeText(form, "desk")
    form.commit()
    release()
    expect(await saving).toEqual([{ id: "name", value: "laptop", ok: true }])
    form.adopt(settings().map((o) => (o.id === "name" ? { ...o, value: "laptop" } : o)))
    expect(form.changes()).toEqual([{ id: "name", value: "desk" }])
  })

  test("after the server's new list, only the refused edit is left", async () => {
    const server = await catalogServer((_, id) => (id === "width" ? BAD : { ok: true }))
    const form = editedSettings("wide")
    await saveSettings(form, server.catalog)
    form.adopt(settings())
    expect(form.changes()).toEqual([{ id: "width", value: "wide" }])
  })
})

describe("selectOptions", () => {
  test("it sends all changes as one catalog.select options map", async () => {
    const server = await catalogServer(() => ({ ok: true }))
    const results = await selectOptions("h7://you/laptop/thread/t1", [{ id: "effort", value: "max" }, { id: "mode", value: "" }], server.catalog)
    expect(server.selects).toEqual([{ thread: "h7://you/laptop/thread/t1", options: { effort: "max", mode: "" } }])
    expect(results).toEqual([{ id: "effort", value: "max", ok: true }, { id: "mode", value: "", ok: true }])
  })

  test("with the form, an accepted select drops its edits at the server's new list", async () => {
    const server = await catalogServer(() => ({ ok: true }))
    const form = new OptionForm([option({ id: "budget", kind: OptionKind.NUMBER, value: "100" })])
    form.activate()
    typeText(form, "0120")
    form.commit()
    await selectOptions("t1", form.changes(), server.catalog, form)
    form.adopt([option({ id: "budget", kind: OptionKind.NUMBER, value: "120" })])
    expect(form.changes()).toEqual([])
  })

  test("a refused select gives every change the server's error unchanged", async () => {
    const server = await catalogServer(() => BAD)
    const results = await selectOptions("t1", [{ id: "effort", value: "huge" }], server.catalog)
    expect(errorOf(results[0])).toEqual(BAD)
  })

  test("no changes send nothing", async () => {
    const server = await catalogServer(() => ({ ok: true }))
    expect(await selectOptions("t1", [], server.catalog)).toEqual([])
    expect(server.selects).toEqual([])
  })
})
