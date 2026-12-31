// The frame around the chat: the top line, the working line over the
// composer, and the status line under it.
//
//  h7.dev  run the tests and fix what fails                                      main
//  ...
//  ⠹ Running pytest…  (0:06 · ↓ 1.5k tokens · esc to interrupt)
// ┌──────────────────────────────────────────────────────────────────────────────────┐
// │ ❯ now run the tests                                                              │
// └──────────────────────────────────────────────────────────────────────────────────┘
//   default                 opus 5.5 · ────── 8% · $0.02 · 2/5 tasks  ctrl+t   │   ...


import { PICK_OPTIONS } from "@h7/client"

import type { App } from "../state/app"
import { statusSegments, toneStyle } from "./mounts"
import { measure, renderView } from "../view/node"
import type { Bar } from "../view/store"
import { type Line, type Span, type Style, clip, cutTo, plain, span, timeAhead, width } from "../view/text"

/** `text` without control characters, at most 64 characters. */
function clipText(text: string): string {
  return [...text.replace(/[\u0000-\u001f\u007f-\u009f]/g, "")].slice(0, 64).join("")
}

const T1: Style = { fg: "t1" }
const T2: Style = { fg: "t2" }
const T3: Style = { fg: "t3" }
const T4: Style = { fg: "t4" }
const ACC: Style = { fg: "accent" }
const ACCB: Style = { fg: "accent", bold: true }

/** `0:08`, `12:34`. */
export function clock(ms: number): string {
  const secs = Math.max(0, Math.floor(ms / 1000))
  return `${Math.floor(secs / 60)}:${String(secs % 60).padStart(2, "0")}`
}

/** `292`, `1.5k`. */
export function tokens(n: number): string {
  return n >= 1000 ? `${(n / 1000).toFixed(1)}k` : String(n)
}

/**
 * A window `h7 dev` started: `dev main@abc1234` (its `H7_DEV_LABEL`), so
 * it never looks like the real one. `undefined` in a real window.
 */
export function devLabel(env: NodeJS.ProcessEnv = process.env): string | undefined {
  if (env.H7_DEV !== "1") return undefined
  const label = clipText(env.H7_DEV_LABEL ?? "").trim()
  if (!label) return "dev"
  return label === "dev" || label.startsWith("dev ") ? label : `dev ${label}`
}

const DEV = devLabel()
const BADGE: Style = { fg: "badge_fg", bg: "badge_bg", bold: true }

/** The terminal tab's title: the chat's title, then `h7` (`h7 dev` in a dev window). */
export function tabTitle(app: App, dev = DEV): string {
  const title = app.title()
  const h7 = dev ? "h7 dev" : "h7"
  return title ? `${cutTo(title, 60)} · ${h7}` : h7
}

/**
 * The plugin views in `bar` (segments), lowest order first, joined by
 * `gap`, in at most `room` columns: when they do not fit, the highest
 * order goes first, and the last one left is cut. Each is drawn on one
 * row, as wide as it wants.
 */
export function barSegments(app: App, bar: Bar, room: number, gap: Span = span(" ")): Line {
  room = Math.max(0, Math.floor(room))
  const drawn = app.views
    .segments(bar)
    .map((v) => ({ tree: v.tree, w: measure(v.tree, { rows: 1 }) }))
    .filter((d) => d.w > 0)
  const gapWidth = width(gap.text)
  const total = (n: number) => drawn.slice(0, n).reduce((sum, d) => sum + d.w, 0) + Math.max(0, n - 1) * gapWidth
  let n = drawn.length
  while (n > 1 && total(n) > room) n--
  if (n === 0 || room === 0) return []
  const now = app.now()
  const line: Line = []
  drawn.slice(0, n).forEach((d, i) => {
    if (i > 0) line.push(gap)
    const view = renderView(d.tree, Math.min(d.w, room), { rows: 1, now, presets: app.motion.presets })
    // A `Time` in it reads differently later: the frame clock comes back then.
    if (view.next !== undefined) app.animator.need(Math.max(0, view.next - now))
    line.push(...(view.lines[0] ?? []))
  })
  return line
}

/** Under the top line, at the top of the transcript: the plugins' `winbar` segments; `undefined` without any. */
export function winbarLine(app: App, columns: number): Line | undefined {
  const shown = barSegments(app, "winbar", columns - 2, span("  "))
  return shown.length > 0 ? clip([span(" "), ...shown], columns) : undefined
}

/**
 * ` h7.dev  <title> ……… main`: on the right, the plugins' top segments
 * (the git branch): their views, then the scripts' pieces. A dev window
 * shows its badge after the name: ` h7.dev  dev main@abc1234  <title>`.
 */
export function topLine(app: App, columns: number, _now?: number, dev = DEV): Line {
  const left: Line = [span(" "), span("h7", ACCB), span(".dev", { fg: "accent_dim" })]
  if (dev) left.push(span("  "), span(` ${dev} `, BADGE))
  const corner = [...app.corner.entries()].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)).map(([, s]) => s.spans)
  const cornerRoom = Math.max(0, Math.floor(columns / 3))
  const pieces = fitParts(corner, cornerRoom)
  // The views take what the pieces leave.
  const views = barSegments(app, "top", cornerRoom - width(plain(pieces)) - (pieces.length > 0 ? 2 : 0), span("  "))
  const fitted: Line = views.length > 0 && pieces.length > 0 ? [...views, span("  "), ...pieces] : [...views, ...pieces]
  const right: Line = fitted.length > 0 ? [...fitted, span("  ")] : []
  const title = app.title()
  const room = columns - width(plain(left)) - 2 - width(plain(right)) - 3
  if (title && room > 4) left.push(span("  "), span(cutTo(title, room), T2))
  const gap = Math.max(1, columns - width(plain(left)) - width(plain(right)))
  return clip([...left, span(" ".repeat(gap)), ...right], columns)
}

/** What joins the parts of a segment, and segments. */
const PART_GAP = " · "
const SEGMENT_GAP = "   │   "

/**
 * The segments joined by a bar, in `room` columns. When they do not fit,
 * parts go one at a time, the first ones first (a part is what lies
 * between ` · ` or the bar): the model before the agents waiting on you.
 * The last part left is cut with `…` rather than lost. The part that holds
 * `keep` goes after all the others.
 */
export function fitParts(segments: Line[], room: number, keep?: Span): Line {
  // Parts, each with the gap before it.
  const parts: { gap?: Span; part: Line }[] = []
  segments.forEach((segment, i) => {
    let part: Line = []
    let gap: Span | undefined = i > 0 ? span(SEGMENT_GAP, T4) : undefined
    for (const s of segment) {
      if (s.text === PART_GAP || s.text === SEGMENT_GAP) {
        if (part.length > 0) parts.push({ gap, part })
        part = []
        gap = s
      } else part.push(s)
    }
    if (part.length > 0) parts.push({ gap, part })
  })
  const kept = keep && parts.find((p) => p.part.includes(keep))
  const left = [...parts]
  while (left.length > 0) {
    const line = left.flatMap(({ gap, part }, i) => [...(i > 0 && gap ? [gap] : []), ...part])
    if (width(plain(line)) <= room) return line
    if (left.length === 1) break
    left.splice(left[0] === kept ? 1 : 0, 1)
  }
  if (left.length === 0 || room < 2) return []
  // One part, still too wide: its start, and `…`.
  return [...clip(left[0]!.part, room - 1), span("…", T3)]
}

const ERR: Style = { fg: "err" }

/** A window's share used: dim below 80%, plain to 95%, then red. */
function share(label: string, used: number): Span[] {
  const pct = Math.round(Math.min(1, Math.max(0, used)) * 100)
  return [span(`${label} `, T3), span(`${pct}%`, used >= 0.95 ? ERR : used >= 0.8 ? T2 : T3)]
}

/**
 * The account's usage limits, as the thread's backend reports them:
 * `5h 42% · week 18%`, or `limited · resets 14:05` while the backend
 * refuses turns, or `paid extra usage` once the plan's limit is used up and
 * turns go on with it. Nothing before the backend reported any.
 */
export function usageSegment(app: App): Line | undefined {
  const l = app.limitsNow()
  if (!l) return undefined
  if (l.limited) return [span("limited", ERR), ...(l.resetsAtMs ? [span(" · resets ", T3), span(timeAhead(l.resetsAtMs, app.now()), T2)] : [])]
  if (l.paidExtra) return [span("paid extra usage", T2)]
  const parts: Span[][] = []
  if (l.session !== undefined) parts.push(share("5h", l.session))
  if (l.weekly !== undefined) parts.push(share("week", l.weekly))
  if (parts.length === 0) return undefined
  return parts.flatMap((p, i) => (i > 0 ? [span(PART_GAP, T4), ...p] : p))
}

/** The widest an account's name is in the status line. */
const ACCOUNT_COLUMNS = 24

/** The account the thread is on, when its provider has more than one: `Work`, or `Work (removed)`. */
export function accountSpan(app: App): Span | undefined {
  const on = app.account()
  return on && span(`${cutTo(on.name, ACCOUNT_COLUMNS)}${on.removed ? " (removed)" : ""}`, on.removed ? ERR : T2)
}

/** The mode option the status line names: the one `actions.pick_mode` opens. */
// h7-lint: mirrors ACTIONS: the option the pick action opens.
const MODE_OPTION = PICK_OPTIONS["actions.pick_mode"] ?? ""

/** The effort option named after the model: the one `actions.pick_effort` opens. */
// h7-lint: mirrors ACTIONS: the option the pick action opens.
const EFFORT_OPTION = PICK_OPTIONS["actions.pick_effort"] ?? ""

/** The context meter's cells. */
const METER = 6

/** Cells of a `cells`-wide meter that are on at `pct`: at least one above 0, all at 100. */
export function meterOn(pct: number, cells = METER): number {
  const on = Math.floor((pct / 100) * cells + 0.5)
  return Math.min(pct > 0 ? Math.max(on, 1) : on, cells)
}

/** How full the context is, 0 to 100; none when the window is not known. */
export function contextPercent(used: number | undefined, window: number | undefined): number | undefined {
  if (!window || window <= 0) return undefined
  return Math.floor((Math.min(used ?? 0, window) * 100) / window + 0.5)
}

/** `950`, `12k`. */
function roundTokens(n: number): string {
  return n >= 1000 ? `${Math.floor(n / 1000 + 0.5)}k` : String(Math.floor(n))
}

/**
 * The thread's own part of the status line, as 0.5's status plugin drew
 * it: `opus 5.5 high · ────── 21% · $1.84`. The model as the catalog
 * labels it (else the Thread node's model id) and its effort; how full the
 * context is (or `12k context` while the window is not known); what the
 * thread has cost. Parts with nothing to say are left out.
 */
export function threadSegment(app: App): Line | undefined {
  const parts: Span[][] = []
  const labels = app.selectionLabels()
  const model = labels.model ?? app.session?.model
  if (model) {
    const effort = labels.options[EFFORT_OPTION]
    parts.push([span(model, T2), ...(effort ? [span(` ${effort}`, T3)] : [])])
  }
  const usage = app.threadUsage()
  const pct = contextPercent(usage?.contextTokens, usage?.contextWindow)
  if (pct !== undefined) {
    const on = meterOn(pct)
    parts.push([span("─".repeat(on), { fg: "meter_on" }), span("─".repeat(METER - on), { fg: "meter_off" }), span(` ${pct}%`, T2)])
  } else if ((usage?.contextTokens ?? 0) > 0) parts.push([span(`${roundTokens(usage!.contextTokens!)} context`, T2)])
  if ((usage?.costUsd ?? 0) > 0) parts.push([span(`$${usage!.costUsd!.toFixed(2)}`, T2)])
  if (parts.length === 0) return undefined
  return parts.flatMap((p, i) => (i > 0 ? [span(PART_GAP, T4), ...p] : p))
}

/**
 * The status line: the thread's mode as the server labels it (or a toast, or that the window
 * reconnects) on the left; on the right the plugins' `status` segment
 * views (by order), then the thread's model, context and cost
 * (`threadSegment`), then the scripts' segments, in order
 * of their keys, joined by `│`, then `update 0.5.1 ready, switches when
 * idle` while `h7 update` waits, then `◆ 2 need you ctrl+n` while threads
 * no window shows wait for an answer, then `3 waiting on limits` while
 * calls wait on the server's limits, then the account's usage windows
 * (`5h 42% · week 18%`) after the account's name (`Work · 5h 42%`), then
 * H7's own (keys from `~`, such as `~h7.health`). When room is short the
 * views go first, then the scripts', then the count, then H7's own; the
 * account's name stays longest, as it says where the text goes.
 * Its key is H7's ctrl+n, which opens the one that has waited longest.
 */
export function statusLine(app: App, columns: number, own?: Line): Line {
  const toast = app.toastText()
  const left: Line = app.reconnecting
    ? [span("  "), span(app.serverStopped ? "h7-server stopped, waiting for it to start again…" : "reconnecting to h7-server…", T2)]
    : toast
      ? [span("  "), span(toast, toneStyle(app.toast?.tone))]
      : app.cursor
        ? [span("  "), span("transcript", ACCB), span("  j k move · enter open · ? who drew it · esc back", T3)]
        : [span("  "), ...(own ?? [span(app.selectionLabels().options[MODE_OPTION] ?? "", ACCB)])]
  const keyed = [...app.segments.entries()].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
  // Plugin UI status mounts (spec 9.6) first: they go first when room is short.
  const segments = [...statusSegments(app), ...keyed.filter(([k]) => !k.startsWith("~")).map(([, s]) => s.spans)]
  const waiting = app.needYou()
  if (app.updateReady) segments.push([span(`update ${app.updateReady} ready`, ACCB), span(", switches when idle", T2)])
  if (waiting > 0) segments.push([span("◆", ACCB), span(` ${waiting} need you`, T1), span(" ctrl+n", T3)])
  // The server's limits: what waits on them (spec 10.1), then the account's usage windows.
  if (app.serverWaits > 0) segments.push([span(`${app.serverWaits} waiting`, T2), span(" on limits", T3)])
  const usage = usageSegment(app)
  const account = accountSpan(app)
  if (account || usage) segments.push([...(account ? [account] : []), ...(account && usage ? [span(PART_GAP, T4)] : []), ...(usage ?? [])])
  segments.push(...keyed.filter(([k]) => k.startsWith("~")).map(([, s]) => s.spans))
  const room = Math.max(0, columns - width(plain(left)) - 4)
  const pieces = fitParts(segments, room, account)
  // The plugins' views, before the rest, in what the rest leaves: they go first when room is short.
  const bar = span(SEGMENT_GAP, T4)
  const views = barSegments(app, "status", room - width(plain(pieces)) - (pieces.length > 0 ? width(SEGMENT_GAP) : 0), bar)
  const drawn: Line = views.length > 0 && pieces.length > 0 ? [...views, bar, ...pieces] : [...views, ...pieces]
  // The thread's model, context and cost (0.5's status plugin), first, in
  // what the rest leaves: they go before the plugins' views.
  const thread = threadSegment(app)
  const threadRoom = room - width(plain(drawn)) - (drawn.length > 0 ? width(SEGMENT_GAP) : 0)
  const mine = thread ? fitParts([thread], threadRoom) : []
  const right: Line = mine.length > 0 && drawn.length > 0 ? [...mine, bar, ...drawn] : [...mine, ...drawn]
  if (right.length === 0) return clip(left, columns)
  const gap = Math.max(1, columns - 2 - width(plain(left)) - width(plain(right)))
  return clip([...left, span(" ".repeat(gap)), ...right], columns)
}

/** The spinner's colour: the accent, breathing towards gold (the `flicker` preset). */
const FLICKER: Style = { fg: "accent", anim: { preset: "flicker" } }

/** `0:12` changes on the second: the frame clock comes back then. */
function nextSecond(app: App, ms: number) {
  app.animator.need(1000 - (Math.max(0, ms) % 1000))
}

/**
 * Over the composer while a turn runs:
 * `⠹ Thinking…  (0:12 · ↓ 1.2k tokens · esc to interrupt)`; while a box
 * waits on the user: `◆ waiting for you · 0:04  ─────`.
 */
export function workingLine(app: App, now: number, columns = 80): Line | undefined {
  const elapsed = app.workingFor(now)
  if (elapsed === undefined) {
    const done = app.worked
    if (!done) return undefined
    const tokensWritten = done.tokens > 0 ? ` · ${tokens(done.tokens)} tokens` : ""
    return [span(" "), span("✓", { fg: "ok" }), span(" "), span(`Worked for ${clock(done.ms)}${tokensWritten}`, T3)]
  }
  if (app.cards.length > 0) {
    const waited = app.waitingFor(now)
    nextSecond(app, waited)
    const head = [span(" "), span("◆", ACCB), span(" waiting for you", T1), span(" · ", T4), span(clock(waited), T2), span("  ")]
    return [...head, span("─".repeat(Math.max(0, columns - 2 - width(plain(head)))), T4)]
  }
  nextSecond(app, elapsed)
  let doing = span(`${app.activity()}…`, ACC)
  if (doing.text === "Thinking…" && app.words) {
    // A plugin's word, a new one every so often, with its look (a fade in).
    doing = span(`${app.thinkingWord(elapsed)}…`, { ...ACC, ...app.words.style })
    const every = app.words.everyMs
    if (every && every > 0) app.animator.need(every - (Math.max(0, elapsed) % every))
  }
  const line: Span[] = [
    span(" "),
    span(app.spin(elapsed), FLICKER),
    span(" "),
    doing,
    span("  (", T3),
    span(clock(elapsed), T2),
  ]
  if (app.turnTokens > 0) line.push(span(" · ", T4), span(`↓ ${tokens(app.turnTokens)} tokens`, T2))
  line.push(span(" · ", T4), span("esc", T2), span(" to interrupt", T3), span(")", T3))
  return line
}
