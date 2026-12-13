// Plugin panels: blocks of styled lines above the composer.

import type { App } from "../state/app"
import { type Line, span, wrapHanging } from "../view/text"

export function panelLines(app: App, columns: number): Line[] {
  const lines: Line[] = []
  for (const panel of app.panels.values()) {
    lines.push([], [span("• ", { fg: "accent" }), span(panel.title, { bold: true })])
    for (const row of panel.lines) {
      lines.push(...wrapHanging([span("  "), ...row.map((s) => span(s.text, s.style))], columns))
    }
  }
  return lines
}
