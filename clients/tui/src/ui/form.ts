// A settings form (the `form` piece) drawn; `state/form` holds and edits
// it. A text value is edited in a bordered box under its field.
//
//   discord settings
//   ────────────────────────────────────────────
//   saved
//
//   ▌ Show the model              on
//     Discord application id      unset
//       Leave empty to use H7's own app.
//
//   ↑↓ move  enter edit  r reset  a advanced  ctrl+s save  esc close

import { type FormView, STALE, current, shown, visible } from "../state/form"
import { type Line, type Style, clip, cutTo, fill, span, width, wrap } from "../view/text"
import { box } from "./box"

const T2: Style = { fg: "t2" }
const T3: Style = { fg: "t3" }
const LABEL: Style = { fg: "t1" }
const VALUE: Style = { fg: "t0" }
const ERR: Style = { fg: "err" }
const NOTE: Style = { fg: "ok" }
const MARK: Style = { fg: "accent" }

/** The end of `text` that fits in `cells` columns, with `…` before it when cut. */
function tail(text: string, cells: number): string {
  if (width(text) <= cells) return text
  const out: string[] = []
  let used = 1
  for (const c of [...text].reverse()) {
    if (used + width(c) > cells) break
    used += width(c)
    out.unshift(c)
  }
  return `…${out.join("")}`
}

/** The keys line under the form. */
export function formHint(view: FormView): Line {
  const keys: [string, string][] = view.editing
    ? [["enter", "keep"], ["esc", "cancel"]]
    : [
        ["↑↓", "move"],
        ["enter", "edit"],
        ["r", "reset"],
        ["a", view.advanced ? "hide advanced" : "advanced"],
        ["ctrl+s", "save"],
        ["esc", "close"],
      ]
  const out: Line = [span(" ")]
  for (const [k, label] of keys) {
    out.push(span(k, { fg: "t0", bold: true, bg: "head_bg" }))
    out.push(span(` ${label}  `, T3))
  }
  return out
}

/** A full-window form: its title, a rule, the note, the fields; the keys line goes at the bottom. */
export function formScreen(view: FormView, columns: number, rows: number): { lines: Line[]; hint: Line[]; cursor?: [number, number] } {
  const hint: Line[] = [[], formHint(view)]
  const title: Line = [span(` ${view.piece.title}`, { fg: "t0b", bold: true })]
  const rule: Line = [span("─".repeat(columns), { fg: "hair" })]
  const head: Line[] = [title, rule]
  const status = statusText(view)
  head.push(status ? [span(` ${status.text}`, status.style)] : [])
  head.push([])
  const fields = visible(view)
  const labelWidth = Math.min(32, Math.floor(columns / 2), Math.max(8, ...fields.map((f) => width(f.label) + 2)))
  const valueWidth = Math.max(4, columns - labelWidth - 6)
  const body: Line[] = []
  let selectedRow = 0
  let selectedEnd = 0
  let cursor: [number, number] | undefined
  let group: string | undefined
  for (const field of fields) {
    if (field.group !== group && field.group) {
      if (body.length > 0) body.push([])
      body.push([span(`  ${field.group}`, { fg: "t2", bold: true })])
    }
    group = field.group ?? group
    const selected = field.id === view.selected
    if (selected) selectedRow = body.length
    const value = current(view, field)
    const changed = view.edits.has(field.id)
    const label = fill([span(cutTo(field.label, labelWidth - 1), selected ? { fg: "t0b", bold: true } : LABEL)], labelWidth)
    const words = shown(field, value)
    const valueStyle: Style = value === null || value === undefined ? T3 : VALUE
    const row: Line = [
      span(selected ? " ▌ " : "   ", MARK),
      ...label,
      span(cutTo(words, valueWidth), changed ? { ...valueStyle, fg: "accent" } : valueStyle),
    ]
    if (changed) row.push(span("  changed", T3))
    if (field.advanced) row.push(span("  advanced", T3))
    body.push(row)
    if (selected && view.editing?.id === field.id) {
      const inner = Math.max(8, columns - 8)
      const text = view.editing.text
      const shownText = tail(text, inner - 2)
      const boxed = box([[span(shownText, VALUE)]], inner + 4, { title: [span("edit", T2)] })
      boxed.forEach((l) => body.push([span("    "), ...l]))
      cursor = [4 + 2 + width(shownText), body.length - 2]
      selectedEnd = body.length - 1
    }
    if (field.error) for (const l of wrap([span(`error: ${field.error}`, ERR)], columns - 8)) body.push([span("      "), ...l])
    if (selected && field.help) for (const l of wrap([span(field.help, T3)], columns - 8)) body.push([span("      "), ...l])
  }
  if (fields.length === 0) body.push([span("   no settings", T3)])
  // Keep the selected field in sight.
  const room = Math.max(1, rows - head.length - hint.length)
  let top = Math.max(0, Math.min(selectedRow - Math.floor(room / 3), body.length - room))
  // The edit box shows whole when there is room for it.
  if (selectedEnd >= top + room) top = Math.max(0, Math.min(selectedRow, selectedEnd - room + 1))
  const shownBody = body.slice(top, top + room)
  const lines = [...head, ...shownBody].map((l) => clip(l, columns))
  if (cursor) {
    const row = head.length + cursor[1] - top
    cursor = row >= head.length && row < head.length + room ? [cursor[0], row] : undefined
  }
  return { lines, hint, cursor }
}

/** The line over the fields: the last key's hint, the unsaved warning, or the server's note. */
function statusText(view: FormView): { text: string; style: Style } | undefined {
  if (view.hint) return { text: view.hint, style: ERR }
  if (view.closing) return { text: "unsaved changes: esc again to discard them, ctrl+s to save", style: { fg: "accent" } }
  const errors = view.piece.fields.filter((f) => f.error).length
  if (errors > 0) return { text: `${errors} ${errors === 1 ? "value was" : "values were"} not saved`, style: ERR }
  if (view.edits.size > 0) return { text: `${view.edits.size} unsaved ${view.edits.size === 1 ? "change" : "changes"}`, style: T2 }
  const note = view.piece.note
  if (note) return { text: note, style: note.startsWith(STALE) || note.startsWith("not ") ? ERR : NOTE }
  return undefined
}
