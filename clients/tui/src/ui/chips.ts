// Context chips (design spec 10.4): what plugins add to the next message,
// in a box over the composer. `tab` moves into them; Enter opens one in the
// pager; `x` or Delete removes it. On send the server puts each before the
// message as a `<context>` block; the transcript shows them as tags
// (`view/transcript`).
//
//   ┌ context ─────────────────────────────────────────────────┐
//   │ [git: PR #212 · 2 failing checks ×] [usage: limit at 96% ×] │
//   └──────────────────────────────────────────── tab chips ───┘

import type { Chip } from "../protocol"
import { type Line, type Style, clip, cutTo, fill, span, width } from "../view/text"
import { Pager, type PageRow } from "./pager"

const BORDER: Style = { fg: "t4" }
const CHIP: Style = { fg: "t2" }
const FOCUS: Style = { fg: "accent", bold: true, underline: true }
const HINT: Style = { fg: "t3" }

/** The longest chip label, in columns. */
const MAX_LABEL = 48

/** What a chip is called: `git: PR #212 · 2 failing checks`. */
export const chipLabel = (chip: Chip): string => `${chip.plugin}: ${chip.title}`

/** The chips box `columns` wide; `focus`: the chip `tab` moved to. Nothing without chips. */
export function chipsBox(chips: readonly Chip[], columns: number, focus?: number): Line[] {
  if (chips.length === 0) return []
  columns = Math.max(12, columns)
  const inner = columns - 4
  // Each chip whole on a row: they wrap, so none is hidden.
  const rows: Line[] = []
  let row: Line = []
  let used = 0
  chips.forEach((chip, i) => {
    const text = `[${cutTo(chipLabel(chip), Math.min(MAX_LABEL, inner - 4))} ×]`
    const w = width(text)
    if (used > 0 && used + 1 + w > inner) {
      rows.push(row)
      row = []
      used = 0
    }
    if (used > 0) {
      row.push(span(" "))
      used++
    }
    row.push(span(text, i === focus ? FOCUS : CHIP))
    used += w
  })
  rows.push(row)
  const label = " context "
  const top: Line = [span(`┌${label}${"─".repeat(Math.max(0, columns - 2 - label.length))}┐`, BORDER)]
  const hint = focus === undefined ? " tab chips " : " enter open · x remove · tab back "
  const rule = Math.max(0, columns - 2 - width(hint) - 3)
  const bottom: Line = [span(`└${"─".repeat(rule)}`, BORDER), span(hint, HINT), span("───┘", BORDER)]
  const body = rows.map((r): Line => [span("│ ", BORDER), ...fill(clip(r, inner), inner), span(" │", BORDER)])
  return [clip(top, columns), ...body, clip(bottom, columns)]
}

/** A chip's whole body, in the pager. */
export function chipPage(chip: Chip): Pager {
  const rows: PageRow[] = chip.body.split("\n").map((text) => ({ text }))
  const pager = new Pager(chipLabel(chip), rows)
  pager.tag = chip.sticky ? "context · sticky" : "context"
  return pager
}
