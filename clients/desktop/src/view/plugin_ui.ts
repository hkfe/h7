// A plugin's UI (H7 0.6, spec 9.6) as plain data, ready to be drawn by
// src/ui/plugin_ui.tsx: its tree within bounds, its words without what
// would turn or hide them, and the places of a chart's lines and bars. The
// server has bounds of its own; these hold whatever it sends.

import { type DecodedOption, knownOptionKind, OptionKind, type UiItemView, type UiMotion, type UiNodeView, type UiSeriesView, type UiTone } from "@h7/client"

import { oneLine, straight } from "./unseen"

/** The most of one tree that is drawn, as the server's own bounds. */
export const MAX_NODES = 2048
export const MAX_DEPTH = 64
export const MAX_TEXT = 128 * 1024
/** The most rows of a list, a tree, a table or a choice, and of all of a tree's together. */
export const MAX_ROWS = 500
export const MAX_ALL_ROWS = 4000
export const MAX_COLUMNS = 32
export const MAX_TABS = 32
export const MAX_SERIES = 12
/** The most points of a line, and groups of bars. */
export const MAX_POINTS = 240
export const MAX_BARS = 64
/** The deepest a row of a tree stands in from the left. */
export const MAX_INDENT = 12
/** The most coloured pieces of a grid drawn with characters. */
const MAX_RUNS = 4096
/** The longest of a label, a cell, a name. */
const MAX_LABEL = 1000

/** A node within the bounds. `more`: how many of its rows are not there. */
export interface Drawn extends Omit<UiNodeView, "children"> {
  readonly children: readonly Drawn[]
  readonly more: number
}

const cut = (text: string, most: number) => (text.length > most ? `${text.slice(0, most)}…` : text)
/** A label: one line, in its own order. */
export const label = (text: string): string => cut(oneLine(text), MAX_LABEL)

/** `root` within the bounds: what is over them is left out, never refused. */
export function bounded(root: UiNodeView): Drawn {
  let nodes = 0
  let text = 0
  let rows = 0
  const words = (said: string) => {
    const kept = straight(cut(said, Math.max(0, MAX_TEXT - text)))
    text += kept.length
    return kept
  }
  const take = (count: number) => {
    const kept = Math.max(0, Math.min(count, MAX_ROWS, MAX_ALL_ROWS - rows))
    rows += kept
    return kept
  }
  const items = (list: readonly UiItemView[], kept: number) =>
    list.slice(0, kept).map((item) => ({ ...item, label: label(item.label || item.id), detail: label(item.detail), depth: Math.min(item.depth, MAX_INDENT) }))
  const visit = (n: UiNodeView, depth: number): Drawn => {
    nodes++
    const listed = take(n.component === "tabs" ? Math.min(n.items.length, MAX_TABS) : n.items.length)
    const lines = take(n.rows.length)
    const children: Drawn[] = []
    if (depth < MAX_DEPTH) {
      for (const child of n.children) {
        if (nodes >= MAX_NODES) break
        children.push(visit(child, depth + 1))
      }
    }
    return {
      ...n,
      // What stands in a field goes back as it is: nothing is taken out of it.
      text: n.component === "input" ? cut(n.text, MAX_TEXT) : words(n.text),
      fallback: words(n.fallback),
      title: label(n.title),
      label: label(n.label),
      detail: label(n.detail),
      placeholder: label(n.placeholder),
      submit: label(n.submit),
      language: n.language.toLowerCase().slice(0, 32),
      items: items(n.items, listed),
      columns: n.columns.slice(0, MAX_COLUMNS).map(label),
      rows: n.rows.slice(0, lines).map((row) => row.slice(0, MAX_COLUMNS).map(label)),
      series: n.series.slice(0, MAX_SERIES).map((s) => ({ label: label(s.label), values: s.values })),
      more: n.items.length - listed + (n.rows.length - lines),
      children,
    }
  }
  return visit(root, 1)
}

/** The index of the selected tab, the first when none is. */
export const tabIndex = (n: Pick<UiNodeView, "items" | "selected">): number =>
  Math.max(
    0,
    n.items.findIndex((item) => item.id === n.selected),
  )

/** Whether something in the tree answers the user: a tab that does not show is not looked at. */
export function answers(root: UiNodeView | undefined): boolean {
  if (!root) return false
  if (root.component === "form" || (root.events.length > 0 && root.component !== "unknown")) return true
  return root.component === "tabs" ? answers(root.children[tabIndex(root)]) : root.children.some(answers)
}

// Charts

const finite = (values: readonly number[]) => values.filter(Number.isFinite)

/** The last `most` values, or all of them thinned out to as many. */
export const thinned = (values: readonly number[], most: number): number[] =>
  values.length <= most ? [...values] : Array.from({ length: most }, (_, i) => values[Math.floor((i * values.length) / most)]!)

/** A number short: `12`, `1.5k`, `0.25`. */
export function short(value: number): string {
  const size = Math.abs(value)
  if (size >= 1e9) return `${(value / 1e9).toFixed(1)}B`
  if (size >= 1e6) return `${(value / 1e6).toFixed(1)}M`
  if (size >= 1e3) return `${(value / 1e3).toFixed(1)}k`
  return Number.isInteger(value) ? String(value) : value.toFixed(2)
}

/** The size a chart is drawn at; the page stretches it. */
export const CHART = { width: 600, height: 140 }

export interface Plot {
  low: number
  high: number
  /** One SVG path for each series, in their order; none for a series without values. */
  paths: string[]
}

const place = (value: number, low: number, high: number) => (high > low ? (value - low) / (high - low) : 0.5)
const at = (n: number) => String(Math.round(n * 100) / 100)

/** `series` as a line each, or with bars in groups. */
export function plot(series: readonly UiSeriesView[], bars: boolean, size = CHART): Plot | undefined {
  const lines = series.map((s) => finite(s.values)).map((values) => (bars ? values.slice(-MAX_BARS) : thinned(values, MAX_POINTS)))
  let [low, high] = bars ? [0, 0] : [Infinity, -Infinity]
  for (const line of lines) for (const value of line) [low, high] = [Math.min(low, value), Math.max(high, value)]
  if (!lines.some((line) => line.length > 0)) return undefined
  const y = (value: number) => (1 - place(value, low, high)) * size.height
  if (!bars) {
    const paths = lines.map((line) => {
      const step = line.length > 1 ? size.width / (line.length - 1) : 0
      if (line.length === 1) return `M0 ${at(y(line[0]!))}H${size.width}`
      return line.map((value, i) => `${i === 0 ? "M" : "L"}${at(i * step)} ${at(y(value))}`).join("")
    })
    return { low, high, paths }
  }
  const groups = Math.max(...lines.map((line) => line.length))
  const group = size.width / groups
  const width = (group * 0.8) / lines.length
  const floor = y(0)
  const paths = lines.map((line, s) =>
    line
      .map((value, i) => {
        const top = y(value)
        return `M${at(i * group + group * 0.1 + s * width)} ${at(floor)}V${at(top)}h${at(width)}V${at(floor)}z`
      })
      .join(""),
  )
  return { low, high, paths }
}

// Grids

/** Each tone's cells of a grid drawn with blocks, as one path of squares of side 1, those beside each other as one. */
export function pixels(cells: readonly string[], legend: readonly UiItemView[]): { width: number; height: number; paths: [UiTone, string][] } {
  const tones = new Map(legend.map((l) => [l.id, l.tone]))
  const paths = new Map<UiTone, string>()
  let width = 0
  cells.forEach((row, y) => {
    const line = [...row]
    width = Math.max(width, line.length)
    for (let x = 0; x < line.length; ) {
      const tone = line[x] === " " ? undefined : tones.get(line[x]!)
      let end = x + 1
      while (end < line.length && (line[end] === " " ? undefined : tones.get(line[end]!)) === tone) end++
      if (tone) paths.set(tone, `${paths.get(tone) ?? ""}M${x} ${y}h${end - x}v1h${x - end}z`)
      x = end
    }
  })
  return { width, height: cells.length, paths: [...paths] }
}

/** A grid drawn with characters: its rows, each in pieces of one tone. What the legend does not name is dim. */
export function characters(cells: readonly string[], legend: readonly UiItemView[]): { text: string; tone: UiTone }[][] {
  const tones = new Map(legend.map((l) => [l.id, l.tone]))
  let runs = 0
  return cells.map((row) => {
    const out: { text: string; tone: UiTone }[] = []
    for (const cell of straight(row)) {
      const tone = tones.get(cell) ?? "dim"
      const last = out.at(-1)
      if (last && (last.tone === tone || cell === " " || runs >= MAX_RUNS)) last.text += cell
      else {
        out.push({ text: cell, tone })
        runs++
      }
    }
    return out
  })
}

// Forms

/** What setting `option` is now, in words; a secret's value is never shown. */
export function settingWords(option: DecodedOption): string {
  if (option.secret) return "secret"
  const value = option.value || option.default || ""
  if (!knownOptionKind(option) || value === "") return ""
  const one = (said: string) => {
    if (option.kind === OptionKind.TOGGLE) return said === "true" ? "on" : "off"
    if (option.kind === OptionKind.CHOICE) return option.choices.find((c) => c.value === said)?.label ?? said
    return said
  }
  return label(option.list ? value.split("\n").map(one).join(", ") : one(value))
}

// One line, for the status line

/** A few words of a tree on one line; `badge`: they stand on a ground of their tone. */
export interface Piece {
  text: string
  tone: UiTone
  motion: UiMotion
  badge?: boolean
}

/** The most pieces of a line, and of its characters. */
const LINE_PIECES = 8
export const LINE_TEXT = 48

const said = (text: string, tone: UiTone = "normal", motion: UiMotion = ""): Piece[] => {
  const first = text.split("\n").find((line) => line.trim() !== "")
  return first === undefined ? [] : [{ text: oneLine(first).trim(), tone, motion }]
}

/** The first row of `n` that says something, as the terminal's status line has it. */
function pieces(n: UiNodeView, depth: number): Piece[] {
  if (depth > MAX_DEPTH) return []
  const first = (): Piece[] => {
    for (const child of n.children) {
      const found = pieces(child, depth + 1)
      if (found.length > 0) return found
    }
    return []
  }
  switch (n.component) {
    case "row":
      return n.children.slice(0, LINE_PIECES).flatMap((child) => pieces(child, depth + 1))
    case "stack":
    case "split":
    case "scroll":
      return n.title ? said(n.title) : first()
    case "tabs":
      return said(n.items[tabIndex(n)]?.label ?? "")
    case "badge":
      return said(n.text, n.tone, n.motion).map((piece) => ({ ...piece, badge: true }))
    case "text":
      return said(n.text, n.tone, n.motion)
    case "markdown":
    case "code":
    case "button":
    case "divider":
      return said(n.text)
    case "progress":
      return said([n.label, `${Math.round(n.value * 100)}%`].filter(Boolean).join(" "))
    case "toggle":
      return said(`${n.label || "Toggle"}: ${n.on ? "on" : "off"}`)
    case "select": {
      const item = n.items.find((one) => one.id === n.selected)
      return said([n.label, item ? item.label || item.id : "none"].filter(Boolean).join(" "))
    }
    case "input":
      return said([n.label, n.text || n.placeholder].filter(Boolean).join(" "))
    case "list":
    case "tree":
      return said(n.items[0]?.label ?? "")
    case "table":
      return said((n.columns.length > 0 ? n.columns : (n.rows[0] ?? [])).slice(0, LINE_PIECES).join("  "))
    case "chart": {
      const [one] = n.series
      const last = one?.values.at(-1)
      return last === undefined ? [] : said([one!.label, short(last)].filter(Boolean).join(" "))
    }
    case "unknown":
      return said(n.fallback)
    // A grid has no line, and a form is no line.
    default:
      return []
  }
}

/** `root` on one line of at most `LINE_TEXT` characters. */
export function lineOf(root: UiNodeView | undefined): Piece[] {
  let left = LINE_TEXT
  const out: Piece[] = []
  for (const piece of root ? pieces(root, 1).slice(0, LINE_PIECES) : []) {
    if (left <= 0) break
    const characters = [...piece.text]
    out.push(characters.length > left ? { ...piece, text: `${characters.slice(0, left - 1).join("")}…` } : piece)
    left -= characters.length
  }
  return out
}
