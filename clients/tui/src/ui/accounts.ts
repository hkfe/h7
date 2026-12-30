// The account picker and the question before a move, as boxes over the
// input (`state/accounts` has their keys and words):
//
//   ╭─ Claude Code accounts ──────────────────────────────── 1 of 3 ─╮
//   │ ❯ 1 ✓ Main  this thread is on it                               │
//   │   2   Work  moves this thread here · new threads start on it   │
//   │   3   Uni   signed out                                         │
//   ╰────────────── ↑↓ or 1-9 choose · enter switch · esc cancel ─╯
//
// However many accounts there are and however long their names, the
// highlighted one can be read whole: what its row has no room for goes
// under the list.

import { AccountAsk, type AccountPicker, askWords, rowSays, trouble } from "../state/accounts"
import type { App } from "../state/app"
import { type Line, type Style, clip, cutTo, plain, span, width, wrap } from "../view/text"
import { box } from "./box"

/** Rows of the list, at most. */
export const ACCOUNT_ROWS = 9

const DIM: Style = { fg: "dim" }
const ACCENT: Style = { fg: "accent" }
const T1: Style = { fg: "t1" }
const T3: Style = { fg: "t3" }
const ERR: Style = { fg: "err" }

/** Before a name: `❯ `, its number, `✓ ` on the thread's own. */
const LEAD = 6
/** What the text beside a name needs to say anything. */
const SAYS = 20

/** The first of `hints` that fits a bottom border `columns` wide. */
function footer(hints: string[], columns: number): Line {
  const fits = hints.find((h) => width(h) + 7 <= columns)
  return fits === undefined ? [] : [span(fits, DIM)]
}

/** The rows of `wrapped` for `room`, the last with `…` when more were left out. */
function atMost(wrapped: Line[], room: number, columns: number): Line[] {
  if (wrapped.length <= room) return wrapped
  if (room <= 0) return []
  const last = wrapped[room - 1]!
  return [...wrapped.slice(0, room - 1), [...clip(last, columns - 1), span("…", last[0]?.style)]]
}

/** The picker's box, `columns` wide, with at most `rows` rows in it. */
export function accountBox(app: App, picker: AccountPicker, columns: number, rows: number): Line[] {
  const inner = Math.max(8, columns - 4)
  const all = picker.rows
  const chosen = all[picker.selected]
  const longest = Math.max(0, ...all.map((a) => width(a.name)))
  const names = Math.max(1, Math.min(longest, Math.max(10, inner - LEAD - 2 - SAYS), inner - LEAD))
  const says = inner - LEAD - names - 2
  const cut = chosen !== undefined && (width(chosen.name) > names || width(rowSays(chosen, picker.login)) > says)
  // Under the list: why the last one was refused, else what the highlighted row had no room for.
  let under: Line[] = []
  if (picker.refusal) under = picker.refusal.split("\n").flatMap((t) => wrap([span(t, ERR)], inner))
  else if (cut) under = wrap([span(chosen.name, T1), span(` · ${rowSays(chosen, picker.login)}`, T3)], inner)
  rows = Math.max(1, rows)
  // The list keeps at least a third of the box, and as many rows as it needs when both fit.
  const least = Math.min(all.length || 1, ACCOUNT_ROWS, Math.max(1, Math.ceil(rows / 3)))
  under = atMost(under, rows - least, inner)
  const shown = Math.max(1, Math.min(ACCOUNT_ROWS, rows - under.length))
  const first = Math.max(0, Math.min(picker.selected - Math.floor(shown / 2), all.length - shown))
  const lines: Line[] = []
  for (let i = first; i < Math.min(all.length, first + shown); i++) {
    const a = all[i]!
    const on = i === picker.selected
    const name = cutTo(a.name, names)
    const number = picker.filter === "" && i < 9 ? `${i + 1} ` : "  "
    const line: Line = [
      span(on ? "❯ " : "  ", ACCENT),
      span(number, T3),
      span(a.id === picker.login ? "✓ " : "  ", { fg: "ok" }),
      span(name, trouble(a) !== undefined ? T3 : on ? { fg: "accent", bold: true } : T1),
    ]
    const text = rowSays(a, picker.login)
    if (text && says >= 8) line.push(span(" ".repeat(names - width(name) + 2)), span(cutTo(text, says), on ? T1 : T3))
    lines.push(line)
  }
  if (all.length === 0) lines.push([span("  no account has that name", DIM)])
  const place = all.length === 0 ? `0 of ${picker.all.length}` : `${picker.selected + 1} of ${all.length}`
  const busy = picker.busy === undefined ? undefined : (picker.all.find((a) => a.id === picker.busy)?.name ?? "")
  return box([...lines, ...under], columns, {
    title: [span(`${app.providerName(picker.login)} accounts`, { bold: true })],
    note: [span(place, DIM)],
    footer:
      busy !== undefined
        ? footer([`asking for ${cutTo(busy, 32)} · esc close`, "asking… · esc close", "asking…"], columns)
        : footer(["↑↓ or 1-9 choose · enter switch · esc cancel", "↑↓ choose · enter switch · esc", "enter switch · esc", "enter · esc"], columns),
  })
}

/** The question's box. `guarded`: it just came, and takes no answer yet. */
export function accountAskBox(app: App, ask: AccountAsk, columns: number, rows: number, guarded: boolean): Line[] {
  const inner = Math.max(8, columns - 4)
  const words = askWords(ask, app.server.accounts ?? [], app.login(), (p) => app.providerName(p), app.now())
  const text = [wrap([span(words.title, { fg: "t0b", bold: true })], inner), ...words.text.map((t) => wrap([span(t, T1)], inner))].flat()
  const button = (label: string, on: boolean): Line => [span(on ? "❯ " : "  ", ACCENT), span(`[${cutTo(label, inner - 4)}]`, guarded ? T3 : on ? { fg: "accent", bold: true } : T1)]
  const yes = button(words.yes, ask.yes)
  const no = button(words.no, !ask.yes)
  const oneRow: Line = [...yes, span("  "), ...no]
  const buttons = width(plain(oneRow)) <= inner ? [oneRow] : [yes, no]
  rows = Math.max(buttons.length + 1, rows)
  const refused = ask.refusal ? ask.refusal.split("\n").flatMap((t) => wrap([span(t, ERR)], inner)) : []
  const under = atMost(refused, rows - buttons.length - 1, inner)
  const room = rows - buttons.length - under.length
  // One row says how much more there is to read.
  const part = Math.max(1, text.length <= room ? room : room - 1)
  ask.hidden = Math.max(0, text.length - part)
  ask.top = Math.min(ask.top, ask.hidden)
  const shown = text.slice(ask.top, ask.top + part)
  const left = ask.hidden - ask.top
  if (ask.hidden > 0 && room > 1) shown.push([span(left > 0 ? `↓ ${left} more` : "↑ the rest is above", DIM)])
  const scrolls = ask.hidden > 0
  return box([...shown, ...under, ...buttons], columns, {
    title: [span("account", { bold: true })],
    footer:
      ask.busy !== undefined
        ? footer(["asking… · esc close", "asking…"], columns)
        : footer([`${scrolls ? "↑↓ read · " : ""}←→ choose · enter answer · esc no`, "←→ · enter · esc no", "enter · esc"], columns),
  })
}
