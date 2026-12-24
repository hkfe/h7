// What scripts draw: full-window screens (the agents dashboard, the
// screensaver) and popups over the chat (the tasks tree). A screen with a
// `transition` blends into its new lines (`view/blend`); spans that move
// (`spin`, an `anim`) are drawn each frame by `view/motion`.

import type { App } from "../state/app"
import type { PluginPopup, PluginScreen } from "../state/views"
import { type Line, type Style, clip, fill, plain, span, width } from "../view/text"
import { formScreen } from "./form"
import { agoNext, counts, footerText, listBody, listScreen } from "./list"
import type { Screen } from "./screen"

const T3: Style = { fg: "t3" }
const T4: Style = { fg: "t4" }

/**
 * A script's screen, the whole window: its lines from the top, the
 * subagent it views (its brief and transcript, the newest rows) under
 * them, and its hint on the last row.
 */
export function pluginScreen(app: App, piece: PluginScreen, columns: number, rows: number, now: number): Screen {
  if (piece.form) {
    const { lines, hint, cursor } = formScreen(piece.form, columns, rows)
    const chat = lines.slice(0, Math.max(0, rows - hint.length))
    while (chat.length < rows - hint.length) chat.push([])
    return { columns, rows, top: [], chat, chatTop: 0, owners: [], overlay: [], bottom: hint, cursor }
  }
  if (piece.list) {
    if (counts(piece.list.piece)) app.animator.need(agoNext(now))
    const { lines, hint } = listScreen(piece.list, columns, rows, now)
    const chat = app.blend(`screen:${piece.key}`, lines, piece.transition, now).slice(0, Math.max(0, rows - hint.length))
    while (chat.length < rows - hint.length) chat.push([])
    return { columns, rows, top: [], chat, chatTop: 0, owners: [], overlay: [], bottom: hint, cursor: undefined }
  }
  const hint = piece.hint ? [piece.hint] : []
  const lines = app.blend(`screen:${piece.key}`, piece.lines, piece.transition, now).slice(0, Math.max(0, rows - hint.length))
  const room = rows - lines.length - hint.length
  let view: Line[] = []
  const agent = piece.view ? app.agentOf(piece.view) : undefined
  if (agent && room > 0) {
    const brief = briefRows(app.agentBrief(agent.id) || agent.name, agent.n, app.agents.size, columns)
    const body = app.agentTranscript(agent.id).rows(columns, {
      expanded: () => false,
      spinner: agent.state === "running" ? app.spin(now) : undefined,
      now,
    }).lines
    const all = [...brief, [], ...body]
    view = all.length > room ? all.slice(all.length - room) : all
  }
  const chat = [...lines, ...view]
  while (chat.length < rows - hint.length) chat.push([])
  return { columns, rows, top: [], chat, chatTop: 0, owners: [], overlay: [], bottom: hint, cursor: undefined }
}

/** The brief on its band, as in the agent view, a column in. */
function briefRows(prompt: string, n: number, total: number, columns: number): Line[] {
  const bg = "agent_band"
  const band = (row: Line): Line => fill(clip([span(" "), ...row], columns - 1), columns - 1, { bg })
  const mark = span("▌", { fg: "agent", bg })
  const text: Style = { fg: "assistant", bg }
  const rows: Line[] = [band([mark, span(" ", text), span("task from h7", { fg: "agent", bold: true, bg }), span(`  ·  agent ${n} of ${total}`, { fg: "t3", bg })])]
  const words = prompt.replace(/\s+/g, " ").trim()
  const w = Math.max(8, columns - 10)
  let row = ""
  for (const word of words.split(" ")) {
    if (row && width(row) + 1 + width(word) > w) {
      rows.push(band([mark, span(" ", text), span(row, text)]))
      row = word
    } else row = row ? `${row} ${word}` : word
  }
  if (row) rows.push(band([mark, span(" ", text), span(row, text)]))
  return rows
}

/**
 * A popup: a box at the right over the bottom of the chat, two columns
 * from the edge; its title and `right` on the top edge, its footer on the
 * bottom edge, its lines between. `width` is the box's, borders included.
 */
export function popupBox(piece: PluginPopup, columns: number, room: number, now = Date.now()): Line[] {
  const w = Math.max(12, Math.min(piece.width ?? 60, columns - 2))
  const inner = w - 2
  if (piece.list) {
    piece = { ...piece, lines: listBody(piece.list, inner, Math.max(1, room - 2), now), footer: footerText(piece.list.piece) }
  }
  const left = Math.max(0, columns - 2 - w)
  const pad = span(" ".repeat(left))
  const title: Line = [span("─ ", T4), span(piece.title, { fg: "t1", bold: true }), span(" ", T4)]
  const right: Line = piece.right ? [span(" ", T4), span(piece.right, T3), span(" ─", T4)] : [span("─", T4)]
  const topRule = Math.max(0, inner - width(plain(title)) - width(plain(right)))
  const footer: Line = piece.footer ? [span(" ", T4), span(piece.footer, T3), span(" ─", T4)] : [span("─", T4)]
  const bottomRule = Math.max(0, inner - width(plain(footer)))
  const body = piece.lines.map((line) => [pad, span("│", T4), ...fill(clip(line, inner), inner), span("│", T4)])
  const keep = Math.max(0, room - 2)
  const shown = body.length > keep ? body.slice(0, keep) : body
  return [
    [pad, span("┌", T4), ...title, span("─".repeat(topRule), T4), ...right, span("┐", T4)],
    ...shown,
    [pad, span("└", T4), span("─".repeat(bottomRule), T4), ...footer, span("┘", T4)],
  ]
}
