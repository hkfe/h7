// The generic renderer for plugin views (protocol 8): one renderer for
// all plugin UI. A view is a tree of nodes, `{t, k?, p, c?}`; here it
// becomes a small plain tree of elements, which `ui/view` puts on the
// page. Each element has the path of child indices of the node that drew
// it, as a `view.event` names the node.
//
// This draws every component of the schemas: the layout ones, Text, Badge,
// KeyHint, Time, Spinner and Progress here, List, Table, Tree and Tabs in
// ./collections, and what the page has made already is only named: a form
// field is a `field` and Markdown, Code and Diff are `content`, for
// `ui/view` to draw. A component the client did not declare is drawn as its
// `fallback` text, its own `text`, or its children's text. Props arrive
// from a plugin, so every one is checked: a wrong type is ignored, never
// thrown on. Colours are theme tokens (palette names); a `#rrggbb` is
// ignored. What moves (./motion) does so only with `moves`.

import type { ViewNode } from "../protocol"
import { COLLECTIONS, COLUMN, type Env, type KeyResult, type TableModel, drawCollection, measureCollection } from "./collections"
import { COMPONENT_NAMES, drawnAs } from "./components"
import { type Content, bodyOf, contentOf } from "./content"
import { CANCEL, type Field, cancels, fieldOf, formFields, formLabel, submitLabel, submits } from "./forms"
import { MAX_LENGTH, MAX_VIEW_ROWS, type Style, alignOf, cells, claimOf, columns, inColumn, inRow, inStack, length, num, rows as rowsHigh } from "./layout"
import { fitFrame, movesBy, spinAt, spins, stillFrame } from "./motion"
import { colorVar } from "./palette"
import { ROWS, oneRow, width } from "./text"

/** What this renderer draws: every component of the schemas. */
export const DRAWN: readonly string[] = COMPONENT_NAMES

/** What a bar and a transcript's row draw: nothing to type in, as nothing there goes to a plugin, and no large collection in what is drawn all the time. */
export const PLAIN: readonly string[] = ["Row", "Column", "Stack", "Box", "Spacer", "Text", "Badge", "KeyHint", "Time", "Spinner", "Progress", "List"]

/** The most elements one view draws: once used, the nodes left are not drawn. */
export const MAX_VIEW_ELEMENTS = 5000

/** The most characters one view draws, over all its texts. */
export const MAX_VIEW_CHARS = 500_000

/** The rows a collection draws before the page has said which it needs. */
export const FIRST_ROWS = 100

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
  /** The room in cells: a Table drops columns to fit it. Without it, none is dropped. */
  width?: number
  /** Whether what moves moves now. Without it every anim is a still frame. */
  moves?: boolean
  /** The rows to draw of the long collections, by path (`slicePath`). One without a slice draws its first `FIRST_ROWS`. */
  slices?: ReadonlyMap<string, Slice>
}

/** Part of a collection's rows: from `first` up to, and without, `end`. */
export interface Slice {
  first: number
  end: number
}

/** The key of the collection at `path` in `DrawOptions.slices`. */
export const slicePath = (path: readonly number[]): string => path.join(".")

/** An element to make. `text` comes before `children`. */
export interface Drawn {
  tag: "div" | "span"
  class?: string
  style?: Style
  text?: string
  /** What it is to a screen reader (`role`, `aria-*`), its id, and whether it can have the focus. Names and roles are only ever this file's own. */
  attrs?: Record<string, string>
  /** A row of a List, Table or Tree that can be chosen, or a tab: its id. `path` is the collection's. */
  item?: string
  /** The arrow of a Tree's row `item`: a press opens or closes it, and does not choose it. */
  twist?: boolean
  /** A button of a Form: what a press does. Enter and Space on it are `viewKey`'s, by its `path`. */
  press?: KeyResult
  /** On a collection too long to draw whole: how many rows it has, headings too. All are one `lh` high, under a Table's titles, which are one more and not counted. */
  total?: number
  /** A form field, for `ui/view` to make a real control of. */
  field?: Field
  /** Markdown, code or a diff, which `ui/view` draws as the transcript does. */
  content?: Content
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
  /** The room in cells for the node that is drawn, when it is known. */
  width: number | undefined
  moves: boolean
  slices: ReadonlyMap<string, Slice> | undefined
  /** The rows of the long collections, over what a view is high otherwise. */
  long: number
  /** What was measured already, so that Tables in Tables are measured once. */
  wants: Map<ViewNode, number>
  tables: Map<Props, TableModel>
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
    width: options.width === undefined ? undefined : cells(options.width),
    moves: options.moves === true,
    slices: options.slices,
    long: 0,
    wants: new Map(),
    tables: new Map(),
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
  // A long collection's rows are counted by their height, those not drawn too.
  if (rows === undefined && ctx.long > 0) root.style!["max-height"] = `${MAX_VIEW_ROWS + ctx.long}lh`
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
  const outer = ctx.width
  const wide = length(p.width)
  if (typeof wide === "number") ctx.width = Math.min(wide, outer ?? wide)
  const drawn = drawAs(node, p, path, rows, ctx)
  ctx.width = outer
  return drawn
}

function drawAs(node: ViewNode, p: Props, path: number[], rows: number, ctx: Ctx): Drawn {
  const tall = length(p.height)
  if (typeof tall === "number") rows = Math.min(rows, tall)
  const name = drawnAs(component(node), p, ctx.known)
  const el = (style: Style, kids: Drawn[]): Drawn => ({ tag: "div", class: `view-${name.toLowerCase()}`, style, path, children: kids })
  switch (name) {
    case "Row": {
      const style: Style = { display: "flex", "align-items": alignOf(p.align) ?? "start", "column-gap": columns(cells(p.gap)), overflow: "hidden" }
      return el(style, drawKids(node, path, rows, ctx, inRow, "row"))
    }
    case "Column": {
      const how = alignOf(p.align)
      const style: Style = { ...COLUMN, "row-gap": rowsHigh(cells(p.gap)), overflow: "hidden" }
      return el(style, drawKids(node, path, rows, ctx, (c) => inColumn(c, how)))
    }
    case "Stack": {
      const how = alignOf(p.align)
      const style: Style = { display: "grid", "grid-template-columns": "minmax(0, 1fr)", "align-items": "start", overflow: "hidden" }
      return el(style, drawKids(node, path, rows, ctx, (c) => inStack(c, how), "stack"))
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
    case "Spinner": {
      const preset = spinner(p)
      let frame = stillFrame(preset)
      if (ctx.moves && p.spinning !== false) {
        const now = spinAt(ctx.now, preset)
        frame = now.frame
        ctx.next = Math.min(ctx.next ?? now.next, now.next)
      }
      // What it is beside says what goes on; its frames would be read as signs.
      return { ...drawText("view-spinner", frame, { color: p.color }, path, rows, ctx), attrs: { "aria-hidden": "true" } }
    }
    case "Progress": {
      const share = shareOf(p)
      const attrs: Record<string, string> = { role: "progressbar", "aria-valuemin": "0", "aria-valuemax": "100", "aria-valuenow": String(Math.round(share * 100)) }
      const label = str(p.label)
      if (label) attrs["aria-label"] = oneRow(label)
      return { ...el({ display: "flex", "align-items": "center", overflow: "hidden", "min-height": "1lh" }, progress(p, share, path, ctx)), attrs }
    }
    case "List":
    case "Table":
    case "Tree":
    case "Tabs": {
      const drawn = drawCollection(name, p, envOf(node, path, rows, ctx))
      return { ...drawn, class: `view-${name.toLowerCase()}` }
    }
    case "Markdown":
    case "Code":
    case "Diff": {
      const out = el({ "min-width": "0" }, [])
      const said = str(name === "Diff" ? p.patch : p.text) ?? ""
      const content = contentOf(name, said.length > ctx.chars ? { ...p, text: said.slice(0, ctx.chars), patch: said.slice(0, ctx.chars) } : p)!
      ctx.chars -= Math.min(ctx.chars, said.length)
      return { ...out, content }
    }
    case "Form":
      return drawForm(node, p, path, rows, ctx, el)
    case "TextField":
    case "NumberField":
    case "Toggle":
    case "Select":
      return { ...el({ "min-width": "0" }, []), field: fieldOf(name, p)! }
    case "Text":
      return drawText("view-text", str(p.text) ?? "", p, path, rows, ctx)
    default:
      return drawText("view-fallback", fallbackText(node), p, path, rows, ctx)
  }
}

/** The shown children of `node`, sized by `size`; in a `stack` each is over the one before, in a `row` beside it. A path counts the hidden ones too. */
function drawKids(node: ViewNode, path: number[], rows: number, ctx: Ctx, size: (claim: ReturnType<typeof claimOf>, last: boolean) => Style, how?: "row" | "stack"): Drawn[] {
  const covers = ctx.covers
  const shown = children(node)
    .map((n, index) => ({ node: n, index }))
    .filter((c) => visible(c.node))
  const out: Drawn[] = []
  /** What all of a Row's children want, with the gaps. */
  let total: number | undefined
  for (const [i, c] of shown.entries()) {
    if (ctx.elements <= 0) break
    const p = props(c.node)
    ctx.covers = covers || (how === "stack" && i > 0)
    // Beside the others it has what they leave; to tell a Table in it, which drops columns by it.
    const room = ctx.width
    if (how === "row" && room !== undefined && shown.length > 1) {
      total ??= shown.reduce((sum, { node }) => sum + natural(node, ctx), cells(props(node).gap) * (shown.length - 1))
      ctx.width = Math.max(0, room - total + natural(c.node, ctx))
    }
    const grow = drawnAs(component(c.node), p, ctx.known) === "Spacer" ? 1 : 0
    out.push(...one(drawNode(c.node, [...path, c.index], rows, ctx), size(claimOf(p, grow), i === shown.length - 1)))
    ctx.width = room
  }
  ctx.covers = covers
  return out
}

/** What a collection draws with: child `i` is the i-th on the wire, also when one before it is no node. */
function envOf(node: ViewNode, path: number[], rows: number, ctx: Ctx): Env {
  const c: unknown = (node as { c?: unknown }).c
  const kids: unknown[] = Array.isArray(c) ? c : []
  const at = (i: number): ViewNode | undefined => {
    const kid = kids[i]
    return kid !== null && typeof kid === "object" && visible(kid as ViewNode) ? (kid as ViewNode) : undefined
  }
  return {
    path,
    label: ctx.label,
    width: ctx.width,
    slice: ctx.slices?.get(slicePath(path)),
    tables: ctx.tables,
    id: (name) => (ctx.ids === undefined ? undefined : `${ctx.ids}-${[...path, name].join("-")}`),
    child(i, room, size, most = rows) {
      const kid = at(i)
      if (!kid) return []
      const outer = ctx.width
      ctx.width = room
      const drawn = one(drawNode(kid, [...path, i], Math.min(rows, most), ctx), size)
      ctx.width = outer
      return drawn
    },
    natural: (i) => (at(i) ? natural(at(i)!, ctx) : 0),
    part: (tag, text, style) => part(tag, path, text, style, ctx),
    take() {
      if (ctx.elements <= 0) return false
      ctx.elements -= 1
      return true
    },
    band(on, draw) {
      const { ground } = ctx
      if (on) ctx.ground = token("sel_bg")!
      const drawn = draw()
      ctx.ground = ground
      return drawn
    },
    tall(count) {
      ctx.long += count
    },
  }
}

/** A Form: its fields, whose labels line up by `--label`, then its buttons. */
function drawForm(node: ViewNode, p: Props, path: number[], rows: number, ctx: Ctx, el: (style: Style, kids: Drawn[]) => Drawn): Drawn {
  const fields = formFields(node, path, ctx.known)
  const kids = drawKids(node, path, rows, ctx, (c) => inColumn(c, undefined))
  if (ctx.elements > 0) {
    ctx.elements -= 1
    const button = (text: string, name: string, press: KeyResult, at = path) =>
      part("div", at, text, {}, ctx).map((d): Drawn => ({ ...d, class: name, attrs: { role: "button", tabindex: "0" }, press }))
    const buttons = [...button(submitLabel(p), "view-button view-submit", submits(path)), ...(p.cancel === true ? button("Cancel", "view-button", cancels(path), [...path, CANCEL]) : [])]
    kids.push({ tag: "div", class: "view-buttons", style: { display: "flex", flex: "0 0 auto", "column-gap": columns(1) }, path, children: buttons })
  }
  return { ...el({ ...COLUMN, "--label": columns(formLabel(fields) + 1) }, kids), attrs: { role: "group" } }
}

function drawText(name: string, text: string, p: Props, path: number[], rows: number, ctx: Ctx): Drawn {
  const style: Style = { ...ROWS, ...textStyle(p) }
  if (ctx.moves && p.anim !== undefined) {
    if (spins(p.anim)) {
      const now = spinAt(ctx.now, p.anim)
      text = fitFrame(now.frame, text)
      ctx.next = Math.min(ctx.next ?? now.next, now.next)
    } else {
      const moves = movesBy(p.anim, text, style.color)
      // A sweep shines through the letters: there is no room behind them for a background.
      if (moves && !(moves.class === "anim-sweep" && (style["background-color"] || ctx.covers))) {
        name = `${name} ${moves.class}`
        Object.assign(style, moves.style)
      }
    }
  }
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

/** Colours for lines, too dark for words. */
const LINES: ReadonlySet<unknown> = new Set(["agent_rail", "hair", "faint", "t4", "meter_off", "accent_deep"])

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
  const { ground, width: room } = ctx
  if (bg) style["background-color"] = ctx.ground = bg
  if (room !== undefined) ctx.width = Math.max(0, room - 2 * pad - (edge ? 1 : 0))
  const kids: Drawn[] = []
  const color = token(p.border_color) ?? token("t3")!
  const titles = LINES.has(p.border_color) ? token("t3")! : color
  /** A row of the frame: a title on the left, a note on the right. */
  const frame = (title: string | undefined, note: string | undefined) => {
    if (!edge || (!title && !note) || ctx.elements <= 0) return
    ctx.elements -= 1
    const line: Style = { display: "flex", flex: "0 0 auto", "column-gap": columns(1), color: titles }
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
  ctx.width = room
  return el(style, kids)
}

// KeyHint, Time, Spinner, Progress

/** The keys of a KeyHint, each with what it does; an entry that is not one or two strings is skipped. */
function hintPairs(keys: unknown): [string, string?][] {
  const pairs = Array.isArray(keys) ? (keys as unknown[]) : []
  return pairs.filter((pair): pair is [string, string?] => Array.isArray(pair) && pair.length > 0 && pair.length < 3 && pair.every((x) => typeof x === "string"))
}

/** `enter open · esc back`: each key bold, then what it does. */
function keyHints(p: Props, path: number[], ctx: Ctx): Drawn[] {
  const out: Drawn[] = []
  for (const [key, label] of hintPairs(p.keys)) {
    if (ctx.elements <= 0) break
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

/** A Spinner's preset: its own when that spins, else the spinner. */
const spinner = (p: Props): string => (typeof p.preset === "string" && spins(p.preset) ? p.preset : "spinner")

/** The cells a Progress wants for its bar, besides its label. */
export const PROGRESS_WIDTH = 10

const shareOf = (p: Props): number => Math.min(1, Math.max(0, num(p.progress) ?? 0))

/** A bar filled to its share, the rest its track, then the label. */
function progress(p: Props, share: number, path: number[], ctx: Ctx): Drawn[] {
  const track: Style = { width: columns(PROGRESS_WIDTH), flex: "1 1 auto", "min-width": "0", height: "0.5lh", "background-color": token(p.track) ?? token("meter_off")! }
  const fill: Style = { width: `${Math.round(share * 10_000) / 100}%`, height: "100%", "background-color": token(p.color) ?? token("meter_on")! }
  const [bar] = part("div", path, "", track, ctx)
  if (!bar) return []
  bar.children = part("div", path, "", fill, ctx)
  const label = str(p.label)
  return label ? [bar, ...part("span", path, label, { ...ROWS, ...textStyle({ color: "t2" }), "margin-left": columns(1) }, ctx)] : [bar]
}

// Measuring

/** The cells a control for a value wants, besides its label. */
const FIELD_WIDTH = 20

/** The widest of `lines`; no node is wider than `MAX_LENGTH`. */
const widest = (lines: readonly string[]) => lines.reduce((most, line) => Math.max(most, width(oneRow(line))), 0)

/** The cells `node` wants, as far as text says: the browser lays it out, this is for a Table's columns and what stands beside one. */
function natural(node: ViewNode, ctx: Ctx, depth = 0): number {
  const known = ctx.wants.get(node)
  if (known !== undefined) return known
  // Said first: a node inside itself, which no plugin can send, would not end.
  ctx.wants.set(node, 0)
  const found = depth < MAX_DEPTH && visible(node) ? Math.min(MAX_LENGTH, wanted(node, ctx, depth)) : 0
  ctx.wants.set(node, found)
  return found
}

function wanted(node: ViewNode, ctx: Ctx, depth: number): number {
  const p = props(node)
  const given = length(p.width)
  if (typeof given === "number") return given
  const kids = () => children(node).filter(visible).map((c) => natural(c, ctx, depth + 1))
  const name = drawnAs(component(node), p, ctx.known)
  if (COLLECTIONS.includes(name)) {
    const c: unknown = (node as { c?: unknown }).c
    const at = (i: number) => (Array.isArray(c) && c[i] !== null && typeof c[i] === "object" ? natural(c[i] as ViewNode, ctx, depth + 1) : 0)
    return measureCollection(name, p, { natural: at, tables: ctx.tables })
  }
  const text = (v: unknown) => widest((str(v) ?? "").split("\n"))
  switch (name) {
    case "Row": {
      const each = kids()
      return each.reduce((sum, w) => sum + w, 0) + cells(p.gap) * Math.max(0, each.length - 1)
    }
    case "Column":
    case "Stack":
    case "Form":
      return Math.max(0, ...kids())
    case "Box": {
      const edge = p.border !== "none"
      const inner = Math.max(0, ...kids(), ...(edge ? [text(p.title) + (str(p.right) ? 1 + text(p.right) : 0), text(p.footer)] : []))
      return inner + 2 * (num(p.padding) === undefined ? (edge ? 1 : 0) : cells(p.padding)) + (edge ? 1 : 0)
    }
    case "Spacer":
      return 0
    case "Spinner":
      return width(stillFrame(spinner(p)))
    case "Badge":
      return 2 + text(p.text)
    case "KeyHint":
      return width(hintPairs(p.keys).map(([key, label]) => (label ? `${key} ${label}` : key)).join(" · "))
    case "Time":
      return width(timeText(p, ctx.now).text)
    case "Progress":
      return PROGRESS_WIDTH + (str(p.label) ? 1 + text(p.label) : 0)
    case "Code":
    case "Diff": {
      const { rows } = bodyOf(contentOf(name, p) as Exclude<Content, { kind: "markdown" }>)
      return widest(rows.map((row) => row.text)) + (rows.some((row) => row.n !== undefined) ? 6 : 0)
    }
    case "TextField":
    case "NumberField":
    case "Toggle":
    case "Select":
      return text(p.label) + 2 + FIELD_WIDTH
    case "Markdown":
      return text(p.text)
    case "Text": {
      const w = text(p.text)
      // Bold letters are a little wider.
      return p.bold === true ? w + Math.ceil(w / 8) : w
    }
    default:
      return text(fallbackText(node))
  }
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
