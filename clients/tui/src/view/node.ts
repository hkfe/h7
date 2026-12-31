// The generic renderer for plugin views (protocol 8): one renderer for
// all plugin UI. A view is a tree of nodes, `{t, k?, p, c?}`; here it
// becomes lines a given number of columns wide, and a map of where each
// node landed, so a click or Enter can be sent back as a `view.event`
// naming the node by its path of child indices.
//
// This draws components wave A: the layout ones, Text, Badge, KeyHint,
// Time, Spinner and Progress; wave B, the collections in
// `./collections`; and wave C, Markdown, Code and Diff in `./content` and
// the Form and its fields in `./forms` (their props are in
// `./components`). A
// component it does not draw, or one the client did not declare, is
// drawn as its `fallback` text, its own `text`, or its children's text. Props arrive from a
// plugin, so every one is checked: a wrong type is ignored, never thrown
// on. Colours are theme tokens (palette names); a `#rrggbb` is ignored.

import type { Anim, AnimKind, ClientMessage, ViewColor, ViewEventKind, ViewNode } from "../model"
import { ago } from "./columns"
import { FALLBACK_MOTION } from "./motion"
import { own } from "./palette"
import { type Env, drawCollection, measureCollection } from "./collections"
import { COMPONENT_NAMES, drawnAs } from "./components"
import { contentRows, measureContent } from "./content"
import { type Stop, fieldRows, footerLine, footerWidth, formFields, formLabel, hasFocus, measureField } from "./forms"
import { type Align, type Claim, type Grid, align, blit, distribute, fromLines, grid, toLines, under } from "./layout"
import { type Line, type Style, clip, cutTo, oneRow, plain, span, width, wrap } from "./text"

/** What this renderer draws: every component of the schemas. */
export const COMPONENTS: readonly string[] = COMPONENT_NAMES

/**
 * The most rows a view draws, unless the rows given are more. It is a
 * budget, not a per-node cap: the children of a Column or Box and its
 * borders share it, so many tall children cannot add up to more.
 */
export const MAX_VIEW_ROWS = 1000

/**
 * The most cells one render draws, over all nodes. Layers of a Stack
 * overlap, so they cannot share rows; this bounds them instead. A cell is
 * paid for once, by the node that draws it, not again at each level it is
 * nested in (the protocol bounds how deep a tree nests). Once used, the
 * nodes left draw no rows. About two and a half full views at 200 columns
 * by `MAX_VIEW_ROWS`.
 */
export const MAX_VIEW_CELLS = 500_000

/** The most cells a plugin's size, gap or padding asks for: more is this many. */
export const MAX_LENGTH = 10_000

export interface RenderOptions {
  /** Exactly this many rows: cut or padded. Without it, as many as the view needs. */
  rows?: number
  /** The components the client declared; the rest fall back. Default `COMPONENTS`. */
  components?: readonly string[]
  /** `none` draws colour tokens as bold or dim. Default `truecolor`. */
  color?: ViewColor
  /** Now, in Unix ms, for `Time`. Default `Date.now()`. */
  now?: number
  /** The motion presets, for a `Spinner`'s still frame (the client spins it by its `anim`). */
  presets?: Record<string, Anim>
  /** The path of the node with the focus: a field, or a Form (its button). In a Form without it, its first field has it. */
  focus?: number[]
}

/** Where a node landed: its path of child indices from the root, and its cells. */
export interface Hit {
  path: number[]
  x: number
  y: number
  w: number
  h: number
}

export interface Rendered {
  /** Each exactly `columns` wide. */
  lines: Line[]
  columns: number
  /** Every drawn node, parents before their children, lower layers first. */
  hits: Hit[]
  /** The path of the node that drew each cell, by row then column; `undefined` where none did. */
  owners: (number[] | undefined)[][]
  /** When a `Time` in it next reads differently (Unix ms); `undefined`: never. Animations are the motion clock's. */
  next?: number
}

interface Ctx {
  known: ReadonlySet<string>
  mono: boolean
  /** Each node drawn once per size in a render: a parent may draw a child twice to size it. */
  memo?: WeakMap<object, Map<string, Drawn>>
  /** The cells this render may still draw (`MAX_VIEW_CELLS` to start). */
  cells?: number
  now: number
  presets?: Record<string, Anim>
  /** The soonest a drawn `Time` changes. */
  next?: number
  focus?: number[]
  /** While a Form's fields are drawn: the one with the focus, and its label column. */
  form?: { focus?: number[]; label: number }
}

/** A node drawn: its cells, and where it and the nodes under it landed. */
export interface Drawn {
  g: Grid
  hits: Hit[]
}

/** `tree` drawn `columns` wide. */
export function renderView(tree: ViewNode, columns: number, options: RenderOptions = {}): Rendered {
  const ctx: Ctx = { ...baseCtx(options), memo: new WeakMap(), cells: MAX_VIEW_CELLS }
  columns = Math.max(0, Math.floor(columns))
  const rows = options.rows === undefined ? undefined : Math.max(0, Math.floor(options.rows))
  if (!visible(tree)) {
    const empty = grid(columns, rows ?? 0)
    return { lines: toLines(empty), columns, hits: [], owners: ownersOf(empty) }
  }
  // A root with its own Height is that many rows high, at most the rows given;
  // the view is then cut or padded to exactly the rows given.
  const own = length(props(tree).height)
  const h = typeof own === "number" ? Math.min(own, rows ?? MAX_VIEW_ROWS, MAX_VIEW_ROWS) : rows
  // A root with its own Width (or `fit`) is drawn that wide, at the left.
  const width = length(props(tree).width)
  const w = typeof width === "number" ? Math.min(width, columns) : width === "fit" ? Math.min(natural(tree, ctx, h ?? MAX_VIEW_ROWS), columns) : columns
  let root = draw(tree, [], w, h, ctx, Math.max(rows ?? 0, MAX_VIEW_ROWS))
  if (w !== columns) {
    const full: Drawn = { g: grid(columns, root.g.rows.length), hits: [] }
    place(full, root, 0, 0)
    root = full
  }
  const { g, hits } = root
  if (rows !== undefined && g.rows.length !== rows) {
    const exact = grid(columns, rows)
    blit(exact, g, 0, 0)
    const cut = hits.filter((hit) => hit.y < rows).map((hit) => ({ ...hit, h: Math.min(hit.h, rows - hit.y) }))
    return withNext({ lines: toLines(exact), columns, hits: cut, owners: ownersOf(exact) }, ctx)
  }
  return withNext({ lines: toLines(g), columns, hits, owners: ownersOf(g) }, ctx)
}

function baseCtx(options: RenderOptions): Ctx {
  const now = num(options.now) ?? Date.now()
  const focus = Array.isArray(options.focus) ? options.focus : undefined
  return { known: new Set(options.components ?? COMPONENTS), mono: options.color === "none", now, presets: options.presets, focus }
}

function withNext(view: Rendered, ctx: Ctx): Rendered {
  return ctx.next === undefined ? view : { ...view, next: ctx.next }
}

function ownersOf(g: Grid): (number[] | undefined)[][] {
  return g.rows.map((row) => row.map((c) => c?.by))
}

/**
 * The path of the node under column `x`, row `y`: the deepest node there
 * inside the node that drew the cell, so a Box's bg on a child's empty
 * cells still names the child. Where no node drew the cell, the deepest
 * node of the topmost layer there, so a layer's undrawn cells do not hide
 * the drawn ones below it.
 */
export function nodeAt(view: Rendered, x: number, y: number): number[] | undefined {
  const owner = view.owners[y]?.[x]
  // Hits are parents before children and lower layers first, so the last
  // one under the cell is the deepest node of the topmost layer.
  let found: Hit | undefined
  for (const hit of view.hits) {
    if (x >= hit.x && x < hit.x + hit.w && y >= hit.y && y < hit.y + hit.h && (!owner || within(hit.path, owner))) found = hit
  }
  return found?.path ?? owner
}

/** Whether `path` is `root` or a node inside it. */
function within(path: number[], root: number[]): boolean {
  return path.length >= root.length && root.every((i, at) => path[at] === i)
}

/** A `view.event` request, without the `id` the connection gives it. */
export type ViewEventRequest = Omit<Extract<ClientMessage, { type: "view.event" }>, "id">

/** The `view.event` for what the user did to node `node` of a view drawn at `rev`. */
export function viewEvent(view: string, rev: number, node: number[], event: ViewEventKind, value?: unknown): ViewEventRequest {
  return value === undefined ? { type: "view.event", view, node, event, rev } : { type: "view.event", view, node, event, value, rev }
}

// Props

type Props = Record<string, unknown>

function props(node: ViewNode): Props {
  const p = (node as { p?: unknown }).p
  return p !== null && typeof p === "object" && !Array.isArray(p) ? (p as Props) : {}
}

function children(node: ViewNode): ViewNode[] {
  const c = (node as { c?: unknown }).c
  return Array.isArray(c) ? (c.filter((x) => x !== null && typeof x === "object") as ViewNode[]) : []
}

function component(node: ViewNode): string {
  return typeof node.t === "string" ? node.t : ""
}

const num = (v: unknown): number | undefined => (typeof v === "number" && Number.isFinite(v) ? v : undefined)
const cells = (v: unknown): number => Math.min(MAX_LENGTH, Math.max(0, Math.floor(num(v) ?? 0)))
const flag = (v: unknown): boolean => v === true

function str(v: unknown): string | undefined {
  if (typeof v === "string") return v
  if (typeof v === "number" && Number.isFinite(v)) return String(v)
  return undefined
}

function alignOf(v: unknown): Align | undefined {
  return v === "start" || v === "center" || v === "end" ? v : undefined
}

function visible(node: ViewNode): boolean {
  return props(node).visible !== false
}

type Length = number | "fill" | "fit" | undefined

function length(v: unknown): Length {
  if (v === "fill" || v === "fit") return v
  const n = num(v)
  return n === undefined ? undefined : Math.min(MAX_LENGTH, Math.max(0, Math.floor(n)))
}

/** A palette name: a theme token, never a colour value. */
const TOKEN = /^[a-z][a-z0-9_]{0,31}$/

function token(v: unknown): string | undefined {
  // `constructor` fits the pattern but is a name every object answers to.
  return typeof v === "string" && TOKEN.test(v) && !(v in Object.prototype) ? v : undefined
}

/** Tokens a client without colour draws bold, and ones it draws dim. */
const LOUD = new Set(["accent", "accent_dim", "heading", "strong", "err", "fail", "warn", "gold", "user_mark", "t0", "t0b"])
const QUIET = new Set(["t2", "t3", "t4", "dim", "faint", "hair", "lnum", "think_txt", "err_dim"])

/** A Text's style from its props: colours by token; for a client without colour, bold or dim by role. */
export function textStyle(p: Props, color?: ViewColor): Style | undefined {
  const out: Style = {}
  const fg = token(p.color)
  const bg = token(p.bg)
  if (color === "none") {
    if (fg && LOUD.has(fg)) out.bold = true
    if (fg && QUIET.has(fg)) out.dim = true
  } else {
    if (fg) out.fg = fg
    if (bg) out.bg = bg
  }
  if (flag(p.bold)) out.bold = true
  if (flag(p.dim)) out.dim = true
  if (flag(p.italic)) out.italic = true
  if (flag(p.underline)) out.underline = true
  const anim = animOf(p.anim)
  if (anim) out.anim = anim
  // Without colour, an anim only spins or counts (`ui/motion`).
  if (anim && color === "none") out.mono = true
  return Object.keys(out).length > 0 ? out : undefined
}

// h7-lint: mirrors enum plugins.UiMotion: the anim kinds share some motion names.
const ANIM_KINDS: ReadonlySet<string> = new Set<AnimKind>(["spin", "pulse", "sweep", "fade", "tween"])

/** An anim from a plugin, field by field: a field of the wrong type or a colour that is not a token is dropped; an unknown kind drops the anim. */
function animOf(v: unknown): Anim | undefined {
  if (typeof v === "string") return token(v) ? { preset: v } : undefined
  if (v === null || typeof v !== "object" || Array.isArray(v)) return undefined
  const a = v as Record<string, unknown>
  const out: Anim = {}
  // A kind this client does not know drops the whole anim: the text is drawn still.
  if (a.kind !== undefined && a.kind !== null) {
    if (typeof a.kind !== "string" || !ANIM_KINDS.has(a.kind)) return undefined
    out.kind = a.kind as AnimKind
  }
  const preset = token(a.preset)
  if (preset) out.preset = preset
  const ease = token(a.ease)
  if (ease) out.ease = ease
  if (typeof a.loop === "boolean") out.loop = a.loop
  const from = token(a.from)
  if (from) out.from = from
  const to = token(a.to)
  if (to) out.to = to
  for (const key of ["ms", "delay_ms", "strength", "width", "from_value"] as const) {
    const n = num(a[key])
    if (n !== undefined) out[key] = n
  }
  if (Array.isArray(a.frames) && a.frames.length > 0 && a.frames.every((f) => typeof f === "string")) out.frames = (a.frames as string[]).map(oneRow)
  return Object.keys(out).length > 0 ? out : undefined
}

// Badge, KeyHint, Time, Spinner, Progress

/** A one-row component, `w` wide at most. */
function leafLine(node: ViewNode, w: number, ctx: Ctx): Line {
  const p = props(node)
  switch (component(node)) {
    case "Badge":
      return badgeLine(p, w, ctx)
    case "KeyHint":
      return keyHintLine(p, w, ctx)
    default:
      return progressLine(p, w, ctx)
  }
}

/** One row drawn in the rows given (`h`, else one), within `max`. */
function drawLine(line: Line, w: number, h: number | undefined, max: number): Drawn {
  const rows = h ?? capRows(1, undefined, max)
  const g = fromLines(rows > 0 && w > 0 ? [line] : [], w)
  while (g.rows.length < rows) g.rows.push(new Array(g.w).fill(undefined))
  g.rows.length = rows
  return { g, hits: [] }
}

/** ` dev ` in the badge colours; without colour, `[dev]`. Too narrow, the text is cut inside them. */
function badgeLine(p: Props, w: number, ctx: Ctx): Line {
  const text = oneRow(str(p.text) ?? "")
  const style: Style = ctx.mono ? { bold: true } : { fg: token(p.color) ?? "badge_fg", bg: token(p.bg) ?? "badge_bg", bold: true }
  const [open, close] = ctx.mono ? ["[", "]"] : [" ", " "]
  if (width(text) + 2 <= w) return [span(open + text + close, style)]
  if (w >= 3) return [span(open + cutTo(text, w - 2) + close, style)]
  return w > 0 ? [span(cutTo(text, w), style)] : []
}

/** The `[key, label]` pairs of a KeyHint; an entry that is not one or two strings is skipped. */
function hintPairs(v: unknown): [string, string | undefined][] {
  if (!Array.isArray(v)) return []
  const out: [string, string | undefined][] = []
  for (const pair of v) {
    if (!Array.isArray(pair) || pair.length < 1 || pair.length > 2 || !pair.every((x) => typeof x === "string")) continue
    out.push([oneRow(pair[0] as string), pair[1] === undefined ? undefined : oneRow(pair[1] as string)])
  }
  return out
}

/** `enter open · esc back`: each key bold, then what it does. The hints that do not fit drop, the last first. */
function keyHintLine(p: Props, w: number, ctx: Ctx): Line {
  const pairs = hintPairs(p.keys)
  const key: Style = ctx.mono ? { bold: true } : { fg: "t1", bold: true }
  const quiet = textStyle({ color: "t3" }, ctx.mono ? "none" : undefined)
  const line = (n: number): Line =>
    pairs.slice(0, n).flatMap(([k, label], i) => [
      ...(i > 0 ? [span(" · ", quiet)] : []),
      span(k, key),
      ...(label ? [span(` ${label}`, quiet)] : []),
    ])
  for (let n = pairs.length; n > 0; n--) {
    const out = line(n)
    if (width(plain(out)) <= w) return out
  }
  // Not even the first fits: it is cut.
  return pairs.length > 0 && w > 0 ? [span(cutTo(plain(line(1)), w), key)] : []
}

/** A Time's text at `now`, and when it next changes (Unix ms). */
function timeText(p: Props, now: number): { text: string; next?: number } {
  const at = num(p.at_ms)
  if (at === undefined || at <= 0) return { text: "" }
  const two = (n: number) => String(n).padStart(2, "0")
  if (p.format === "clock") {
    const d = new Date(at)
    // Past the range of a Date it is invalid: no clock, not `NaN:NaN`.
    if (Number.isNaN(d.getTime())) return { text: "" }
    return { text: `${two(d.getHours())}:${two(d.getMinutes())}` }
  }
  const gone = Math.max(0, now - at)
  const s = Math.floor(gone / 1000)
  // Before it, it reads 0 until it comes.
  const after = (unit: number) => (now < at ? at : now + unit - (gone % unit))
  if (p.format === "elapsed") {
    const h = Math.floor(s / 3600)
    const m = Math.floor((s % 3600) / 60)
    return { text: h > 0 ? `${h}:${two(m)}:${two(s % 60)}` : `${m}:${two(s % 60)}`, next: after(1000) }
  }
  // `ago`: 41s, 9m, 2h, 1d, as the list's `ago` cells.
  const unit = s < 60 ? 1000 : s < 3600 ? 60_000 : s < 86_400 ? 3_600_000 : 86_400_000
  return { text: ago(at, now), next: after(unit) }
}

/** A Spinner's preset: its own, if a name, else `spinner`. */
function spinPreset(p: Props): string {
  return token(p.preset) ?? "spinner"
}

/** A Spinner's still frame: its preset's first, found as the motion module finds it. The client spins it by its `anim`. */
function stillFrame(p: Props, ctx: Ctx): string {
  const name = spinPreset(p)
  const preset = (ctx.presets && own(ctx.presets, name)) ?? own(FALLBACK_MOTION.presets, name)
  const first = Array.isArray(preset?.frames) && typeof preset.frames[0] === "string" ? oneRow(preset.frames[0]) : ""
  return first !== "" ? first : "⠋"
}

/** The cells a Progress wants for its bar, besides its label. */
export const PROGRESS_WIDTH = 10

/** A bar filled to its share in half cells (`█`, `▌`), the rest its track (`─`), then the label. */
function progressLine(p: Props, w: number, ctx: Ctx): Line {
  const mono = ctx.mono ? "none" : undefined
  const label = oneRow(str(p.label) ?? "")
  const labelStyle = textStyle({ color: "t2" }, mono)
  // In a measure, the bar wants its ten cells.
  const bar = w >= MAX_LENGTH ? PROGRESS_WIDTH : label ? w - width(label) - 1 : w
  if (bar < 1) return label && w > 0 ? [span(cutTo(label, w), labelStyle)] : []
  const share = Math.min(1, Math.max(0, num(p.progress) ?? 0))
  const halves = Math.round(share * 2 * bar)
  const fill = "█".repeat(Math.floor(halves / 2)) + (halves % 2 ? "▌" : "")
  const rest = bar - Math.ceil(halves / 2)
  return [
    ...(fill ? [span(fill, textStyle({ color: token(p.color) ?? "meter_on" }, mono))] : []),
    ...(rest > 0 ? [span("─".repeat(rest), textStyle({ color: token(p.track) ?? "meter_off" }, mono))] : []),
    ...(label ? [span(` ${label}`, labelStyle)] : []),
  ]
}

// Fallbacks

/** What a client draws for a node it cannot: its `fallback`, its own `text`, or its children's text. */
export function fallbackText(node: ViewNode): string {
  const p = props(node)
  const own = str(p.fallback) ?? str(p.text)
  if (own !== undefined) return own
  return children(node)
    .filter(visible)
    .map(fallbackText)
    .filter((t) => t !== "")
    .join(" ")
}

/** The component a node is drawn as: its own, or `""` for its fallback text (also when a required prop is missing). */
function kind(node: ViewNode, ctx: Ctx): string {
  return drawnAs(component(node), props(node), ctx.known)
}

// Measuring

/** The columns `node` wants: its natural width (in `options.rows` rows, when given). */
export function measure(node: ViewNode, options: RenderOptions = {}): number {
  const rows = options.rows === undefined ? MAX_VIEW_ROWS : Math.max(0, Math.floor(options.rows))
  return natural(node, baseCtx(options), rows)
}

/** The columns `node` wants when it has at most `rows` rows: a Box under two rows has no border (`drawBox`). */
function natural(node: ViewNode, ctx: Ctx, rows: number): number {
  if (!visible(node)) return 0
  const p = props(node)
  const fixed = length(p.width)
  if (typeof fixed === "number") return fixed
  const tall = length(p.height)
  if (typeof tall === "number") rows = Math.min(rows, tall)
  const kids = children(node).filter(visible)
  switch (kind(node, ctx)) {
    case "Text":
      return textWidth(str(p.text) ?? "")
    case "Spacer":
      return 0
    case "Badge":
    case "KeyHint":
    case "Progress":
      return width(plain(leafLine(node, MAX_LENGTH, ctx)))
    case "Time":
      return textWidth(timeText(p, ctx.now).text)
    case "Spinner":
      return width(stillFrame(p, ctx))
    case "List":
    case "Table":
    case "Tree":
    case "Tabs":
      // A field in a collection is not its Form's: it keeps its own label column.
      return inForm(ctx, undefined, () => measureCollection(kind(node, ctx), p, rows, envOf(node, [], ctx, rows)))
    case "Markdown":
    case "Code":
    case "Diff":
      return measureContent(kind(node, ctx), p)
    case "TextField":
    case "NumberField":
    case "Toggle":
    case "Select":
      return measureField(kind(node, ctx), p, ctx.form?.label)
    case "Form": {
      const label = formLabel(formFields(node, [], ctx.known))
      const inner = inForm(ctx, { focus: [], label }, () => Math.max(0, ...kids.map((c) => natural(c, ctx, rows))))
      return Math.max(inner, footerWidth(p))
    }
    case "Row": {
      const widths = kids.map((c) => natural(c, ctx, rows))
      return widths.reduce((a, b) => a + b, 0) + cells(p.gap) * Math.max(0, kids.length - 1)
    }
    case "Column":
    case "Stack":
      return Math.max(0, ...kids.map((c) => natural(c, ctx, rows)))
    case "Box": {
      const box = boxFrame(p)
      const edge = rows < 2 ? 0 : box.edge
      const pad = box.pad
      const inner = Math.max(0, ...kids.map((c) => natural(c, ctx, rows - 2 * edge)))
      // The title and notes are drawn on the border: without one, they are not.
      const title = edge ? str(p.title) : undefined
      const right = edge ? str(p.right) : undefined
      const footer = edge ? str(p.footer) : undefined
      // `╭─ title ─╮`: the title and six cells of border. With a note on
      // the right, `╭─ title ── note ─╮`: both and nine (`edgeLine`); a
      // note alone, or the footer's, `╰── note ─╯`: six.
      const head = title ? textWidth(title) + 6 : 0
      const notes = right ? textWidth(right) + (title ? textWidth(title) + 9 : 6) : 0
      const foot = footer ? textWidth(footer) + 6 : 0
      return Math.max(inner + 2 * edge + 2 * pad, head, notes, foot)
    }
    default:
      return textWidth(fallbackText(node))
  }
}

function textWidth(text: string): number {
  return Math.max(0, ...text.split("\n").map((l) => width(oneRow(l))))
}

// Drawing

/**
 * `node` drawn `w` wide, and `h` rows high when given (else as high as it
 * needs); `max` is the most rows it and everything under it may draw.
 */
function draw(node: ViewNode, path: number[], w: number, h: number | undefined, ctx: Ctx, max: number): Drawn {
  const key = `${path.join(",")}:${w}:${h ?? ""}:${max}`
  const seen = ctx.memo?.get(node)?.get(key)
  if (seen) return seen
  if (ctx.cells !== undefined && ctx.cells <= 0) return { g: grid(w, 0), hits: [] }
  const before = ctx.cells
  const out = drawNode(node, path, w, h === undefined ? undefined : Math.min(h, max), ctx, Math.max(0, max))
  if (ctx.memo) {
    let sizes = ctx.memo.get(node)
    if (!sizes) ctx.memo.set(node, (sizes = new Map()))
    sizes.set(key, out)
  }
  // A node and the nodes under it pay for its cells once: what its children
  // already paid for is not paid again at each level up, so nesting costs
  // only the cells a node draws itself (a Box's frame, a Column's gaps).
  // Overlapping Stack layers each pay for their own. A row with no columns
  // is still a row to hold.
  if (before !== undefined && ctx.cells !== undefined) ctx.cells = Math.min(ctx.cells, before - Math.max(1, w) * out.g.rows.length)
  return out
}

function drawNode(node: ViewNode, path: number[], w: number, h: number | undefined, ctx: Ctx, max: number): Drawn {
  const p = props(node)
  const own: Hit = { path, x: 0, y: 0, w, h: 0 }
  let out: Drawn
  switch (kind(node, ctx)) {
    case "Text":
      out = drawText(str(p.text) ?? "", p, w, h, ctx, max)
      break
    case "Spacer":
      out = { g: grid(w, h ?? 0), hits: [] }
      break
    case "Badge":
    case "KeyHint":
    case "Progress":
      out = drawLine(leafLine(node, w, ctx), w, h, max)
      break
    case "Time": {
      const time = timeText(p, ctx.now)
      if (time.next !== undefined) ctx.next = Math.min(ctx.next ?? time.next, time.next)
      out = drawText(time.text, p, w, h, ctx, max)
      break
    }
    case "Spinner":
      out = drawText(stillFrame(p, ctx), { color: p.color, anim: p.spinning === false ? undefined : spinPreset(p) }, w, h, ctx, max)
      break
    case "Row":
      out = drawRow(node, path, w, h, ctx, max)
      break
    case "Column":
      out = drawColumn(node, path, w, h, ctx, max)
      break
    case "Stack":
      out = drawStack(node, path, w, h, ctx, max)
      break
    case "Box":
      out = drawBox(node, path, w, h, ctx, max)
      break
    case "List":
    case "Table":
    case "Tree":
    case "Tabs":
      // A field in a collection is not its Form's: its own focus and label column.
      out = inForm(ctx, undefined, () => drawCollection(kind(node, ctx), p, w, h, max, envOf(node, path, ctx, max)))
      break
    case "Markdown":
    case "Code":
    case "Diff":
      out = drawRows(contentRows(kind(node, ctx), p, w, h ?? max), w, h, ctx)
      break
    case "TextField":
    case "NumberField":
    case "Toggle":
    case "Select": {
      const focused = hasFocus(path, ctx.form ? ctx.form.focus : ctx.focus)
      out = drawRows(fieldRows(kind(node, ctx), p, w, h ?? max, { focused, label: ctx.form?.label, mono: ctx.mono }), w, h, ctx)
      break
    }
    case "Form":
      out = drawForm(node, path, w, h, ctx, max)
      break
    default:
      out = drawText(fallbackText(node), p, w, h, ctx, max)
  }
  own.h = out.g.rows.length
  // The cells no child drew are this node's own.
  for (const row of out.g.rows) for (const c of row) if (c && !c.by) c.by = path
  return { g: out.g, hits: [own, ...out.hits] }
}

/** What a collection draws its children with: child `i` is the i-th of `children(node)`, as in a path. */
function envOf(node: ViewNode, path: number[], ctx: Ctx, rows: number): Env {
  const kids = children(node)
  const shownAt = (i: number) => {
    const c = kids[i]
    return c && visible(c) ? c : undefined
  }
  const child = (i: number, w: number, h: number | undefined, most: number) => {
    const c = shownAt(i)
    return c ? draw(c, [...path, i], Math.max(0, w), h, ctx, Math.max(0, Math.min(most, rows))) : undefined
  }
  return {
    mono: ctx.mono,
    child,
    cell: (i, w) => child(i, w, 1, 1),
    natural: (i, n) => {
      const c = shownAt(i)
      return c ? natural(c, ctx, Math.max(0, Math.min(n, rows))) : 0
    },
    place,
  }
}

/** Ready rows drawn `w` wide, `h` high if given; without colour, by role (`textStyle`). */
function drawRows(rows: Line[], w: number, h: number | undefined, ctx: Ctx): Drawn {
  const g = fromLines(ctx.mono ? rows.map((l) => l.map((s) => span(s.text, monoStyle(s.style)))) : rows, w)
  const height = h ?? g.rows.length
  while (g.rows.length < height) g.rows.push(new Array(g.w).fill(undefined))
  g.rows.length = height
  return { g, hits: [] }
}

/** A renderer's style for a client without colour: tokens as bold or dim, no background. */
function monoStyle(style: Style | undefined): Style | undefined {
  if (!style) return undefined
  const out = textStyle({ color: style.fg, bold: style.bold, dim: style.dim, italic: style.italic, underline: style.underline }, "none")
  return style.strike ? { ...out, strike: true } : out
}

/** `run` with `ctx` inside a Form: its focus and label column, then as it was. */
function inForm<T>(ctx: Ctx, form: Ctx["form"], run: () => T): T {
  const before = ctx.form
  ctx.form = form
  try {
    return run()
  } finally {
    ctx.form = before
  }
}

/**
 * A Form: its children one under another, their fields' labels lined up
 * and the focus on one of them (the first, unless `focus` names one or
 * the Form); then a blank row and its submit button and keys.
 */
function drawForm(node: ViewNode, path: number[], w: number, h: number | undefined, ctx: Ctx, max: number): Drawn {
  const fields: Stop[] = formFields(node, path, ctx.known)
  const onForm = hasFocus(path, ctx.focus)
  // With no focus set, the first field has it; with the focus elsewhere
  // (a field in its Tabs), none of its stops does.
  const at = ctx.focus === undefined ? fields[0] : fields.find((f) => hasFocus(f.path, ctx.focus))
  const focus = onForm || (ctx.focus === undefined && !at) ? path : at?.path
  const room = h ?? max
  const kids = shown(node)
  // The footer and the row over it come out of the rows the fields may use.
  const foot = Math.min(room, kids.length > 0 ? 2 : 1)
  const body = inForm(ctx, { focus, label: formLabel(fields, w) }, () =>
    stackRows(kids, path, w, h === undefined ? undefined : h - foot, 0, undefined, ctx, max - foot),
  )
  const bodyH = body.g.rows.length
  const out: Drawn = { g: grid(w, h ?? capRows(bodyH + foot, undefined, max)), hits: [] }
  place(out, body, 0, 0)
  if (foot > 0) {
    const line = footerLine(props(node), focus === path, w, ctx.mono)
    place(out, drawRows([line], w, 1, ctx), 0, Math.min(bodyH + foot, out.g.rows.length) - 1)
  }
  return out
}

/** `n` rows, at most the `h` given and at most the `max` left. */
function capRows(n: number, h: number | undefined, max: number): number {
  return Math.max(0, Math.min(n, h ?? max, max))
}

function drawText(text: string, p: Props, w: number, h: number | undefined, ctx: Ctx, max: number): Drawn {
  const style = textStyle(p, ctx.mono ? "none" : undefined)
  const mode = p.overflow === "wrap" || p.overflow === "clip" ? p.overflow : "ellipsis"
  const rows: Line[] = []
  // Only the rows it may draw are cut and wrapped: the lines after them are never read.
  const most = h ?? max
  for (let at = 0; at <= text.length && rows.length < most; ) {
    const end = text.indexOf("\n", at)
    const part = text.slice(at, end < 0 ? text.length : end)
    at = end < 0 ? text.length + 1 : end + 1
    const line = [span(oneRow(part), style)]
    if (w <= 0) rows.push([])
    else if (mode === "wrap") rows.push(...wrap(line, w))
    else if (mode === "clip") rows.push(clip(line, w))
    else rows.push([span(cutTo(part, w), style)])
  }
  const height = h ?? capRows(rows.length, undefined, max)
  const g = fromLines(rows.slice(0, height), w)
  while (g.rows.length < height) g.rows.push(new Array(g.w).fill(undefined))
  // A background covers the Text's whole room, not just its characters.
  if (style?.bg) under(g, { bg: style.bg })
  return { g, hits: [] }
}

/** A child, with its index among all children (the path counts the hidden ones too). */
type Child = { node: ViewNode; index: number }

function shown(node: ViewNode): Child[] {
  return children(node)
    .map((n, index) => ({ node: n, index }))
    .filter((c) => visible(c.node))
}

/** A child's claim on its parent's main axis: a fixed size, a share (`fill`, `grow`), or what it wants. */
function claim(c: ViewNode, size: Length, want: () => number, ctx: Ctx): Claim {
  const grow = Math.min(MAX_LENGTH, Math.max(0, num(props(c).grow) ?? (kind(c, ctx) === "Spacer" ? 1 : 0)))
  if (typeof size === "number") return { base: size, grow: 0 }
  if (size === "fill") return { base: 0, grow: Math.max(1, grow) }
  return { base: want(), grow }
}

function place(into: Drawn, child: Drawn, x: number, y: number): void {
  blit(into.g, child.g, x, y)
  const h = into.g.rows.length
  for (const hit of child.hits) {
    const hx = hit.x + x
    const hy = hit.y + y
    const x0 = Math.max(0, hx)
    const y0 = Math.max(0, hy)
    const x1 = Math.min(into.g.w, hx + hit.w)
    const y1 = Math.min(h, hy + hit.h)
    if (x1 > x0 && y1 > y0) into.hits.push({ path: hit.path, x: x0, y: y0, w: x1 - x0, h: y1 - y0 })
  }
}

// Side by side, a Row's children share its columns, so each may take all
// of its rows (`h`, else `max`): the cells stay within `w` by `max` (and
// `MAX_VIEW_CELLS`).
function drawRow(node: ViewNode, path: number[], w: number, h: number | undefined, ctx: Ctx, max: number): Drawn {
  const p = props(node)
  const kids = shown(node)
  const gap = cells(p.gap)
  const gaps = gap * Math.max(0, kids.length - 1)
  const widths = distribute(
    kids.map((c) => claim(c.node, length(props(c.node).width), () => natural(c.node, ctx, Math.min(h ?? max, max)), ctx)),
    w - gaps,
  )
  const drawn = sideBySide(
    kids,
    (c, i, rows) => draw(c.node, [...path, c.index], widths[i]!, rows, ctx, Math.min(h ?? max, max)),
    h,
    max,
  )
  const height = h ?? Math.max(0, ...drawn.map((d) => d.g.rows.length))
  const out: Drawn = { g: grid(w, height), hits: [] }
  let x = 0
  drawn.forEach((d, i) => {
    place(out, d, x, align(alignOf(p.align), height, d.g.rows.length))
    x += widths[i]! + gap
  })
  return out
}

/**
 * Children that share rows (a Row's, a Stack's layers), drawn: a `fill`
 * child takes all the rows, `h` if given, else the rows the others take,
 * so it is drawn after them. With no others it is as high as it needs.
 */
function sideBySide(kids: Child[], drawOne: (c: Child, i: number, rows: number | undefined) => Drawn, h: number | undefined, max: number): Drawn[] {
  const fill = (c: Child) => length(props(c.node).height) === "fill"
  const out: Drawn[] = new Array(kids.length)
  kids.forEach((c, i) => {
    if (fill(c)) return
    const ch = length(props(c.node).height)
    out[i] = drawOne(c, i, typeof ch === "number" ? capRows(ch, h, max) : undefined)
  })
  const others = out.filter((d) => d !== undefined)
  const rows = h ?? (others.length > 0 ? Math.max(0, ...others.map((d) => d.g.rows.length)) : undefined)
  kids.forEach((c, i) => {
    if (fill(c)) out[i] = drawOne(c, i, rows)
  })
  return out
}

/** How wide a child of a Column or Stack is drawn: its Width, else all the room (or what it wants, when aligned). */
function crossWidth(c: ViewNode, w: number, rows: number, how: Align | undefined, ctx: Ctx): number {
  const size = length(props(c).width)
  if (typeof size === "number") return Math.min(size, w)
  if (size === "fill") return w
  if (size === "fit" || (how !== undefined && how !== "start")) return Math.min(natural(c, ctx, rows), w)
  return w
}

function drawColumn(node: ViewNode, path: number[], w: number, h: number | undefined, ctx: Ctx, max: number): Drawn {
  const p = props(node)
  const how = alignOf(p.align)
  return stackRows(shown(node), path, w, h, capRows(cells(p.gap), h, max), how, ctx, max)
}

/**
 * Children top to bottom; with `h` given, growers share the spare rows and
 * the rest is cut. Each child gets the rows left of `h` (or `max`) after
 * those above it; once none are left, the rest are not drawn.
 */
function stackRows(kids: Child[], path: number[], w: number, h: number | undefined, gap: number, how: Align | undefined, ctx: Ctx, max: number): Drawn {
  const room = h ?? max
  const widths = kids.map((c) => crossWidth(c.node, w, room, how, ctx))
  let used = 0
  const first = kids.map((c, i): Drawn => {
    const left = room - used
    const size = length(props(c.node).height)
    // A `fill` child takes only the rows the others leave (its claim is 0),
    // so it is drawn after them and does not use up theirs.
    if (left <= 0 || (h !== undefined && size === "fill")) {
      used += gap
      return { g: grid(widths[i]!, 0), hits: [] }
    }
    const d = draw(c.node, [...path, c.index], widths[i]!, typeof size === "number" ? capRows(size, h, left) : undefined, ctx, left)
    used += d.g.rows.length + gap
    return d
  })
  const gaps = gap * Math.max(0, kids.length - 1)
  let drawn = first
  let heights = first.map((d) => d.g.rows.length)
  let after = kids.map(() => gap)
  if (h !== undefined) {
    // Each gap is a claim between two children, so short of rows a gap is
    // cut with the child after it: no rows go to a gap before nothing.
    const sizes = distribute(
      kids.flatMap((c, i) => {
        const one = claim(c.node, length(props(c.node).height), () => first[i]!.g.rows.length, ctx)
        return i === 0 ? [one] : [{ base: gap, grow: 0 }, one]
      }),
      h,
    )
    heights = kids.map((_, i) => sizes[2 * i]!)
    after = kids.map((_, i) => sizes[2 * i + 1] ?? 0)
    drawn = kids.map((c, i) => (heights[i] === first[i]!.g.rows.length ? first[i]! : draw(c.node, [...path, c.index], widths[i]!, heights[i], ctx, max)))
  }
  const total = h ?? capRows(heights.reduce((a, b) => a + b, 0) + gaps, undefined, max)
  const out: Drawn = { g: grid(w, total), hits: [] }
  let y = 0
  drawn.forEach((d, i) => {
    place(out, d, align(how, w, widths[i]!), y)
    y += heights[i]! + after[i]!
  })
  return out
}

/** Layers over each other, each within its rows (`h`, else `max`); `MAX_VIEW_CELLS` bounds how many are drawn. */
function drawStack(node: ViewNode, path: number[], w: number, h: number | undefined, ctx: Ctx, max: number): Drawn {
  const how = alignOf(props(node).align)
  const kids = shown(node)
  const widths = kids.map((c) => crossWidth(c.node, w, Math.min(h ?? max, max), how, ctx))
  const drawn = sideBySide(kids, (c, i, rows) => draw(c.node, [...path, c.index], widths[i]!, rows, ctx, Math.min(h ?? max, max)), h, max)
  const height = h ?? Math.max(0, ...drawn.map((d) => d.g.rows.length))
  const out: Drawn = { g: grid(w, height), hits: [] }
  drawn.forEach((d, i) => place(out, d, align(how, w, widths[i]!), 0))
  return out
}

const BORDERS = {
  round: { tl: "╭", tr: "╮", bl: "╰", br: "╯", h: "─", v: "│" },
  single: { tl: "┌", tr: "┐", bl: "└", br: "┘", h: "─", v: "│" },
}

/** A Box's border cells (0 or 1 a side) and padding columns (default 1 with a border, else 0). */
function boxFrame(p: Props): { edge: number; pad: number } {
  const edge = p.border === "none" ? 0 : 1
  const pad = num(p.padding) === undefined ? edge : cells(p.padding)
  return { edge, pad }
}

function drawBox(node: ViewNode, path: number[], w: number, h: number | undefined, ctx: Ctx, max: number): Drawn {
  const p = props(node)
  const box = boxFrame(p)
  // Under two rows there is no room for a top and bottom border: the children only.
  const edge = (h ?? max) < 2 ? 0 : box.edge
  const pad = box.pad
  const inner = Math.max(0, w - 2 * edge - 2 * pad)
  const innerH = h === undefined ? undefined : Math.max(0, h - 2 * edge)
  // The borders come out of the rows the body may use.
  const body = stackRows(shown(node), path, inner, innerH, 0, undefined, ctx, max - 2 * edge)
  const bodyH = body.g.rows.length
  const out: Drawn = { g: grid(w, bodyH + 2 * edge), hits: [] }
  if (edge) {
    const lines = p.border === "single" ? BORDERS.single : BORDERS.round
    const color = ctx.mono ? undefined : token(p.border_color) ?? "t3"
    const border: Style = color ? { fg: color } : { dim: true }
    const top = edgeLine(lines.tl, lines.tr, lines.h, w, border, str(p.title), str(p.right))
    const bottom = edgeLine(lines.bl, lines.br, lines.h, w, border, undefined, str(p.footer))
    const side = Array.from({ length: bodyH }, (): Line => [span(lines.v, border), span(" ".repeat(Math.max(0, w - 2))), span(lines.v, border)])
    const frame = fromLines([top, ...side, bottom], w)
    // The space between the sides is not drawn: only the border is.
    for (const row of frame.rows.slice(1, -1)) for (let x = 1; x < w - 1; x++) row[x] = undefined
    blit(out.g, frame, 0, 0)
  }
  place(out, body, edge + pad, edge)
  const bg = ctx.mono ? undefined : token(p.bg)
  if (bg) under(out.g, { bg })
  return out
}

/** A top or bottom border: a title on the left, a note on the right; a title too wide is cut, a note that does not fit goes. */
function edgeLine(left: string, right: string, rule: string, w: number, border: Style, title?: string, note?: string): Line {
  if (w < 2) return [span(left.repeat(w), border)]
  const room = w - 2
  let t = title ? oneRow(title) : ""
  // `─ title ` and at least one rule after it.
  if (t && width(t) + 4 > room) t = room - 4 >= 2 ? cutTo(t, room - 4) : ""
  const head = t ? [span(`${rule} `, border), span(t, border), span(" ", border)] : []
  const headW = t ? width(t) + 3 : 0
  const n = note ? oneRow(note) : ""
  const tail = n && headW + width(n) + 4 <= room ? [span(" ", border), span(n, border), span(` ${rule}`, border)] : []
  const tailW = tail.length > 0 ? width(n) + 3 : 0
  return [span(left, border), ...head, span(rule.repeat(Math.max(0, room - headW - tailW)), border), ...tail, span(right, border)]
}
