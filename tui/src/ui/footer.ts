// The footer: key hints on the left; model, permission mode, context
// left and plugin segments on the right. Hints go first when narrow.

import type { App } from "../state/app"
import { type Line, type Span, span, styled, width } from "../view/text"

const HINTS = ["⏎ send", "⇧⏎ newline", "/ commands", "ctrl+r chats", "ctrl+c quit"]

export function footerLine(app: App, columns: number): Line {
  const session = app.session
  const right: Span[] = []
  const add = (text: string, style?: Span["style"]) => {
    if (right.length > 0) right.push(span(" · "))
    right.push(span(text, style))
  }
  add(session?.model || "default model")
  add(session?.mode || "default")
  const { used, window } = app.context
  if (window > 0) add(`${100 - Math.floor((Math.min(used, window) * 100) / window)}% context left`)
  for (const segment of app.segments.values()) add(segment.text, segment.style)
  const rightWidth = width(right.map((s) => s.text).join(""))
  const taken = 2 + rightWidth
  let hints = ""
  for (let n = HINTS.length; n > 0; n--) {
    const h = HINTS.slice(0, n).join(" · ")
    if (taken + width(h) + 3 <= columns) {
      hints = h
      break
    }
  }
  const line: Line = [span("  ")]
  if (hints) line.push(span(hints), span(" ".repeat(columns - taken - width(hints))))
  line.push(...right)
  return styled(line, { dim: true })
}

/** One dim hint line. */
export function hint(text: string): Line {
  return [span("  ", { dim: true }), span(text, { dim: true })]
}
