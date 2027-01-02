// Plugin UI (spec 9.6) in each slot of the window. A mount's tree is
// drawn by `./plugin_ui`; here it is placed:
//
//  screen      the whole window: a head (its title, `plugin:<name>`), the
//              tree, the keys line. From the alt+l list (show listed), at
//              once (show now), or when the person is idle (show idle).
//  sidebar     a right column beside the chat in a wide window, a box per
//              mount by order.
//  status      a segment of the status line: the tree's first row; with a
//              target, only while that thread is on screen.
//  toast       a box over the composer for a few seconds.
//  decoration  rows under transcript entry `at` of thread `target`.
//  card        a box in the thread after entry `at` (0: at the end).
//
// A sidebar, toast, card or decoration mount with an input takes the keys
// once picked from the alt+l list (`App.inlineMount`): its focus is lit,
// what the last event came to and the keys show under it, esc gives the
// keys back.
//
// When the plugin's latest draw failed (`MountView.problem`), the last good
// tree stays and the problem shows under it, so a stale view says why.

import type { MountView, UiNodeView } from "@h7/client"
import type { App } from "../state/app"
import type { MountFocus } from "../state/plugin_ui"
import { TOAST_SHOW_MS } from "../state/plugin_ui"
import type { CustomRowLines, RowDecor } from "../view/transcript"
import { type Line, type Style, clip, cutTo, fill, span, width, wrap } from "../view/text"
import { box } from "./box"
import { drawUi, oneLine, SUBMIT, type UiLook } from "./plugin_ui"

const T2: Style = { fg: "t2" }
const T3: Style = { fg: "t3" }
const TITLE: Style = { fg: "t0b", bold: true }

/**
 * What `drawUi` needs for `mount`: the focus, drafts, rows and scrolls of
 * `focus`, the form's Options from the catalog, and how high a scroll
 * node is here. A mount outside a screen that has the keys brings its own
 * focus.
 */
export function lookOf(app: App, mount: MountView, focus?: MountFocus, scrollRows?: number): UiLook {
  const f = focus ?? (app.inlineMount === mount.address ? app.mountFocus(mount.address) : undefined)
  f?.adopt(mount)
  return {
    mount,
    ...(f?.focus !== undefined ? { focus: f.focus } : {}),
    ...(f
      ? {
          draft: (p: string) => f.draft(p),
          row: (p: string) => f.row(p),
          scrollTop: (p: string) => f.scrolls.get(p),
          scrolled: (p: string, top: number) => void f.scrolls.set(p, top),
          follow: f.follow,
        }
      : {}),
    ...(scrollRows !== undefined ? { scrollRows } : {}),
    formOptions: (form: UiNodeView) => app.mountFormOptions(mount, form),
  }
}

/** Why the plugin's latest draw failed, on three rows at most; none when it drew. */
export function problemLines(mount: MountView, w: number): Line[] {
  if (!mount.problem) return []
  return wrap([span("! ", { fg: "look", bold: true }), span(`could not draw: ${mount.problem}`, T2)], Math.max(1, w)).slice(0, 3)
}

/**
 * Under a mount outside a screen: its draw problem, if any; then, while it
 * has the keys, what the last event came to, and the keys.
 */
function inlineHint(app: App, mount: MountView, w: number): Line[] {
  const problem = problemLines(mount, w)
  if (app.inlineMount !== mount.address) return problem
  const shown = problem.length > 0 ? [[], ...problem] : []
  const focus = app.mountFocus(mount.address)
  const enter = enterDoes(mount, focus.focus)
  const keys: [string, string][] = [["tab", "move"], ...(enter ? [["enter", enter] as [string, string]] : []), ["esc", "back"]]
  const note = focus.note
  return [...shown, [], ...(note ? [clip([span(note.text, note.error ? { fg: "err" } : T2)], w)] : []), clip(keysLine(keys).slice(1), w)]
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
  const problem = problemLines(mount, columns - 1).map((l) => [span(" "), ...l])
  const hint: Line[] = [...problem, note ? clip([span(` ${note.text}`, note.error ? { fg: "err" } : T2)], columns) : [], keysLine(keys)]
  const room = Math.max(0, rows - hint.length)
  const right = `plugin:${mount.pluginName}`
  const r = cutTo(right, Math.max(0, Math.floor(columns / 3)))
  const t = cutTo(mount.title || mount.id, Math.max(1, columns - width(r) - 3))
  const top: Line[] = [fill([span(` ${t}`, TITLE)], columns - width(r) - 1).concat(span(r, T3)), [span("─".repeat(columns), { fg: "hair" })], []]
  const drawn = drawUi(mount.root, Math.max(4, columns - 2), lookOf(app, mount, focus, Math.max(4, rows - hint.length - top.length - 2)))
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
    const inner = [...drawUi(mount.root, Math.max(1, w - 4), lookOf(app, mount, undefined, Math.max(4, Math.floor(rows / 3)))).lines, ...inlineHint(app, mount, Math.max(1, w - 4))]
    out.push(...box(inner.length > 0 ? inner : [[span("…", T3)]], w, { title: [span(mount.title || mount.id, { fg: "t1", bold: true })] }))
  }
  return out.slice(0, rows)
}

/** The widest a status mount's segment is: the status plugin's context, cost and two limits fit. */
const STATUS_COLUMNS = 64

/**
 * The status mounts as status line segments, each its tree's first row. A
 * mount with a Target shows only while that thread is on screen.
 */
export function statusSegments(app: App): Line[] {
  const thread = app.session?.session_id
  return app
    .uiMounts("status")
    .filter((m) => !m.target || m.target === thread)
    .map((m) => oneLine(m.root, STATUS_COLUMNS, lookOf(app, m)))
    .filter((l) => l.length > 0)
}

/** A reply's or a note's tone as a colour: a meaning, not a colour of its own (intents.Tone). */
export function toneStyle(tone: string | undefined): Style {
  return tone === "ok" ? { fg: "ok" } : tone === "warn" ? { fg: "warn" } : tone === "error" ? { fg: "err" } : { fg: "t1" }
}

/**
 * The toasts that show now, each a box `w` wide, newest last; the frame
 * comes back when the first goes. The notes (intents' notify) come after
 * the toast mounts: the SDK expires them, and the window draws again then.
 */
export function toastRows(app: App, w: number, now: number): Line[] {
  const out: Line[] = []
  for (const { mount, until } of app.toastsShown(now)) {
    app.animator.need(Math.max(0, until - now))
    const keys = inlineHint(app, mount, Math.max(1, w - 4))
    const inner = [...drawUi(mount.root, Math.max(1, w - 4), lookOf(app, mount, undefined, 4)).lines.slice(0, 6), ...keys]
    out.push(...box(inner, w, { title: [span(mount.title || `plugin:${mount.pluginName}`, { fg: "t1", bold: true })] }))
  }
  for (const note of app.notes) {
    out.push(...box(wrap([span(note.text, toneStyle(note.tone))], Math.max(1, w - 4)).slice(0, 4), w))
  }
  return out
}

/** A card: its tree in a box with its title. */
function cardLines(app: App, mount: MountView, columns: number): Line[] {
  const inner = [...drawUi(mount.root, Math.max(1, columns - 4), lookOf(app, mount)).lines, ...inlineHint(app, mount, Math.max(1, columns - 4))]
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
      d.below.push((columns) => [...drawUi(mount.root, Math.max(1, columns - 2), lookOf(app, mount)).lines, ...inlineHint(app, mount, Math.max(1, columns - 2))].map((l) => [span("  "), ...l]))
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
