// The top of every chat, after Claude Code's welcome box; while the chat
// is empty, this folder's recent chats under it.
//
//   ╭──────────────────────────────────────╮
//   │ * Welcome to H7!                     │
//   │                                      │
//   │   /help for help, ctrl+r for chats   │
//   │                                      │
//   │   cwd: ~\Documents\workspaces\h7     │
//   ╰──────────────────────────────────────╯
//
//    Recent chats
//    ❯ fix login button · 2m ago
//      add goodbye function · 1h ago

import type { App } from "../state/app"
import { ago, chatTitle } from "../state/picker"
import { type Line, cutTo, plain, span, width } from "../view/text"
import { box } from "./box"
import { MARK } from "./spinner"

/** The narrowest the welcome box gets. */
const MIN_WIDTH = 46

export function welcome(app: App, columns: number): Line[] {
  const dim = { fg: "dim" as const }
  const content: Line[] = [
    [span(`${MARK} `, { fg: "accent", bold: true }), span("Welcome to "), span("H7", { bold: true }), span("!")],
    [],
    [span("  /help for help, ctrl+r for chats", dim)],
    [],
    [span(`  cwd: ${app.folder()}`, dim)],
  ]
  const widest = Math.max(...content.map((l) => width(plain(l))))
  const w = Math.min(columns, Math.max(MIN_WIDTH, widest + 4))
  return box(content, w)
}

/** This folder's recent chats, while the chat is empty; Up and Down pick one. */
export function recentChats(app: App, columns: number, now: number): Line[] {
  if (app.recent.length === 0) return []
  const lines: Line[] = [[span(" Recent chats", { fg: "dim" })]]
  app.recent.forEach((chat, i) => {
    const on = i === app.recentSelected
    const when = ago(chat.updated_at, now)
    const title = cutTo(chatTitle(chat) || "(untitled)", Math.max(4, columns - 16 - width(when)))
    const tail = span(` · ${when === "now" || when === "yesterday" ? when : `${when} ago`}`, { fg: "dim" })
    lines.push(on ? [span(" ❯ ", { fg: "accent" }), span(title, { fg: "accent" }), tail] : [span("   "), span(title, { fg: "dim" }), tail])
  })
  return lines
}
