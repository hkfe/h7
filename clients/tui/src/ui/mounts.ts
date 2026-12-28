// Plugin UI (spec 9.6) in each slot of the window. A mount's tree is
// drawn by `./plugin_ui`; here it is placed:
//
//  screen      the whole window: a head (its title, `plugin:<name>`), the
//              tree, the keys line. From the alt+l list (show listed), at
//              once (show now), or when the person is idle (show idle).
//  sidebar     a right column beside the chat in a wide window, a box per
//              mount by order.
//  status      a segment of the status line: the tree's first row.
//  toast       a box over the composer for a few seconds.
//  decoration  rows under transcript entry `at` of thread `target`.
//  card        a box in the thread after entry `at` (0: at the end).

import type { MountView, UiNodeView } from "@h7/client"
import type { App } from "../state/app"
import type { MountFocus } from "../state/plugin_ui"
import { TOAST_SHOW_MS } from "../state/plugin_ui"
import type { CustomRowLines, RowDecor } from "../view/transcript"
import { type Line, type Style, clip, cutTo, fill, span, width } from "../view/text"
import { box } from "./box"
import { drawUi, oneLine, SUBMIT, type UiLook } from "./plugin_ui"

const T2: Style = { fg: "t2" }
const T3: Style = { fg: "t3" }
const TITLE: Style = { fg: "t0b", bold: true }

/** What `drawUi` needs for `mount`: the focus, drafts and rows of `focus`, and the form's Options from the catalog. */
export function lookOf(app: App, mount: MountView, focus?: MountFocus): UiLook {
  return {
    mount,
    ...(focus?.focus !== undefined ? { focus: focus.focus } : {}),
    ...(focus ? { draft: (p: string) => focus.draft(p), row: (p: string) => focus.row(p) } : {}),
    formOptions: (form: UiNodeView) => app.mountFormOptions(mount, form),
  }
}

function keysLine(keys: [string, string][]): Line {
  const out: Line = [span(" ")]
  for (const [k, label] of keys) {
    out.push(span(k, { fg: "t0", bold: true, bg: "head_bg" }))
    out.push(span(` ${label}  `, T3))
  }
  return out
}

/** What enter does on the focused stop, for the keys line. */
function enterDoes(mount: MountView, focus: string | undefined): string | undefined {
  if (focus === undefined) return undefined
  if (focus.endsWith(SUBMIT)) return "submit"
  const at = focus.split(".").filter((p) => p !== "")
  let n: UiNodeView | undefined = mount.root
  for (const i of at) n = n?.children[Number(i)]
  switch (n?.component) {
    case "button":
    case "list":
    case "tree":
      return "press"
    case "toggle":
      return "toggle"
    case "select":
      return "change"
    case "input":
      return "submit"
    case "form":
      return "settings"
    default:
      return undefined
  }
}

/**
 * A screen mount over the whole window: its head, the tree (scrolled so
 * the focus shows), what the last event came to and the keys. `close`
 * names what esc does: back to the list, or close.
 */
export function mountScreen(
  app: App,
  mount: MountView,
  focus: MountFocus | undefined,
  columns: number,
  rows: number,
  close: "back" | "close" | undefined,
): { lines: Line[]; hint: Line[]; cursor?: [number, number] } {
  focus?.adopt(mount)
  const note = focus?.note
  const enter = enterDoes(mount, focus?.focus)
  const keys: [string, string][] = []
  if (focus && focus.focus !== undefined) keys.push(["tab", "move"])
  if (enter) keys.push(["enter", enter])
  if (close) keys.push(["esc", close])
  else keys.push(["any key", "close"])
  const hint: Line[] = [note ? clip([span(` ${note.text}`, note.error ? { fg: "err" } : T2)], columns) : [], keysLine(keys)]
  const room = Math.max(0, rows - hint.length)
  const right = `plugin:${mount.pluginName}`
  const r = cutTo(right, Math.max(0, Math.floor(columns / 3)))
  const t = cutTo(mount.title || mount.id, Math.max(1, columns - width(r) - 3))
  const top: Line[] = [fill([span(` ${t}`, TITLE)], columns - width(r) - 1).concat(span(r, T3)), [span("─".repeat(columns), { fg: "hair" })], []]
  const drawn = drawUi(mount.root, Math.max(4, columns - 2), lookOf(app, mount, focus))
  const body = drawn.lines.map((l) => [span(" "), ...l])
  if (body.length === 0) body.push([span(" Nothing to show yet.", T3)])
  const shown = Math.max(0, room - top.length)
  // Scrolled by page keys, then so the focused stop shows.
  let from = Math.min(focus?.top ?? 0, Math.max(0, body.length - shown))
  const at = focus?.focus === undefined ? undefined : drawn.stops.get(focus.focus)
  if (at) {
    if (at[1] > from + shown) from = Math.min(at[0], at[1] - shown)
    if (at[0] < from) from = at[0]
  }
  if (focus) focus.top = from
  const lines = [...top, ...body.slice(from, from + shown)].slice(0, room)
  const c = drawn.cursor
  const cursor: [number, number] | undefined = c && c[1] >= from && c[1] < from + shown ? [c[0] + 1, top.length + c[1] - from] : undefined
  return cursor ? { lines, hint, cursor } : { lines, hint }
}

/** The sidebar's width in a window `columns` wide, 0 when it does not show (too narrow, or no sidebar mount). */
export function sidebarWidth(app: App, columns: number): number {
  if (columns < 100 || app.uiMounts("sidebar").length === 0) return 0
  return Math.min(44, Math.floor(columns * 0.32))
}

/** The sidebar: a box per mount, by order, `rows` high at most. */
export function sidebarRows(app: App, w: number, rows: number): Line[] {
  const out: Line[] = []
  for (const mount of app.uiMounts("sidebar")) {
    if (out.length >= rows) break
    const inner = drawUi(mount.root, Math.max(1, w - 4), lookOf(app, mount)).lines
    out.push(...box(inner.length > 0 ? inner : [[span("…", T3)]], w, { title: [span(mount.title || mount.id, { fg: "t1", bold: true })] }))
  }
  return out.slice(0, rows)
}

/** The status mounts as status line segments, each its tree's first row. */
export function statusSegments(app: App): Line[] {
  return app
    .uiMounts("status")
    .map((m) => oneLine(m.root, 48, lookOf(app, m)))
    .filter((l) => l.length > 0)
}

/** The toasts that show now, each a box `w` wide, newest last; the frame comes back when the first goes. */
export function toastRows(app: App, w: number, now: number): Line[] {
  const out: Line[] = []
  for (const { mount, until } of app.toastsShown(now)) {
    app.animator.need(Math.max(0, until - now))
    const inner = drawUi(mount.root, Math.max(1, w - 4), lookOf(app, mount)).lines.slice(0, 6)
    out.push(...box(inner, w, { title: [span(mount.title || `plugin:${mount.pluginName}`, { fg: "t1", bold: true })] }))
  }
  return out
}

/** A card: its tree in a box with its title. */
function cardLines(app: App, mount: MountView, columns: number): Line[] {
  const inner = drawUi(mount.root, Math.max(1, columns - 4), lookOf(app, mount)).lines
  if (inner.length === 0 && !mount.title) return []
  return box(inner, columns, { title: [span(mount.title || `plugin:${mount.pluginName}`, { fg: "t1", bold: true })] })
}

/**
 * The shown thread's decorations and cards: decorations by the row id of
 * the entry they go under, and cards as the transcript's custom rows. A
 * decoration or card whose entry this window has no row for is left out;
 * a card at 0 goes at the end.
 */
export function threadMounts(app: App): { decor: Map<string, RowDecor>; custom: CustomRowLines[] } {
  const decor = new Map<string, RowDecor>()
  const custom: CustomRowLines[] = []
  const thread = app.session?.session_id
  if (!thread) return { decor, custom }
  const ids = app.transcript.entryIds()
  const rowOf = (seq: number): string | undefined => {
    const i = app.transcript.itemAtSeq(seq)
    return i === undefined ? undefined : ids[i]
  }
  for (const mount of app.uiMounts()) {
    if (mount.target !== thread) continue
    if (mount.slot === "decoration") {
      const id = rowOf(mount.at)
      if (id === undefined) continue
      const d = decor.get(id) ?? { below: [], label: [] }
      d.below.push((columns) => drawUi(mount.root, Math.max(1, columns - 2), lookOf(app, mount)).lines.map((l) => [span("  "), ...l]))
      decor.set(id, d)
    } else if (mount.slot === "card") {
      const after = mount.at > 0 ? rowOf(mount.at) : undefined
      if (mount.at > 0 && after === undefined) continue
      custom.push({ view: mount.address, ...(after !== undefined ? { after } : {}), lines: (columns) => cardLines(app, mount, columns) })
    }
  }
  return { decor, custom }
}

/** `base` and `mine` on one row: `base`'s replace, label and gutter, both's lines below. */
export function mergeDecor(base: RowDecor | undefined, mine: RowDecor | undefined): RowDecor | undefined {
  if (!mine) return base
  if (!base) return mine
  return { ...base, below: [...base.below, ...mine.below] }
}

/** `line` cut or padded to `w`. */
export const exactly = (line: Line, w: number): Line => fill(clip(line, w), w)
