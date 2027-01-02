// The `/` menu: no box, a hairline over it with what is typed and how many
// commands match, the commands in the server's order under where they come
// from (a header where the source changes), `▌` and a bold name for the
// highlighted one, and the keys on its last row.
//
//  ── / ──────────────────────────────────────────────────── 21 commands ──
//    builtin ───────────────────
//  ▌   /model            switch the model                         builtin
//      /mode             switch the permission mode               builtin
//    provider:claude ───────────
//      /compact          summarise the chat so far        provider:claude
//      ↓ 17 more                          tab complete   enter run   esc close

import type { SearchState, SourceRow } from "@h7/client"

import type { CatalogCommand } from "../connection/port"
import type { App } from "../state/app"
import { type Line, type Style, clip, cutTo, plain, span, width } from "../view/text"

/** Commands the menu shows at most; with their group headers it is two rows more. */
export const MENU_ROWS = 8

const T0: Style = { fg: "t0" }
const T1: Style = { fg: "t1" }
const T2: Style = { fg: "t2" }
const T3: Style = { fg: "t3" }
const T4: Style = { fg: "t4" }
const HAIR: Style = { fg: "hair" }

/** The colour of a source's kind (`builtin`, `plugin:<name>`, `skill`, `provider:<id>`). */
const SOURCE_COLORS: Record<string, string> = { builtin: "src_h7", plugin: "src_plugin", skill: "src_skill", provider: "src_provider" }
const sourceColor = (source: string) => SOURCE_COLORS[source.split(":")[0] ?? ""] ?? "t3"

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
export function menuRows(app: App, entries: CatalogCommand[], columns: number, rows = MENU_ROWS + 2): Line[] {
  const typed = app.composer.text().slice(1)
  const list = entries
  const selected = Math.min(app.menuSelected, list.length - 1)
  const display: ({ head: string } | { at: number })[] = []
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
    // The source gives way before the name: the name and the marker are never clipped.
    const right = cutTo(entry.source, Math.max(0, columns - 2 - (5 + width(name) + 1)))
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
 * sources plugins provide (as `@name:` with what they give), then the
 * matching files (the folder dim, the name bright), the keys on the last row.
 *
 *  ── @t ─────────────────────────────────────────── 1 source · 3 files ──
 *  ▌   @tickets:  Open tickets for this repo
 *      src/state/app.ts
 *      test/app.test.ts
 *                                                  tab complete   esc close
 */
export function mentionRows(app: App, files: string[], columns: number, rows = MENU_ROWS, names: readonly SourceRow[] = []): Line[] {
  const typed = /@([^\s"]*)$/.exec(app.composer.beforeCursor())?.[1] ?? ""
  const count = names.length + files.length
  const selected = Math.max(0, Math.min(app.menuSelected, count - 1))
  const k = Math.max(1, Math.min(rows, count))
  const top = Math.max(0, Math.min(selected - k + 1, count - k))
  const fileCount = `${files.length}${files.length >= 50 ? "+" : ""} file${files.length === 1 ? "" : "s"}`
  const sourceCount = `${names.length} source${names.length === 1 ? "" : "s"}`
  const counted = ` ${[...(names.length > 0 ? [sourceCount] : []), ...(files.length > 0 || names.length === 0 ? [fileCount] : [])].join(" · ")} `
  const head: Line = [span(" "), span("──", HAIR), span(" "), span(`@${typed}`, { fg: "accent" }), span(" ")]
  head.push(span("─".repeat(Math.max(0, columns - 3 - width(counted) - width(plain(head)))), HAIR), span(counted, T3), span("──", HAIR))
  const out: Line[] = [clip(head, columns)]
  for (let i = top; i < top + k; i++) {
    const on = i === selected
    const mark = [span(" "), span(on ? "▌" : " ", { fg: "accent" }), span("   ")]
    const name = names[i]
    if (name) {
      out.push(clip([...mark, span(name.put, on ? { fg: "accent", bold: true } : T1), span("  "), span(name.source.doc, on ? T2 : T3)], columns))
      continue
    }
    const file = files[i - names.length]!
    const slash = file.lastIndexOf("/")
    const dir = file.slice(0, slash + 1)
    const base = file.slice(slash + 1)
    out.push(clip([...mark, span(dir, on ? T2 : T3), span(base, on ? { fg: "accent", bold: true } : T1)], columns))
  }
  const below = count - top - k
  const keys: Line = [span("tab", T2), span(" complete   ", T3), span("esc", T2), span(" close", T3)]
  out.push(rightAt(below > 0 ? [span("     "), span(`↓ ${below} more`, T3)] : [], keys, columns - 2))
  return out
}

/**
 * An `@source:` search (plugin API v3 23.3), in the `@` list's style: what
 * is typed, the source's results with their detail, and the keys. While the
 * search runs it says so; a failed one shows the server's message.
 *
 *  ── @tickets:log ───────────────────────────────────────── 2 results ──
 *  ▌   Login fails  open
 *      Logout is slow
 *                                                    tab attach   esc close
 */
export function atSearchRows(app: App, found: { at: { typed: string }; state: SearchState }, columns: number, rows = MENU_ROWS): Line[] {
  const choices = found.state.kind === "found" ? found.state.choices : []
  const selected = Math.max(0, Math.min(app.menuSelected, choices.length - 1))
  const k = Math.min(rows, choices.length)
  const top = Math.max(0, Math.min(selected - k + 1, choices.length - k))
  const counted = found.state.kind === "found" ? ` ${choices.length} result${choices.length === 1 ? "" : "s"} ` : " "
  const head: Line = [span(" "), span("──", HAIR), span(" "), span(`@${found.at.typed}`, { fg: "accent" }), span(" ")]
  head.push(span("─".repeat(Math.max(0, columns - 3 - width(counted) - width(plain(head)))), HAIR), span(counted, T3), span("──", HAIR))
  const out: Line[] = [clip(head, columns)]
  if (found.state.kind === "waiting") out.push(clip([span("     "), span("searching…", T3)], columns))
  else if (found.state.kind === "failed") out.push(clip([span("     "), span(found.state.error.message, { fg: "err" })], columns))
  else if (choices.length === 0) out.push(clip([span("     "), span("nothing found", T3)], columns))
  for (let i = top; i < top + k; i++) {
    const c = choices[i]!
    const on = i === selected
    const row: Line = [span(" "), span(on ? "▌" : " ", { fg: "accent" }), span("   "), span(c.label, on ? { fg: "accent", bold: true } : T1)]
    if (c.detail) row.push(span("  "), span(c.detail, on ? T2 : T3))
    out.push(clip(row, columns))
  }
  const below = choices.length - top - k
  const keys: Line = choices.length > 0 ? [span("tab", T2), span(" attach   ", T3), span("esc", T2), span(" close", T3)] : [span("esc", T2), span(" close", T3)]
  out.push(rightAt(below > 0 ? [span("     "), span(`↓ ${below} more`, T3)] : [], keys, columns - 2))
  return out
}
