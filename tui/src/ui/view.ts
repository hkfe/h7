// The viewport at the bottom of the terminal: live cells, the working
// line, panels, then the composer and the footer, or in their place a
// card or a picker. History is not drawn here: it is in the terminal's
// scrollback.

import type { App } from "../state/app"
import { type Line, wrapHanging } from "../view/text"
import { approvalLines, questionLines } from "./cards"
import { composerLines } from "./composer"
import { footerLine, hint } from "./footer"
import { menuLines } from "./menu"
import { panelLines } from "./panels"
import { pickerLines } from "./picker"
import { workingLine } from "./working"

/** The viewport's parts, top to bottom, and the cursor (`undefined` hides it). */
export interface View {
  /** Live cells and the working line: they lose their first rows when room is short. */
  live: Line[]
  panels: Line[]
  /** The composer and footer, a card, or a picker: always shown. */
  bottom: Line[]
  /** [column, row] in the viewport. */
  cursor: [number, number] | undefined
}

export function view(app: App, columns: number, maxHeight: number): View {
  const bottom: Line[] = [[]]
  let cursor: [number, number] | undefined
  const card = app.editing === undefined ? app.cards[0] : undefined
  if (app.picker) {
    const picker = pickerLines(app.picker, app.cwd, columns, app.now())
    cursor = [picker.cursor[0], picker.cursor[1] + bottom.length]
    bottom.push(...picker.lines)
  } else if (card?.kind === "approval") {
    bottom.push(...approvalLines(card, app.cardChoice, columns))
  } else if (card?.kind === "questions") {
    bottom.push(...questionLines(card.questions, columns))
  } else {
    const composer = composerLines(app, columns)
    cursor = [composer.cursor[0], composer.cursor[1] + bottom.length]
    bottom.push(...composer.lines)
    const entries = app.menu()
    if (entries) bottom.push(...menuLines(app, entries, columns))
    else if (app.editing !== undefined) bottom.push(hint("editing the tool input · ⏎ allow with it · esc back"))
    else bottom.push(footerLine(app, columns))
  }
  const live = app.transcript.liveLines().flatMap((line) => wrapHanging(line, columns))
  const elapsed = app.workingFor()
  if (elapsed !== undefined) live.push([], workingLine(app.transcript.thinking() ? "Thinking" : "Working", elapsed))
  let panels = panelLines(app, columns)
  // The bottom always shows; panels next; live cells keep their last rows.
  const room = Math.max(0, maxHeight - bottom.length)
  panels = panels.slice(Math.max(0, panels.length - room))
  const liveRoom = Math.max(0, room - panels.length)
  const shown = live.slice(Math.max(0, live.length - liveRoom))
  if (cursor) {
    cursor = [cursor[0], cursor[1] + shown.length + panels.length]
    if (cursor[1] >= maxHeight) cursor = undefined
  }
  return { live: shown, panels, bottom: bottom.slice(0, maxHeight), cursor }
}

/** All the viewport's lines. */
export function viewLines(v: View): Line[] {
  return [...v.live, ...v.panels, ...v.bottom]
}
