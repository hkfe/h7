// Plugin UI (spec 9.6): a mount's tree of fixed components drawn as rows
// of styled text, in the TUI's own look. The plugin says what to show and
// never how: each component has one look here, in plain box drawing and
// blocks, coloured by tone. A component this TUI does not know draws its
// fallback text, or one line naming it.
//
// Inputs that answer events are focus stops (see `stopsOf`): the focused
// one is lit, and the screen knows the rows each stop takes so it can keep
// the focus in view. Nothing here sends anything or keeps state: what is
// typed, the list row picked and the focus come in `UiLook`.

import { type DecodedOption, knownOptionKind, type MountView, type UiMotion, type UiNodeView, type UiTone } from "@h7/client"
import type { Anim } from "../model"
import { box } from "./box"
import { codeLine, markdownLines } from "../view/markdown"
import { type Line, type Style, clip, cutTo, fill, plain, span, width, wrap } from "../view/text"
import { shown } from "./options"
import { SUBMIT, selectedIndex, tabIndex } from "../state/plugin_ui"

export { SUBMIT, stopsOf } from "../state/plugin_ui"

const T1: Style = { fg: "t1" }
const T2: Style = { fg: "t2" }
const T3: Style = { fg: "t3" }
const HAIR: Style = { fg: "hair" }
const LIT: Style = { fg: "accent", bold: true }
const TITLE: Style = { fg: "t0b", bold: true }

/** A tone's colour: a meaning, drawn in this TUI's palette. */
export const TONE_COLOR: Record<UiTone, string> = { normal: "t1", dim: "t3", accent: "accent", ok: "ok", warn: "look", error: "err" }
const toneStyle = (t: UiTone): Style => ({ fg: TONE_COLOR[t] })

/**
 * A motion preset (spec 9.6) in this TUI's animations (`view/motion`),
 * which the frame clock runs and reduced motion holds still. spin and
 * twinkle turn a glyph before the words; pulse and sweep move the words'
 * own colour towards the accent.
 */
const GLYPH: Partial<Record<UiMotion, { frame: string; anim: Anim }>> = {
  spin: { frame: "⠋", anim: { preset: "spinner" } },
  twinkle: { frame: "·", anim: { preset: "twinkle" } },
}
const COLOUR: Partial<Record<UiMotion, Anim>> = {
  pulse: { preset: "pulse", to: "accent" },
  sweep: { preset: "ember_sweep", to: "accent" },
}

/** `text` in `style`, moving as `motion` says. */
function moving(text: string, style: Style, motion: UiMotion): Line {
  const glyph = GLYPH[motion]
  if (glyph) return [span(glyph.frame, { fg: "accent", anim: glyph.anim }), span(" ", style), span(text, style)]
  const anim = COLOUR[motion]
  return [span(text, anim ? { ...style, anim } : style)]
}

/** How many columns a motion adds before the words. */
const glyphWidth = (m: UiMotion) => (GLYPH[m] ? 2 : 0)

/** The colours a chart's series take, in turn. */
// h7-lint: mirrors enum thread.ToolKind: chart series take the tool kinds' colours.
const SERIES: readonly string[] = ["accent", "ok", "web", "look", "mcp", "err"]

/** What drawing needs besides the tree. */
export interface UiLook {
  mount: MountView
  /** The focused stop (`stopsOf`), if any. */
  focus?: string
  /** What is typed in input `path` and not yet the plugin's value. */
  draft?: (path: string) => string | undefined
  /** The highlighted row of list or tree `path`, while it has the focus. */
  row?: (path: string) => number | undefined
  /** A form's Options: the catalog's settings of the mount's own plugin it names. */
  formOptions?: (form: UiNodeView) => DecodedOption[]
  /** How many rows a scroll node shows at most (default `SCROLL_ROWS`). */
  scrollRows?: number
  /** The first row scroll node `path` shows, as last drawn or paged. */
  scrollTop?: (path: string) => number | undefined
  /** Scroll node `path` was drawn from row `top`. */
  scrolled?: (path: string, top: number) => void
  /** Scroll the focus into view (false after a page key, until the focus moves). */
  follow?: boolean
}

/** How many rows a scroll node shows when the slot does not say. */
export const SCROLL_ROWS = 8

/** A node drawn: its rows, where each stop in it is (rows from its top), and the cursor of a focused input. */
interface Drawn {
  lines: Line[]
  stops: [string, number, number][]
  cursor?: [number, number]
}

/** `tree` drawn `columns` wide; `stops` gives the rows of each focus stop. */
export function drawUi(tree: UiNodeView | undefined, columns: number, look: UiLook): { lines: Line[]; stops: Map<string, [number, number]>; cursor?: [number, number] } {
  if (!tree) return { lines: [], stops: new Map() }
  const d = draw(tree, Math.max(4, columns), look)
  return { lines: d.lines.map((l) => clip(l, columns)), stops: new Map(d.stops.map(([id, a, b]) => [id, [a, b]])), ...(d.cursor ? { cursor: d.cursor } : {}) }
}

/** Rows only, with no stop: a status segment, a toast. */
const just = (lines: Line[]): Drawn => ({ lines, stops: [] })

/** `d` moved down `dy` rows and right `dx` columns. */
function moved(d: Drawn, dy: number, dx = 0): Drawn {
  return {
    lines: d.lines,
    stops: d.stops.map(([id, a, b]) => [id, a + dy, b + dy]),
    ...(d.cursor ? { cursor: [d.cursor[0] + dx, d.cursor[1] + dy] as [number, number] } : {}),
  }
}

function draw(n: UiNodeView, w: number, look: UiLook): Drawn {
  switch (n.component) {
    case "stack":
      return stack(n, w, look)
    case "row":
      return row(n, w, look)
    case "split":
      return split(n, w, look)
    case "scroll":
      return scroll(n, w, look)
    case "tabs":
      return tabs(n, w, look)
    case "text":
      return just(wrap(moving(n.text, toneStyle(n.tone), n.motion), w))
    case "markdown":
      return just(markdownLines(n.text, w).map((l) => clip(l, w)))
    case "code":
      return just(code(n, w))
    case "table":
      return just(table(n, w))
    case "list":
      return listLike(n, w, look, false)
    case "tree":
      return listLike(n, w, look, true)
    case "progress":
      return just([progress(n, w)])
    case "badge":
      return just([badge(n)])
    case "chart":
      return just(chart(n, w))
    case "grid":
      return just(grid(n, w))
    case "divider":
      return just([divider(n, w)])
    case "button":
      return stop(n.path, [button(n.text, look.focus === n.path)])
    case "toggle":
      return stop(n.path, [[span(n.on ? "[x] " : "[ ] ", look.focus === n.path ? LIT : T2), span(n.label, look.focus === n.path ? LIT : T1)]], n.events.includes("toggle"))
    case "select":
      return select(n, w, look)
    case "input":
      return input(n, w, look)
    case "form":
      return form(n, w, look)
    default:
      return just(unknown(n, w))
  }
}

/** One stop's rows. */
function stop(path: string, lines: Line[], is = true): Drawn {
  return { lines, stops: is ? [[path, 0, lines.length]] : [] }
}

/** Children one under the other; a blank row between them when `gap`. */
function column(children: readonly UiNodeView[], w: number, look: UiLook, gap: boolean): Drawn {
  const out: Drawn = { lines: [], stops: [] }
  for (const c of children) {
    const d = draw(c, w, look)
    if (d.lines.length === 0) continue
    if (gap && out.lines.length > 0) out.lines.push([])
    const m = moved(d, out.lines.length)
    out.lines.push(...m.lines)
    out.stops.push(...m.stops)
    if (m.cursor) out.cursor = m.cursor
  }
  return out
}

/**
 * A scroll node: its children one under the other in a viewport at most
 * `look.scrollRows` high, with a bar on the right while they do not fit.
 * It shows from the row it was left at (page keys move it), moved so the
 * focus shows when the focus is in it.
 */
function scroll(n: UiNodeView, w: number, look: UiLook): Drawn {
  const h = Math.max(1, look.scrollRows ?? SCROLL_ROWS)
  const whole = column(n.children, w, look, false)
  if (whole.lines.length <= h) {
    look.scrolled?.(n.path, 0)
    return whole
  }
  const inner = column(n.children, Math.max(1, w - 1), look, false)
  const total = inner.lines.length
  let top = Math.min(look.scrollTop?.(n.path) ?? 0, total - h)
  const at = look.focus === undefined ? undefined : inner.stops.find(([id]) => id === look.focus)
  if (at && look.follow !== false) {
    if (at[2] > top + h) top = Math.min(at[1], at[2] - h)
    if (at[1] < top) top = at[1]
  }
  top = Math.max(0, top)
  look.scrolled?.(n.path, top)
  // The bar: the part shown, in proportion.
  const thumb = Math.max(1, Math.round((h * h) / total))
  const from = Math.min(h - thumb, Math.round((top / Math.max(1, total - h)) * (h - thumb)))
  const lines = inner.lines.slice(top, top + h).map((l, r) => [...fill(clip(l, w - 1), w - 1), span(r >= from && r < from + thumb ? "┃" : "│", r >= from && r < from + thumb ? T3 : HAIR)])
  const stops = inner.stops
    .filter(([, a, b]) => b > top && a < top + h)
    .map(([id, a, b]) => [id, Math.max(0, a - top), Math.min(h, b - top)] as [string, number, number])
  const c = inner.cursor
  return { lines, stops, ...(c && c[1] >= top && c[1] < top + h ? { cursor: [c[0], c[1] - top] as [number, number] } : {}) }
}

/** A stack: its children one under the other, a blank row apart; with a title, in a box. */
function stack(n: UiNodeView, w: number, look: UiLook): Drawn {
  if (!n.title) return column(n.children, w, look, true)
  const inner = column(n.children, Math.max(1, w - 4), look, true)
  const lines = box(inner.lines, w, { title: [span(n.title, { fg: "t1", bold: true })] })
  return { ...moved(inner, 1, 2), lines }
}

/** What a node takes on one row when it can: buttons, badges, toggles, short text. */
function natural(n: UiNodeView): number | undefined {
  switch (n.component) {
    case "button":
      return width(n.text) + 2
    case "badge":
      return width(n.text) + 2 + glyphWidth(n.motion)
    case "toggle":
      return width(n.label) + 4
    case "text":
      return n.text.includes("\n") ? undefined : width(n.text) + glyphWidth(n.motion)
    default:
      return undefined
  }
}

/** Children side by side, two columns apart: those that fit on a row take what they need, the rest share what is left. */
function row(n: UiNodeView, w: number, look: UiLook): Drawn {
  const kids = n.children
  if (kids.length === 0) return just([])
  const gap = 2
  const room = Math.max(0, w - gap * (kids.length - 1))
  const wants = kids.map(natural)
  const fixed = wants.reduce<number>((a, b) => a + (b ?? 0), 0)
  const flexible = wants.filter((x) => x === undefined).length
  let widths: number[]
  if (fixed + flexible * 8 <= room) {
    const share = flexible > 0 ? Math.floor((room - fixed) / flexible) : 0
    widths = wants.map((x) => x ?? share)
  } else widths = kids.map(() => Math.max(1, Math.floor(room / kids.length)))
  return beside(
    kids.map((k, i) => draw(k, Math.max(1, widths[i]!), look)),
    widths,
    span(" ".repeat(gap)),
  )
}

/** Drawn parts side by side, each padded to its width, `sep` between. */
function beside(parts: Drawn[], widths: number[], sep: { text: string; style?: Style }): Drawn {
  const height = Math.max(0, ...parts.map((p) => p.lines.length))
  const lines: Line[] = []
  for (let r = 0; r < height; r++) {
    const l: Line = []
    parts.forEach((p, i) => {
      if (i > 0) l.push(span(sep.text, sep.style))
      l.push(...fill(clip(p.lines[r] ?? [], widths[i]!), widths[i]!))
    })
    lines.push(l)
  }
  const out: Drawn = { lines, stops: [] }
  let x = 0
  parts.forEach((p, i) => {
    out.stops.push(...p.stops)
    if (p.cursor) out.cursor = [p.cursor[0] + x, p.cursor[1]]
    x += widths[i]! + width(sep.text)
  })
  return out
}

/** Two children: side by side with a rule between, or one over the other. */
function split(n: UiNodeView, w: number, look: UiLook): Drawn {
  const [a, b] = n.children
  if (!a) return just([])
  if (!b) return draw(a, w, look)
  const ratio = n.ratio > 0 && n.ratio < 1 ? n.ratio : 0.5
  if (n.vertical) {
    const top = draw(a, w, look)
    const bottom = moved(draw(b, w, look), top.lines.length + 1)
    return {
      lines: [...top.lines, [span("─".repeat(w), HAIR)], ...bottom.lines],
      stops: [...top.stops, ...bottom.stops],
      ...((bottom.cursor ?? top.cursor) ? { cursor: (bottom.cursor ?? top.cursor)! } : {}),
    }
  }
  const room = Math.max(2, w - 3)
  const left = Math.max(1, Math.min(room - 1, Math.round(room * ratio)))
  return beside([draw(a, left, look), draw(b, room - left, look)], [left, room - left], { text: " │ ", style: HAIR })
}

/** The tab bar, a rule, then the selected tab's child. */
function tabs(n: UiNodeView, w: number, look: UiLook): Drawn {
  const at = tabIndex(n)
  const focused = look.focus === n.path
  const bar: Line = []
  n.items.forEach((t, i) => {
    if (i > 0) bar.push(span(" "))
    const on = i === at
    bar.push(span(` ${t.label || t.id} `, on ? (focused ? { fg: "badge_fg", bg: "badge_bg", bold: true } : { fg: "t0b", bg: "head_bg", bold: true }) : T2))
  })
  const head = [clip(bar, w), [span("─".repeat(w), HAIR)]]
  const child = n.children[at]
  const body = child ? moved(draw(child, w, look), head.length + 1) : just([])
  return {
    lines: [...head, ...(child ? [[] as Line] : []), ...body.lines],
    stops: [...(n.events.includes("select") && n.items.length > 1 ? [[n.path, 0, 1] as [string, number, number]] : []), ...body.stops],
    ...(body.cursor ? { cursor: body.cursor } : {}),
  }
}

function code(n: UiNodeView, w: number): Line[] {
  const inner = Math.max(1, w - 4)
  const lines = n.text.replace(/\n$/, "").split("\n").map((l) => clip(codeLine(l, n.language.toLowerCase()), inner))
  return box(lines, w, n.language ? { title: [span(n.language, T3)] } : {})
}

/** The columns' widths: each its widest cell, the widest cut first until the table fits. */
function columnWidths(columns: readonly string[], rows: readonly (readonly string[])[], room: number): number[] {
  const n = Math.max(columns.length, ...rows.map((r) => r.length))
  const widths = Array.from({ length: n }, (_, i) => Math.max(1, width(columns[i] ?? ""), ...rows.map((r) => width(r[i] ?? ""))))
  const gaps = 2 * Math.max(0, n - 1)
  while (widths.reduce((a, b) => a + b, 0) + gaps > room) {
    const widest = widths.indexOf(Math.max(...widths))
    if (widths[widest]! <= 3) break
    widths[widest]!--
  }
  return widths
}

function table(n: UiNodeView, w: number): Line[] {
  const widths = columnWidths(n.columns, n.rows, w)
  const line = (cells: readonly string[], style: Style): Line => clip(widths.flatMap((cw, i) => [...(i > 0 ? [span("  ")] : []), ...fill([span(cutTo(cells[i] ?? "", cw), style)], cw)]), w)
  const out: Line[] = []
  if (n.columns.length > 0) {
    out.push(line(n.columns, { fg: "t2", bold: true }))
    out.push(clip([span("─".repeat(widths.reduce((a, b) => a + b, 0) + 2 * (widths.length - 1)), HAIR)], w))
  }
  for (const r of n.rows) out.push(line(r, T1))
  if (out.length === 0) out.push([span("(empty)", T3)])
  return out
}

/** The branch marks left of each tree row, from the depths: `├─ `, `└─ ` and `│  `. */
function branches(depths: readonly number[]): string[] {
  return depths.map((d, i) => {
    if (d === 0) return ""
    let out = ""
    for (let level = 1; level <= d; level++) {
      // Is there a later row at this level before the tree climbs above it?
      let more = false
      for (let j = i + 1; j < depths.length; j++) {
        if (depths[j]! < level) break
        if (depths[j] === level) {
          more = true
          break
        }
      }
      if (level < d) out += more ? "│  " : "   "
      else out += more ? "├─ " : "└─ "
    }
    return out
  })
}

/** A list or a tree: a row per item, the selected (or highlighted, while focused) one marked. */
function listLike(n: UiNodeView, w: number, look: UiLook, tree: boolean): Drawn {
  if (n.items.length === 0) return just([[span("(empty)", T3)]])
  const focused = look.focus === n.path
  const at = focused ? (look.row?.(n.path) ?? Math.max(0, selectedIndex(n))) : selectedIndex(n)
  const marks = tree ? branches(n.items.map((i) => i.depth)) : n.items.map(() => "")
  const lines = n.items.map((item, i) => {
    const on = i === at
    const label = item.label || item.id
    return clip(
      [
        span(on ? "▌ " : "  ", on && focused ? LIT : { fg: "accent" }),
        span(marks[i]!, HAIR),
        span(label, on ? (focused ? LIT : { ...toneStyle(item.tone), bold: true }) : toneStyle(item.tone)),
        ...(item.detail ? [span(`  ${item.detail}`, T3)] : []),
      ],
      w,
    )
  })
  return stop(n.path, lines, focused || n.events.length > 0)
}

const PROGRESS_MAX = 30

function progress(n: UiNodeView, w: number): Line {
  const bar = Math.max(4, Math.min(PROGRESS_MAX, Math.floor(w / 3)))
  const on = Math.round(n.value * bar)
  return clip(
    [
      ...(n.label ? [span(`${n.label}  `, T2)] : []),
      span("█".repeat(on), { fg: "meter_on" }),
      span("░".repeat(bar - on), { fg: "meter_off" }),
      span(`  ${Math.round(n.value * 100)}%`, T1),
      ...(n.detail ? [span(`  ${n.detail}`, T3)] : []),
    ],
    w,
  )
}

function badge(n: UiNodeView): Line {
  const style: Style = n.tone === "normal" ? { fg: "t1", bg: "head_bg", bold: true } : n.tone === "dim" ? { fg: "t2", bg: "faint" } : { fg: "badge_fg", bg: TONE_COLOR[n.tone], bold: true }
  const glyph = GLYPH[n.motion]
  if (glyph) return [span(" ", style), span(glyph.frame, { ...style, anim: glyph.anim }), span(` ${n.text} `, style)]
  const anim = COLOUR[n.motion]
  return [span(` ${n.text} `, anim ? { ...style, anim } : style)]
}

function divider(n: UiNodeView, w: number): Line {
  if (!n.text) return [span("─".repeat(w), HAIR)]
  const t = cutTo(n.text, Math.max(1, w - 6))
  return [span("── ", HAIR), span(t, T2), span(` ${"─".repeat(Math.max(0, w - width(t) - 4))}`, HAIR)]
}

/** A button: its text as a chip, lit while it has the focus. */
export function button(text: string, focused: boolean): Line {
  return [span(` ${text} `, focused ? { fg: "badge_fg", bold: true, bg: "badge_bg" } : { fg: "t1", bg: "head_bg" })]
}

function select(n: UiNodeView, w: number, look: UiLook): Drawn {
  const focused = look.focus === n.path
  const item = n.items[selectedIndex(n)]
  const value = item ? item.label || item.id : "none"
  const line: Line = [
    ...(n.label ? [span(`${n.label}  `, focused ? LIT : T2)] : []),
    span("< ", focused ? LIT : T3),
    span(value, item ? T1 : T3),
    span(" >", focused ? LIT : T3),
  ]
  return stop(n.path, [clip(line, w)], n.events.includes("select") && n.items.length > 0)
}

/** An input: its label, then a box with what it holds (or its placeholder), lit and with the cursor while it has the focus. */
function input(n: UiNodeView, w: number, look: UiLook): Drawn {
  const focused = look.focus === n.path
  const text = (focused ? look.draft?.(n.path) : undefined) ?? n.text
  const inner = Math.max(1, w - 4)
  const rows = text === "" ? [[span(cutTo(n.placeholder, inner), T3)]] : (n.multiline ? text.split("\n") : [text.replace(/\n/g, " ")]).flatMap((l) => wrap([span(l, T1)], inner))
  const shownRows = n.multiline ? rows : rows.slice(-1)
  const lines = [...(n.label ? [[span(n.label, focused ? LIT : T2)]] : []), ...box(shownRows, w, { border: focused ? { fg: "accent" } : { fg: "t4" } })]
  const top = n.label ? 1 : 0
  const last = shownRows[shownRows.length - 1] ?? []
  const cursor: [number, number] | undefined = focused ? [2 + Math.min(inner - 1, text === "" ? 0 : width(plain(last))), top + shownRows.length] : undefined
  return { lines, stops: [[n.path, 0, lines.length]], ...(cursor ? { cursor } : {}) }
}

/** A form: the settings it names, label and value as the settings form shows them, then its submit button. */
function form(n: UiNodeView, w: number, look: UiLook): Drawn {
  const options = look.formOptions?.(n) ?? []
  const focused = look.focus === n.path
  const lines: Line[] = []
  if (options.length === 0) lines.push([span("No settings to show.", focused ? LIT : T3)])
  const labelWidth = Math.min(32, Math.floor(w / 2), Math.max(0, ...options.map((o) => width(o.label) + 2)))
  for (const o of options) {
    const set = o.value || o.default || ""
    const value = knownOptionKind(o) && set !== "" ? shown(o, set) : ""
    lines.push(clip([...fill([span(cutTo(o.label, labelWidth - 1), focused ? LIT : T2)], labelWidth), span(cutTo(value, Math.max(4, w - labelWidth)), o.value === "" ? T3 : T1)], w))
  }
  const out: Drawn = { lines, stops: [[n.path, 0, lines.length]] }
  if (n.submit) {
    lines.push([], button(n.submit, look.focus === n.path + SUBMIT))
    if (n.events.includes("submit")) out.stops.push([n.path + SUBMIT, lines.length - 1, lines.length])
  }
  return out
}

/** A component this TUI does not know: its fallback text, or one line naming it. */
function unknown(n: UiNodeView, w: number): Line[] {
  if (n.fallback) return wrap([span(n.fallback, T2)], w)
  return [clip([span(`This needs a newer h7 (component ${n.name}).`, T3)], w)]
}

// Charts and grids: plain block characters, coloured by series or tone.

const EIGHTHS = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"]

/** `values` scaled to 0..1 between `lo` and `hi`. */
const scale = (v: number, lo: number, hi: number) => (hi > lo ? (v - lo) / (hi - lo) : 0.5)

/** The number short: `12`, `1.5k`, `0.25`. */
function short(v: number): string {
  const a = Math.abs(v)
  if (a >= 1e6) return `${(v / 1e6).toFixed(1)}M`
  if (a >= 1e3) return `${(v / 1e3).toFixed(1)}k`
  if (Number.isInteger(v)) return String(v)
  return v.toFixed(2)
}

/** The last `n` values, or all, spread over `n` columns. */
function resample(values: readonly number[], n: number): number[] {
  if (values.length <= n) return [...values]
  return Array.from({ length: n }, (_, i) => values[Math.floor((i * values.length) / n)]!)
}

/** One row of eighth blocks for `values`, `w` wide at most. */
export function sparkline(values: readonly number[], w: number): string {
  const vs = resample(values, w)
  if (vs.length === 0) return ""
  const lo = Math.min(...vs)
  const hi = Math.max(...vs)
  return vs.map((v) => EIGHTHS[1 + Math.round(scale(v, lo, hi) * 7)]!).join("")
}

const CHART_ROWS = 8

function chart(n: UiNodeView, w: number): Line[] {
  const series = n.series.filter((s) => s.values.length > 0)
  if (series.length === 0) return [[span("(no data)", T3)]]
  const legend: Line = []
  series.forEach((s, i) => {
    if (i > 0) legend.push(span("   "))
    legend.push(span("■ ", { fg: SERIES[i % SERIES.length]! }), span(s.label || `series ${i + 1}`, T2))
  })
  if (n.chart === "sparkline") {
    const label = Math.min(16, Math.max(0, ...series.map((s) => width(s.label))))
    return series.map((s, i) =>
      clip(
        [
          ...(label > 0 ? fill([span(cutTo(s.label, label), T2)], label + 2) : []),
          span(sparkline(s.values, Math.max(1, w - label - 10)), { fg: SERIES[i % SERIES.length]! }),
          span(`  ${short(s.values[s.values.length - 1]!)}`, T1),
        ],
        w,
      ),
    )
  }
  const all = series.flatMap((s) => s.values)
  const hi = Math.max(...all)
  const lo = n.chart === "bar" ? Math.min(0, ...all) : Math.min(...all)
  const axis = Math.max(width(short(hi)), width(short(lo))) + 1
  const plotW = Math.max(4, w - axis - 1)
  const rows = n.chart === "bar" ? barRows(series, plotW, lo, hi) : lineRows(series, plotW, lo, hi)
  const out = rows.map((r, i) => {
    const label = i === 0 ? short(hi) : i === rows.length - 1 ? short(lo) : ""
    return clip([span(label.padStart(axis - 1), T3), span(" │", HAIR), ...r], w)
  })
  out.push(clip([span(" ".repeat(axis)), span(`└${"─".repeat(plotW)}`, HAIR)], w))
  out.push(clip([span(" ".repeat(axis + 1)), ...legend], w))
  return out
}

/** Bars: each value a column of eighth blocks, a series' bars side by side in each group. */
function barRows(series: readonly { values: readonly number[] }[], w: number, lo: number, hi: number): Line[] {
  const groups = Math.max(...series.map((s) => s.values.length))
  const per = series.length
  // Each bar is `bw` wide, a group's bars touch, groups one column apart.
  const bw = Math.max(1, Math.floor((w - groups) / Math.max(1, groups * per)))
  const fit = Math.max(1, Math.floor(w / (bw * per + 1)))
  const from = Math.max(0, groups - fit)
  const lines: Line[] = []
  for (let r = CHART_ROWS - 1; r >= 0; r--) {
    const l: Line = [span(" ")]
    for (let g = from; g < groups; g++) {
      series.forEach((s, si) => {
        const v = s.values[g]
        const eighths = v === undefined ? 0 : Math.round(scale(v, lo, hi) * CHART_ROWS * 8)
        const cell = Math.max(0, Math.min(8, eighths - r * 8))
        l.push(span(EIGHTHS[cell]!.repeat(bw), { fg: SERIES[si % SERIES.length]! }))
      })
      l.push(span(" "))
    }
    lines.push(l)
  }
  return lines
}

/** Lines: each value a half block at its height, two dots a row, so a series reads as a line. */
function lineRows(series: readonly { values: readonly number[] }[], w: number, lo: number, hi: number): Line[] {
  const dots = CHART_ROWS * 2
  // Which series has a dot at each cell's top and bottom half, by column.
  const top: (number | undefined)[][] = Array.from({ length: CHART_ROWS }, () => Array(w).fill(undefined))
  const bottom: (number | undefined)[][] = Array.from({ length: CHART_ROWS }, () => Array(w).fill(undefined))
  series.forEach((s, si) => {
    const vs = resample(s.values, w)
    const step = vs.length > 1 ? (w - 1) / (vs.length - 1) : 0
    let prev: [number, number] | undefined
    vs.forEach((v, i) => {
      const x = Math.round(i * step)
      const y = Math.round(scale(v, lo, hi) * (dots - 1))
      // Join to the dot before: each column between gets its dot, so the line has no gaps.
      const xs = prev ? Array.from({ length: x - prev[0] }, (_, k) => prev![0] + k + 1) : [x]
      for (const cx of xs) {
        const t = prev && x > prev[0] ? (cx - prev[0]) / (x - prev[0]) : 1
        const cy = prev ? Math.round(prev[1] + (y - prev[1]) * t) : y
        const row = CHART_ROWS - 1 - Math.floor(cy / 2)
        if (cy % 2 === 1) top[row]![cx] = si
        else bottom[row]![cx] = si
      }
      prev = [x, y]
    })
  })
  const lines: Line[] = []
  for (let r = 0; r < CHART_ROWS; r++) {
    const l: Line = []
    for (let x = 0; x < w; x++) l.push(halfBlock(top[r]![x], bottom[r]![x], (i) => SERIES[i % SERIES.length]!))
    lines.push(l)
  }
  return lines
}

/** One cell of two pixels: the upper and the lower, each a colour or empty. */
function halfBlock<T>(up: T | undefined, down: T | undefined, color: (t: T) => string): { text: string; style?: Style } {
  if (up === undefined && down === undefined) return span(" ")
  if (down === undefined) return span("▀", { fg: color(up!) })
  if (up === undefined) return span("▄", { fg: color(down) })
  if (color(up) === color(down)) return span("█", { fg: color(up) })
  return span("▀", { fg: color(up), bg: color(down) })
}

/**
 * A grid: each cell its character in its legend tone; with `pixels`, each
 * listed cell a filled block, two rows of cells to a row of half blocks.
 */
function grid(n: UiNodeView, w: number): Line[] {
  const tones = new Map(n.legend.map((l) => [l.id, TONE_COLOR[l.tone]] as const))
  const rows = n.cells.map((r) => [...r])
  if (rows.length === 0) return []
  if (!n.pixels) {
    return rows.map((r) =>
      clip(
        r.map((c) => span(c, tones.has(c) ? { fg: tones.get(c)! } : T3)),
        w,
      ),
    )
  }
  const pixel = (r: number, x: number): string | undefined => {
    const c = rows[r]?.[x]
    return c === undefined || c === " " ? undefined : tones.get(c)
  }
  const cols = Math.min(w, Math.max(...rows.map((r) => r.length)))
  const out: Line[] = []
  for (let r = 0; r < rows.length; r += 2) {
    const l: Line = []
    for (let x = 0; x < cols; x++) l.push(halfBlock(pixel(r, x), pixel(r + 1, x), (c) => c))
    out.push(l)
  }
  return out
}

/** Every line of `tree` on one row each, for a slot with one row: the first row, trimmed. */
export function oneLine(tree: UiNodeView | undefined, columns: number, look: UiLook): Line {
  const { lines } = drawUi(tree, columns, look)
  const first = lines.find((l) => plain(l).trim() !== "") ?? []
  // Trailing blanks go, so a segment takes only what it shows.
  const text = plain(first)
  const keep = width(text.trimEnd())
  return clip(first, keep)
}
