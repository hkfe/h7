// The chat picker, the option pickers (a model, effort, mode) and a server's
// question with choices: a rounded box over the input, like the `/` menu.
// What is typed goes in the input and filters the list. An option picker is
// `ui/options`' choice box; a question's choices are drawn as sent, under
// their group headings, with tick boxes for a multi, and the asking
// plugin's preview mount under them. When a picker provider draws the
// question (plugin API v3 9.3), its mount takes the rows' place, and a last
// line of the window's own names the choice Enter answers, with the ask's
// label:
//
//   ╭─ Deploy? ───────────────────────────────────── 2 ─╮
//   │ ❯ yes                                              │
//   │   no                                               │
//   ╰──────────────── ↑↓ select · enter answer · esc ─╯
//
//   ╭─ chats ─────────────────────────────────────── 4 ─╮
//   │ ~/work/h7 (here)                                   │
//   │ ❯ fix login button                         2m ago  │
//   │ ~/work/h7-try                                      │
//   │   refactor parser                          1d ago  │
//   ╰──────────────── ↑↓ select · enter open · esc cancel ─╯

import type { MountView } from "@h7/client"

import type { AccountPick, PickerState, PromptPick } from "../state/app"
import { choiceBox } from "./options"
import { folderKey, folderLabel } from "../state/folders"
import { ago, chatTitle } from "../state/picker"
import { type Line, type Style, cutTo, span, width } from "../view/text"
import { box } from "./box"
import { drawUi } from "./plugin_ui"

/** Rows of a picker's list, at most. */
export const PICKER_ROWS = 8

const DIM: Style = { fg: "dim" }
const ACCENT: Style = { fg: "accent" }

/** True when `a` and `b` are one folder however each is spelled (see `folderKey`). No folder is none. */
export function sameFolder(a: string, b: string, platform: string = process.platform): boolean {
  return a !== "" && b !== "" && folderKey(a, platform) === folderKey(b, platform)
}

/** The picker box, `columns` wide, showing at most `rows` entries. */
export function pickerBox(state: Exclude<PickerState, AccountPick>, cwd: string, columns: number, now = Date.now(), rows = PICKER_ROWS, home = ""): Line[] {
  if (state.kind === "option") return choiceBox(state.option, columns, rows, state.off, state.routes?.())
  if (state.kind === "pick") return promptBox(state, columns, rows)
  const picker = state.picker
  const inner = Math.max(8, columns - 4)
  const listRows = Math.max(1, Math.min(PICKER_ROWS, rows))
  const mark = (on: boolean) => span(on ? "❯ " : "  ", ACCENT)
  const lines: Line[] = []
  const empty = (text: string) => lines.push([span(`  ${text}`, DIM)])
  const count = picker.visible().length
  const options = (title: string, footer: string) => ({
    title: [span(title, { bold: true })],
    note: [span(String(count), DIM)],
    footer: [span(footer, DIM)],
  })
  const visible = state.picker.visible()
  // Each folder's chats under a heading (the chats come grouped by folder).
  const all: { line: Line; chat?: number }[] = []
  let folder: string | undefined
  for (let i = 0; i < visible.length; i++) {
    const chat = visible[i]!
    if (folder === undefined || folderKey(chat.cwd) !== folder) {
      folder = folderKey(chat.cwd)
      const label = sameFolder(chat.cwd, cwd) ? `${folderLabel(chat.cwd, home)} (here)` : folderLabel(chat.cwd, home)
      all.push({ line: [span(cutTo(label, inner), { fg: "t2", bold: true })] })
    }
    const on = i === picker.selected
    const raw = ago(chat.updated_at, now)
    const when = raw === "now" || raw === "yesterday" ? raw : `${raw} ago`
    const tail = 11
    const pin = chat.pinned ? " · pinned" : ""
    const name = cutTo(chatTitle(chat) || "(untitled)", Math.max(4, inner - 2 - tail - 1 - pin.length))
    const gap = Math.max(1, inner - 2 - width(name) - pin.length - tail)
    all.push({
      chat: i,
      line: [mark(on), span(name, on ? { fg: "accent" } : {}), ...(pin ? [span(pin, DIM)] : []), span(" ".repeat(gap)), span(when.padStart(10), DIM)],
    })
  }
  // The selected chat in sight, with its folder's heading when there is room.
  const at = all.findIndex((r) => r.chat === picker.selected)
  let top = Math.max(0, at - (listRows - 1))
  if (top > 0 && all[top - 1]?.chat === undefined && at - top < listRows - 1) top--
  for (const r of all.slice(top, top + listRows)) lines.push(r.line)
  if (visible.length === 0) empty("no chats")
  return box(lines, columns, options("chats", "↑↓ select · enter open · esc cancel"))
}

/**
 * A question a picker provider draws: its tree in place of the rows, cut
 * to fit, and under it the window's own line, the ask's label of the
 * highlighted choice (and its tick, for a multi), which Enter answers.
 * The provider only draws; the window answers.
 */
function providerBox(state: PromptPick, mount: MountView, columns: number, rows: number): Line[] {
  const list = state.list
  const inner = Math.max(8, columns - 4)
  const room = Math.max(1, Math.min(PICKER_ROWS, rows) - 1)
  const lines = drawUi(mount.root!, inner, { mount }).lines.slice(0, room)
  const on = list.highlighted()
  const ticked = state.ticked
  const tick = on && ticked ? (ticked.has(Number(on.value)) ? "[x] " : "[ ] ") : ""
  const typed = list.filter ? [span(`  ${cutTo(list.filter, 20)}`, DIM)] : []
  const label = on ? span(cutTo(on.label, Math.max(1, inner - 6 - width(tick))), { fg: "accent", bold: true }) : span("no choice matches", DIM)
  lines.push([span("❯ ", ACCENT), span(tick, ticked?.has(Number(on?.value)) ? ACCENT : DIM), label, ...typed])
  const keys = ticked ? "↑↓ select · space tick · enter answer · esc" : "↑↓ select · enter answer · esc"
  return box(lines, columns, {
    title: [span(state.title, { bold: true })],
    note: [span(ticked && ticked.size > 0 ? `${ticked.size}/${list.choices.length} · ${mount.pluginName}` : mount.pluginName, DIM)],
    footer: [span(keys, DIM)],
  })
}

/** Rows of an ask's preview mount, at most. */
export const PREVIEW_ROWS = 8

/**
 * A server's question: its choices in its order, under their group
 * headings, the highlighted one marked, each one's help beside it. A multi
 * shows a tick box on each; a text shows why its answer was refused. The
 * asking plugin's preview mount, once in the replica, is drawn under it.
 */
function promptBox(state: PromptPick, columns: number, rows: number): Line[] {
  const list = state.list
  const provided = state.text ? undefined : state.providerMount?.()
  if (provided?.root) return providerBox(state, provided, columns, rows)
  // A question answered with text: one line, what is typed or the placeholder.
  if (state.text) {
    const typed = list.filter
    const shown = typed !== "" ? span(cutTo(typed, Math.max(1, columns - 8)), { fg: "t1" }) : span(state.text.placeholder ?? "type the answer", DIM)
    const lines: Line[] = [[span("❯ ", ACCENT), shown]]
    if (state.problem) lines.push([span(cutTo(state.problem, Math.max(1, columns - 4)), { fg: "err" })])
    return box(lines, columns, { title: [span(state.title, { bold: true })], footer: [span("enter answer · esc", DIM)] })
  }
  const choices = list.choices
  const ticked = state.ticked
  const tick = (at: number) => (ticked ? span(ticked.has(at) ? "[x] " : "[ ] ", ticked.has(at) ? ACCENT : DIM) : span(""))
  const room = Math.max(1, Math.min(PICKER_ROWS, rows))
  const mount = state.previewMount?.()
  const labels = Math.min(24, Math.max(0, ...choices.map((c) => width(c.label))))
  const inner = Math.max(8, columns - 4)
  // Each group's heading over its choices (they come grouped).
  const all: { line: Line; on?: boolean }[] = []
  let group: string | undefined
  for (let i = 0; i < choices.length; i++) {
    const on = i === list.selected
    const choice = choices[i]!
    const at = Number(choice.value)
    const g = state.groups?.[at]
    if (g !== undefined && g !== group) all.push({ line: [span(cutTo(g, inner), { fg: "t2", bold: true })] })
    group = g
    const label = cutTo(choice.label, 24)
    const line: Line = [span(on ? "❯ " : "  ", ACCENT), tick(at), span(label, on ? { fg: "accent", bold: true } : { fg: "t1" })]
    const used = 2 + (ticked ? 4 : 0)
    if (choice.help) line.push(span(" ".repeat(labels - width(label) + 2)), span(cutTo(choice.help, Math.max(0, inner - labels - used - 2)), { fg: "t3" }))
    all.push({ line, on })
  }
  // The preview takes what the list does not need (its headings too), up to PREVIEW_ROWS and its box.
  const listRows = mount?.root ? Math.max(1, Math.min(room, all.length)) : room
  // The highlighted choice in sight, with its group's heading when there is room.
  const sel = all.findIndex((r) => r.on)
  let top = Math.max(0, sel - (listRows - 1))
  if (top > 0 && all[top - 1]?.on === undefined && sel - top < listRows - 1) top--
  const lines = all.slice(top, top + listRows).map((r) => r.line)
  const keys = ticked ? "↑↓ select · space tick · enter answer · esc" : "↑↓ select · enter answer · esc"
  const out = box(lines, columns, {
    title: [span(state.title, { bold: true })],
    note: [span(ticked && ticked.size > 0 ? `${ticked.size}/${choices.length}` : String(choices.length), DIM)],
    footer: [span(keys, DIM)],
  })
  if (!mount?.root) return out
  // No room for one row of the preview and its box: the question shows whole, the preview does not.
  const previewRows = Math.min(PREVIEW_ROWS, rows - lines.length - 2)
  if (previewRows < 1) return out
  const drawn = drawUi(mount.root, inner, { mount }).lines.slice(0, previewRows)
  return [...out, ...box(drawn, columns, { title: [span(mount.title || mount.id, { bold: true })], note: [span(mount.pluginName, DIM)] })]
}
