// The composer: a square box the width of the window, an accent `❯` on the
// first row, the text from the fifth column. On the home screen an empty
// composer says what to do. While a turn runs, an ember light runs along
// its top edge (fast and bright); while only subagents work, slow and faint.
// While a picker is open it holds the picker's filter. The plugins'
// `composer.left` and `composer.right` segments sit on its bottom edge.
//
// Over it, the messages queued while a turn runs (the server's queue, the
// same in every window on the thread): Up on an empty composer picks one,
// to edit, move, send now or withdraw.
//
//   ╭─ queued 2 ─────────────────────────────────────────────╮
//   │ › 1  then run the tests                                │
//   │   2  commit and push                                   │
//   ╰── enter edit · s send now · del withdraw · esc back ─╯
//   ┌────────────────────────────────────────────────────────┐
//   │ ❯ make hello.py take a name                            │
//   └─ 2 files ─────────────────────────────────── ↵ send ───┘

import type { App } from "../state/app"
import { type Line, type Style, clip, cutTo, fill, plain, span, width as columnsOf } from "../view/text"
import { box } from "./box"
import { barSegments } from "./chrome"
import { glow, resolve } from "../view/motion"
import { hex, mix } from "../view/palette"

/** The most rows the composer grows to; then it scrolls. */
export const MAX_INPUT_ROWS = 8

/** The input's prompt. */
export const PROMPT = "❯"

const BORDER: Style = { fg: "t4" }
const ACCENT: Style = { fg: "accent" }
const PLACEHOLDER = "ask h7 to change, explain or run something"

/** The most queued messages listed at once; a count says how many more. */
export const QUEUE_ROWS = 4

/**
 * The queued messages in a box `columns` wide and at most `room` rows high,
 * just over the composer, the picked one marked; none when nothing is
 * queued or `room` has no space for one message. A long queue shows the
 * rows around the pick.
 */
export function queueBox(app: App, columns: number, room = QUEUE_ROWS + 2): Line[] {
  const queued = app.session?.queued ?? []
  const most = Math.min(QUEUE_ROWS, room - 2)
  if (queued.length === 0 || most < 1) return []
  const picked = queued.findIndex((q) => q.id === app.queuePick)
  const start = Math.max(0, Math.min(picked - most + 1, queued.length - most))
  const inner = Math.max(1, columns - 4)
  const rows = queued.slice(start, start + most).map((q, i): Line => {
    const at = start + i
    const mine = at === picked
    const more: string[] = []
    if (q.images) more.push(q.images === 1 ? "1 image" : `${q.images} images`)
    if (app.queueEdit?.item === q.id) more.push("editing")
    const tail = more.length > 0 ? `  ${more.join(" · ")}` : ""
    const head = `${mine ? "›" : " "} ${at + 1}  `
    const text = q.text.replace(/\s+/g, " ").trim() + (q.cut ? "…" : "")
    const room = Math.max(1, inner - columnsOf(head) - columnsOf(tail))
    return [
      span(head, mine ? { fg: "accent", bold: true } : { fg: "t3" }),
      span(cutTo(text, room), mine ? { fg: "t0", bold: true } : { fg: "t2" }),
      span(tail, { fg: "t3" }),
    ]
  })
  const waits = queued.some((q) => q.waits)
  const title = [span("queued", { fg: "t1", bold: true }), span(` ${queued.length}`, { fg: "t1" }), ...(waits ? [span(" · waits", { fg: "accent" })] : [])]
  const hidden = queued.length - rows.length
  const note = hidden > 0 ? [span(`+${hidden} more`, { fg: "t3" })] : []
  let hint: string
  if (app.queueEdit && app.editing !== undefined) hint = "the edit waits for the approval"
  else if (app.queueEdit) hint = "enter saves · esc drops the edit"
  else if (picked >= 0) hint = columns >= 72 ? "enter edit · s send now · del withdraw · shift+↑↓ move · esc back" : "enter edit · s send · del · esc"
  else hint = waits ? "↑ edit the queue · s sends one now" : "↑ edit the queue"
  const border: Style = picked >= 0 ? ACCENT : BORDER
  return box(rows, columns, { title, note, footer: [span(hint, { fg: "t3" })], border })
}

/** The composer's text rows for `width` columns of text, and the cursor in them. */
export function composerLines(app: App, width: number, rows = MAX_INPUT_ROWS): { lines: Line[]; cursor: [number, number] } {
  // The question about a move is answered with its buttons, not typed at.
  if (app.picker?.kind === "account_ask") return { lines: [[]], cursor: [0, 0] }
  if (app.picker?.kind === "accounts") {
    const filter = app.picker.accounts.filter
    return { lines: [[filter ? span(filter, { fg: "t0" }) : span("type to filter accounts", { fg: "t3" })]], cursor: [columnsOf(filter), 0] }
  }
  if (app.picker) {
    const filter = app.picker.kind === "chats" ? app.picker.picker.filter : app.picker.kind === "option" ? app.picker.option.pick.list.filter : app.picker.list.filter
    const shown = filter ? span(filter, { fg: "t0" }) : span(app.picker.kind === "chats" ? "type to filter chats" : "type to filter", { fg: "t3" })
    return { lines: [[shown]], cursor: [columnsOf(filter), 0] }
  }
  if (app.composer.isEmpty()) {
    const hint = app.isHome() && app.recentSelected === undefined ? [span(PLACEHOLDER, { fg: "t3" })] : []
    return { lines: [hint], cursor: [0, 0] }
  }
  const { rows: all, cursor } = app.composer.layout(Math.max(1, width))
  const first = Math.max(0, cursor[0] - (rows - 1))
  const lines = all.slice(first, first + rows).map((row): Line => [span(row, { fg: "t0" })])
  return { lines, cursor: [cursor[1], cursor[0] - first] }
}

/** The light along the top edge: its preset (`bead`, or `bead_idle`) and how far in it is; `null` when none runs. */
export function bead(app: App, now: number): { preset: string; t: number } | null {
  if (app.motion.reduced) return null
  const elapsed = app.workingFor(now)
  if (elapsed !== undefined && app.cards.length === 0) return { preset: "bead", t: elapsed }
  if (elapsed === undefined && app.agentsRunning()) return { preset: "bead_idle", t: now }
  return null
}

/** The top edge, `columns` wide, with the light on it at `now`, moving a fraction of a cell each frame. */
function topEdge(app: App, columns: number, now: number): Line {
  const light = bead(app, now)
  if (!light) return [span(`┌${"─".repeat(columns - 2)}┐`, BORDER)]
  const r = resolve(app.motion, { preset: light.preset })
  app.animator.need(0)
  const cycle = r.ms + r.delay
  const phase = light.t % cycle
  // From the left end to the right one, half the light showing at each, then a rest of `delay_ms`.
  const pos = phase < r.ms ? -r.width / 2 + (columns + r.width) * (phase / r.ms) : -2 * r.width
  const base = hex("t4", app.palette) ?? "t4"
  const line: Line = [span("┌", BORDER)]
  let run = ""
  for (let c = 1; c < columns - 1; c++) {
    const g = glow(Math.abs(c - pos), r.width) * r.strength
    if (g <= 0) {
      run += "─"
      continue
    }
    if (run) line.push(span(run, BORDER))
    run = ""
    line.push(span("─", { fg: mix(base, r.to ?? "accent", g, app.palette) }))
  }
  if (run) line.push(span(run, BORDER))
  line.push(span("┐", BORDER))
  return line
}

/** The top edge while the composer holds a queued message: which one, in the accent. */
function editEdge(app: App, columns: number): Line {
  const at = (app.session?.queued ?? []).findIndex((q) => q.id === app.queueEdit?.item)
  const label = ` editing queued ${at + 1} `
  if (at < 0 || columnsOf(label) + 4 > columns) return [span(`┌${"─".repeat(columns - 2)}┐`, ACCENT)]
  return [span("┌─", ACCENT), span(label, { fg: "accent", bold: true }), span(`${"─".repeat(columns - 4 - columnsOf(label))}─┐`, ACCENT)]
}

/**
 * The composer box `columns` wide, at most `rows` text rows; the cursor
 * relative to the box. `locked` while a box above it waits on the user.
 */
export function inputBox(app: App, columns: number, rows = MAX_INPUT_ROWS, now = app.now(), locked = false): { lines: Line[]; cursor: [number, number] } {
  columns = Math.max(10, columns)
  const inner = columns - 7
  const input = composerLines(app, inner, Math.max(1, rows))
  const editing = app.editing !== undefined || app.queueEdit !== undefined
  const border: Style = editing ? ACCENT : BORDER
  const body = input.lines.map((row, i): Line => [
    span("│ ", border),
    span(i === 0 ? PROMPT : " ", locked ? { fg: "t4" } : ACCENT),
    span(" "),
    ...fill(clip(row, inner), inner),
    span("  │", border),
  ])
  // An approval's input edited over a queue edit: the approval's edge shows.
  const top = app.editing === undefined && app.queueEdit ? editEdge(app, columns) : editing ? [span(`┌${"─".repeat(columns - 2)}┐`, ACCENT)] : topEdge(app, columns, now)
  return { lines: [top, ...body, bottomEdge(app, columns, border)], cursor: [4 + input.cursor[0], 1 + input.cursor[1]] }
}

/** The bottom edge, `columns` wide: the `composer.left` segments after its corner, the `composer.right` ones before the other, each side in half the room. */
export function bottomEdge(app: App, columns: number, border: Style): Line {
  const half = Math.floor((columns - 10) / 2)
  const left = half > 0 ? barSegments(app, "composer.left", half) : []
  const right = half > 0 ? barSegments(app, "composer.right", half) : []
  if (left.length === 0 && right.length === 0) return [span(`└${"─".repeat(columns - 2)}┘`, border)]
  const padded = (segs: Line): Line => (segs.length > 0 ? [span(" "), ...segs, span(" ")] : [])
  const l = padded(left)
  const r = padded(right)
  const dashes = Math.max(0, columns - 6 - columnsOf(plain(l)) - columnsOf(plain(r)))
  return [span("└─", border), ...l, span("─".repeat(dashes), border), ...r, span("───┘", border)]
}
