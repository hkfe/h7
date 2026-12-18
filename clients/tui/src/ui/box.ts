// Rounded boxes, drawn in lines only (never a background): the input, the
// `/` menu, pickers, approvals, the shortcuts and plugin panels. A box may
// have a title on the left of its top border, a note on the right of it
// (a count), and hints on the right of its bottom border.
//
//   ╭─ commands ─────────────── 12 ─╮
//   │ content                       │
//   ╰───────── ↑↓ select · tab fill ─╯

import { type Line, type Span, type Style, clip, cutTo, fill, plain, span, width } from "../view/text"

export interface BoxOptions {
  /** A title on the left of the top border. */
  title?: Span[]
  /** A note on the right of the top border. */
  note?: Span[]
  /** Hints on the right of the bottom border. */
  footer?: Span[]
  border?: Style
}

/** The dim border most boxes have. */
export const DIM_BORDER: Style = { fg: "dim" }

/** A border row: `left`, the title, a rule, the note, `right`; a title too wide is cut, a note that does not fit goes. */
function edge(left: string, right: string, columns: number, border: Style, title: Span[] = [], note: Span[] = []): Line {
  const room = columns - 2
  const titleRoom = room - 4
  if (width(plain(title)) > titleRoom) {
    const style = title[0]?.style
    title = titleRoom > 1 ? [span(cutTo(plain(title), titleRoom), style)] : []
  }
  const t = title.length > 0 ? [span("─ ", border), ...title, span(" ", border)] : []
  const n = note.length > 0 ? [span(" ", border), ...note, span(" ─", border)] : []
  let parts: [Line, Line] = [t, n]
  if (width(plain([...t, ...n])) + 1 > room) parts = [t, []]
  const used = width(plain([...parts[0], ...parts[1]]))
  return [span(left, border), ...parts[0], span("─".repeat(Math.max(0, room - used)), border), ...parts[1], span(right, border)]
}

/** `content` in a box `columns` wide; content rows are `columns - 4` wide. */
export function box(content: Line[], columns: number, options: BoxOptions = {}): Line[] {
  const border = options.border ?? DIM_BORDER
  columns = Math.max(4, columns)
  const inner = columns - 4
  const rows = content.map((row): Line => [span("│ ", border), ...fill(clip(row, inner), inner), span(" │", border)])
  return [
    edge("╭", "╮", columns, border, options.title, options.note),
    ...rows,
    edge("╰", "╯", columns, border, [], options.footer),
  ]
}
