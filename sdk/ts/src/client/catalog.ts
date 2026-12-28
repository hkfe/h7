// Catalog selectors over the replica (client parity design sections 2 and 3).
// The server owns every list: this reads providers, models, a thread's
// selection, model options, commands and settings exactly as the server wrote
// them, keeps every label, help and reason as sent, and sorts only by the
// server's own `order`. There are no lists of efforts, models, modes or
// commands here, and no values are invented.

import { Address } from "../address.js"
import { NODES } from "../gen/catalog.js"
import type { Command } from "../gen/pb/h7/svc/catalog_pb.js"
import type { Replica, ReplicaNode } from "../replica/replica.js"
import { Signal } from "../signal.js"
import { OptionKind } from "../gen/pb/h7/svc/catalog_pb.js"
import { checkChoice, type DecodedOption, decodeCommands, decodeOptions } from "./option.js"
import { bool, dict, num, str } from "./tolerant.js"
import type { Warnings } from "./warnings.js"

type NodeName = keyof typeof NODES

/** The address kind of a catalog node type, from the generated path (`provider/{id}` gives `provider`). */
const kindOf = (name: NodeName): string => NODES[name].path.split("/")[0] ?? ""
const CATALOG_ID = "main"
const SELECTION_ID = "current"
const KNOWN_TYPES: ReadonlySet<string> = new Set(Object.keys(NODES))

export interface ProviderEntry {
  readonly id: string
  readonly address: string
  readonly label: string
  readonly enabled: boolean
  /** The server's reason, when the provider is disabled. */
  readonly reason?: string
  readonly order: number
}

export interface ModelEntry {
  readonly id: string
  readonly provider: string
  readonly address: string
  readonly label: string
  readonly help: string
  /** Whether it is the provider's default model. */
  readonly default: boolean
  readonly order: number
  readonly hidden: boolean
  readonly images?: boolean
  readonly contextWindow?: number
  /** Its options as the server wrote them; `value` is unset here (see `effortOptions`). */
  readonly options: readonly DecodedOption[]
  /** The provider's state: a model of a disabled provider cannot be picked either. */
  readonly enabled: boolean
  readonly reason?: string
}

export interface Selection {
  readonly provider: string
  readonly model: string
  /** Option id to value, as the server wrote it. */
  readonly options: Readonly<Record<string, string>>
}

/** What a thread has now, as the server labels it (see `Catalog.selectionLabels`). */
export interface SelectionLabels {
  /** The current model's label, when the catalog lists that model. */
  readonly model?: string
  /** For each choice option of the current model: the label of the value in use. */
  readonly options: Readonly<Record<string, string>>
}

export interface CommandFilter {
  /** Matched case-insensitively against a command's name or description. */
  readonly text?: string
  /**
   * Matched against a command's source. A full source (`plugin:ship`,
   * `skill:claude`) matches only itself. A category with no colon
   * (`builtin`, `plugin`, `skill`) matches itself and every
   * `<category>:<name>` source, so a client can group commands by category
   * without splitting source strings.
   */
  readonly source?: string
}

/**
 * A thread address or any address on the node: the catalog is that node's
 * `catalog/main`. Selectors that take an optional `Where` read, with none,
 * the only catalog the replica holds; when it holds the catalogs of more
 * than one machine they give nothing, so pass an address.
 */
export type Where = Address | string

function parse(a: Where): Address | undefined {
  return typeof a === "string" ? Address.tryParse(a) : a
}

function sourceMatches(source: string, want: string): boolean {
  return source === want || (!want.includes(":") && source.startsWith(`${want}:`))
}

/** The bytes a model id keeps as they are in its Model node's address segment. */
const plain = (b: number): boolean =>
  (b >= 0x30 && b <= 0x39) || (b >= 0x41 && b <= 0x5a) || (b >= 0x61 && b <= 0x7a) || b === 0x2d || b === 0x5f || b === 0x2e

/**
 * A model id as its Model node's address segment, the server's encoding
 * (schema `nodes.Model`): each UTF-8 byte other than `A-Z a-z 0-9 - _ .`
 * becomes `~` and two uppercase hex digits, and an id of only dots has every
 * dot written `~2E`. `opus[1m]` is `opus~5B1m~5D`.
 */
export function modelSegment(id: string): string {
  const bytes = new TextEncoder().encode(id)
  const allDots = bytes.length > 0 && bytes.every((b) => b === 0x2e)
  let out = ""
  for (const b of bytes) {
    out += plain(b) && !(allDots && b === 0x2e) ? String.fromCharCode(b) : `~${b.toString(16).toUpperCase().padStart(2, "0")}`
  }
  return out
}

/** The model id a segment made by `modelSegment` stands for, or undefined for one it cannot have made. */
export function modelIdOf(segment: string): string | undefined {
  const bytes: number[] = []
  for (let i = 0; i < segment.length; ) {
    const c = segment.charCodeAt(i)
    if (c === 0x7e) {
      const hex = segment.slice(i + 1, i + 3)
      if (!/^[0-9A-F]{2}$/.test(hex)) return undefined
      bytes.push(Number.parseInt(hex, 16))
      i += 3
    } else if (plain(c)) {
      bytes.push(c)
      i += 1
    } else {
      return undefined
    }
  }
  let id: string
  try {
    id = new TextDecoder("utf-8", { fatal: true }).decode(new Uint8Array(bytes))
  } catch {
    return undefined
  }
  return modelSegment(id) === segment ? id : undefined
}

const byOrder = <T extends { order: number; address: string }>(a: T, b: T): number =>
  a.order - b.order || (a.address < b.address ? -1 : a.address > b.address ? 1 : 0)

export class Catalog {
  /** Fires after any batch that changes a node under `catalog/` or a selection node, with those addresses. */
  readonly changed = new Signal<readonly string[]>()
  private readonly stop: () => void

  constructor(
    private readonly replica: Replica,
    private readonly warnings?: Warnings,
  ) {
    this.stop = replica.changed.connect((c) => {
      const hit = [...c.changed, ...c.removed].filter((a) => this.isCatalogAddress(a))
      if (hit.length === 0) return
      this.checkTypes()
      this.changed.fire(hit)
    })
  }

  /** Stop following the replica. */
  dispose(): void {
    this.stop()
  }

  /** Providers, sorted by the server's `order`. */
  providers(where?: Where): ProviderEntry[] {
    const at = this.catalogAddress(where)
    if (!at) return []
    this.checkTypes()
    return this.replica
      .children(at.toString())
      .filter((n) => n.type === ("Provider" satisfies NodeName))
      .map((n) => this.provider(n))
      .sort(byOrder)
  }

  /**
   * Models, sorted by provider order then model order. Hidden models are left
   * out, except a thread's current model when `thread` is given.
   */
  models(opts: { provider?: string; thread?: Where } = {}): ModelEntry[] {
    const sel = opts.thread === undefined ? undefined : this.selection(opts.thread)
    const out: ModelEntry[] = []
    for (const p of this.providers(opts.thread)) {
      if (opts.provider !== undefined && p.id !== opts.provider) continue
      const models = this.replica
        .children(p.address)
        .filter((n) => n.type === ("Model" satisfies NodeName))
        .map((n) => this.model(n, p))
        .filter((m) => !m.hidden || (sel?.provider === m.provider && sel.model === m.id))
        .sort(byOrder)
      out.push(...models)
    }
    return out
  }

  /** The thread's current pick, from `<thread>/selection/current`. */
  selection(thread: Where): Selection | undefined {
    const t = parse(thread)
    if (!t) return undefined
    const node = this.replica.node(t.child(kindOf("Selection"), SELECTION_ID).toString())
    if (!node) return undefined
    const options: Record<string, string> = {}
    for (const [k, v] of Object.entries(dict(node.props.get("options")))) if (typeof v === "string") options[k] = v
    return { provider: str(node.props.get("provider")), model: str(node.props.get("model")), options }
  }

  /**
   * The current model's whole options list, in server order, with each
   * Option.value taken from the thread's Selection.options. A value the
   * selection does not set is left unset, so the Option's default applies.
   */
  effortOptions(thread: Where): DecodedOption[] {
    const sel = this.selection(thread)
    const at = this.catalogAddress(thread)
    if (!sel || !at || sel.provider === "" || sel.model === "") return []
    let address: string
    try {
      address = at.child(kindOf("Provider"), sel.provider).child(kindOf("Model"), modelSegment(sel.model)).toString()
    } catch {
      return []
    }
    const node = this.replica.node(address)
    if (!node || node.type !== ("Model" satisfies NodeName)) return []
    return decodeOptions(node.props.get("options"), this.warnings, address).map((o) => {
      const { value: _sent, ...rest } = o
      const value = sel.options[o.id]
      const filled: DecodedOption = value === undefined ? rest : { ...rest, value }
      checkChoice(filled, this.warnings, address)
      return filled
    })
  }

  /**
   * What the thread has now, in the server's words, for a status line: the
   * current model's label, and for each choice option of that model the
   * label of the value in use (the selection's, else the Option's default).
   * Nothing is guessed: a model or value the catalog does not list has no label.
   */
  selectionLabels(thread: Where): SelectionLabels {
    const sel = this.selection(thread)
    if (!sel) return { options: {} }
    const model = this.models({ thread }).find((m) => m.provider === sel.provider && m.id === sel.model)?.label
    const options: Record<string, string> = {}
    for (const o of this.effortOptions(thread)) {
      if (o.kind !== OptionKind.CHOICE) continue
      const value = o.value ?? o.default
      const label = o.choices.find((c) => c.value === value)?.label
      if (label !== undefined) options[o.id] = label
    }
    return { ...(model === undefined ? {} : { model }), options }
  }

  /** Commands in server order, optionally filtered by text (name or description, any case) and source (see CommandFilter). */
  commands(filter: CommandFilter & { where?: Where } = {}): Command[] {
    const node = this.catalogNode(filter.where)
    if (!node) return []
    const text = filter.text?.toLowerCase() ?? ""
    return decodeCommands(node.props.get("commands"), this.warnings, node.address).filter(
      (c) =>
        (filter.source === undefined || sourceMatches(c.source, filter.source)) &&
        (text === "" || c.name.toLowerCase().includes(text) || c.description.toLowerCase().includes(text)),
    )
  }

  /** Every setting, in server order, from `catalog/main.settings`. */
  settings(where?: Where): DecodedOption[] {
    const node = this.catalogNode(where)
    if (!node) return []
    return decodeOptions(node.props.get("settings"), this.warnings, node.address)
  }

  private catalogNode(where?: Where): ReplicaNode | undefined {
    const at = this.catalogAddress(where)
    if (!at) return undefined
    this.checkTypes()
    return this.replica.node(at.toString())
  }

  /**
   * `<node>/catalog/main` for a given address. With none, the only catalog
   * the replica holds (found from a Catalog node or any node under one), or
   * undefined when it holds none or more than one: picking one of several
   * machines' catalogs would be arbitrary.
   */
  private catalogAddress(where?: Where): Address | undefined {
    if (where !== undefined) return parse(where)?.nodeAddress().child(kindOf("Catalog"), CATALOG_ID)
    const kind = kindOf("Catalog")
    let found: Address | undefined
    for (const n of this.replica.nodes()) {
      const a = Address.tryParse(n.address)
      if (!a) continue
      const root = a.nodeAddress().child(kind, CATALOG_ID)
      if (!a.isWithin(root)) continue
      if (found === undefined) found = root
      else if (!found.equals(root)) return undefined
    }
    return found
  }

  private isCatalogAddress(address: string): boolean {
    const a = Address.tryParse(address)
    if (!a) return false
    if (a.kind === kindOf("Selection")) return true
    return a.path[0]?.[0] === kindOf("Catalog")
  }

  /** Raise `unknown_node` for any node under `catalog/` whose type this client does not know. */
  private checkTypes(): void {
    if (!this.warnings) return
    for (const n of this.replica.nodes()) {
      if (KNOWN_TYPES.has(n.type)) continue
      const a = Address.tryParse(n.address)
      if (a?.path[0]?.[0] !== kindOf("Catalog")) continue
      this.warnings.warn({ kind: "unknown_node", address: n.address, detail: n.type })
    }
  }

  private provider(n: ReplicaNode): ProviderEntry {
    const reason = n.props.get("reason")
    return {
      id: Address.tryParse(n.address)?.id ?? "",
      address: n.address,
      label: str(n.props.get("label")),
      enabled: bool(n.props.get("enabled")),
      ...(typeof reason === "string" ? { reason } : {}),
      order: num(n.props.get("order")),
    }
  }

  private model(n: ReplicaNode, p: ProviderEntry): ModelEntry {
    const images = n.props.get("images")
    const ctx = n.props.get("context_window")
    // The real id is the `id` prop; the address ends in it encoded.
    const sent = n.props.get("id")
    const segment = Address.tryParse(n.address)?.id ?? ""
    return {
      id: typeof sent === "string" && sent !== "" ? sent : (modelIdOf(segment) ?? segment),
      provider: p.id,
      address: n.address,
      label: str(n.props.get("label")),
      help: str(n.props.get("help")),
      default: bool(n.props.get("default")),
      order: num(n.props.get("order")),
      hidden: bool(n.props.get("hidden")),
      ...(typeof images === "boolean" ? { images } : {}),
      ...(typeof ctx === "number" ? { contextWindow: ctx } : {}),
      options: decodeOptions(n.props.get("options"), this.warnings, n.address),
      enabled: p.enabled,
      ...(p.reason === undefined ? {} : { reason: p.reason }),
    }
  }
}
