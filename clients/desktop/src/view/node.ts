// The generic renderer for plugin views (protocol 8): one renderer for
// all plugin UI. A view is a tree of nodes, `{t, k?, p, c?}`; here it
// becomes a small plain tree of elements, which `ui/view` puts on the
// page. Each element has the path of child indices of the node that drew
// it, as a `view.event` names the node.
//
// This draws the TUI's wave A: the layout components, Text, Badge,
// KeyHint, Time, Spinner and Progress; and of its collections the List
// (./list), which the models plugin's float needs. A component it does not draw, or
// one the client did not declare, is drawn as its `fallback` text, its own
// `text`, or its children's text. Props arrive from a plugin, so every one
// is checked: a wrong type is ignored, never thrown on. Colours are theme
// tokens (palette names); a `#rrggbb` is ignored. Anims are not drawn yet:
// a text with one is still, and a Spinner shows its first frame.

import type { ViewNode } from "../protocol"
import { drawnAs } from "./components"
import { type Entry, entriesOf, selectedAt } from "./list"
import { MAX_VIEW_ROWS, type Style, alignOf, cells, claimOf, columns, fixedHeight, inColumn, inRow, inStack, length, num, rows as rowsHigh } from "./layout"
import { colorVar, own } from "./palette"

/** What this renderer draws; the rest of the schemas' components fall back. */
export const DRAWN: readonly string[] = ["Row", "Column", "Stack", "Box", "Spacer", "Text", "Badge", "KeyHint", "Time", "Spinner", "Progress", "List"]

/** The most elements one view draws: once used, the nodes left are not drawn. */
export const MAX_VIEW_ELEMENTS = 5000

/** The most characters one view draws, over all its texts. */
export const MAX_VIEW_CHARS = 500_000

/** The deepest a node is drawn. The server sends about 48 levels at most. */
export const MAX_DEPTH = 64

export interface DrawOptions {
  /** Exactly this many rows: cut or padded. Without it, as many as the view needs. */
  rows?: number
  /** The components the client declared; the rest fall back. Default `DRAWN`. */
  components?: readonly string[]
  /** Now, in Unix ms, for `Time`. Default `Date.now()`. */
  now?: number
  /** What the elements' ids begin with, one of its own for each view on the page. Without it a List says its selected row only on the row. */
  ids?: string
  /** What a List is called, for a screen reader. */
  label?: string
}

/** An element to make. `text` comes before `children`. */
export interface Drawn {
  tag: "div" | "span"
  class?: string
  style?: Style
  text?: string
  /** What it is to a screen reader (`role`, `aria-*`), its id, and whether it can have the focus. Names and roles are only ever this file's own. */
  attrs?: Record<string, string>
  /** A List's row that can be chosen: its item's id. `path` is the List's. */
  item?: string
  /** The node that drew it. */
  path: number[]
  children: Drawn[]
  /** On the root: when a `Time` in the view next reads differently (Unix ms). */
  next?: number
}

interface Ctx {
  known: ReadonlySet<string>
  now: number
  /** The elements and characters this view may still draw. */
  elements: number
  chars: number
  /** The soonest a drawn `Time` changes. */
  next?: number
  /** The background things are drawn on: the page's, or that of the Box around them. */
  ground: string
  ids: string | undefined
  label: string | undefined
  /** In a Stack's upper layer: text hides what is under it, as a terminal's cell does. */
  covers: boolean
}

/** `tree` as elements. */
export function draw(tree: ViewNode, options: DrawOptions = {}): Drawn {
  const ctx: Ctx = {
    known: new Set((options.components ?? DRAWN).filter((name) => DRAWN.includes(name))),
    now: num(options.now) ?? Date.now(),
    elements: MAX_VIEW_ELEMENTS,
    chars: MAX_VIEW_CHARS,
    ground: colorVar("bg")!,
    ids: options.ids,
    label: options.label,
    covers: false,
  }
  const rows = options.rows === undefined ? undefined : cells(options.rows)
  const given: Style = rows === undefined ? { "max-height": rowsHigh(MAX_VIEW_ROWS) } : { height: rowsHigh(rows) }
  const root: Drawn = { tag: "div", class: "view", style: { ...given, overflow: "hidden" }, path: [], children: [] }
  if (visible(tree)) {
    const p = props(tree)
    // The root is laid out as the only child of a Column: its own Width and
    // Height hold, and without a Height it takes all the rows given.
    const claim = claimOf(p, 0)
    if (claim.height === undefined && rows !== undefined) claim.height = "fill"
    Object.assign(root.style!, COLUMN)
    root.children = one(drawNode(tree, [], rows ?? MAX_VIEW_ROWS, ctx), inColumn(claim, undefined))
  }
  if (ctx.next !== undefined) root.next = ctx.next
  return root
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

function str(v: unknown): string | undefined {
  if (typeof v === "string") return v
  if (typeof v === "number" && Number.isFinite(v)) return String(v)
  return undefined
}

function visible(node: ViewNode): boolean {
  return props(node).visible !== false
}

/** The CSS of a theme token; `undefined` for anything else, a colour value too. */
function token(v: unknown): string | undefined {
  return typeof v === "string" ? colorVar(v) : undefined
}

/** A Text's style from its props. Dim text is the theme's dim grey unless it has a colour. */
export function textStyle(p: Props): Style {
  const out: Style = {}
  const fg = token(p.color) ?? (p.dim === true && p.color !== "fg" ? token("t3") : undefined)
  const bg = token(p.bg)
  if (fg) out.color = fg
  if (bg) out["background-color"] = bg
  if (p.bold === true) out["font-weight"] = "bold"
  if (p.italic === true) out["font-style"] = "italic"
  if (p.underline === true) out["text-decoration-line"] = "underline"
  return out
}

/** Control characters, and the bidi controls that reorder what follows. */
const CONTROLS = /[\p{Cc}\u202a-\u202e\u2066-\u2069]/gu

/** `text` safe to draw on one row: tabs become spaces and other control characters, newlines included, are dropped. */
function oneRow(text: string): string {
  return text.replace(/\t/g, "    ").replace(CONTROLS, "")
}

/** As much of `text` as the view may still draw, on at most `rows` rows. */
function take(text: string, rows: number, ctx: Ctx): string {
  const out: string[] = []
  // Only the rows it may draw are read.
  for (let at = 0; at <= text.length && out.length < rows && ctx.chars > 0; ) {
    const found = text.indexOf("\n", at)
    const end = found < 0 ? text.length : found
    const part = text.slice(at, Math.min(end, at + ctx.chars))
    ctx.chars -= part.length + 1
    out.push(oneRow(part))
    at = end + 1
  }
  return out.join("\n")
}

// Drawing

const COLUMN: Style = { display: "flex", "flex-direction": "column" }

/** Text on rows of its own: a row is kept when it is empty, and what is too wide ends in `…`. */
const ROWS: Style = { "white-space": "pre", overflow: "hidden", "text-overflow": "ellipsis", "min-height": "1lh" }

/** `drawn`, if it was, with the size its parent gives it. */
function one(drawn: Drawn | undefined, size: Style): Drawn[] {
  return drawn ? [{ ...drawn, style: { ...drawn.style, ...size } }] : []
}

/** An element inside a node's own, such as a Box's title; none when the view may draw no more. */
function part(tag: Drawn["tag"], path: number[], text: string, style: Style, ctx: Ctx): Drawn[] {
  if (ctx.elements <= 0) return []
  ctx.elements -= 1
  if (ctx.covers && text) style = { "background-color": ctx.ground, ...style }
  return [{ tag, style, text: take(text, 1, ctx), path, children: [] }]
}

/** `node` as an element; `rows` is the most rows it has, as far as is known before it is laid out. */
function drawNode(node: ViewNode, path: number[], rows: number, ctx: Ctx): Drawn | undefined {
  if (ctx.elements <= 0 || path.length >= MAX_DEPTH) return undefined
  ctx.elements -= 1
  const p = props(node)
  const tall = length(p.height)
  if (typeof tall === "number") rows = Math.min(rows, tall)
  const name = drawnAs(component(node), p, ctx.known)
  const el = (style: Style, kids: Drawn[]): Drawn => ({ tag: "div", class: `view-${name.toLowerCase()}`, style, path, children: kids })
  switch (name) {
    case "Row": {
      const style: Style = { display: "flex", "align-items": alignOf(p.align) ?? "start", "column-gap": columns(cells(p.gap)), overflow: "hidden" }
      return el(style, drawKids(node, path, rows, ctx, inRow))
    }
    case "Column": {
      const how = alignOf(p.align)
      const style: Style = { ...COLUMN, "row-gap": rowsHigh(cells(p.gap)), overflow: "hidden" }
      return el(style, drawKids(node, path, rows, ctx, (c) => inColumn(c, how)))
    }
    case "Stack": {
      const how = alignOf(p.align)
      const style: Style = { display: "grid", "grid-template-columns": "minmax(0, 1fr)", "align-items": "start", overflow: "hidden" }
      return el(style, drawKids(node, path, rows, ctx, (c) => inStack(c, how), true))
    }
    case "Box":
      return drawBox(node, path, rows, ctx, el)
    case "Spacer":
      return el({}, [])
    case "Badge": {
      const style: Style = { ...ROWS, display: "inline-block", "max-width": "100%", "box-sizing": "border-box", "vertical-align": "top", padding: "0 1ch" }
      style.color = token(p.color) ?? token("badge_fg")!
      style["background-color"] = token(p.bg) ?? token("badge_bg")!
      style["font-weight"] = "bold"
      // In an element of its own: the badge is as wide as its text, whatever room the node gets.
      return el(ROWS, part("span", path, str(p.text) ?? "", style, ctx))
    }
    case "KeyHint":
      return el(ROWS, keyHints(p, path, ctx))
    case "Time": {
      const time = timeText(p, ctx.now)
      if (time.next !== undefined) ctx.next = Math.min(ctx.next ?? time.next, time.next)
      return drawText("view-time", time.text, p, path, rows, ctx)
    }
    case "Spinner":
      return drawText("view-spinner", stillFrame(p), { color: p.color }, path, rows, ctx)
    case "Progress":
      return el({ display: "flex", "align-items": "center", overflow: "hidden", "min-height": "1lh" }, progress(p, path, ctx))
    case "List":
      return drawList(node, p, path, rows, ctx, el)
    case "Text":
      return drawText("view-text", str(p.text) ?? "", p, path, rows, ctx)
    default:
      return drawText("view-fallback", fallbackText(node), p, path, rows, ctx)
  }
}

/** The shown children of `node`, sized by `size`; `layers`: each over the one before. A path counts the hidden ones too. */
function drawKids(node: ViewNode, path: number[], rows: number, ctx: Ctx, size: (claim: ReturnType<typeof claimOf>, last: boolean) => Style, layers = false): Drawn[] {
  const covers = ctx.covers
  const shown = children(node)
    .map((n, index) => ({ node: n, index }))
    .filter((c) => visible(c.node))
  const out: Drawn[] = []
  for (const [i, c] of shown.entries()) {
    if (ctx.elements <= 0) break
    const p = props(c.node)
    ctx.covers = covers || (layers && i > 0)
    const grow = drawnAs(component(c.node), p, ctx.known) === "Spacer" ? 1 : 0
    out.push(...one(drawNode(c.node, [...path, c.index], rows, ctx), size(claimOf(p, grow), i === shown.length - 1)))
  }
  ctx.covers = covers
  return out
}

/** A List: a row for each item, child i its content. All of them: what holds the view scrolls, not the List. */
function drawList(node: ViewNode, p: Props, path: number[], rows: number, ctx: Ctx, el: (style: Style, kids: Drawn[]) => Drawn): Drawn {
  const items = entriesOf(p.items)
  const list = (kids: Drawn[]) => el({ ...COLUMN, overflow: "hidden" }, kids)
  if (items.length === 0) return list(part("div", path, str(p.empty) ?? "", { ...ROWS, color: token("t3")! }, ctx))
  const selected = selectedAt(items, p.selected)
  // As it is on the wire: a child's place is its item's, also when one before it is no node.
  const c: unknown = (node as { c?: unknown }).c
  const contents: unknown[] = Array.isArray(c) ? c : []
  const id = (entry: Entry) => `${ctx.ids}-${[...path, entry.index].join("-")}`
  const out: Drawn[] = []
  for (const [i, entry] of items.entries()) {
    if (ctx.elements <= 0) break
    ctx.elements -= 1
    const style: Style = { display: "flex", flex: "0 0 auto", "min-height": "1lh", "padding-left": columns(2 * entry.depth) }
    const { ground } = ctx
    if (i === selected) style["background-color"] = ctx.ground = token("sel_bg")!
    const content = contents[entry.index]
    const known = content !== null && typeof content === "object" && visible(content as ViewNode)
    const kids = known ? one(drawNode(content as ViewNode, [...path, entry.index], rows, ctx), { flex: "1 1 auto", "min-width": "0" }) : []
    ctx.ground = ground
    if (entry.dim) kids.forEach(dimmed)
    const attrs: Record<string, string> = entry.heading ? { role: "presentation" } : { role: "option", "aria-selected": String(i === selected) }
    if (ctx.ids !== undefined) attrs.id = id(entry)
    out.push({ tag: "div", class: "view-item", style, attrs, ...(entry.heading ? {} : { item: entry.id }), path, children: kids })
  }
  const attrs: Record<string, string> = { role: "listbox", tabindex: "0" }
  if (ctx.label) attrs["aria-label"] = ctx.label
  const at = items[selected]
  if (at && ctx.ids !== undefined) attrs["aria-activedescendant"] = id(at)
  return { ...list(out), attrs }
}

/** A dim item's text, whatever colours it has. */
function dimmed(drawn: Drawn) {
  if (drawn.text) drawn.style = { ...drawn.style, color: token("t4")! }
  drawn.children.forEach(dimmed)
}

function drawText(name: string, text: string, p: Props, path: number[], rows: number, ctx: Ctx): Drawn {
  const style: Style = { ...ROWS, ...textStyle(p) }
  if (p.overflow === "clip") style["text-overflow"] = "clip"
  if (p.overflow === "wrap") {
    style["white-space"] = "pre-wrap"
    style["overflow-wrap"] = "anywhere"
  }
  const shown = take(text, Math.min(rows, MAX_VIEW_ROWS), ctx)
  // Behind the text alone: the element may be as wide as the layer.
  if (ctx.covers && shown && ctx.elements > 0) {
    ctx.elements -= 1
    const cover: Drawn = { tag: "span", style: { "background-color": style["background-color"] ?? ctx.ground }, text: shown, path, children: [] }
    return { tag: "div", class: name, style, path, children: [cover] }
  }
  return { tag: "div", class: name, style, text: shown, path, children: [] }
}

/**
 * A Box: its title and the note on the right over its children, its
 * footer under them, a border around it all. The TUI draws the titles on
 * the border; here they are rows inside it.
 */
function drawBox(node: ViewNode, path: number[], rows: number, ctx: Ctx, el: (style: Style, kids: Drawn[]) => Drawn): Drawn {
  const p = props(node)
  const wanted = p.border !== "none"
  // Under two rows there is no room for a border, nor for the titles: the children only.
  const edge = wanted && rows >= 2
  const pad = num(p.padding) === undefined ? (wanted ? 1 : 0) : cells(p.padding)
  const style: Style = { ...COLUMN, "box-sizing": "border-box", padding: `0 ${columns(pad)}`, overflow: "hidden" }
  const bg = token(p.bg)
  const { ground } = ctx
  if (bg) style["background-color"] = ctx.ground = bg
  const kids: Drawn[] = []
  const color = token(p.border_color) ?? token("t3")!
  /** A row of the frame: a title on the left, a note on the right. */
  const frame = (title: string | undefined, note: string | undefined) => {
    if (!edge || (!title && !note) || ctx.elements <= 0) return
    ctx.elements -= 1
    const line: Style = { display: "flex", flex: "0 0 auto", "column-gap": columns(1), color }
    const left = title ? part("span", path, title, { ...ROWS, "min-width": "0" }, ctx) : []
    const right = note ? part("span", path, note, { ...ROWS, "margin-left": "auto", "min-width": "0" }, ctx) : []
    kids.push({ tag: "div", style: line, path, children: [...left, ...right] })
  }
  if (edge) {
    style.border = `1px solid ${color}`
    if (p.border !== "single") style["border-radius"] = "1ch"
  }
  frame(str(p.title), str(p.right))
  if (ctx.elements > 0) {
    ctx.elements -= 1
    const body: Style = { ...COLUMN, flex: "1 1 auto", "min-height": "0", overflow: "hidden" }
    kids.push({ tag: "div", style: body, path, children: drawKids(node, path, rows - (edge ? 2 : 0), ctx, (c) => inColumn(c, undefined)) })
  }
  frame(undefined, str(p.footer))
  ctx.ground = ground
  return el(style, kids)
}

// KeyHint, Time, Spinner, Progress

/** `enter open · esc back`: each key bold, then what it does. An entry that is not one or two strings is skipped. */
function keyHints(p: Props, path: number[], ctx: Ctx): Drawn[] {
  const out: Drawn[] = []
  for (const pair of Array.isArray(p.keys) ? p.keys : []) {
    if (ctx.elements <= 0) break
    if (!Array.isArray(pair) || pair.length < 1 || pair.length > 2 || !pair.every((x) => typeof x === "string")) continue
    const [key, label] = pair as [string, string?]
    if (out.length > 0) out.push(...part("span", path, " · ", textStyle({ color: "t3" }), ctx))
    out.push(...part("span", path, key, textStyle({ color: "t1", bold: true }), ctx))
    if (label) out.push(...part("span", path, ` ${label}`, textStyle({ color: "t3" }), ctx))
  }
  return out
}

/** How long ago Unix-ms `stamp` was: `41s`, `9m`, `2h`, `1d`. */
function ago(stamp: number, now: number): string {
  const s = Math.max(0, Math.floor((now - stamp) / 1000))
  if (s < 60) return `${s}s`
  if (s < 3600) return `${Math.floor(s / 60)}m`
  if (s < 86_400) return `${Math.floor(s / 3600)}h`
  return `${Math.floor(s / 86_400)}d`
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
  const unit = s < 60 ? 1000 : s < 3600 ? 60_000 : s < 86_400 ? 3_600_000 : 86_400_000
  return { text: ago(at, now), next: after(unit) }
}

/** The first frame of each preset that spins (the TUI's `view/motion`). */
const FIRST_FRAMES: Record<string, string> = { spinner: "⠋", spinner_dots: "⠁", spinner_line: "-", twinkle: "·" }

/** A Spinner's still frame: its preset's first, else the spinner's. */
function stillFrame(p: Props): string {
  return (typeof p.preset === "string" ? own(FIRST_FRAMES, p.preset) : undefined) ?? FIRST_FRAMES.spinner!
}

/** The cells a Progress wants for its bar, besides its label. */
export const PROGRESS_WIDTH = 10

/** A bar filled to its share, the rest its track, then the label. */
function progress(p: Props, path: number[], ctx: Ctx): Drawn[] {
  const share = Math.min(1, Math.max(0, num(p.progress) ?? 0))
  const track: Style = { width: columns(PROGRESS_WIDTH), flex: "1 1 auto", "min-width": "0", height: "0.5lh", "background-color": token(p.track) ?? token("meter_off")! }
  const fill: Style = { width: `${Math.round(share * 10_000) / 100}%`, height: "100%", "background-color": token(p.color) ?? token("meter_on")! }
  const [bar] = part("div", path, "", track, ctx)
  if (!bar) return []
  bar.children = part("div", path, "", fill, ctx)
  const label = str(p.label)
  return label ? [bar, ...part("span", path, label, { ...ROWS, ...textStyle({ color: "t2" }), "margin-left": columns(1) }, ctx)] : [bar]
}

// Fallbacks

/** What a client draws for a node it cannot: its `fallback`, its own `text`, or its children's text. */
export function fallbackText(node: ViewNode, depth = 0): string {
  const p = props(node)
  const own = str(p.fallback) ?? str(p.text)
  if (own !== undefined) return own
  if (depth >= MAX_DEPTH) return ""
  return children(node)
    .filter(visible)
    .map((c) => fallbackText(c, depth + 1))
    .filter((t) => t !== "")
    .join(" ")
}
