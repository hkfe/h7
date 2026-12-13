// Rounded boxes: the input, popups and plugin panels.
//
//   ╭─ Title ──────────╮
//   │ content          │
//   ╰─ hint ───────────╯

import { type Color, type Line, type Span, type Style, clip, fill, plain, span, width } from "../view/text"

export interface BoxOptions {
  title?: Span[]
  hint?: Span[]
  border?: Style
  /** The box's background, under spans without one. */
  bg?: Color
  /** A content row drawn on the selection colour. */
  selected?: number
}

/** `line` with `bg` under every span that has no background. */
export function onBg(line: Line, bg: Color | undefined): Line {
  if (!bg) return line
  return line.map((s) => (s.style?.bg ? s : span(s.text, { ...s.style, bg })))
}

/** `content` in a box `columns` wide; content rows are `columns - 4` wide. */
export function box(content: Line[], columns: number, options: BoxOptions = {}): Line[] {
  const border = options.border ?? { fg: "border" }
  const inner = Math.max(0, columns - 4)
  const edge = (l: string, r: string, label: Span[] | undefined): Line => {
    const t = label && label.length > 0 ? clip(label, Math.max(0, columns - 6)) : []
    const used = t.length > 0 ? 4 + width(plain(t)) : 2
    const line: Line = [span(t.length > 0 ? `${l}─ ` : `${l}─`, border)]
    if (t.length > 0) line.push(...t, span(" ", border))
    line.push(span(`${"─".repeat(Math.max(0, columns - used - 1))}${r}`, border))
    return onBg(clip(line, columns), options.bg)
  }
  const rows = content.map((row, i) => {
    const bg = i === options.selected ? "selection" : options.bg
    const body = onBg(fill(clip(row, inner), inner), bg)
    return [...onBg([span("│", border)], options.bg), ...onBg([span(" "), ...body, span(" ")], bg), ...onBg([span("│", border)], options.bg)]
  })
  return [edge("╭", "╮", options.title), ...rows, edge("╰", "╯", options.hint)]
}
