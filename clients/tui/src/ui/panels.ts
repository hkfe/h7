// The plugins' panels (spec 9.6), the whole window: the list of panels, or
// one panel with its elements one under the other. Each element kind has
// its own look here; the plugin gives no layout and no styling. A kind
// this TUI does not know shows one line saying so.
//
//  Git                                                          plugin:git
// ────────────────────────────────────────────────────────────────────────
//  Working tree clean.
//
//  • main      2 ahead of origin
//
//  push  ━━━━━━━━━━━━━━──────────────  50%  1 of 2
//
//  ▌ [ Push ]
//
//  ↑↓ move  enter press  esc back

import { actionInfo, type DecodedOption, knownOptionKind, type PanelElementView, type PanelView } from "@h7/client"
import type { PanelBrowser, PanelForm } from "../state/panels"
import { type Line, type Style, clip, cutTo, fill, span, width, wrap, wrapHanging } from "../view/text"
import { shown } from "./options"

const T1: Style = { fg: "t1" }
const T2: Style = { fg: "t2" }
const T3: Style = { fg: "t3" }
const ACCENT: Style = { fg: "accent" }
const TITLE: Style = { fg: "t0b", bold: true }

const TONES: Record<string, Style> = {
  normal: T1,
  dim: T3,
  ok: { fg: "ok" },
  warn: { fg: "look" },
  error: { fg: "err" },
}

/** What the panels screen is drawn from. */
export interface PanelsInput {
  browser: PanelBrowser
  panels: readonly PanelView[]
  /** A form's Options: the catalog's settings of the panel's own plugin that it names. */
  formOptions: (panel: PanelView, form: PanelForm) => DecodedOption[]
  /** The list's rows after the panels: plugin UI screens and accents, each a title and what goes on its right. */
  others?: readonly { title: string; right: string }[]
}

function keysLine(keys: [string, string][]): Line {
  const out: Line = [span(" ")]
  for (const [k, label] of keys) {
    out.push(span(k, { fg: "t0", bold: true, bg: "head_bg" }))
    out.push(span(` ${label}  `, T3))
  }
  return out
}

function head(title: string, right: string, columns: number): Line[] {
  const r = cutTo(right, Math.max(0, Math.floor(columns / 3)))
  const t = cutTo(title, Math.max(1, columns - width(r) - 3))
  return [fill([span(` ${t}`, TITLE)], columns - width(r) - 1).concat(span(r, T3)), [span("─".repeat(columns), { fg: "hair" })], []]
}

function listLines(input: PanelsInput, columns: number): Line[] {
  const { browser } = input
  const panels = [...input.panels.map((p) => ({ title: p.title || p.id, right: p.pluginName })), ...(input.others ?? [])]
  if (panels.length === 0) return [[span("  No plugin has a panel.", T3)]]
  const nameWidth = Math.min(24, Math.max(...panels.map((p) => width(p.right))))
  return panels.map((p, i) => {
    const on = i === browser.at
    return clip(
      [
        span(on ? " ▌ " : "   ", ACCENT),
        ...fill([span(cutTo(p.title, columns - nameWidth - 8), on ? TITLE : T1)], columns - nameWidth - 6),
        span(cutTo(p.right, nameWidth), T3),
      ],
      columns,
    )
  })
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

function tableLines(e: Extract<PanelElementView, { kind: "table" }>, columns: number): Line[] {
  const widths = columnWidths(e.columns, e.rows, columns - 2)
  const row = (cells: readonly string[], style: Style): Line =>
    clip([span(" "), ...widths.flatMap((w, i) => [...(i > 0 ? [span("  ")] : []), ...fill([span(cutTo(cells[i] ?? "", w), style)], w)])], columns)
  const out: Line[] = []
  if (e.columns.length > 0) {
    out.push(row(e.columns, { fg: "t2", bold: true }))
    out.push(clip([span(" "), span("─".repeat(widths.reduce((a, b) => a + b, 0) + 2 * (widths.length - 1)), { fg: "hair" })], columns))
  }
  for (const r of e.rows) out.push(row(r, T1))
  return out
}

function progressLine(e: Extract<PanelElementView, { kind: "progress" }>, columns: number): Line {
  const bar = Math.max(4, Math.min(30, Math.floor(columns / 3)))
  const on = Math.round(e.value * bar)
  return clip(
    [
      span(" "),
      ...(e.label ? [span(`${e.label}  `, T2)] : []),
      span("━".repeat(on), { fg: "meter_on" }),
      span("─".repeat(bar - on), { fg: "meter_off" }),
      span(`  ${Math.round(e.value * 100)}%`, T1),
      ...(e.detail ? [span(`  ${e.detail}`, T3)] : []),
    ],
    columns,
  )
}

function formLines(input: PanelsInput, panel: PanelView, e: PanelForm, focused: boolean, columns: number): Line[] {
  const options = input.formOptions(panel, e)
  if (options.length === 0) return [[span(focused ? " ▌ " : "   ", ACCENT), span("No settings to show.", T3)]]
  const labelWidth = Math.min(32, Math.floor(columns / 2), Math.max(...options.map((o) => width(o.label) + 2)))
  return options.map((o, i) => {
    const set = o.value || o.default || ""
    const value = knownOptionKind(o) && set !== "" ? shown(o, set) : ""
    return clip(
      [
        span(focused && i === 0 ? " ▌ " : "   ", ACCENT),
        ...fill([span(cutTo(o.label, labelWidth - 1), focused ? TITLE : T2)], labelWidth),
        span(cutTo(value, Math.max(4, columns - labelWidth - 4)), o.value === "" ? T3 : T1),
      ],
      columns,
    )
  })
}

function elementLines(input: PanelsInput, panel: PanelView, e: PanelElementView, columns: number): Line[] {
  const focused = e.id === input.browser.focus
  const room = Math.max(4, columns - 2)
  switch (e.kind) {
    case "text":
      return wrap([span(e.text, TONES[e.tone] ?? T1)], room).map((l) => [span(" "), ...l])
    case "list":
      if (e.items.length === 0) return [[span(" (empty)", T3)]]
      return e.items.flatMap((item) => wrapHanging([span("• ", T3), span(item.label, T1), ...(item.detail ? [span(`  ${item.detail}`, T3)] : [])], room).map((l) => [span(" "), ...l]))
    case "table":
      return tableLines(e, columns)
    case "progress":
      return [progressLine(e, columns)]
    case "form":
      return formLines(input, panel, e, focused, columns)
    case "button":
      return [clip([span(focused ? " ▌ " : "   ", ACCENT), span(` ${e.label || e.command} `, focused ? { fg: "badge_fg", bold: true, bg: "badge_bg" } : { fg: "t1", bg: "head_bg" })], columns)]
    default:
      return [[span(` This element needs a newer h7 (kind ${e.detail}).`, T3)]]
  }
}

/** The panel's rows, and the rows the focused element takes. */
function panelBody(input: PanelsInput, panel: PanelView, columns: number): { body: Line[]; focus?: [number, number] } {
  const body: Line[] = []
  let focus: [number, number] | undefined
  for (const e of panel.elements) {
    if (body.length > 0) body.push([])
    const lines = elementLines(input, panel, e, columns)
    if (e.id === input.browser.focus) focus = [body.length, body.length + lines.length]
    body.push(...lines)
  }
  if (body.length === 0) body.push([span("  This panel is empty.", T3)])
  return focus ? { body, focus } : { body }
}

/**
 * The panels screen: `lines` fill the window above `hint`. A panel longer
 * than the window scrolls so the focused element shows.
 */
export function panelsScreen(input: PanelsInput, columns: number, rows: number): { lines: Line[]; hint: Line[] } {
  const panel = input.browser.panel(input.panels)
  const note = input.browser.note
  const hint: Line[] = [
    note ? clip([span(` ${note.text}`, note.error ? { fg: "err" } : T2)], columns) : [],
    panel
      ? keysLine([
          ["↑↓", "move"],
          ["enter", panel.elements.find((e) => e.id === input.browser.focus)?.kind === "form" ? "change" : "press"],
          ["esc", "back"],
        ])
      : keysLine([
          ["↑↓", "move"],
          ["enter", "open"],
          ["esc", "close"],
        ]),
  ]
  const room = Math.max(0, rows - hint.length)
  if (!panel) {
    const top = head(actionInfo("ui.open_panels").label, "", columns)
    const list = listLines(input, columns)
    const shown = Math.max(0, room - top.length)
    const from = Math.max(0, Math.min(input.browser.at - shown + 1, list.length - shown))
    return { lines: [...top, ...list.slice(from, from + shown)].slice(0, room), hint }
  }
  const top = head(panel.title || panel.id, `plugin:${panel.pluginName}`, columns)
  const { body, focus } = panelBody(input, panel, columns)
  const shown = Math.max(0, room - top.length)
  let from = 0
  if (focus && focus[1] > shown) from = Math.min(focus[0], focus[1] - shown)
  return { lines: [...top, ...body.slice(from, from + shown)].slice(0, room), hint }
}
