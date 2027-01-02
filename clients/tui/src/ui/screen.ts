// The whole window, as rows of styled text: the top line (`h7.dev`, the
// chat's title, the git branch), the chat under it, then the composer
// pinned at the bottom with the status line under it. While the chat is
// empty, the chat area is the home screen. While a turn runs, the working
// line sits just over the composer and a light runs along its top edge.
// Messages queued for the turn's end are listed in a box between them.
// Nothing is painted but text.
//
//  h7.dev    make hello.py take a name                                   main
//
//  ...the chat...
//
//  ⠋ Thinking…  (0:04 · ↓ 120 tokens · esc to interrupt)
// ┌──────────────────────────────────────────────────────────────────────────┐
// │ ❯                                                                        │
// └──────────────────────────────────────────────────────────────────────────┘
//   default                                  opus 5.5 · ────── 8% · $0.02
//
// The `/` menu, the chat picker and the shortcuts are boxes just over the
// composer, over the bottom of the chat: they never move it. An approval
// or a question is a box just over the composer too. Nothing here knows
// about OpenTUI: tests read the frame as text.

import { actionInfo, type CapabilitySet } from "@h7/client"
import type { App } from "../state/app"
import type { SettingsForm } from "../state/options"
import { h7Shortcuts, pluginRows } from "../input/keymap"
import type { KeyBinding } from "../model"
import { type Line, type Style, clip, fill, plain, span, width, wrapHanging } from "../view/text"
import { box } from "./box"
import { chipsBox } from "./chips"
import { agentScreen } from "./agent"
import { agoNext, counts } from "./list"
import { pluginScreen, popupBox } from "./plugin"
import { type Queue, approvalBox, questionBox } from "./cards"
import { statusLine, topLine, winbarLine, workingLine } from "./chrome"
import { inputBox, MAX_INPUT_ROWS, queueBox } from "./composer"
import { homeScreen } from "./home"
import { atSearchRows, MENU_ROWS, mentionRows, menuRows } from "./menu"
import { optionScreen } from "./options"
import { accountAskBox, accountBox } from "./accounts"
import { browserScreen } from "./browser"
import { pickerBox } from "./picker"
import { toolView } from "../view/tools"
import { customOf, decorOf } from "../view/decorations"
import type { ScreenView } from "../view/store"
import { floatBox, paste, screenRows, withSplits } from "./surfaces"
import { subagentDecor } from "./subagent_cards"
import { exactly, mergeDecor, mountScreen, sidebarRows, sidebarWidth, threadMounts, toastRows } from "./mounts"
import type { MountView } from "@h7/client"
import type { MountFocus } from "../state/plugin_ui"

export interface Screen {
  columns: number
  rows: number
  /** The top bar's rows: the top line, then the plugins' winbar if there is one; none in a tiny window. */
  top: Line[]
  /** The chat's rows that show, from the row after the top bar. */
  chat: Line[]
  /** The first row of the chat. */
  chatTop: number
  /** The transcript item each chat row shows, or the custom row's view id, if any. */
  owners: (number | string | undefined)[]
  /** The columns the transcript has in the chat rows, first and width, when plugin splits take some: a click beside it is not on a row. */
  chatColumns?: [number, number]
  /** A box over the bottom of the chat: the menu, a picker, an approval, a question, the shortcuts. */
  overlay: Line[]
  /** The rows under the chat: panels, the spinner line, the input and its hint line. */
  bottom: Line[]
  /** [column, row] of the cursor; `undefined` hides it. */
  cursor: [number, number] | undefined
}

const DIM: Style = { fg: "dim" }
const ACCENT: Style = { fg: "accent" }

/** The settings form, the whole window: its rows, an open choice list over them, its keys line at the bottom. */
function settingsScreen(form: SettingsForm, columns: number, rows: number): Screen {
  // h7-lint: mirrors ACTIONS: the title is the action's label.
  const { lines, hint, cursor, overlay } = optionScreen(form, actionInfo("actions.open_settings").label, columns, rows)
  const chat = lines.slice(0, Math.max(0, rows - hint.length))
  while (chat.length < rows - hint.length) chat.push([])
  return { columns, rows, top: [], chat, chatTop: 0, owners: [], overlay: overlay ?? [], bottom: hint, cursor }
}

/**
 * The window at `now`: laid out, then every span that moves drawn for this
 * moment. `app.animator.next` says when it next looks different.
 */
export function screen(app: App, columns: number, rows: number, now = app.now()): Screen {
  app.animator.begin(now)
  app.moves(now)
  const s = layout(app, columns, rows, now)
  const moved = (lines: Line[], slot: string) => app.animator.lines(lines, slot, app.motion, app.palette)
  return { ...s, top: moved(s.top, "top"), chat: moved(s.chat, "chat"), overlay: moved(s.overlay, "overlay"), bottom: moved(s.bottom, "bottom") }
}

function layout(app: App, columns: number, rows: number, now: number): Screen {
  columns = Math.max(10, columns)
  rows = Math.max(3, rows)
  app.laidOut(columns, rows)
  // The pager covers everything, the chat's text selectable in it; a
  // toast (copied, could not copy) shows under it while it lasts, and
  // else a row while a card it does not show waits for an answer.
  if (app.pager) {
    const toast = rows > 3 ? app.toastText() : undefined
    const shown = app.pager.card
    const waiting = app.cards.filter((c) => c !== shown).length
    const bottom: Line[] = toast
      ? [statusLine(app, columns)]
      : waiting > 0 && rows > 3
        ? [clip([span("  "), span("◆", { fg: "accent", bold: true }), span(` ${waiting} waiting for you`, { fg: "t1" }), span(" · q closes this to answer", { fg: "t3" })], columns)]
        : []
    const chat = app.pager.view(columns, rows - bottom.length)
    return { columns, rows, top: [], chat, chatTop: 0, owners: [], overlay: [], bottom, cursor: app.pager.cursor(rows - bottom.length) }
  }
  // A plugin's idle screen (a screensaver) over everything but the pager, until a key.
  const idle = app.idleMount()
  if (idle) return mountWindow(app, idle, undefined, columns, rows, undefined)
  if (app.settings) return settingsScreen(app.settings, columns, rows)
  const listed = app.browserMount()
  if (listed) return mountWindow(app, listed, app.mountFocus(listed.address), columns, rows, "back")
  if (app.uiBrowser) {
    const { lines, hint } = browserScreen({ browser: app.uiBrowser, entries: app.browserEntries() }, columns, rows)
    const chat = lines.slice(0, Math.max(0, rows - hint.length))
    while (chat.length < rows - hint.length) chat.push([])
    return { columns, rows, top: [], chat, chatTop: 0, owners: [], overlay: [], bottom: hint, cursor: undefined }
  }
  const nowScreen = app.nowMount()
  if (nowScreen) return mountWindow(app, nowScreen, app.mountFocus(nowScreen.address), columns, rows, "close")
  const script = app.screenOnTop()
  if (script) return pluginScreen(app, script, columns, rows, now)
  const viewing = app.agentOf(app.agentShown())
  if (viewing) return agentScreen(app, viewing, columns, rows, now)
  // A plugin's screen (protocol 8): the newest has the window. What takes the keys over it shows in
  // front: the picker, an approval's input being edited, a script's popup (design §9.5).
  const pluginTop = app.picker || app.editing !== undefined || app.popupOnTop() !== undefined ? undefined : app.views.screens().at(-1)
  if (pluginTop) return viewScreen(app, pluginTop, columns, rows, now)
  // Boxes over the chat keep a column clear on each side, when there is room.
  const margin = columns >= 24 ? 1 : 0
  const bw = columns - 2 * margin
  const indent = (lines: Line[]): Line[] => (margin ? lines.map((l) => [span(" ".repeat(margin)), ...l]) : lines)

  const winbar = rows >= 10 ? winbarLine(app, columns) : undefined
  const top = rows >= 8 ? [topLine(app, columns, now), ...(winbar ? [winbar] : [])] : []
  const entries = app.menu()
  const found = entries ? undefined : app.atSearch()
  const files = entries || found ? undefined : app.mentions()
  const names = entries || found ? [] : app.atNames()

  const status = statusLine(app, columns)

  // In the composer's place while it waits on the user: the approval or the question.
  const ask = cardBox(app, columns, Math.max(4, rows - top.length - 1 - 1 - 3), now)
  const waiting = ask !== undefined
  const inputRows = Math.max(1, Math.min(MAX_INPUT_ROWS, rows - 8))
  const input = ask ?? inputBox(app, columns, inputRows, now)

  // Over it: the working line while a turn runs, and the context chips
  // the next message takes (not over a card: they wait under it).
  const working = app.picker ? undefined : workingLine(app, now, columns)
  const chips = ask || app.picker ? [] : chipsBox(app.chips(), columns, app.chipFocus)
  const over: Line[] = [...(working ? [working] : []), ...chips]
  // Between it and the composer: the queued messages, unless a card has the composer's place.
  // As many messages as the rows left fit; with no room for one, no box, and Up does not go to the queue.
  let queued: Line[] = []
  if (!ask) {
    queued = queueBox(app, columns, rows - top.length - input.lines.length - 1 - over.length)
    app.queueFits = queued.length > 0 || (app.session?.queued?.length ?? 0) === 0
    if (!app.queueFits) app.queuePick = undefined
  }

  // Plugin panels, over the rest, as many as fit leaving the chat some rows.
  let panelRows = [...indent(panels(app, bw)), ...indent(toastRows(app, bw, now))]
  const fixed = top.length + input.lines.length + 1 + over.length + queued.length
  const keep = Math.max(0, rows - fixed - 6)
  if (panelRows.length > keep) panelRows = panelRows.slice(panelRows.length - keep)

  let bottom = [...panelRows, ...over, ...queued, ...input.lines, status]
  // A window too short for all of it keeps the composer and what is under it.
  const cut = Math.max(0, bottom.length - (rows - top.length))
  bottom = bottom.slice(cut)
  const chatHeight = rows - top.length - bottom.length

  // Over the bottom of the chat, without moving it: what the composer opened.
  let overlay: Line[] = []
  const room = Math.max(0, chatHeight - 1)
  if (app.picker?.kind === "accounts") overlay = indent(accountBox(app, app.picker.accounts, bw, room - 2))
  else if (app.picker?.kind === "account_ask") {
    const guard = app.guardLeft(now)
    if (guard > 0) app.animator.need(guard)
    overlay = indent(accountAskBox(app, app.picker.ask, bw, room - 2, guard > 0))
  } else if (app.picker) overlay = indent(pickerBox(app.picker, app.here(), bw, now, room - 2, app.home))
  else if (entries) overlay = menuRows(app, entries, columns, Math.min(MENU_ROWS + 2, room - 2))
  else if (found) overlay = atSearchRows(app, found, columns, Math.min(MENU_ROWS, room - 2))
  else if (files || names.length > 0) overlay = mentionRows(app, files ?? [], columns, Math.min(MENU_ROWS, room - 2), names)
  else if (app.shortcuts && !waiting) overlay = indent(shortcuts(bw, app.bindings, app.actionCaps()))
  else if (!waiting) {
    // Passive: it takes no keys, and never covers a card.
    const which = app.whichKey(now)
    if (which) overlay = indent(whichKeyBox(which.keys, which.next, bw))
  }
  if (overlay.length > room) overlay = overlay.slice(overlay.length - room)

  const shown = chatHeight - overlay.length
  // Plugin splits beside the chat (protocol 8); the overlay covers the bottom of the chat without moving it.
  // A bottom split (h < shown) sits between the chat and the overlay, so then nothing of the chat is under it.
  const drawChat = (w: number, h: number) => {
    const drawn = chatRows(app, w, h + (h < shown ? 0 : overlay.length), now)
    return { chat: drawn.chat.slice(0, h), owners: drawn.owners.slice(0, h) }
  }
  // Plugin sidebars: a right column beside the chat in a wide window.
  const side = sidebarWidth(app, columns)
  const chatW = side > 0 ? columns - side - 1 : columns
  // A fractional bottom split is a share of the whole chat area, menu or not.
  const all = withSplits(app, app.views.splits(), chatW, shown, now, drawChat, chatHeight)
  const chat = all.chat.slice(0, shown)
  if (side > 0) {
    const bar = sidebarRows(app, side, shown)
    for (let i = 0; i < chat.length; i++) chat[i] = [...exactly(chat[i]!, chatW + 1), ...(bar[i] ?? [])]
  }
  const owners = all.owners.slice(0, shown)
  // Plugin floats over the chat rows, the newest on top; never over the rows under them
  // nor over a script's popup, which takes the keys before them (design §9.5).
  for (const view of [...all.floating, ...app.views.floats()]) {
    const placed = floatBox(app, view, columns, shown, now)
    if (!placed) continue
    paste(chat, placed)
    placed.lines.forEach((_, i) => {
      if (placed.y + i < owners.length) owners[placed.y + i] = undefined
    })
  }

  // A script's popup: at the right over the bottom of the chat, the chat still showing to its left.
  const popupKey = app.popupOnTop()
  const popup = popupKey === undefined ? undefined : app.popups.get(popupKey)
  if (popup && overlay.length === 0) {
    if (popup.list && counts(popup.list.piece)) app.animator.need(agoNext(now))
    const drawn = popupBox(popup, columns, shown - 1, now)
    const left = width(plain(drawn[0]!.slice(0, 1)))
    // The box without its margin, blending into new lines if it has a transition.
    const boxRows = app.blend(
      `popup:${popup.key}`,
      drawn.map((row) => row.slice(1)),
      popup.transition,
      now,
    )
    boxRows.forEach((row, i) => {
      const at = shown - boxRows.length + i
      if (at < 0) return
      chat[at] = [...fill(clip(chat[at] ?? [], left), left), ...row]
    })
  }
  const boxTop = top.length + chatHeight + Math.max(0, panelRows.length + over.length + queued.length - cut)
  let cursor: [number, number] | undefined
  const at = input.cursor
  if (at && app.recentSelected === undefined && cut === 0 && app.surfaceFocus() === undefined) cursor = [at[0], boxTop + at[1]]
  const chatColumns: [number, number] | undefined = all.at[1] < columns ? all.at : undefined
  return { columns, rows, top, chat, chatTop: top.length, owners, overlay, bottom, cursor, ...(chatColumns ? { chatColumns } : {}) }
}

/**
 * The approval or question waiting on the user, drawn `columns` wide in
 * at most about `room` rows; `undefined` when none shows (none waits, an
 * approval's input is being edited, or the picker is open).
 */
function cardBox(app: App, columns: number, room: number, now: number): { lines: Line[]; cursor?: [number, number] } | undefined {
  const card = app.editing === undefined ? app.cards[0] : undefined
  if (card === undefined || app.picker) return undefined
  // More than one waiting: which this is, and what comes next.
  const queue = queueOf(app)
  // Just shown, or the user typing: the options dim and take no keys until the guard ends.
  const guard = app.guardLeft(now)
  if (guard > 0) app.animator.need(guard)
  if (card.kind === "approval") app.cardShown(card)
  if (card.kind === "approval") return { lines: approvalBox(card, app.cardChoice, columns, app.transcript.cwd, room, app.agentOf(card.agentId), queue, guard > 0) }
  return questionBox(card.questions, columns, room, app.agentOf(card.agentId), queue, guard > 0 && card.questions.typing === undefined)
}

/**
 * A plugin's screen over the whole window. A card waiting on the user
 * keeps the bottom rows, as it does under the chat: no plugin covers it
 * (design §9.5).
 */
function viewScreen(app: App, view: ScreenView, columns: number, rows: number, now: number): Screen {
  const ask = cardBox(app, columns, Math.max(4, rows - 1 - 1 - 3), now)
  const bottom = ask ? ask.lines.slice(Math.max(0, ask.lines.length - rows)) : []
  const room = rows - bottom.length
  const chat = screenRows(app, view, columns, room, now).slice(0, room)
  while (chat.length < room) chat.push([])
  const at = ask?.cursor
  const cursor: [number, number] | undefined = at && bottom.length === ask.lines.length ? [at[0], room + at[1]] : undefined
  return { columns, rows, top: [], chat, chatTop: 0, owners: [], overlay: [], bottom, cursor }
}

/** `1 of 2`, the next ask, and whether a draft waits in the composer. */
function queueOf(app: App): Queue {
  const next = app.cards[1]
  let nextLine: Line | undefined
  if (next) {
    const agent = app.agentOf(next.agentId)
    const who: Line = agent
      ? [span(`agent ${agent.n}`, { fg: "agent", bold: true }), span(" · ", { fg: "t4" }), span(agent.name, { fg: "t1" })]
      : [span("h7", { fg: "accent", bold: true })]
    const what =
      next.kind === "questions"
        ? [span(" asks: ", { fg: "accent" }), span(next.questions.questions[0]?.question ?? "", { fg: "t2" })]
        : [span(" asks to run ", { fg: "accent" }), span(toolView(next.tool, next.view).target || next.tool, { fg: "t2" })]
    nextLine = [span("◆", { fg: "accent", bold: true }), span(" next: ", { fg: "t3" }), ...who, ...what]
  }
  return {
    tag: app.cards.length > 1 ? `1 of ${app.cards.length}` : undefined,
    next: nextLine,
    draft: !app.composer.isEmpty(),
  }
}

/** All rows of the frame, each `columns` wide. */
export function frame(s: Screen): Line[] {
  return [...s.top, ...s.chat, ...s.overlay, ...s.bottom].map((line) => fill(clip(line, s.columns), s.columns))
}

/** The frame as plain text, a string per row with trailing spaces trimmed. */
export function frameText(s: Screen): string[] {
  return frame(s).map((line) => plain(line).trimEnd())
}

// The parts.

/**
 * Keys and what they do, in columns. The key column is as wide as the widest
 * key, from `minKey` up to `maxKey`, then `whatWidth` for what it does. A
 * longer key gets a row of its own, so it never pushes the columns out of line.
 */
function keyColumns(keys: [string, string][], w: number, minKey: number, maxKey: number, whatWidth: number): Line[] {
  const fits = ([k]: [string, string]) => k.length < maxKey
  const keyWidth = Math.max(minKey, ...keys.filter(fits).map(([k]) => k.length + 1))
  const cell = keyWidth + whatWidth
  const inner = Math.max(8, w - 4)
  const per = Math.max(1, Math.min(3, Math.floor(inner / cell)))
  const rows: Line[] = []
  let cells: [string, string][] = []
  const flush = () => {
    if (cells.length === 0) return
    const row: Line = []
    cells.forEach(([k, what], n) => {
      row.push(span(k.padEnd(keyWidth), ACCENT), span(n < cells.length - 1 ? what.padEnd(cell - keyWidth) : what))
    })
    rows.push(row)
    cells = []
  }
  for (const entry of keys) {
    if (!fits(entry)) {
      flush()
      rows.push([span(`${entry[0]} `, ACCENT), span(entry[1])])
      continue
    }
    cells.push(entry)
    if (cells.length === per) flush()
  }
  flush()
  return rows
}

/** `?` on an empty input: H7's keys, then the plugins', in columns, in a box over the input. */
function shortcuts(w: number, bindings: KeyBinding[], caps: CapabilitySet): Line[] {
  const rows = keyColumns([...h7Shortcuts(caps), ...pluginRows(bindings)], w, 13, 17, 18)
  return box(rows, w, { title: [span("shortcuts", { bold: true })], footer: [span("? or esc close", DIM)] })
}

/** which-key: after a leader or a chord prefix, the next keys and what they do. */
function whichKeyBox(keys: string[], next: [string, string][], w: number): Line[] {
  const rows = next.length > 0 ? keyColumns(next, w, 6, 13, 20) : [[span("no keys follow", DIM)]]
  return box(rows, w, { title: [span(keys.join(" "), { bold: true })], footer: [span("esc cancel", DIM)] })
}

function chatRows(app: App, w: number, height: number, now: number): { chat: Line[]; owners: (number | string | undefined)[] } {
  if (app.isHome()) return { chat: homeScreen(app, w, height, now), owners: [] }
  // The tool calls an approval is about; with questions, the ones a replace skips (the server marks them pending).
  const waiting = app.pendingCalls()
  const asked = app.pendingCalls(true)
  const all = app.transcript.rows(w, {
    expanded: (i) => app.isExpanded(i),
    shown: (item) => (item.kind === "assistant" ? app.shownText(item, now) : undefined),
    spinner: app.spinner(now),
    now,
    waiting: (tool) => waiting.has(tool.id),
    asked: (tool) => asked.has(tool.id),
    // Plugin views on the rows (protocol 8), and transcript mode's cursor.
    ...mountDecor(app, now),
    ...(app.cursor ? { focus: app.cursor, hints: true } : {}),
  })
  // A row to spare under the last line, so it never touches the input.
  const lines: Line[] = [[], ...all.lines, []]
  const owners: (number | string | undefined)[] = [undefined, ...all.owners, undefined]
  let top = app.scroll.window(lines.length, height, app.transcript.changes, w)
  // The cursor just moved: its row comes into view.
  if (app.revealCursor && all.focusAt !== undefined) {
    app.revealCursor = false
    const at = all.focusAt + 1
    if (at < top) app.scroll.by(at - top)
    else if (at >= top + height) app.scroll.by(at - top - height + 1)
    top = app.scroll.window(lines.length, height, app.transcript.changes, w)
  }
  const chat: Line[] = []
  const shown: (number | string | undefined)[] = []
  for (let i = 0; i < height; i++) {
    chat.push(lines[top + i] ?? [])
    shown.push(owners[top + i])
  }
  if (app.scroll.below && height > 0) {
    const note = app.scroll.newBelow ? span("↓ new messages ", { fg: "accent", bold: true }) : span("↓ more below ", DIM)
    const at = Math.max(0, w - width(note.text))
    chat[height - 1] = [...fill(clip(chat[height - 1]!, at), at), note]
  }
  return { chat, owners: shown }
}

/** The rows plugins draw in the transcript: protocol 8 views, then plugin UI decorations and cards (spec 9.6). */
function mountDecor(app: App, now: number) {
  const base = decorOf(app.views, app.session?.session_id, { now, presets: app.motion.presets })
  const custom = customOf(app.views, app.session?.session_id, { now, presets: app.motion.presets })
  const mine = threadMounts(app)
  // Live subagents' cards under their Task rows, as 0.5's agents plugin drew them.
  for (const [id, card] of subagentDecor(app, now)) mine.decor.set(id, mergeDecor(mine.decor.get(id), card)!)
  const decor = mine.decor.size === 0 ? base : (id: string) => mergeDecor(base?.(id), mine.decor.get(id))
  return { ...(decor ? { decor } : {}), custom: [...custom, ...mine.custom] }
}

/** A plugin's screen mount over the whole window: the tree, then its keys. */
function mountWindow(app: App, mount: MountView, focus: MountFocus | undefined, columns: number, rows: number, close: "back" | "close" | undefined): Screen {
  const { lines, hint, cursor } = mountScreen(app, mount, focus, columns, rows, close)
  const chat = lines.slice(0, Math.max(0, rows - hint.length))
  while (chat.length < rows - hint.length) chat.push([])
  return { columns, rows, top: [], chat, chatTop: 0, owners: [], overlay: [], bottom: hint, cursor }
}

/** Plugin panels, each in a dim box with its title. */
function panels(app: App, w: number): Line[] {
  const rows: Line[] = []
  for (const panel of app.panels.values()) {
    const content = panel.lines.flatMap((row) => wrapHanging(row.map((s) => span(s.text, s.style)), Math.max(1, w - 4)))
    rows.push(...box(content, w, { title: [span(panel.title, { bold: true })] }))
  }
  return rows
}
