// Catalog selectors over the replica (client parity design sections 2 and 3).
// The server owns every list: this reads providers, models, a thread's
// selection, model options, commands and settings exactly as the server wrote
// them, keeps every label, help and reason as sent, and sorts only by the
// server's own `order`. There are no lists of efforts, models, modes or
// commands here, and no values are invented.

import { create, fromBinary } from "@bufbuild/protobuf"

import { Address } from "../address.js"
import { RESERVED_KEYS } from "../gen/actions.js"
import { NODES } from "../gen/catalog.js"
import { AccountSchema, type Action, ActionMode, ActionSchema, type Command } from "../gen/pb/h7/svc/catalog_pb.js"
import type { Replica, ReplicaNode } from "../replica/replica.js"
import { Signal } from "../signal.js"
import { OptionKind } from "../gen/pb/h7/svc/catalog_pb.js"
import { checkChoice, type DecodedOption, decodeCommands, decodeOptions } from "./option.js"
import { bool, dict, field, list, num, type Prop, str } from "./tolerant.js"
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
  /** The accounts the person configured; empty means only the default login. */
  readonly accounts: readonly AccountEntry[]
}

/** One login of a provider: its id names it in a route, its label is what people see. */
export interface AccountEntry {
  readonly id: string
  readonly label: string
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

/**
 * A plugin setting's id in the catalog: `<plugin>/<key>` (contract spec
 * 8.8), such as `dispatch/model`. Built-in settings keep bare ids.
 */
export function settingId(plugin: string, key: string): string {
  return `${plugin}/${key}`
}

/**
 * The key a setting's plugin knows it by: its id without the `<plugin>/`
 * part, as the plugin's `Settings` and `secrets.set_plugin` take it.
 * Undefined for a setting that is not a plugin's.
 */
export function settingKey(option: { readonly id: string; readonly source: string }): string | undefined {
  if (!option.source.startsWith("plugin:")) return undefined
  const prefix = `${option.source.slice("plugin:".length)}/`
  return option.id.startsWith(prefix) && option.id.length > prefix.length ? option.id.slice(prefix.length) : undefined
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

  /**
   * Every action keys bind to, in server order (built-in actions, then each
   * plugin's [keys] by plugin name), from `catalog/main.actions`. Empty from
   * a server before catalog 1.3. Bind them with `keymap`.
   */
  actions(where?: Where): Action[] {
    const node = this.catalogNode(where)
    if (!node) return []
    return list(node.props.get("actions")).flatMap((item) => decodeAction(item, this.warnings, node.address) ?? [])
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
      accounts: list(n.props.get("accounts")).flatMap((a) => decodeAccount(a) ?? []),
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

/** One Account list item: encoded bytes, or a dict with the schema's field names. */
function decodeAccount(item: Prop): AccountEntry | undefined {
  if (item instanceof Uint8Array) {
    try {
      const a = fromBinary(AccountSchema, item)
      return a.id === "" ? undefined : { id: a.id, label: a.label }
    } catch {
      return undefined
    }
  }
  const id = field(item, "id")
  return typeof id === "string" && id !== "" ? { id, label: str(field(item, "label")) } : undefined
}

/** Decode one Action list item: encoded bytes, or a dict with the schema's field names. */
export function decodeAction(item: Prop, warnings?: Warnings, address?: string): Action | undefined {
  const bad = () => {
    warnings?.warn({ kind: "bad_value", ...(address === undefined ? {} : { address }), detail: "Action" })
    return undefined
  }
  if (item instanceof Uint8Array) {
    try {
      return fromBinary(ActionSchema, item)
    } catch {
      return bad()
    }
  }
  const id = field(item, "id")
  if (typeof id !== "string" || id === "") return bad()
  const keysFrom = field(item, "keys_from")
  return create(ActionSchema, {
    id,
    label: str(field(item, "label")),
    doc: str(field(item, "doc")),
    keys: list(field(item, "keys")).filter((k): k is string => typeof k === "string"),
    mode: num(field(item, "mode")),
    source: str(field(item, "source")),
    ...(typeof keysFrom === "string" ? { keysFrom } : {}),
  })
}

/** Where the person's focus is, for `Keymap.find`: a mode, and for a plugin's surface its source (plugin:<name>). */
export interface KeyPlace {
  readonly mode: ActionMode
  readonly source?: string
}

/** One action and the keys it ends up with. */
export interface BoundAction {
  readonly action: Action
  readonly keys: readonly string[]
}

/** One key two actions wanted in places that overlap. */
export interface ActionConflict {
  readonly key: string
  /** The action that keeps the key: a person's own binding first, then the catalog's order. */
  readonly kept: string
  /** The action that lost it. */
  readonly dropped: string
}

export interface Keymap {
  /** Every action, in catalog order, with its keys after conflicts. */
  readonly actions: readonly BoundAction[]
  readonly conflicts: readonly ActionConflict[]
  /** Ids in the person's bindings that the catalog does not list. */
  readonly unknown: readonly string[]
  /** The action a key runs where the focus is, if any. */
  find(key: string, place: KeyPlace): Action | undefined
}

/** One spelling per key: no outer spaces, one space between the steps of a chord. */
const normKey = (k: string): string => k.trim().split(/\s+/).join(" ")

const CORE: ReadonlySet<string> = new Set(RESERVED_KEYS.core)
const INPUT: ReadonlySet<string> = new Set(RESERVED_KEYS.input)

/** True if no action takes `first`, a chord's first key as the keymap writes it (`ctrl+b`), outside a plugin's own surface (`surface` false) or in it. */
export const keyReserved = (first: string, surface = false): boolean =>
  CORE.has(first) || (!surface && (INPUT.has(first) || [...first].length === 1))

const ALIASES: Readonly<Record<string, string>> = { escape: "esc", return: "enter", pgup: "pageup", pgdn: "pagedown" }

/**
 * The reserved first key of `chord` (`ctrl+c`, `j`, `Escape x`), if it has
 * one: the schema's `[reserved]` list, as `h7 plugin check` and the catalog
 * read it. Modifiers and names go lower case and the usual aliases are
 * read; a chord that starts with `<leader>` is never reserved.
 */
export function reservedStart(chord: string, surface = false): string | undefined {
  const first = chord.trim().split(/\s+/)[0] ?? ""
  if (first === "" || first.toLowerCase().startsWith("<leader>")) return undefined
  const alias = (name: string) => ALIASES[name.toLowerCase()] ?? name.toLowerCase()
  const plus = first.lastIndexOf("+")
  let key = [...first].length === 1 ? first : alias(first)
  if (plus >= 0) {
    const name = first.slice(plus + 1)
    key = `${first.slice(0, plus).toLowerCase()}+${[...name].length > 1 ? alias(name) : name.toLowerCase()}`
  }
  return keyReserved(key, surface) ? key : undefined
}

/** A global action, or one whose mode the client does not know, acts everywhere. */
const everywhere = (m: ActionMode): boolean => m === ActionMode.GLOBAL || !(m in ActionMode) || m === ActionMode.UNSPECIFIED

/** Whether two actions' keys can act in the same place. */
function overlap(a: Action, b: Action): boolean {
  if (everywhere(a.mode) || everywhere(b.mode)) return true
  if (a.mode !== b.mode) return false
  return a.mode !== ActionMode.SURFACE || a.source === b.source
}

function actsIn(a: Action, place: KeyPlace): boolean {
  if (everywhere(a.mode)) return true
  if (a.mode !== place.mode) return false
  return a.mode !== ActionMode.SURFACE || a.source === place.source
}

/**
 * Binds the catalog's actions (spec contract 5.7). A person's own binding
 * for an id replaces that action's default keys (an empty list unbinds it):
 * one in `userBindings`, or one the server applied from config.toml or a
 * folder's `[keys]` (`keysFrom`, plugin API v3 spec 10.2). A chord of the
 * person's own that starts with a reserved key is left out and raised as a
 * `key_reserved` warning. A key two actions want where they can both act
 * goes to the person's own binding first, then to the first in catalog
 * order; each lost key is in `conflicts` and raised as a `key_conflict`
 * warning.
 */
export function keymap(actions: readonly Action[], userBindings: Readonly<Record<string, readonly string[]>> = {}, warnings?: Warnings): Keymap {
  const ids = new Set(actions.map((a) => a.id))
  const unknown = Object.keys(userBindings).filter((id) => !ids.has(id))
  const given = (a: Action) => Object.hasOwn(userBindings, a.id)
  const own = (a: Action) => given(a) || a.keysFrom !== undefined
  const order = [...actions.filter(own), ...actions.filter((a) => !own(a))]
  const kept: { action: Action; key: string }[] = []
  const bound = new Map<Action, string[]>()
  const conflicts: ActionConflict[] = []
  for (const a of order) {
    const keys: string[] = []
    for (const raw of given(a) ? (userBindings[a.id] ?? []) : a.keys) {
      const key = normKey(raw)
      if (key === "" || keys.includes(key)) continue
      if (own(a) && reservedStart(key, a.mode === ActionMode.SURFACE) !== undefined) {
        warnings?.warn({ kind: "key_reserved", detail: key })
        continue
      }
      const winner = kept.find((k) => k.key === key && overlap(k.action, a))
      if (winner) {
        conflicts.push({ key, kept: winner.action.id, dropped: a.id })
        warnings?.warn({ kind: "key_conflict", detail: key })
        continue
      }
      keys.push(key)
      kept.push({ action: a, key })
    }
    bound.set(a, keys)
  }
  return {
    actions: actions.map((action) => ({ action, keys: bound.get(action) ?? [] })),
    conflicts,
    unknown,
    find: (key, place) => kept.find((k) => k.key === normKey(key) && actsIn(k.action, place))?.action,
  }
}
