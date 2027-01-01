// The option picker and the settings form, drawn. `state/options` handles
// their keys; the list and the form draft are @h7/client's. Every label,
// help, reason, value and source is the server's, drawn as sent, in the
// server's order. The only words written here are key hints (a parity gap:
// the action registry has no ids for the picker and form keys yet).
//
//   ╭─ Effort ─────────────────────────────────────── 3 ─╮
//   │ ❯ High         Thinks longer                     ✓ │
//   │   Low          Answers fast                        │
//   ╰────────────────── ↑↓ select · enter choose · esc ─╯
//
//    Settings
//   ────────────────────────────────────────────
//   ▌ Show the model              [x]         builtin
//     Discord application id      1234        plugin:discord · this chat
//       Leave empty to use H7's own app.
//
// A value that is unset or cleared ("") shows the option's default, dim.
// A value set for this chat or by this repo says so after its source
// (plugin API v3 spec 11.2): those two words are written here, as the
// schema gives only the layer.
// An Option of a kind this client does not know is a dim row with no value;
// the warning about it is raised through @h7/client's Warnings.

import { type ChoiceList, type FormOption, knownOptionKind, OptionKind, optionEditable, originOf, type Refusal, SettingLayer } from "@h7/client"

import type { BackendState } from "../connection/port"
import type { OptionPicker, RouteMarks, SettingsForm } from "../state/options"
import { type Line, type Style, clip, cutTo, fill, span, width, wrap } from "../view/text"
import { box } from "./box"

/** Rows of a pick list, at most. */
export const CHOICE_ROWS = 8

const DIM: Style = { fg: "dim" }
const ACCENT: Style = { fg: "accent" }
const T2: Style = { fg: "t2" }
const T3: Style = { fg: "t3" }
const LABEL: Style = { fg: "t1" }
const VALUE: Style = { fg: "t0" }
const ERR: Style = { fg: "err" }

/** The refusal line: the server's reason, or nothing when it sent none. */
function refusalLines(refusal: Refusal | undefined, columns: number): Line[] {
  return refusal?.reason ? wrap([span(refusal.reason, ERR)], columns) : []
}

/** A choice list in a box: the server's choices, the current one marked, a refused pick's reason under them. */
function listBox(
  list: ChoiceList,
  head: { title: string; reason?: string; current?: string; footer: string },
  columns: number,
  rows: number,
  refusal?: Refusal,
  off: readonly BackendState[] = [],
  routes?: RouteMarks,
): Line[] {
  const inner = Math.max(8, columns - 4)
  const visible = list.choices
  const listRows = Math.max(1, Math.min(CHOICE_ROWS, rows))
  const first = Math.max(0, list.selected - (listRows - 1))
  const labels = Math.min(24, Math.max(0, ...visible.map((c) => width(c.label))))
  // Models of more than one provider in one list: each says whose it is.
  const providers = routes && new Set(Object.values(routes.providers)).size > 1 ? routes.providers : undefined
  const current = routes?.applied ?? head.current
  const lines: Line[] = []
  if (head.reason) lines.push(...wrap([span(head.reason, T3)], inner))
  for (let i = first; i < Math.min(visible.length, first + listRows); i++) {
    const on = i === list.selected
    const choice = visible[i]!
    const off = choice.enabled === false || head.reason !== undefined
    const label = cutTo(choice.label, 24)
    const line: Line = [span(on ? "❯ " : "  ", ACCENT), span(label, off ? T3 : on ? { fg: "accent", bold: true } : LABEL)]
    const help = choice.enabled === false && choice.reason ? choice.reason : choice.help
    const about = [providers?.[choice.value], help].filter((t) => t).join(" · ")
    if (about) line.push(span(" ".repeat(labels - width(label) + 2)), span(about, off || !on ? T3 : LABEL))
    if (current !== undefined && choice.value === current) line.push(span(" ✓", { fg: "ok" }))
    if (routes?.pending !== undefined && choice.value === routes.pending) line.push(span(" next", { fg: "accent" }))
    lines.push(line)
  }
  // Backends that are off: not pickable, dimmed, with how to turn each on.
  for (const b of off) {
    const label = cutTo(b.name || b.id, 24)
    const line: Line = [span("  "), span(label, T3)]
    if (b.why) line.push(span(" ".repeat(Math.max(0, labels - width(label)) + 2)), span(b.why, T3))
    lines.push(line)
  }
  lines.push(...refusalLines(refusal, inner))
  return box(
    lines.map((l) => clip(l, inner)),
    columns,
    {
      title: head.title ? [span(head.title, { bold: true })] : [],
      note: [span(String(visible.length), DIM)],
      footer: [span(head.footer, DIM)],
    },
  )
}

/**
 * A picker's box, `columns` wide, showing at most `rows` choices, with the
 * picker's last refusal under them; `off`, the backends that are off, under
 * the models. `routes` marks the models by the thread's route, not its selection.
 */
export function choiceBox(picker: OptionPicker, columns: number, rows = CHOICE_ROWS, off: readonly BackendState[] = [], routes?: RouteMarks): Line[] {
  const pick = picker.pick
  return listBox(
    pick.list,
    { title: pick.title, reason: pick.reason, current: pick.current, footer: "↑↓ select · enter choose · esc" },
    columns,
    rows,
    picker.refusal,
    off,
    routes,
  )
}

/** The words for a value: a choice's label, a box for a toggle, else the text as sent; a list's items, comma separated. */
export function shown(option: FormOption, value: string): string {
  if (option.list) return value.split("\n").map((item) => shown({ ...option, list: false }, item)).join(", ")
  if (option.kind === OptionKind.TOGGLE) return value === "true" ? "[x]" : "[ ]"
  if (option.kind === OptionKind.CHOICE) return option.choices.find((c) => c.value === value)?.label ?? value
  return value
}

/** The value cell: the edit or the server's value; unset or cleared shows the default, dim. */
function valueCell(form: SettingsForm, option: FormOption): { text: string; dim: boolean } {
  if (!knownOptionKind(option)) return { text: "", dim: true }
  // A secret is never shown: Enter types a new one.
  if (option.secret) return { text: "secret", dim: true }
  const value = form.form.current(option)
  if (value !== undefined && value !== "") return { text: shown(option, value), dim: false }
  return option.default ? { text: shown(option, option.default), dim: true } : { text: "", dim: true }
}

/** Where a value comes from, when it is not the usual place: set for this chat, or by this repo. */
export function originWord(option: FormOption): string | undefined {
  switch (originOf(option)) {
    case SettingLayer.THREAD:
      return "this chat"
    case SettingLayer.FOLDER:
      return "this repo"
    default:
      return undefined
  }
}

/** What follows the source: where the value comes from, or nothing. */
function originText(option: FormOption): string {
  const origin = originWord(option)
  return origin === undefined ? "" : ` · ${origin}`
}

/** The keys line under the form. */
export function optionHint(form: SettingsForm): Line {
  const open = form.form.editing !== undefined || form.form.picking !== undefined
  const keys: [string, string][] = form.asking
    ? [["esc", "drop the changes"], ["ctrl+s", "save"], ["other keys", "keep editing"]]
    : open
      ? [["enter", "keep"], ["esc", "cancel"]]
      : form.chat !== undefined
        ? [["↑↓", "move"], ["enter", "change"], ["ctrl+r", "reset"], ["ctrl+s", "save"], ["ctrl+t", "save for this chat"], ["ctrl+g", "reset to global"], ["esc", "close"]]
        : [["↑↓", "move"], ["enter", "change"], ["ctrl+r", "reset"], ["ctrl+s", "save"], ["esc", "close"]]
  const out: Line = [span(" ")]
  for (const [k, label] of keys) {
    out.push(span(k, { fg: "t0", bold: true, bg: "head_bg" }))
    out.push(span(` ${label}  `, T3))
  }
  return out
}

/**
 * A full-window settings form: the title, a rule, the server's refusal if
 * any, the options; the keys line goes at the bottom. An open choice list is
 * the overlay.
 */
export function optionScreen(
  form: SettingsForm,
  title: string,
  columns: number,
  rows: number,
): { lines: Line[]; hint: Line[]; cursor?: [number, number]; overlay?: Line[] } {
  const draft = form.form
  const hint: Line[] = [[], optionHint(form)]
  const head: Line[] = [[span(` ${title}`, { fg: "t0b", bold: true })], [span("─".repeat(columns), { fg: "hair" })]]
  const refused = draft.picking ? [] : refusalLines(form.refusal, columns - 2)
  head.push(...(refused.length > 0 ? refused.map((l) => [span(" "), ...l]) : [[]]))
  head.push([])
  const options = draft.options
  const labelWidth = Math.min(32, Math.floor(columns / 2), Math.max(8, ...options.map((o) => width(o.label) + 2)))
  const sourceWidth = Math.min(24, Math.max(0, ...options.map((o) => width(o.source))))
  const originWidth = Math.max(0, ...options.map((o) => width(originText(o))))
  const valueWidth = Math.max(4, columns - labelWidth - sourceWidth - originWidth - 8)
  const body: Line[] = []
  let selectedRow = 0
  let selectedEnd = 0
  let cursor: [number, number] | undefined
  for (const option of options) {
    const selected = option.id === draft.selected
    if (selected) selectedRow = body.length
    const changed = draft.edits.has(option.id)
    const readOnly = !optionEditable(option)
    const label = fill([span(cutTo(option.label, labelWidth - 1), readOnly ? T3 : selected ? { fg: "t0b", bold: true } : LABEL)], labelWidth)
    const value = valueCell(form, option)
    const valueStyle: Style = readOnly || value.dim ? T3 : changed ? ACCENT : VALUE
    body.push([
      span(selected ? " ▌ " : "   ", ACCENT),
      ...label,
      ...fill([span(cutTo(value.text, valueWidth), valueStyle)], valueWidth),
      span("  "),
      span(cutTo(option.source, sourceWidth), T3),
      ...(originText(option) ? [span(originText(option), T3)] : []),
    ])
    if (selected && draft.editing?.id === option.id) {
      const inner = Math.max(8, columns - 8)
      // A secret is typed masked: one • per character.
      const typed = option.secret ? "•".repeat([...draft.editing.text].length) : draft.editing.text
      const text = cutTo(typed, inner - 2)
      const boxed = box([[span(text, VALUE)]], inner + 4, { title: [span(option.label, T2)] })
      for (const l of boxed) body.push([span("    "), ...l])
      cursor = [4 + 2 + width(text), body.length - 2]
      selectedEnd = body.length - 1
    }
    if (!option.enabled && option.reason) for (const l of wrap([span(option.reason, T3)], columns - 8)) body.push([span("      "), ...l])
    if (selected && option.help) for (const l of wrap([span(option.help, T3)], columns - 8)) body.push([span("      "), ...l])
  }
  const room = Math.max(1, rows - head.length - hint.length)
  let top = Math.max(0, Math.min(selectedRow - Math.floor(room / 3), body.length - room))
  if (selectedEnd >= top + room) top = Math.max(0, Math.min(selectedRow, selectedEnd - room + 1))
  const lines = [...head, ...body.slice(top, top + room)].map((l) => clip(l, columns))
  if (cursor) {
    const row = head.length + cursor[1] - top
    cursor = row >= head.length && row < head.length + room ? [cursor[0], row] : undefined
  }
  const picking = draft.picking
  const option = picking ? draft.get(picking.id) : undefined
  const overlay = picking
    ? listBox(
        picking,
        { title: option?.label ?? "", current: option ? draft.current(option) : undefined, footer: "↑↓ select · enter keep · esc" },
        columns,
        rows - head.length - hint.length - 2,
        form.refusal,
      )
    : undefined
  return { lines, hint, cursor, overlay }
}
