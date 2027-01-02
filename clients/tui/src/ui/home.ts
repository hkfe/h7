// The home screen, while the chat is empty: the `h7.dev` wordmark in a
// half-block pixel font, an ember gradient from top to bottom, and every
// six seconds a soft light sweeping across it. Under it one meta line, then
// two quiet columns: this folder's recent chats (numbered, dot leaders;
// alt+1-4, or Up/Down then 1-4 or Enter, open one) and the keys to start with; then a
// tip. A short window drops the wordmark, then the columns.
//
//                    ▄▄                      ▄▄
//                    ██▄▄▄  ▀▀▀▀██     ▄▄▄▄██ ▄▄▄▄▄  ▄▄  ▄▄
//                    ██  ██   ▄█▀      ██  ██ ██▄▄██ ██  ██
//                    ██  ██  ██     ██ ▀█▄▄██ ▀█▄▄▄▄  ▀██▀
//
//                       v0.1.0   ·   opus 5.5   ·   ~\work\demo
//
//      recent                              alt+1-4 to open          start
//      ──────────────────────────────────────────────          ──────────────────────────
//      1   add a --shout flag ··················· 2h            enter  type a message
//      ...
//                         tip   ctrl+o shows the last tool whole

import type { App } from "../state/app"
import { ago, chatTitle } from "../state/picker"
import { type Line, type Style, clip, cutTo, oneRow, plain, span, width, wrap } from "../view/text"
import { ease, glow, resolve } from "../view/motion"
import { mix } from "../view/palette"

const T0: Style = { fg: "t0" }
const T1: Style = { fg: "t1" }
const T2: Style = { fg: "t2" }
const T3: Style = { fg: "t3" }
const T4: Style = { fg: "t4" }
const HAIR: Style = { fg: "hair" }
const ACC: Style = { fg: "accent" }

/** The 6x8 pixel font, two-pixel strokes. */
const F6: Record<string, string[]> = {
  h: ["XX....", "XX....", "XXXXX.", "XX..XX", "XX..XX", "XX..XX", "XX..XX", "XX..XX"],
  "7": ["XXXXXX", "XXXXXX", "....XX", "...XX.", "..XX..", "..XX..", "..XX..", "..XX.."],
  ".": ["..", "..", "..", "..", "..", "..", "XX", "XX"],
  d: ["....XX", "....XX", ".XXXXX", "XX..XX", "XX..XX", "XX..XX", "XX..XX", ".XXXXX"],
  e: ["......", "......", ".XXXX.", "XX..XX", "XXXXXX", "XX....", "XX....", ".XXXXX"],
  v: ["......", "......", "XX..XX", "XX..XX", "XX..XX", ".XXXX.", ".XXXX.", "..XX.."],
}

/** `text` in the pixel font, drawn with half blocks: four rows. */
export function wordmark(text = "h7.dev"): string[] {
  const rows = F6.h!.length
  const bits: boolean[][] = []
  for (let r = 0; r < rows; r++) {
    const row: boolean[] = []
    ;[...text].forEach((ch, i) => {
      if (i > 0) row.push(false)
      for (const c of F6[ch]![r]!) row.push(c === "X")
    })
    bits.push(row)
  }
  const out: string[] = []
  for (let y = 0; y < rows; y += 2) {
    const top = bits[y]!
    const bottom = bits[y + 1] ?? top.map(() => false)
    out.push(top.map((a, i) => (a && bottom[i] ? "█" : a ? "▀" : bottom[i] ? "▄" : " ")).join(""))
  }
  return out
}

const MARK = wordmark()
const GRADIENT = ["forge_1", "forge_2", "forge_3", "forge_4"]

/**
 * The wordmark's rows at `now`, the light (the `ember_sweep` preset)
 * crossing them on a slant, then resting; between crossings the frame
 * clock sleeps until the next.
 */
function markRows(app: App, now: number): Line[] {
  const w = MARK[0]!.length
  const r = resolve(app.motion, { preset: "ember_sweep" })
  const cycle = r.ms + r.delay
  const phase = now % cycle
  let pos: number | undefined
  if (!app.motion.reduced) {
    if (phase < r.ms) {
      pos = -2.5 * r.width + (w + 5 * r.width) * ease(app.motion, r.ease, phase / r.ms)
      app.animator.need(0)
    } else app.animator.need(cycle - phase)
  }
  return MARK.map((row, y) => {
    const line: Line = []
    ;[...row].forEach((ch, c) => {
      let fg = GRADIENT[y]!
      if (ch !== " " && pos !== undefined) {
        const g = glow(Math.abs(c + y * 2 - pos), r.width) * r.strength
        if (g > 0) fg = mix(fg, r.to ?? "forge_light", g, app.palette)
      }
      const last = line[line.length - 1]
      if (last && last.style?.fg === fg) last.text += ch
      else line.push(span(ch, { fg }))
    })
    return line
  })
}

const KEYS: [string, string][] = [
  ["enter", "type a message"],
  ["ctrl+r", "recent chats"],
  ["ctrl+b", "threads"],
  ["/", "commands"],
  ["?", "shortcuts"],
]

/** Columns of the two lists and the gap between them. */
const LEFT = 46
const RIGHT = 26
const GAP = 10

/** `line` centred in `columns`. */
function centred(line: Line, columns: number): Line {
  const pad = Math.max(0, Math.floor((columns - width(plain(line))) / 2))
  return [span(" ".repeat(pad)), ...line]
}

/** `parts` placed at their columns, one row. */
function placed(parts: [number, Line][]): Line {
  const out: Line = []
  let used = 0
  for (const [at, line] of parts) {
    if (at > used) out.push(span(" ".repeat(at - used)))
    out.push(...line)
    used = Math.max(used, at) + width(plain(line))
  }
  return out
}

/** The recent chats column's rows, `w` wide. */
function recentRows(app: App, w: number, now: number): Line[] {
  return app.recent.map((chat, i) => {
    const on = i === app.recentSelected
    const when = ago(chat.updated_at, now)
    const head: Line = [span(String(i + 1), ACC), span("   ")]
    const pin = chat.pinned ? " · pinned" : ""
    const room = Math.max(4, w - width(plain(head)) - width(when) - width(pin) - 4)
    const title = cutTo(chatTitle(chat) || "(untitled)", room)
    const used = width(plain(head)) + width(title) + width(pin)
    const leaders = Math.max(0, w - used - width(when) - 3)
    return [
      ...head,
      span(title, on ? { fg: "t0b", bold: true } : i === 0 ? T0 : T1),
      ...(pin ? [span(pin, T3)] : []),
      span(" "),
      span("·".repeat(leaders), HAIR),
      span("  "),
      span(when, T3),
    ]
  })
}

/** The start keys column's rows. */
function keyRows(): Line[] {
  return KEYS.map(([k, what]) => [span(k.padStart(8), ACC), span("  "), span(what, T1)])
}

/** The most rows one notice takes on the home screen. */
const NOTICE_ROWS = 4

/**
 * The notices told before any message (a `.h7/scripts` one), each wrapped
 * into a few centred rows so its last sentence, what to do, still shows.
 */
function noticeRows(app: App, columns: number): Line[] {
  const told = app.transcript.items.flatMap((item) => (item.kind === "notice" ? [noticeRow(item.text, item.level, columns)] : []))
  // The agent that cannot start: said before the first message fails.
  const trouble = app.agentTrouble()
  const again = app.transcript.items.some((item) => item.kind === "notice" && item.text === trouble)
  return [...(trouble && !again ? [noticeRow(trouble, "warn", columns)] : []), ...told].flat()
}

/** One notice, wrapped into at most NOTICE_ROWS centred rows. */
function noticeRow(text: string, level: "info" | "warn" | "error", columns: number): Line[] {
  const w = Math.max(8, Math.min(100, columns - 6))
  const mark = level === "error" ? [span("× ", { fg: "err" })] : level === "warn" ? [span("! ", ACC)] : []
  const style = level === "info" ? T3 : T1
  const rows = wrap([...mark, span(oneRow(text), style)], w)
  if (rows.length > NOTICE_ROWS) {
    const rest = rows.slice(NOTICE_ROWS - 1).map((row) => plain(row)).join(" ")
    rows.splice(NOTICE_ROWS - 1, rows.length, [span(cutTo(rest, w), style)])
  }
  return rows.map((row) => centred(row, columns))
}

/**
 * The home screen: exactly `height` rows of `columns`. A window too short
 * for the wordmark drops it; then the columns.
 */
export function homeScreen(app: App, columns: number, height: number, now: number): Line[] {
  // The model as the server labels it in the thread's selection.
  const model = app.selectionLabels().model
  const meta = centred(
    [
      span(`v${app.version}`, T3),
      ...(model ? [span("   ·   ", T4), span(model, T2)] : []),
      span("   ·   ", T4),
      span(cutTo(app.folder(), Math.max(8, columns - 40)), T2),
    ],
    columns,
  )
  const tip = centred([span("tip", { fg: "accent_dim" }), span("   ", T4), span("ctrl+o", T2), span(" shows the last tool whole", T3)], columns)
  const left = Math.max(1, Math.floor((columns - LEFT - RIGHT - GAP) / 2))
  const right = left + LEFT + GAP
  const wide = columns >= LEFT + RIGHT + GAP + 4
  const narrowWidth = Math.min(LEFT, columns - 4)
  const recent = recentRows(app, wide ? LEFT : narrowWidth, now)
  const keys = keyRows()
  const lists: Line[] = []
  // A plain digit starts a message: only alt+digit opens a chat from here.
  const opener = (n: number): Line => [span(`alt+1-${n}`, T2), span(" to open", T3)]
  const openerWidth = (n: number) => width(plain(opener(n)))
  if (wide) {
    lists.push(
      placed([
        [left, [span("recent", T3)]],
        ...(recent.length > 0 ? ([[left + LEFT - openerWidth(recent.length), opener(recent.length)]] as [number, Line][]) : []),
        [right, [span("start", T3)]],
      ]),
      placed([
        [left, [span("─".repeat(LEFT), HAIR)]],
        [right, [span("─".repeat(RIGHT), HAIR)]],
      ]),
    )
    for (let i = 0; i < Math.max(recent.length, keys.length); i++) {
      const parts: [number, Line][] = []
      if (recent[i]) parts.push([left, recent[i]!])
      if (keys[i]) parts.push([right - 2, keys[i]!])
      lists.push(placed(parts))
    }
  } else if (recent.length > 0) {
    // Room for one column: the recent chats.
    const at = Math.max(1, Math.floor((columns - narrowWidth) / 2))
    lists.push(
      placed([
        [at, [span("recent", T3)]],
        [at + narrowWidth - openerWidth(recent.length), opener(recent.length)],
      ]),
      placed([[at, [span("─".repeat(narrowWidth), HAIR)]]]),
    )
    for (const row of recent) lists.push(placed([[at, row]]))
  } else {
    const at = Math.max(1, Math.floor((columns - RIGHT) / 2))
    lists.push(placed([[at, [span("start", T3)]]]), placed([[at, [span("─".repeat(Math.min(RIGHT, columns - at - 1)), HAIR)]]]))
    for (const row of keys) lists.push(placed([[at - 2, row]]))
  }
  const mark = markRows(app, now).map((row) => centred(row, columns))
  const gap = (n: number): Line[] => Array.from({ length: n }, () => [])
  const notes = noticeRows(app, columns)
  const told = notes.length > 0 ? [...gap(1), ...notes] : []
  const options: Line[][] = [
    [...mark, ...gap(3), meta, ...told, ...gap(3), ...lists, ...gap(3), tip],
    [...mark, ...gap(2), meta, ...told, ...gap(2), ...lists],
    [meta, ...told, ...gap(2), ...lists, ...gap(2), tip],
    [meta, ...told, ...gap(1), ...lists],
    [meta, ...notes],
    [meta],
  ]
  const block = options.find((b) => b.length <= height) ?? []
  const top = Math.max(0, Math.floor((height - block.length) / 2))
  const rows: Line[] = []
  for (let y = 0; y < height; y++) rows.push(clip(block[y - top] ?? [], columns))
  return rows
}
