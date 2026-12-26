// The catalog the mock server keeps: the nodes an H7 0.6 gateway writes
// under `<node>/catalog/main` and each thread's `selection/current`, in a
// real SDK Replica, so the App reads them through the SDK Catalog as it
// reads a live server's. The commands list, the models and their options
// are the server's; the mock records each `catalog.select` and `catalog.set`
// it is sent and answers them as the server does: by writing the tree.
// Never shipped.

import { create, toBinary } from "@bufbuild/protobuf"
import { Catalog, generatedNodeTypes, type Prop, Replica, toPbValue } from "@h7/client"
import { type Command, CommandSchema, OptionKind, OptionSchema } from "@h7/client/pb/h7/svc/catalog_pb"
import { TreeBatchSchema } from "@h7/client/pb/h7/svc/gateway_pb"

import type { CatalogPick } from "../src/connection/port"
import type { Command as ScriptCommand } from "../src/protocol"

/** The machine the mock's threads and catalog live on. */
export const MOCK_NODE = "h7://you/mock"
const CATALOG = `${MOCK_NODE}/catalog/main`

/** The thread address of a mock session id, as a 0.6 server names its threads. */
export const threadAt = (id: string) => `${MOCK_NODE}/thread/${id}`

/** A command as the catalog lists it: the 0.5 row's source, said as the catalog's kinds. */
export function catalogCommand(c: ScriptCommand): Pick<Command, "name" | "description" | "argsHint" | "source"> {
  const source = c.source === "h7" ? "builtin" : c.source === "script" ? `plugin:${c.detail ?? "script"}` : c.source === "claude" ? "provider:claude" : c.source
  return { name: c.name, description: c.description, argsHint: "", source }
}

/** A model the mock lists, with its options. */
export interface MockModel {
  provider: string
  id: string
  label: string
  help?: string
  enabled?: boolean
  reason?: string
}

const choice = (id: string, label: string, values: [string, string][], dflt: string) =>
  toBinary(OptionSchema, create(OptionSchema, { id, label, help: "", kind: OptionKind.CHOICE, choices: values.map(([value, l]) => ({ value, label: l, help: "" })), default: dflt, enabled: true, source: "builtin" }))

/** A model id as the server labels it: `claude-fable-5-2` is `fable 5.2`. */
export function modelLabel(id: string): string {
  const name = id.toLowerCase().replace(/^claude-/, "")
  const m = /^([a-z]+)-([\d-]+)$/.exec(name)
  return m ? `${m[1]} ${m[2]!.replace(/-/g, ".")}` : name
}

/** What the mock lists: the script's model first (the one a thread starts on), then Sonnet; each with an effort and a mode. */
export function mockModels(first = "claude-opus-5-5"): MockModel[] {
  return [
    { provider: "claude", id: first, label: modelLabel(first), help: "The most capable" },
    { provider: "claude", id: "claude-sonnet-5", label: "sonnet 5", help: "Fast and capable" },
  ]
}
const OPTIONS = [
  choice("effort", "Effort", [["low", "low"], ["medium", "medium"], ["high", "high"]], "medium"),
  choice("mode", "Mode", [["default", "default"], ["acceptEdits", "accept edits"], ["plan", "plan mode"], ["auto", "auto mode"]], "default"),
]

export class MockCatalog {
  private readonly types = generatedNodeTypes()
  readonly replica = new Replica(this.types)
  /** Every `catalog.select`, in order. */
  readonly selects: { thread: string; pick: CatalogPick }[] = []
  /** Every `catalog.set`, in order. */
  readonly sets: { id: string; value: string }[] = []
  /** A select or set of this option id is refused with this reason. */
  readonly refuse = new Map<string, string>()

  private readonly first: MockModel

  constructor(commands: ScriptCommand[], models: MockModel[] = mockModels()) {
    this.first = models[0]!
    this.writeCommands(commands.map(catalogCommand))
    const providers = [...new Set(models.map((m) => m.provider))]
    providers.forEach((p, order) => this.write(`${CATALOG}/provider/${p}`, "Provider", { label: p, enabled: true, order }))
    models.forEach((m, order) =>
      this.write(`${CATALOG}/provider/${m.provider}/model/${m.id}`, "Model", {
        label: m.label,
        help: m.help ?? "",
        enabled: m.enabled ?? true,
        ...(m.reason !== undefined ? { reason: m.reason } : {}),
        default: order === 0,
        order,
        options: OPTIONS,
      }),
    )
  }

  /** A Catalog over this tree, as the App's server port gives one. */
  catalog(): Catalog {
    return new Catalog(this.replica)
  }

  /** The server writes its commands list again, whole, in this order. */
  writeCommands(commands: Pick<Command, "name" | "description" | "argsHint" | "source">[]) {
    this.write(CATALOG, "Catalog", { commands: commands.map((c) => toBinary(CommandSchema, create(CommandSchema, c))) })
  }

  /** A thread opened: it starts on the first model, with no option set. */
  opened(thread: string) {
    this.write(`${thread}/selection/current`, "Selection", { provider: this.first.provider, model: this.first.id, options: {} })
  }

  /** `catalog.select`: the thread's selection changes, or the select is refused. */
  async select(thread: string, pick: CatalogPick): Promise<void> {
    this.selects.push({ thread, pick })
    for (const id of Object.keys(pick.options)) {
      const reason = this.refuse.get(id)
      if (reason !== undefined) throw new Error(reason)
    }
    const node = this.replica.node(`${thread}/selection/current`)
    const was = (node?.props.get("options") ?? {}) as Record<string, string>
    const provider = pick.provider ?? (node?.props.get("provider") as string)
    const model = pick.model ?? (node?.props.get("model") as string)
    // A new model starts with its options unset; an option pick keeps the model.
    const options = pick.model !== undefined ? pick.options : { ...was, ...pick.options }
    this.write(`${thread}/selection/current`, "Selection", { provider, model, options })
  }

  /** `catalog.set`: a setting's value, or refused. */
  async set(id: string, value: string): Promise<void> {
    this.sets.push({ id, value })
    const reason = this.refuse.get(id)
    if (reason !== undefined) throw new Error(reason)
  }

  private write(node: string, type: string, props: Record<string, Prop>) {
    const deltas = Object.entries(props).map(([k, v]) => ({ set: { node, nodeType: type, prop: this.types.propNumber(type, k) ?? 99, value: toPbValue(v), srcSeq: 1n } }))
    this.replica.apply(create(TreeBatchSchema, { full: false, deltas }))
  }
}
