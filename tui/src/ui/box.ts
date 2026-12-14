// Rounded boxes, drawn in lines only (never a background): the input, the
// welcome box, approvals, pickers and plugin panels.
//
//   ╭─ Title ──────────╮
//   │ content          │
//   ╰──────────────────╯

import { type Line, type Span, type Style, clip, fill, plain, span, width } from "../view/text"

export interface BoxOptions {
  /** A title in the top border. */
  title?: Span[]
  border?: Style
}

/** The dim border most boxes have. */
export const DIM_BORDER: Style = { fg: "dim" }

/** `content` in a box `columns` wide; content rows are `columns - 4` wide. */
export function box(content: Line[], columns: number, options: BoxOptions = {}): Line[] {
  const border = options.border ?? DIM_BORDER
  columns = Math.max(4, columns)
  const inner = columns - 4
  const top = (): Line => {
    const t = options.title && options.title.length > 0 ? clip(options.title, Math.max(0, columns - 6)) : []
    if (t.length === 0) return [span(`╭${"─".repeat(columns - 2)}╮`, border)]
    const used = 4 + width(plain(t))
    return [span("╭─ ", border), ...t, span(` ${"─".repeat(Math.max(0, columns - used - 2))}╮`, border)]
  }
  const rows = content.map((row): Line => [span("│ ", border), ...fill(clip(row, inner), inner), span(" │", border)])
  return [top(), ...rows, [span(`╰${"─".repeat(columns - 2)}╯`, border)]]
}
