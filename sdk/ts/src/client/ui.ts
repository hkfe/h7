// Plugin UI (spec 9.6) over the replica. A plugin mounts a tree of fixed
// components in a slot: a Mount node at plugin/<name>/ui/<id>, its tree in
// pre-order in `nodes`. It may offer palettes and working-line words: an
// Accent node at plugin/<name>/accent/<id>. The SDK decodes both and sends a
// person's input back with `plugin.ui_event` at the mount owner's address;
// each client draws every component its own way. Nothing here throws: a
// node that cannot be read is skipped with a `bad_value` warning (and so is
// what hangs under it), a component this client does not know is kept as
// `unknown` (the client draws its fallback) with an `unknown_ui_component`
// warning, and a mount in a slot this client does not know is left out with
// an `unknown_ui_slot` warning.

// h7-lint: mirrors enum plugins.UiSlot: the UI checks list the slots.
// h7-lint: mirrors enum plugins.UiComponent: the UI checks list the components.
// h7-lint: mirrors enum plugins.PanelElementKind: the component list holds its names too.
// h7-lint: mirrors enum intents.Tone: the UI checks list the tones.
// h7-lint: mirrors enum plugins.UiMotion: the UI checks list the motions.
import { create, type DescEnum, fromBinary, toBinary } from "@bufbuild/protobuf"

import { UiEventReplySchema, UiEventRequestSchema } from "../gen/pb/h7/svc/plugin_pb.js"
import { AccentKindSchema, UiColorSchema, UiComponentSchema, UiMotionSchema, type UiNode, UiNodeSchema, UiShowSchema, UiSlotSchema } from "../gen/pb/h7/svc/plugins_pb.js"
import type { Replica, ReplicaNode } from "../replica/replica.js"
import type { H7Client } from "./client.js"
import { settingId } from "./catalog.js"
import type { DecodedOption } from "./option.js"
import { bool, field, list, num, type Prop, str } from "./tolerant.js"
import type { Warnings } from "./warnings.js"

/** Where a mount shows. */
export type UiSlot = "screen" | "sidebar" | "status" | "toast" | "decoration" | "card"
/** When a screen mount shows: in the plugin UI list, now, or when the person is idle. */
export type UiShow = "listed" | "now" | "idle"
/** What a node's words mean; each client picks its own look for it. */
export type UiTone = "normal" | "dim" | "accent" | "ok" | "warn" | "error"
/**
 * How a text or badge moves (spec 9.6): a preset the client runs on its own
 * clock, a still frame under reduced motion. "" for none, and for a preset
 * this client does not know.
 */
export type UiMotion = "" | "spin" | "pulse" | "sweep" | "twinkle"
/** The kinds of input a node answers. */
export type UiEventKind = "press" | "toggle" | "select" | "change" | "submit"

/** The fixed components (spec 9.6), and `unknown` for one from a newer server. */
export type UiComponent =
  | "stack"
  | "row"
  | "split"
  | "scroll"
  | "tabs"
  | "text"
  | "markdown"
  | "code"
  | "table"
  | "list"
  | "tree"
  | "progress"
  | "badge"
  | "chart"
  | "grid"
  | "divider"
  | "button"
  | "toggle"
  | "select"
  | "input"
  | "form"
  | "unknown"

export const UI_SLOTS: readonly UiSlot[] = ["screen", "sidebar", "status", "toast", "decoration", "card"]
export const UI_COMPONENTS: readonly Exclude<UiComponent, "unknown">[] = [
  "stack",
  "row",
  "split",
  "scroll",
  "tabs",
  "text",
  "markdown",
  "code",
  "table",
  "list",
  "tree",
  "progress",
  "badge",
  "chart",
  "grid",
  "divider",
  "button",
  "toggle",
  "select",
  "input",
  "form",
]

const TONES: ReadonlySet<string> = new Set(["normal", "dim", "accent", "ok", "warn", "error"])
const MOTIONS: ReadonlySet<string> = new Set(["spin", "pulse", "sweep", "twinkle"])
const EVENTS: ReadonlySet<string> = new Set(["press", "toggle", "select", "change", "submit"])
const KNOWN: ReadonlySet<string> = new Set(UI_COMPONENTS)

/** One entry of a list, tree, tabs or select, or one legend entry of a grid (`id` is the cell's character). */
export interface UiItemView {
  readonly id: string
  readonly label: string
  readonly detail: string
  /** tree: how deep, 0 at the top. */
  readonly depth: number
  readonly tone: UiTone
}

export interface UiSeriesView {
  readonly label: string
  readonly values: readonly number[]
}

/**
 * One node of a mount's tree, with its children. Every field is there;
 * only those of its component mean anything (the schema's UiNode says which).
 */
export interface UiNodeView {
  /** Child indices from the root joined by dots, "" for the root: events name the node by it. */
  readonly path: string
  readonly component: UiComponent
  /** The component's name as sent: for `unknown`, what the client may name. */
  readonly name: string
  readonly key: string
  /** What a client without this component draws instead. */
  readonly fallback: string
  /** The event kinds the node answers. */
  readonly events: readonly UiEventKind[]
  readonly text: string
  readonly tone: UiTone
  /** text, badge: its motion preset, "" for none. */
  readonly motion: UiMotion
  readonly title: string
  readonly label: string
  readonly detail: string
  readonly language: string
  readonly placeholder: string
  readonly items: readonly UiItemView[]
  readonly selected: string
  readonly columns: readonly string[]
  readonly rows: readonly (readonly string[])[]
  /** progress: held to 0..1. */
  readonly value: number
  readonly on: boolean
  /** split: the first child's share, held to 0..1; 0 is half. */
  readonly ratio: number
  readonly vertical: boolean
  readonly multiline: boolean
  /** chart: line, bar or sparkline (anything else is drawn as a line). */
  readonly chart: string
  readonly series: readonly UiSeriesView[]
  /** grid: one string per row, one character per cell, a space empty; at most 256 by 256. */
  readonly cells: readonly string[]
  readonly legend: readonly UiItemView[]
  readonly pixels: boolean
  /** form: the plugin's own setting keys (see uiFormOptions). */
  readonly options: readonly string[]
  readonly submit: string
  readonly children: readonly UiNodeView[]
}

export interface MountView {
  /** The Mount node's address. */
  readonly address: string
  /** The plugin's address, plugin/<name>: its events go there. */
  readonly plugin: string
  readonly pluginName: string
  /** The mount's id within its plugin: events name the mount by it. */
  readonly id: string
  readonly slot: UiSlot
  /** screen only; `listed` when not set. */
  readonly show: UiShow
  readonly title: string
  readonly order: number
  /** decoration, card (and status, optionally): the thread (h7://...); "" for none. */
  readonly target: string
  /** decoration: the entry seq it goes under; card: the entry it follows, 0 for the end. */
  readonly at: number
  /** The tree; undefined while it has none. */
  readonly root: UiNodeView | undefined
  /**
   * Why the plugin's latest draw failed (one line), "" when it drew: the
   * tree is then the last good one, or none if it never drew.
   */
  readonly problem: string
  /** The one window that draws it (h7://<owner>/<node>/client/<id>); "" or unset for every window. See shownNow. */
  readonly client?: string
}

export interface AccentView {
  readonly address: string
  readonly plugin: string
  readonly pluginName: string
  readonly id: string
  readonly kind: "palette" | "words"
  readonly label: string
  /** palette: #rrggbb by tone (normal, dim, accent, ok, warn, error, bg, border); a colour that is not #rrggbb is left out. */
  readonly colors: Readonly<Record<string, string>>
  /** words: the working-line words. */
  readonly words: readonly string[]
}

const MOUNT = /^(h7:\/\/[^/]+\/[^/]+\/plugin\/([^/]+))\/ui\/([^/]+)$/
const ACCENT = /^(h7:\/\/[^/]+\/[^/]+\/plugin\/([^/]+))\/accent\/([^/]+)$/
const COLOR_TONES: ReadonlySet<string> = new Set([...TONES, "bg", "border"])

/** An enum value's lower-case name (`screen` for UI_SLOT_SCREEN), from its number or a name in any case. */
function enumName(e: DescEnum, p: Prop | undefined): string | undefined {
  if (typeof p === "number") {
    const v = e.values.find((x) => x.number === p)
    return v ? v.localName.toLowerCase() : String(p)
  }
  if (typeof p === "bigint") return enumName(e, Number(p))
  if (typeof p !== "string" || p === "") return undefined
  const want = p.toUpperCase()
  const v = e.values.find((x) => x.name === want || x.localName === want)
  return v ? v.localName.toLowerCase() : p
}

const tone = (s: string): UiTone => (TONES.has(s) ? (s as UiTone) : "normal")
const motion = (p: Prop | undefined): UiMotion => {
  const name = enumName(UiMotionSchema, p) ?? ""
  return MOTIONS.has(name) ? (name as UiMotion) : ""
}
const clamp01 = (n: number) => (Number.isFinite(n) ? Math.min(1, Math.max(0, n)) : 0)
const strings = (p: Prop | undefined) => list(p).filter((s): s is string => typeof s === "string")

function item(i: { id: string; label: string; detail: string; depth: number; tone: string }): UiItemView {
  return { id: i.id, label: i.label, detail: i.detail, depth: Math.max(0, Math.floor(i.depth)), tone: tone(i.tone) }
}

function itemFrom(p: Prop): UiItemView {
  return item({ id: str(field(p, "id")), label: str(field(p, "label")), detail: str(field(p, "detail")), depth: num(field(p, "depth")), tone: str(field(p, "tone")) })
}

/** A node as read off the wire, before it is put in its tree. */
type Flat = Omit<UiNodeView, "children"> & { readonly depth: number }

function fromProto(n: UiNode): Flat {
  const name = enumName(UiComponentSchema, n.component) ?? String(n.component)
  return {
    path: n.path,
    depth: n.depth,
    component: KNOWN.has(name) ? (name as UiComponent) : "unknown",
    name,
    key: n.key,
    fallback: n.fallback,
    events: n.events.filter((e): e is UiEventKind => EVENTS.has(e)),
    text: n.text,
    tone: tone(n.tone),
    motion: motion(n.motion),
    title: n.title,
    label: n.label,
    detail: n.detail,
    language: n.language,
    placeholder: n.placeholder,
    items: n.items.map(item),
    selected: n.selected,
    columns: [...n.columns],
    rows: n.rows.map((r) => [...r.cells]),
    value: clamp01(n.value),
    on: n.on,
    ratio: clamp01(n.ratio),
    vertical: n.vertical,
    multiline: n.multiline,
    chart: n.chart,
    series: n.series.map((s) => ({ label: s.label, values: s.values.filter(Number.isFinite) })),
    cells: n.cells.slice(0, 256).map((r) => [...r].slice(0, 256).join("")),
    legend: n.legend.map(item),
    pixels: n.pixels,
    options: [...n.options],
    submit: n.submit,
  }
}

function isDict(p: Prop): boolean {
  return typeof p === "object" && p !== null && !Array.isArray(p) && !(p instanceof Uint8Array)
}

/** One node from encoded bytes, or from a dict keyed by the schema's field names. */
function flatFrom(p: Prop): Flat | undefined {
  if (p instanceof Uint8Array) {
    try {
      return fromProto(fromBinary(UiNodeSchema, p))
    } catch {
      return undefined
    }
  }
  if (!isDict(p) || typeof field(p, "path") !== "string") return undefined
  const name = enumName(UiComponentSchema, field(p, "component")) ?? "(none)"
  const depth = field(p, "depth")
  return {
    path: str(field(p, "path")),
    depth: typeof depth === "bigint" ? Number(depth) : num(depth),
    component: KNOWN.has(name) ? (name as UiComponent) : "unknown",
    name,
    key: str(field(p, "key")),
    fallback: str(field(p, "fallback")),
    events: strings(field(p, "events")).filter((e): e is UiEventKind => EVENTS.has(e)),
    text: str(field(p, "text")),
    tone: tone(str(field(p, "tone"))),
    motion: motion(field(p, "motion")),
    title: str(field(p, "title")),
    label: str(field(p, "label")),
    detail: str(field(p, "detail")),
    language: str(field(p, "language")),
    placeholder: str(field(p, "placeholder")),
    items: list(field(p, "items")).map(itemFrom),
    selected: str(field(p, "selected")),
    columns: strings(field(p, "columns")),
    rows: list(field(p, "rows")).map((r) => strings(field(r, "cells"))),
    value: clamp01(num(field(p, "value"))),
    on: bool(field(p, "on")),
    ratio: clamp01(num(field(p, "ratio"))),
    vertical: bool(field(p, "vertical")),
    multiline: bool(field(p, "multiline")),
    chart: str(field(p, "chart")),
    series: list(field(p, "series")).map((s) => ({ label: str(field(s, "label")), values: list(field(s, "values")).filter((v): v is number => typeof v === "number" && Number.isFinite(v)) })),
    cells: strings(field(p, "cells"))
      .slice(0, 256)
      .map((r) => [...r].slice(0, 256).join("")),
    legend: list(field(p, "legend")).map(itemFrom),
    pixels: bool(field(p, "pixels")),
    options: strings(field(p, "options")),
    submit: str(field(p, "submit")),
  }
}

/**
 * A mount's `nodes` (pre-order: each node's children follow it at depth +
 * 1) as its tree. The first node is the root. A node that cannot be read,
 * or that is deeper than a child of the node before it, is skipped with all
 * under it. Undefined when there is no root.
 */
export function uiTree(nodes: readonly Prop[], warnings?: Warnings, address?: string): UiNodeView | undefined {
  type Built = Flat & { children: Built[] }
  const stack: Built[] = []
  let root: Built | undefined
  // Skipping a bad node's subtree: nodes deeper than it are skipped too.
  let skipBelow: number | undefined
  for (const raw of nodes) {
    const flat = flatFrom(raw)
    if (flat && skipBelow !== undefined && flat.depth > skipBelow) continue
    skipBelow = undefined
    const depth = flat?.depth ?? -1
    if (!flat || depth < 0 || depth > stack.length || (depth === 0 && root !== undefined) || (depth > 0 && root === undefined)) {
      warnings?.warn({ kind: "bad_value", ...(address ? { address } : {}), detail: "UiNode" })
      if (flat) skipBelow = flat.depth
      continue
    }
    if (flat.component === "unknown") warnings?.warn({ kind: "unknown_ui_component", ...(address ? { address } : {}), detail: flat.name })
    const node: Built = { ...flat, children: [] }
    stack.length = depth
    if (depth === 0) root = node
    else stack[depth - 1]!.children.push(node)
    stack.push(node)
  }
  const strip = (n: Built): UiNodeView => {
    const { depth: _, children, ...rest } = n
    return { ...rest, children: children.map(strip) }
  }
  return root ? strip(root) : undefined
}

/** The Mount node `node` as a client draws it; undefined when it is not a plugin's Mount or its slot is one this client does not know. */
export function mountOf(node: ReplicaNode, warnings?: Warnings): MountView | undefined {
  if (node.type !== "Mount") return undefined
  const m = MOUNT.exec(node.address)
  if (!m) return undefined
  const slot = enumName(UiSlotSchema, node.props.get("slot")) ?? "(none)"
  if (!(UI_SLOTS as readonly string[]).includes(slot)) {
    warnings?.warn({ kind: "unknown_ui_slot", address: node.address, detail: slot })
    return undefined
  }
  const show = enumName(UiShowSchema, node.props.get("show"))
  const at = node.props.get("at")
  return {
    address: node.address,
    plugin: m[1]!,
    pluginName: decodeURIComponent(m[2]!),
    id: decodeURIComponent(m[3]!),
    slot: slot as UiSlot,
    show: show === "now" || show === "idle" ? show : "listed",
    title: str(node.props.get("title")),
    order: num(node.props.get("order")),
    target: str(node.props.get("target")),
    at: typeof at === "bigint" ? Number(at) : Math.max(0, Math.floor(num(at))),
    root: uiTree(list(node.props.get("nodes")), warnings, node.address),
    problem: str(node.props.get("problem")),
    client: str(node.props.get("client")),
  }
}

const cmp = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0)
const byOrder = (a: MountView, b: MountView) => a.order - b.order || cmp(a.pluginName, b.pluginName) || cmp(a.id, b.id)

/** Every plugin mount in the replica, by order, then plugin name, then id. */
export function mounts(replica: Replica, warnings?: Warnings): MountView[] {
  return replica
    .ofType("Mount")
    .flatMap((n) => mountOf(n, warnings) ?? [])
    .sort(byOrder)
}

/** The mounts in `slot`, by order, then plugin name, then id. */
export function mountsIn(replica: Replica, slot: UiSlot, warnings?: Warnings): MountView[] {
  return mounts(replica, warnings).filter((m) => m.slot === slot)
}

/** The decoration and card mounts on thread `thread` (its h7:// address), by order, then plugin name, then id. */
export function mountsOn(replica: Replica, thread: string, warnings?: Warnings): MountView[] {
  return mounts(replica, warnings).filter((m) => (m.slot === "decoration" || m.slot === "card") && m.target === thread)
}

/**
 * The Accent node `node`; undefined when it is not a plugin's Accent or its
 * kind is one this client does not know (an `unknown_enum` warning). A
 * colour that cannot be read is left out with a `bad_value` warning.
 */
export function accentOf(node: ReplicaNode, warnings?: Warnings): AccentView | undefined {
  if (node.type !== "Accent") return undefined
  const m = ACCENT.exec(node.address)
  if (!m) return undefined
  const kind = enumName(AccentKindSchema, node.props.get("kind"))
  if (kind !== "palette" && kind !== "words") {
    warnings?.warn({ kind: "unknown_enum", address: node.address, detail: `AccentKind:${kind ?? "(none)"}` })
    return undefined
  }
  const colors: Record<string, string> = {}
  for (const c of list(node.props.get("colors"))) {
    let t: string
    let v: string
    if (c instanceof Uint8Array) {
      // A UiColor: field 1 tone, field 2 color, both strings.
      const read = readColor(c)
      if (!read) {
        warnings?.warn({ kind: "bad_value", address: node.address, detail: "UiColor" })
        continue
      }
      ;[t, v] = read
    } else {
      t = str(field(c, "tone"))
      v = str(field(c, "color"))
    }
    if (COLOR_TONES.has(t) && /^#[0-9a-fA-F]{6}$/.test(v)) colors[t] = v.toLowerCase()
  }
  return {
    address: node.address,
    plugin: m[1]!,
    pluginName: decodeURIComponent(m[2]!),
    id: decodeURIComponent(m[3]!),
    kind,
    label: str(node.props.get("label")),
    colors,
    words: strings(node.props.get("words")).filter((w) => w.trim() !== ""),
  }
}

function readColor(b: Uint8Array): [string, string] | undefined {
  try {
    const c = fromBinary(UiColorSchema, b)
    return [c.tone, c.color]
  } catch {
    return undefined
  }
}

/** Every plugin accent (of `kind`, if given), by plugin name, then id. */
export function accents(replica: Replica, kind?: AccentView["kind"], warnings?: Warnings): AccentView[] {
  return replica
    .ofType("Accent")
    .flatMap((n) => accentOf(n, warnings) ?? [])
    .filter((a) => kind === undefined || a.kind === kind)
    .sort((a, b) => cmp(a.pluginName, b.pluginName) || cmp(a.id, b.id))
}

/** The node at `path` in `root` ("" is the root), if there is one. */
export function uiNodeAt(root: UiNodeView | undefined, path: string): UiNodeView | undefined {
  if (!root) return undefined
  if (path === "") return root
  let node: UiNodeView | undefined = root
  for (const part of path.split(".")) {
    node = node?.children[Number(part)]
    if (!node) return undefined
  }
  return node
}

/**
 * A form node's Options: those of the catalog's `settings` whose key it
 * names and whose `source` is the mount's own plugin (`plugin:<name>`), in
 * the node's order. The node names the plugin's own keys (`model`); the
 * catalog lists them as `<plugin>/<key>`. A key that names no such Option
 * is left out, so a form can never show another plugin's or a builtin
 * setting.
 */
export function uiFormOptions(mount: MountView, form: UiNodeView, settings: readonly DecodedOption[]): DecodedOption[] {
  const source = `plugin:${mount.pluginName}`
  return form.options.flatMap((key) => settings.find((o) => o.source === source && o.id === settingId(mount.pluginName, key)) ?? [])
}

/** What a person did on a node: its path, the kind, and the value (toggle: true or false; select: the entry id; change: the text; press and submit: empty). */
export interface UiEvent {
  readonly path: string
  readonly kind: UiEventKind
  readonly value?: string
}

/**
 * Sends `event` with `plugin.ui_event` to the mount's own plugin, so a
 * plugin only ever gets events for its own UI. True when the plugin
 * handled it. Errors are the server's H7Error, thrown
 * (`h7/plugin_ui_unknown` when the mount or the node's handler is gone).
 * The client must be connected with an `addressOf` that sends a whole
 * `h7://` address there.
 */
export async function sendUiEvent(client: H7Client, mount: MountView, event: UiEvent, thread?: string): Promise<boolean> {
  const req = create(UiEventRequestSchema, { mount: mount.id, path: event.path, kind: event.kind, value: event.value ?? "", ...(thread ? { thread } : {}) })
  const reply = await client.transport.call(mount.plugin, "ui_event", toBinary(UiEventRequestSchema, req))
  return fromBinary(UiEventReplySchema, reply).handled
}
