// Plugin panels (spec 9.6) over the replica. A plugin's panel is a Panel
// node at plugin/<name>/panel/<id>: a title and elements of a fixed set of
// kinds. The SDK decodes them and runs a button's command; each client
// draws every kind its own way. Nothing here throws: an element that cannot
// be read is skipped with a `bad_value` warning, and an element of a kind
// this client does not know is kept as kind `unknown` (the client shows one
// line saying so in its place) with an `unknown_panel_element` warning.

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"

import { CommandReplySchema, CommandRequestSchema } from "../gen/pb/h7/svc/plugin_pb.js"
import { type PanelElement, PanelElementKind, PanelElementKindSchema, PanelElementSchema } from "../gen/pb/h7/svc/plugins_pb.js"
import type { Replica, ReplicaNode } from "../replica/replica.js"
import type { H7Client } from "./client.js"
import type { DecodedOption } from "./option.js"
import { field, list, type Prop, str } from "./tolerant.js"
import type { Warnings } from "./warnings.js"

/** What a text element means; each client picks its own look for it. */
export type PanelTone = "normal" | "dim" | "ok" | "warn" | "error"

const TONES: ReadonlySet<string> = new Set(["normal", "dim", "ok", "warn", "error"])

export type PanelItemView = { readonly label: string; readonly detail: string }

/** One element as a client draws it: by kind, with only that kind's fields. */
export type PanelElementView =
  | { readonly kind: "text"; readonly id: string; readonly text: string; readonly tone: PanelTone }
  | { readonly kind: "list"; readonly id: string; readonly items: readonly PanelItemView[] }
  | { readonly kind: "table"; readonly id: string; readonly columns: readonly string[]; readonly rows: readonly (readonly string[])[] }
  | { readonly kind: "progress"; readonly id: string; readonly label: string; readonly value: number; readonly detail: string }
  /** `options` are the ids of the plugin's own catalog Options (see panelFormOptions). */
  | { readonly kind: "form"; readonly id: string; readonly options: readonly string[] }
  | { readonly kind: "button"; readonly id: string; readonly label: string; readonly command: string; readonly args: string }
  /** A kind this client does not know: `detail` names it, as sent. */
  | { readonly kind: "unknown"; readonly id: string; readonly detail: string }

export interface PanelView {
  /** The Panel node's address. */
  readonly address: string
  /** The plugin's address, plugin/<name>: a button's command runs there. */
  readonly plugin: string
  /** The plugin's name, the `<name>` of `plugin:<name>`. */
  readonly pluginName: string
  /** The panel's id within its plugin. */
  readonly id: string
  readonly title: string
  readonly elements: readonly PanelElementView[]
}

const PANEL = /^(h7:\/\/[^/]+\/[^/]+\/plugin\/([^/]+))\/panel\/([^/]+)$/

/** The proto name of a kind number, lower case without the prefix (`text`), or the number. */
function kindName(n: number): string {
  const v = PanelElementKindSchema.values.find((x) => x.number === n)
  return v ? v.localName.toLowerCase() : String(n)
}

function fromProto(e: PanelElement): PanelElementView {
  const id = e.id
  switch (e.kind) {
    case PanelElementKind.TEXT:
      return { kind: "text", id, text: e.text, tone: (TONES.has(e.tone) ? e.tone : "normal") as PanelTone }
    case PanelElementKind.LIST:
      return { kind: "list", id, items: e.items.map((i) => ({ label: i.label, detail: i.detail })) }
    case PanelElementKind.TABLE:
      return { kind: "table", id, columns: [...e.columns], rows: e.rows.map((r) => [...r.cells]) }
    case PanelElementKind.PROGRESS: {
      const value = Number.isFinite(e.value) ? Math.min(1, Math.max(0, e.value)) : 0
      return { kind: "progress", id, label: e.label, value, detail: e.detail }
    }
    case PanelElementKind.FORM:
      return { kind: "form", id, options: [...e.options] }
    case PanelElementKind.BUTTON:
      return { kind: "button", id, label: e.label, command: e.command, args: e.args }
    default:
      return { kind: "unknown", id, detail: kindName(e.kind) }
  }
}

function isDict(p: Prop): boolean {
  return typeof p === "object" && p !== null && !Array.isArray(p) && !(p instanceof Uint8Array)
}

/** A kind given as a number or as its name (`text`, `PANEL_ELEMENT_KIND_TEXT`), any case; undefined for a name no kind has. */
function kindNumber(p: Prop | undefined): number | undefined {
  if (typeof p === "number") return p
  if (typeof p !== "string") return undefined
  const want = p.toUpperCase()
  return PanelElementKindSchema.values.find((v) => v.name === want || v.localName === want)?.number
}

const strings = (p: Prop | undefined) => list(p).filter((s): s is string => typeof s === "string")

/**
 * One element from encoded bytes, or from a dict keyed by the schema's
 * field names. A dict whose kind is a name this client does not know is
 * that name, to show as it was sent.
 */
function elementFrom(item: Prop): PanelElement | { readonly id: string; readonly unknown: string } | undefined {
  if (item instanceof Uint8Array) {
    try {
      return fromBinary(PanelElementSchema, item)
    } catch {
      return undefined
    }
  }
  if (!isDict(item) || typeof field(item, "id") !== "string") return undefined
  const rawKind = field(item, "kind")
  const kind = kindNumber(rawKind)
  if (kind === undefined) return { id: str(field(item, "id")), unknown: typeof rawKind === "string" ? rawKind : "(none)" }
  const value = field(item, "value")
  return create(PanelElementSchema, {
    id: str(field(item, "id")),
    kind,
    text: str(field(item, "text")),
    tone: str(field(item, "tone")),
    items: list(field(item, "items")).map((i) => ({ label: str(field(i, "label")), detail: str(field(i, "detail")) })),
    columns: strings(field(item, "columns")),
    rows: list(field(item, "rows")).map((r) => ({ cells: strings(field(r, "cells")) })),
    label: str(field(item, "label")),
    value: typeof value === "number" ? value : 0,
    detail: str(field(item, "detail")),
    options: strings(field(item, "options")),
    command: str(field(item, "command")),
    args: str(field(item, "args")),
  })
}

/** The Panel node `node` as a client draws it, or undefined when it is not a plugin's Panel node. */
export function panelOf(node: ReplicaNode, warnings?: Warnings): PanelView | undefined {
  if (node.type !== "Panel") return undefined
  const m = PANEL.exec(node.address)
  if (!m) return undefined
  const elements: PanelElementView[] = []
  for (const item of list(node.props.get("elements"))) {
    const e = elementFrom(item)
    if (!e) {
      warnings?.warn({ kind: "bad_value", address: node.address, detail: "PanelElement" })
      continue
    }
    const view: PanelElementView = "unknown" in e ? { kind: "unknown", id: e.id, detail: e.unknown } : fromProto(e)
    if (view.kind === "unknown") warnings?.warn({ kind: "unknown_panel_element", address: node.address, detail: view.detail })
    elements.push(view)
  }
  return { address: node.address, plugin: m[1]!, pluginName: decodeURIComponent(m[2]!), id: decodeURIComponent(m[3]!), title: str(node.props.get("title")), elements }
}

/** Every plugin panel in the replica, by plugin name and then panel id. */
export function panels(replica: Replica, warnings?: Warnings): PanelView[] {
  return replica
    .ofType("Panel")
    .flatMap((n) => panelOf(n, warnings) ?? [])
    .sort((a, b) => (a.pluginName === b.pluginName ? cmp(a.id, b.id) : cmp(a.pluginName, b.pluginName)))
}

const cmp = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0)

/**
 * A form element's Options: those of the catalog's `settings` whose id it
 * names and whose `source` is the panel's own plugin (`plugin:<name>`), in
 * the element's order. An id that names no such Option is left out, so a
 * panel can never show another plugin's or a builtin setting.
 */
export function panelFormOptions(panel: PanelView, form: Extract<PanelElementView, { kind: "form" }>, settings: readonly DecodedOption[]): DecodedOption[] {
  const source = `plugin:${panel.pluginName}`
  return form.options.flatMap((id) => settings.find((o) => o.id === id && o.source === source) ?? [])
}

/**
 * Runs a button's command: `plugin.command` on the panel's own plugin, so
 * only that plugin's commands can run. True when the plugin ran it. Errors
 * are the server's H7Error, thrown. The call names the plugin by its whole
 * address, so the client must be connected with an `addressOf` that sends a
 * whole `h7://` address there (as the TUI's `tuiAddressOf` does).
 */
export async function pressPanelButton(client: H7Client, panel: PanelView, button: Extract<PanelElementView, { kind: "button" }>, thread?: string): Promise<boolean> {
  const req = create(CommandRequestSchema, { name: button.command, args: button.args, ...(thread ? { thread } : {}) })
  const reply = await client.transport.call(panel.plugin, "command", toBinary(CommandRequestSchema, req))
  return fromBinary(CommandReplySchema, reply).ran
}
