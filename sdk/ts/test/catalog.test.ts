import { expect, test } from "bun:test"

import { Catalog, modelIdOf, modelSegment, type Where } from "../src/client/catalog"
import { Warnings } from "../src/client/warnings"
import { OptionKind } from "../src/gen/pb/h7/svc/catalog_pb"
import {
  apply,
  CATALOG,
  catalogOf,
  choiceOption,
  commandBytes,
  model,
  modelAt,
  newReplica,
  NODE,
  node,
  optionBytes,
  provider,
  providerAt,
  removed,
  SELECTION,
  selection,
  set,
  THREAD,
} from "./support/catalog"

function setup() {
  const replica = newReplica()
  const warnings = new Warnings()
  return { replica, warnings, catalog: new Catalog(replica, warnings) }
}

test("providers are sorted by the server's order, with label, enabled and reason as sent", () => {
  const { replica, warnings, catalog } = setup()
  apply(replica, [
    ...provider("zeta", { label: "Zeta", order: 1 }),
    ...provider("alpha", { label: "Alpha", order: 2, enabled: false, reason: "Not signed in" }),
    ...provider("mid", { label: "Mid", order: 0 }),
  ])
  expect(catalog.providers().map((p) => [p.id, p.label, p.enabled, p.reason])).toEqual([
    ["mid", "Mid", true, undefined],
    ["zeta", "Zeta", true, undefined],
    ["alpha", "Alpha", false, "Not signed in"],
  ])
  expect(catalog.providers(THREAD).map((p) => p.id)).toEqual(["mid", "zeta", "alpha"])
  expect(catalog.providers(NODE).map((p) => p.address)).toEqual([providerAt("mid"), providerAt("zeta"), providerAt("alpha")])
  expect(warnings.current()).toEqual([])
})

test("selectors give empty results when the replica holds no catalog", () => {
  const { catalog, warnings } = setup()
  expect(catalog.providers()).toEqual([])
  expect(catalog.models()).toEqual([])
  expect(catalog.selection(THREAD)).toBeUndefined()
  expect(catalog.effortOptions(THREAD)).toEqual([])
  expect(catalog.commands()).toEqual([])
  expect(catalog.settings()).toEqual([])
  expect(warnings.current()).toEqual([])
})

test("models are sorted by provider order then model order", () => {
  const { replica, catalog } = setup()
  apply(replica, [
    ...provider("b", { order: 2 }),
    ...provider("a", { order: 1 }),
    ...model("b", "b2", { order: 2 }),
    ...model("b", "b1", { order: 1 }),
    ...model("a", "a9", { order: 9, label: "A nine", help: "Big", default: true, images: true, context_window: 200000 }),
    ...model("a", "a3", { order: 3 }),
  ])
  expect(catalog.models().map((m) => `${m.provider}/${m.id}`)).toEqual(["a/a3", "a/a9", "b/b1", "b/b2"])
  expect(catalog.models({ provider: "b" }).map((m) => m.id)).toEqual(["b1", "b2"])
  expect(catalog.models({ provider: "a" })[1]).toMatchObject({
    id: "a9",
    provider: "a",
    address: modelAt("a", "a9"),
    label: "A nine",
    help: "Big",
    default: true,
    images: true,
    contextWindow: 200000,
    hidden: false,
    enabled: true,
  })
})

test("a model of a disabled provider carries the provider's reason", () => {
  const { replica, catalog } = setup()
  apply(replica, [...provider("p", { enabled: false, reason: "No key" }), ...model("p", "m")])
  expect(catalog.models().map((m) => [m.id, m.enabled, m.reason])).toEqual([["m", false, "No key"]])
})

test("hidden models are left out unless one is the thread's current model", () => {
  const cases: [string, string | undefined, string[]][] = [
    ["no thread", undefined, ["shown"]],
    ["a thread on a shown model", "shown", ["shown"]],
    ["a thread on a hidden model", "old", ["old", "shown"]],
  ]
  for (const [name, current, want] of cases) {
    const { replica, catalog } = setup()
    apply(replica, [
      ...provider("p"),
      ...model("p", "old", { order: 0, hidden: true }),
      ...model("p", "other", { order: 1, hidden: true }),
      ...model("p", "shown", { order: 2 }),
      ...(current ? selection("p", current) : []),
    ])
    const got = catalog.models(current ? { thread: THREAD } : {}).map((m) => m.id)
    expect(got, name).toEqual(want)
  }
})

test("selection reads the thread's selection node", () => {
  const { replica, catalog } = setup()
  apply(replica, [...selection("codex", "gpt", { effort: "high", mode: "plan" })])
  expect(catalog.selection(THREAD)).toEqual({ provider: "codex", model: "gpt", options: { effort: "high", mode: "plan" } })
  expect(catalog.selection(`${NODE}/thread/other`)).toBeUndefined()
  expect(catalog.selection("not an address")).toBeUndefined()
})

test("effortOptions gives the current model's whole options list with values from the selection", () => {
  const { replica, warnings, catalog } = setup()
  apply(replica, [
    ...provider("p"),
    ...model("p", "m", {
      options: [
        choiceOption("effort", ["low", "medium", "high"], { default: "medium" }),
        choiceOption("mode", ["ask", "plan"], { default: "ask" }),
        optionBytes({ id: "verbose", label: "Verbose", kind: OptionKind.TOGGLE, default: "false" }),
      ],
    }),
    ...selection("p", "m", { effort: "high", stray: "x" }),
  ])
  const opts = catalog.effortOptions(THREAD)
  expect(opts.map((o) => [o.id, o.value, o.default])).toEqual([
    ["effort", "high", "medium"],
    ["mode", undefined, "ask"],
    ["verbose", undefined, "false"],
  ])
  expect(opts.every((o) => !Object.hasOwn(o, "value") || o.id === "effort")).toBe(true)
  expect(warnings.current()).toEqual([])
})

const LABELLED_MODEL = model("p", "m", {
  label: "Model M",
  options: [
    optionBytes({ id: "effort", label: "Effort", kind: OptionKind.CHOICE, choices: [{ value: "hi", label: "High" }], default: "hi" }),
    optionBytes({ id: "mode", label: "Mode", kind: OptionKind.CHOICE, choices: [{ value: "ask", label: "Ask first" }, { value: "plan", label: "Plan" }], default: "ask" }),
    optionBytes({ id: "verbose", label: "Verbose", kind: OptionKind.TOGGLE, default: "false" }),
  ],
})

test.each([
  ["the thread has no selection", [], { options: {} }],
  [
    "the selection names a listed model (labels from the selection, else the default; no label for a toggle)",
    [...provider("p"), ...LABELLED_MODEL, ...selection("p", "m", { mode: "plan" })],
    { model: "Model M", options: { effort: "High", mode: "Plan" } },
  ],
  ["the selection names a model the catalog does not list", [...provider("p"), ...LABELLED_MODEL, ...selection("p", "gone", { mode: "plan" })], { options: {} }],
  [
    "the selection sets a value the option does not list (no fall back to the default)",
    [...provider("p"), ...LABELLED_MODEL, ...selection("p", "m", { effort: "gone" })],
    { model: "Model M", options: { mode: "Ask first" } },
  ],
  [
    "the current model is hidden",
    [...provider("p"), ...model("p", "m", { label: "Model M", hidden: true }), ...selection("p", "m")],
    { model: "Model M", options: {} },
  ],
] as const)("selectionLabels uses only the server's labels when %s", (_case, writes, labels) => {
  const { replica, catalog } = setup()
  apply(replica, [...writes])
  expect(catalog.selectionLabels(THREAD)).toEqual(labels)
})

test("a model that only an account reports has the server's label from the selection", () => {
  const { replica, catalog } = setup()
  const label = () => catalog.selectionLabels(THREAD).model
  const now = (model: string, model_label: string) => apply(replica, node(SELECTION, "Selection", { provider: "p", model, options: {}, model_label }))
  apply(replica, [...provider("p"), ...model("p", "m", { label: "Model M" })])
  now("m", "")
  expect(label()).toBe("Model M")
  // The thread moved and did not say its model yet, then did.
  now("", "")
  expect(label()).toBeUndefined()
  now("m-20270101", "m 5.5")
  expect(label()).toBe("m 5.5")
  expect(catalog.effortOptions(THREAD)).toEqual([])
  // The catalog's own name wins once it lists the model.
  apply(replica, model("p", "m-20270101", { label: "Model M5" }))
  expect(label()).toBe("Model M5")
})

test("effortOptions does not keep a value the model node sent; only the selection sets one", () => {
  const { replica, catalog } = setup()
  apply(replica, [...provider("p"), ...model("p", "m", { options: [choiceOption("effort", ["low", "high"], { value: "high" })] }), ...selection("p", "m")])
  expect(catalog.effortOptions(THREAD).map((o) => o.value)).toEqual([undefined])
})

test("effortOptions warns when the selection holds a value not among the choices", () => {
  const { replica, warnings, catalog } = setup()
  apply(replica, [...provider("p"), ...model("p", "m", { options: [choiceOption("effort", ["low", "high"])] }), ...selection("p", "m", { effort: "max" })])
  expect(catalog.effortOptions(THREAD).map((o) => o.value)).toEqual(["max"])
  expect(warnings.current()).toEqual([{ kind: "unknown_choice", address: modelAt("p", "m"), detail: "effort=max" }])
})

test("effortOptions is empty when the thread has no selection or its model is not in the catalog", () => {
  const cases: [string, ReturnType<typeof selection>][] = [
    ["no selection", []],
    ["unknown model", selection("p", "gone")],
    ["unknown provider", selection("q", "m")],
    ["empty model", selection("p", "")],
  ]
  for (const [name, sel] of cases) {
    const { replica, catalog } = setup()
    apply(replica, [...provider("p"), ...model("p", "m", { options: [choiceOption("effort", ["low"])] }), ...sel])
    expect(catalog.effortOptions(THREAD), name).toEqual([])
  }
})

test("commands keep server order and filter by text and source", () => {
  const { replica, catalog } = setup()
  apply(replica, [
    set(CATALOG, "Catalog", "commands", [
      commandBytes({ name: "review", description: "Review the diff", source: "builtin" }),
      commandBytes({ name: "deploy", description: "Ship to PROD", argsHint: "[env]", source: "plugin:ship" }),
      commandBytes({ name: "compact", description: "Shrink the context", source: "skill:claude" }),
    ]),
  ])
  const names = (f?: Parameters<Catalog["commands"]>[0]) => catalog.commands(f).map((c) => c.name)
  const cases: [string, Parameters<Catalog["commands"]>[0], string[]][] = [
    ["no filter", undefined, ["review", "deploy", "compact"]],
    ["text in a name, any case", { text: "REV" }, ["review"]],
    ["text in a description", { text: "prod" }, ["deploy"]],
    ["text in more than one command", { text: "the" }, ["review", "compact"]],
    ["source exactly", { source: "plugin:ship" }, ["deploy"]],
    ["a category matches every source in it", { source: "plugin" }, ["deploy"]],
    ["the skill category", { source: "skill" }, ["compact"]],
    ["a category with no names matches itself", { source: "builtin" }, ["review"]],
    ["a full source is not a prefix", { source: "plugin:sh" }, []],
    ["a category matches whole words only", { source: "plug" }, []],
    ["text and source together", { text: "e", source: "builtin" }, ["review"]],
    ["empty text", { text: "" }, ["review", "deploy", "compact"]],
  ]
  for (const [name, filter, want] of cases) expect(names(filter), name).toEqual(want)
  expect(catalog.commands({ where: THREAD })[1]).toMatchObject({ name: "deploy", argsHint: "[env]", source: "plugin:ship" })
})

test("settings come from catalog/main.settings in server order, bytes and dicts alike", () => {
  const { replica, warnings, catalog } = setup()
  apply(replica, [
    set(CATALOG, "Catalog", "settings", [
      optionBytes({ id: "theme", label: "Theme", kind: OptionKind.CHOICE, choices: [{ value: "dark", label: "Dark" }], value: "dark" }),
      { id: "notify", label: "Notify", kind: "toggle", value: "true", enabled: true, source: "plugin:ping" },
      Uint8Array.of(0xff, 0xff, 0xff),
      optionBytes({ id: "name", label: "Name", kind: OptionKind.TEXT }),
    ]),
  ])
  expect(catalog.settings().map((o) => [o.id, o.kind, o.value])).toEqual([
    ["theme", OptionKind.CHOICE, "dark"],
    ["notify", OptionKind.TOGGLE, "true"],
    ["name", OptionKind.TEXT, undefined],
  ])
  expect(warnings.current()).toEqual([{ kind: "bad_value", address: CATALOG, detail: "Option" }])
})

test("an unknown node type under catalog/ raises unknown_node and is left out", () => {
  const { replica, warnings, catalog } = setup()
  apply(replica, [...provider("p"), set(`${CATALOG}/widget/w1`, "Widget", "size", 3), set(`${NODE}/thread/t1/agent/a`, "Mystery", "x", 1)])
  expect(catalog.providers().map((p) => p.id)).toEqual(["p"])
  expect(warnings.current()).toEqual([{ kind: "unknown_node", address: `${CATALOG}/widget/w1`, detail: "Widget" }])
})

test("changed fires for catalog and selection nodes, not for other nodes", () => {
  const { replica, catalog } = setup()
  const seen: string[][] = []
  catalog.changed.connect((a) => seen.push([...a]))
  apply(replica, provider("p"))
  apply(replica, selection("p", "m"))
  apply(replica, [set(`${NODE}/thread/t1`, "Thread", "title", "hi")])
  apply(replica, [removed(providerAt("p"))])
  expect(seen).toEqual([[providerAt("p")], [SELECTION], [providerAt("p")]])
})

test("dispose stops changed", () => {
  const { replica, catalog } = setup()
  let fired = 0
  catalog.changed.connect(() => fired++)
  catalog.dispose()
  apply(replica, provider("p"))
  expect(fired).toBe(0)
})

test("a whole-list rewrite replaces the list; nothing is merged", () => {
  const { replica, catalog } = setup()
  apply(replica, [set(CATALOG, "Catalog", "commands", [commandBytes({ name: "a" }), commandBytes({ name: "b" })])])
  apply(replica, [set(CATALOG, "Catalog", "commands", [commandBytes({ name: "c" })])])
  expect(catalog.commands().map((c) => c.name)).toEqual(["c"])
  apply(replica, node(CATALOG, "Catalog", { settings: [optionBytes({ id: "x", kind: OptionKind.TEXT })] }))
  expect(catalog.settings().map((o) => o.id)).toEqual(["x"])
})

const DESK = "h7://you/desk"
const DESK_THREAD = `${DESK}/thread/t9`

/** Two machines' catalogs in one replica, each with its own provider, model, command and selection. */
function twoMachines() {
  const t = setup()
  apply(t.replica, [
    ...provider("lap", {}),
    ...model("lap", "lm", { options: [choiceOption("effort", ["low"])] }),
    ...selection("lap", "lm", { effort: "low" }),
    set(CATALOG, "Catalog", "commands", [commandBytes({ name: "lapcmd" })]),
    set(CATALOG, "Catalog", "settings", [optionBytes({ id: "lapset", kind: OptionKind.TEXT })]),
    ...provider("dsk", {}, catalogOf(DESK)),
    ...model("dsk", "dm", { options: [choiceOption("speed", ["fast"])] }, catalogOf(DESK)),
    ...selection("dsk", "dm", { speed: "fast" }, DESK_THREAD),
    set(catalogOf(DESK), "Catalog", "commands", [commandBytes({ name: "deskcmd" })]),
    set(catalogOf(DESK), "Catalog", "settings", [optionBytes({ id: "deskset", kind: OptionKind.TEXT })]),
  ])
  return t
}

test("each selector reads the catalog of the machine it is given", () => {
  const { catalog } = twoMachines()
  const cases: [string, Where, string[]][] = [
    ["providers", DESK_THREAD, ["dsk"]],
    ["models", DESK_THREAD, ["dsk/dm"]],
    ["effortOptions", DESK_THREAD, ["speed=fast"]],
    ["commands", DESK_THREAD, ["deskcmd"]],
    ["settings", DESK_THREAD, ["deskset"]],
    ["providers", THREAD, ["lap"]],
    ["models", THREAD, ["lap/lm"]],
    ["effortOptions", THREAD, ["effort=low"]],
    ["commands", NODE, ["lapcmd"]],
    ["settings", NODE, ["lapset"]],
  ]
  const read = (selector: string, where: Where): string[] => {
    switch (selector) {
      case "providers":
        return catalog.providers(where).map((p) => p.id)
      case "models":
        return catalog.models({ thread: where }).map((m) => `${m.provider}/${m.id}`)
      case "effortOptions":
        return catalog.effortOptions(where).map((o) => `${o.id}=${o.value}`)
      case "commands":
        return catalog.commands({ where }).map((c) => c.name)
      default:
        return catalog.settings(where).map((o) => o.id)
    }
  }
  for (const [selector, where, want] of cases) expect(read(selector, where), `${selector} at ${where}`).toEqual(want)
})

test("with no address and more than one machine's catalog, selectors give nothing", () => {
  const { catalog, warnings } = twoMachines()
  expect(catalog.providers()).toEqual([])
  expect(catalog.models()).toEqual([])
  expect(catalog.commands()).toEqual([])
  expect(catalog.settings()).toEqual([])
  expect(warnings.current()).toEqual([])
})

test("a model id an address segment does not take is read from the id prop and found by its encoded segment", () => {
  const { replica, warnings, catalog } = setup()
  apply(replica, [
    ...provider("claude"),
    ...model("claude", "opus[1m]", { label: "Opus 1M", options: [choiceOption("effort", ["low", "high"])] }),
    ...selection("claude", "opus[1m]", { effort: "high" }),
  ])
  const [m] = catalog.models()
  expect(m?.id).toBe("opus[1m]")
  expect(m?.address).toBe(`${providerAt("claude")}/model/opus~5B1m~5D`)
  expect(catalog.effortOptions(THREAD).map((o) => [o.id, o.value])).toEqual([["effort", "high"]])
  expect(catalog.selectionLabels(THREAD).model).toBe("Opus 1M")
  expect(warnings.current()).toEqual([])
})

test("model ids encode to address segments and back, as the server does", () => {
  const table: [string, string][] = [
    ["opus", "opus"],
    ["gpt-5.1-codex_max", "gpt-5.1-codex_max"],
    ["opus[1m]", "opus~5B1m~5D"],
    ["a~b", "a~7Eb"],
    ["org/model:v2", "org~2Fmodel~3Av2"],
    ["é", "~C3~A9"],
    [".", "~2E"],
    ["..", "~2E~2E"],
  ]
  for (const [id, segment] of table) {
    expect(modelSegment(id)).toBe(segment)
    expect(modelIdOf(segment)).toBe(id)
  }
  for (const bad of ["a~5b", "a~5", "a~61", "~FF", "a[b", "."]) expect(modelIdOf(bad)).toBeUndefined()
})
