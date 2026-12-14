// The start screen, after an empty Neovim buffer: while the chat is
// empty, a dim `~` down the left edge, and in the middle the logo, the
// version and folder, the keys to start with, and this folder's recent
// chats (Up and Down pick one). A small window drops the logo.
//
//   ~                      ██╗  ██╗ ███████╗
//   ~                      ██║  ██║ ╚════██║
//   ~                      ███████║     ██╔╝
//   ~                      ██╔══██║    ██╔╝
//   ~                      ██║  ██║    ██║
//   ~                      ╚═╝  ╚═╝    ╚═╝
//   ~
//   ~                  h7 v0.1.0 · ~\Documents\workspaces\h7-test
//   ~
//   ~              new chat            type and press enter
//   ~              recent chats        ctrl+r
//   ~              commands            /
//   ~              shortcuts           ?

import type { App } from "../state/app"
import { ago, chatTitle } from "../state/picker"
import { type Line, type Style, cutTo, plain, span, width } from "../view/text"

const DIM: Style = { fg: "dim" }
const ACCENT: Style = { fg: "accent" }

/** An empty row's mark, as in Neovim. */
export const TILDE: Line = [span("~", DIM)]

const LOGO = [
  "██╗  ██╗ ███████╗",
  "██║  ██║ ╚════██║",
  "███████║     ██╔╝",
  "██╔══██║    ██╔╝",
  "██║  ██║    ██║",
  "╚═╝  ╚═╝    ╚═╝",
]

const KEYS: [string, string][] = [
  ["new chat", "type and press enter"],
  ["recent chats", "ctrl+r"],
  ["commands", "/"],
  ["shortcuts", "?"],
]

/** The key table's label column. */
const LABEL = 20

/** A block of rows, each placed from its own column. */
type Block = { line: Line; at: number }[]

/** `lines` as one block, centred as a whole in `columns`. */
function centred(lines: Line[], columns: number): Block {
  const w = Math.max(...lines.map((l) => width(plain(l))))
  const at = Math.max(2, Math.floor((columns - w) / 2))
  return lines.map((line) => ({ line, at }))
}

/** This folder's recent chats: a dim list, the picked one marked. */
function recentRows(app: App, w: number, now: number): Line[] {
  if (app.recent.length === 0) return []
  const rows: Line[] = [[span("  recent", DIM)]]
  app.recent.forEach((chat, i) => {
    const on = i === app.recentSelected
    const raw = ago(chat.updated_at, now)
    const when = raw === "now" || raw === "yesterday" ? raw : `${raw} ago`
    const title = cutTo(chatTitle(chat) || "(untitled)", Math.max(4, w - 2 - width(when) - 2))
    const gap = " ".repeat(Math.max(2, w - 2 - width(title) - width(when)))
    rows.push([span(on ? "❯ " : "  ", ACCENT), span(title, on ? {} : DIM), span(gap), span(when, DIM)])
  })
  return rows
}

/**
 * The start screen: exactly `height` rows of `columns`. `small` drops the
 * logo; so does a window too short for it, and then the recent chats.
 */
export function startScreen(app: App, columns: number, height: number, now: number, small: boolean): Line[] {
  const table = KEYS.map(([label, key]): Line => [span("  "), span(label.padEnd(LABEL)), span(key, ACCENT)])
  const tableWidth = Math.max(...table.map((l) => width(plain(l))))
  const recent = recentRows(app, Math.max(tableWidth, 44), now)
  const version = [span(cutTo(`h7 v${app.version} · ${app.folder()}`, Math.max(8, columns - 4)), DIM)]
  const logo = centred(LOGO.map((row) => [span(row, ACCENT)]), columns)
  const keys = centred([...table, ...(recent.length > 0 ? [[], ...recent] : [])], columns)
  const keysOnly = keys.slice(0, table.length)
  const versionRow = centred([version], columns)
  const gap: Block = [{ line: [], at: 0 }]
  const options: Block[] = [
    ...(small ? [] : [[...logo, ...gap, ...versionRow, ...gap, ...keys], [...logo, ...gap, ...versionRow, ...gap, ...keysOnly]]),
    [...versionRow, ...gap, ...keys],
    [...versionRow, ...gap, ...keysOnly],
    keysOnly,
  ]
  const block = options.find((b) => b.length + 2 <= height) ?? options[options.length - 1]!.slice(0, Math.max(0, height))
  const top = Math.max(0, Math.floor((height - block.length) / 2))
  const rows: Line[] = []
  for (let y = 0; y < height; y++) {
    const row = block[y - top]
    rows.push(row && row.line.length > 0 ? [...TILDE, span(" ".repeat(Math.max(0, row.at - 1))), ...row.line] : TILDE)
  }
  return rows
}
