// The catalog the mock server serves: the nodes an H7 0.6 gateway writes
// under `<node>/catalog/main` and each thread's `selection/current`, held by
// the SDK's FakeGateway (`@h7/client/testing`), so a client reads them through
// a real H7Client tree subscription and the SDK Catalog, as it reads a live
// server's. The commands list, the models and their options are the
// server's; `catalog.select` and `catalog.set` are recorded and answered as
// the server answers them: by writing the tree. Never shipped.

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import { Address, modelSegment, type Prop } from "@h7/client"
import { type Command, CommandSchema, OptionKind, OptionSchema, SelectReplySchema, SelectRequestSchema, SetReplySchema, SetRequestSchema } from "@h7/client/pb/h7/svc/catalog_pb"
import { FakeGateway } from "@h7/client/testing"

import type { CatalogPick } from "../src/connection/port"
import type { Command as ScriptCommand } from "../src/model"

/** The machine the mock's threads and catalog live on. */
export const MOCK_NODE = "h7://you/mock"
const CATALOG = `${MOCK_NODE}/catalog/main`

/** The thread address of a mock session id, as a 0.6 server names its threads. */
export const threadAt = (id: string) => `${MOCK_NODE}/thread/${id}`

/** A catalog command row: what the server writes for each. */
export type CatalogRow = Pick<Command, "name" | "description" | "argsHint" | "source">

/** A command as the catalog lists it: the 0.5 row's source, said as the catalog's kinds. */
export function catalogCommand(c: ScriptCommand): CatalogRow {
  const source = c.source === "h7" ? "builtin" : c.source === "script" ? `plugin:${c.detail ?? "script"}` : c.source === "claude" ? "provider:claude" : c.source
  return { name: c.name, description: c.description, argsHint: "", source }
}

/** A model the mock lists. */
export interface MockModel {
  provider: string
  id: string
  label: string
  help?: string
}

/** A model id as the server labels it: `claude-fable-5-2` is `fable 5.2`. */
export function modelLabel(id: string): string {
  const name = id.toLowerCase().replace(/^claude-/, "")
  const m = /^([a-z]+)-([\d-]+)$/.exec(name)
  return m ? `${m[1]} ${m[2]!.replace(/-/g, ".")}` : name
}

/** What the mock lists: the script's model first (the one a thread starts on), then Sonnet. */
export function mockModels(first = "claude-opus-5-5"): MockModel[] {
  return [
    { provider: "claude", id: first, label: modelLabel(first), help: "The most capable" },
    { provider: "claude", id: "claude-sonnet-5", label: "sonnet 5", help: "Fast and capable" },
  ]
}

const choice = (id: string, label: string, values: [string, string][], dflt: string, value?: string) =>
  toBinary(
    OptionSchema,
    create(OptionSchema, { id, label, help: "", kind: OptionKind.CHOICE, choices: values.map(([v, l]) => ({ value: v, label: l, help: "" })), default: dflt, ...(value !== undefined ? { value } : {}), enabled: true, source: "builtin" }),
  )

/** Each model's options: an effort and a mode, labelled by the server. */
const OPTIONS = [
  choice("effort", "Effort", [["low", "low"], ["medium", "medium"], ["high", "high"]], "medium"),
  choice("mode", "Mode", [["default", "default"], ["acceptEdits", "accept edits"], ["plan", "plan mode"], ["auto", "auto mode"]], "default"),
]

/** The node's settings: one choice, with the value the server holds. */
const settings = (theme?: string) => [choice("theme", "Theme", [["dark", "dark"], ["light", "light"]], "dark", theme)]

export class MockCatalog {
  /** Every `catalog.select`, in order. */
  readonly selects: { thread: string; pick: CatalogPick }[] = []
  /** Every `catalog.set`, in order. */
  readonly sets: { id: string; value: string }[] = []
  /** A select or set of this option id is refused with this reason. */
  readonly refuse = new Map<string, string>()
  private readonly selections = new Map<string, { provider: string; model: string; options: Record<string, string> }>()

  private constructor(
    /** The gateway a client dials (`gateway.dial`) to read the tree and call `catalog`. */
    readonly gateway: FakeGateway,
    private readonly first: MockModel,
  ) {
    gateway.handle("catalog", "select", (args) => {
      const req = fromBinary(SelectRequestSchema, args)
      const pick: CatalogPick = { ...(req.provider !== undefined ? { provider: req.provider } : {}), ...(req.model !== undefined ? { model: req.model } : {}), options: { ...req.options }, ...(req.keepLogin ? { keepLogin: true } : {}) }
      this.select(req.thread, pick)
      return toBinary(SelectReplySchema, create(SelectReplySchema, {}))
    })
    gateway.handle("catalog", "set", (args) => {
      const req = fromBinary(SetRequestSchema, args)
      this.sets.push({ id: req.id, value: req.value })
      this.refused(req.id)
      // The server holds the new value and writes its settings list again.
      if (req.id === "theme") this.write(CATALOG, "Catalog", { settings: settings(req.value) })
      return toBinary(SetReplySchema, create(SetReplySchema, {}))
    })
  }

  /** The catalog with these commands and models, on a fresh gateway. */
  static async create(commands: ScriptCommand[], models: MockModel[] = mockModels()): Promise<MockCatalog> {
    const c = new MockCatalog(await FakeGateway.create(Address.parse(MOCK_NODE)), models[0]!)
    c.writeCommands(commands.map(catalogCommand))
    c.write(CATALOG, "Catalog", { settings: settings() })
    const providers = [...new Set(models.map((m) => m.provider))]
    providers.forEach((p, order) => c.write(`${CATALOG}/provider/${p}`, "Provider", { label: p, enabled: true, order }))
    models.forEach((m, order) =>
      // As the server writes it: the address ends in the id encoded, the id prop holds it as is.
      c.write(`${CATALOG}/provider/${m.provider}/model/${modelSegment(m.id)}`, "Model", {
        id: m.id,
        label: m.label,
        help: m.help ?? "",
        default: order === 0,
        order,
        options: OPTIONS,
      }),
    )
    return c
  }

  /** The server writes its commands list again, whole, in this order. */
  writeCommands(commands: CatalogRow[]) {
    this.write(CATALOG, "Catalog", { commands: commands.map((c) => toBinary(CommandSchema, create(CommandSchema, c))) })
  }

  /** A thread opened: it starts on the first model, with no option set. */
  opened(thread: string) {
    this.writeSelection(thread, { provider: this.first.provider, model: this.first.id, options: {} })
  }

  /** `catalog.select`: the thread's selection changes, or the select is refused. */
  select(thread: string, pick: CatalogPick) {
    this.selects.push({ thread, pick })
    for (const id of Object.keys(pick.options)) this.refused(id)
    const was = this.selections.get(thread) ?? { provider: this.first.provider, model: this.first.id, options: {} }
    // A new model starts with its options unset; an option pick keeps the model.
    const options = pick.model !== undefined ? pick.options : { ...was.options, ...pick.options }
    this.writeSelection(thread, { provider: pick.provider ?? was.provider, model: pick.model ?? was.model, options })
  }

  /** The server could not start `provider`: it is listed disabled, with `reason`. */
  turnOff(provider: string, reason: string) {
    this.write(`${CATALOG}/provider/${provider}`, "Provider", { enabled: false, reason })
  }

  private refused(id: string) {
    const reason = this.refuse.get(id)
    if (reason !== undefined) throw Object.assign(new Error(reason), { code: "h7/catalog_disabled" })
  }

  private writeSelection(thread: string, s: { provider: string; model: string; options: Record<string, string> }) {
    this.selections.set(thread, s)
    this.write(`${thread}/selection/current`, "Selection", s)
  }

  private write(node: string, type: string, props: Record<string, Prop>) {
    for (const [k, v] of Object.entries(props)) this.gateway.set(node, type, k, v)
  }
}
