// The `/` menu: no box, a hairline over it with what is typed and how many
// commands match, the commands grouped under where they come from, `▌`
// and a bold name for the highlighted one, and the keys on its last row.
//
//  ── / ──────────────────────────────────────────────────── 21 commands ──
//    h7 ────────────────────────
//  ▌   /model            switch the model                              h7
//      /mode             switch the permission mode                    h7
//    claude ────────────────────
//      /compact          summarise the chat so far                 claude
//      ↓ 17 more                          tab complete   enter run   esc close

import type { App } from "../state/app"
import { GROUPS, tag } from "../state/menu"
import type { Command } from "../protocol"
import { type Line, type Style, clip, cutTo, plain, span, width } from "../view/text"

/** Commands the menu shows at most; with their group headers it is two rows more. */
export const MENU_ROWS = 8

const T0: Style = { fg: "t0" }
const T1: Style = { fg: "t1" }
const T2: Style = { fg: "t2" }
const T3: Style = { fg: "t3" }
const T4: Style = { fg: "t4" }
const HAIR: Style = { fg: "hair" }

/** A source's colour. */
export const sourceColor = (source: Command["source"]) => `src_${source}`

/**
 * The entries by group, the order names are resolved in; those starting
 * with what is typed first, and in its group, a name that is exactly what
 * is typed before the others.
 */
export function grouped(entries: Command[], typed = ""): Command[] {
  const q = typed.toLowerCase()
  const rank = (c: Command) => (q && !c.name.toLowerCase().startsWith(q) ? GROUPS.length : 0) + GROUPS.indexOf(c.source)
  const exact = (c: Command) => (!q ? 2 : c.name === typed ? 0 : c.name.toLowerCase() === q ? 1 : 2)
  return [...entries].sort((a, b) => rank(a) - rank(b) || exact(a) - exact(b))
}

/**
 * The command named what is typed, or -1: one named it in the same case
 * first (the server tells `claude:Review` from `claude:review`), else in
 * any case.
 */
export function named(entries: Command[], typed: string): number {
  const at = entries.findIndex((c) => c.name === typed)
  if (at >= 0) return at
  const q = typed.toLowerCase()
  return entries.findIndex((c) => c.name.toLowerCase() === q)
}

/** Where the menu's highlight starts: on the command named exactly what is typed, else the first. */
export function exactAt(entries: Command[] | undefined, typed: string | undefined): number {
  if (!entries || typed === undefined) return 0
  return Math.max(0, named(entries, typed))
}

/** `full` in `room` columns: when too wide, its last part (`sends /x`, `runs`), cut to fit. */
export function fitTag(full: string, room: number): string {
  if (width(full) <= room) return full
  if (room <= 0) return ""
  const at = full.lastIndexOf(" · ")
  return cutTo(at < 0 ? full : full.slice(at + 3), room)
}

/**
 * The command named exactly what is typed, in the same case, or -1: none
 * is highlighted. The server matches names in the same case, so Enter on
 * another case's row would run what the typed text does not.
 */
export function exactOnly(entries: Command[], typed: string | undefined): number {
  return typed === undefined ? -1 : entries.findIndex((c) => c.name === typed)
}

/** `name` with the typed part underlined in the accent. */
function nameSpans(name: string, typed: string, style: Style, on: boolean): Line {
  const at = typed ? name.toLowerCase().indexOf(typed.toLowerCase(), 1) : -1
  if (at < 0) return [span(name, style)]
  return [
    span(name.slice(0, at), style),
    span(name.slice(at, at + typed.length), { fg: "accent", underline: true, bold: on }),
    span(name.slice(at + typed.length), style),
  ]
}

/** `parts` right-aligned to end at column `end` of `line`, over what is there. */
function rightAt(line: Line, parts: Line, end: number): Line {
  const at = Math.max(0, end - width(plain(parts)))
  const used = width(plain(line))
  if (used > at) return [...clip(line, at), ...parts]
  return [...line, span(" ".repeat(at - used)), ...parts]
}

/** The menu's rows, `columns` wide, showing at most `rows` rows of commands and headers. */
export function menuRows(app: App, entries: Command[], columns: number, rows = MENU_ROWS + 2): Line[] {
  const typed = app.composer.text().slice(1)
  const list = entries
  const selected = Math.min(app.menuSelected, list.length - 1)
  const display: ({ head: Command["source"] } | { at: number })[] = []
  list.forEach((entry, i) => {
    if (i === 0 || list[i - 1]!.source !== entry.source) display.push({ head: entry.source })
    display.push({ at: i })
  })
  const k = Math.max(1, Math.min(rows, display.length))
  const selRow = display.findIndex((d) => "at" in d && d.at === selected)
  let top = app.menuTop
  if (selRow < top) top = selRow
  if (selRow >= top + k) top = selRow - k + 1
  // A group's first command shows its header too.
  if (top === selRow && top > 0 && "head" in display[top - 1]!) top--
  top = Math.max(0, Math.min(top, display.length - k))
  app.menuTop = top
  const below = display.length - top - k

  // The hairline: ── /co ─────────── ↑ 2 more ──── 6 commands ──
  const count = ` ${list.length} command${list.length === 1 ? "" : "s"} `
  const countAt = columns - 3 - width(count)
  const left: Line = [span(" "), span("──", HAIR), span(" "), span(`/${typed}`, { fg: "accent" }), span(" ")]
  const up = top > 0 ? ` ↑ ${top} more ` : ""
  const upAt = Math.max(width(plain(left)) + 1, columns - 20 - width(up))
  const head: Line = [...left]
  if (up) head.push(span("─".repeat(Math.max(0, upAt - width(plain(head)))), HAIR), span(up, T3))
  head.push(span("─".repeat(Math.max(0, countAt - width(plain(head)))), HAIR), span(count, T3), span("──", HAIR))

  const out: Line[] = [clip(head, columns)]
  for (const d of display.slice(top, top + k)) {
    if ("head" in d) {
      const name = d.head
      out.push([span("   "), span(name, { fg: sourceColor(name), bold: true }), span(" "), span("─".repeat(Math.max(0, 26 - width(name))), HAIR)])
      continue
    }
    const entry = list[d.at]!
    const on = d.at === selected
    const name = `/${entry.name}`
    const row: Line = [span(" "), span(on ? "▌" : " ", { fg: "accent" }), span("   "), ...nameSpans(name, typed, on ? { fg: "accent", bold: true } : T1, on)]
    const pad = Math.max(2, 18 - width(name))
    // The tag gives way before the name: the name and the marker are never clipped.
    const right = fitTag(tag(entry, app.commands, app.claudePicks()), columns - 2 - (5 + width(name) + 1))
    const room = Math.max(0, columns - 5 - width(name) - pad - width(right) - 4)
    row.push(span(" ".repeat(pad)), span(cutTo(entry.description, room), on ? T0 : T3))
    out.push(rightAt(row, [span(right, on ? { fg: sourceColor(entry.source) } : T4)], columns - 2))
  }
  const keys: Line = [span("tab", T2), span(" complete   ", T3), span("enter", T2), span(" run   ", T3), span("esc", T2), span(" close", T3)]
  out.push(rightAt(below > 0 ? [span("     "), span(`↓ ${below} more`, T3)] : [], keys, columns - 2))
  return out
}

/**
 * The `@` list, in the menu's style: what is typed on the hairline, the
 * matching files (the folder dim, the name bright), the keys on the last row.
 *
 *  ── @app ───────────────────────────────────────────────── 3 files ──
 *  ▌   src/state/app.ts
 *      test/app.test.ts
 *                                      tab complete   enter complete   esc close
 */
export function mentionRows(app: App, files: string[], columns: number, rows = MENU_ROWS): Line[] {
  const typed = /@([^\s"]*)$/.exec(app.composer.beforeCursor())?.[1] ?? ""
  const selected = Math.max(0, Math.min(app.menuSelected, files.length - 1))
  const k = Math.max(1, Math.min(rows, files.length))
  const top = Math.max(0, Math.min(selected - k + 1, files.length - k))
  const count = ` ${files.length}${files.length >= 50 ? "+" : ""} file${files.length === 1 ? "" : "s"} `
  const head: Line = [span(" "), span("──", HAIR), span(" "), span(`@${typed}`, { fg: "accent" }), span(" ")]
  head.push(span("─".repeat(Math.max(0, columns - 3 - width(count) - width(plain(head)))), HAIR), span(count, T3), span("──", HAIR))
  const out: Line[] = [clip(head, columns)]
  for (let i = top; i < top + k; i++) {
    const file = files[i]!
    const on = i === selected
    const slash = file.lastIndexOf("/")
    const dir = file.slice(0, slash + 1)
    const name = file.slice(slash + 1)
    out.push(
      clip(
        [span(" "), span(on ? "▌" : " ", { fg: "accent" }), span("   "), span(dir, on ? T2 : T3), span(name, on ? { fg: "accent", bold: true } : T1)],
        columns,
      ),
    )
  }
  const below = files.length - top - k
  const keys: Line = [span("tab", T2), span(" complete   ", T3), span("esc", T2), span(" close", T3)]
  out.push(rightAt(below > 0 ? [span("     "), span(`↓ ${below} more`, T3)] : [], keys, columns - 2))
  return out
}
