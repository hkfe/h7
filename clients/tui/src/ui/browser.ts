// The plugin UI list (spec 9.6), the whole window: a row per listed
// screen, mount that takes keys, palette and words, with its plugin on the
// right. A screen opened from it is drawn by `./mounts`.

// h7-lint: mirrors ACTIONS: the panels title is the action's label.
import { actionInfo } from "@h7/client"
import type { UiBrowser } from "../state/browser"
import { type Line, type Style, clip, cutTo, fill, span, width } from "../view/text"

const T1: Style = { fg: "t1" }
const T3: Style = { fg: "t3" }
const ACCENT: Style = { fg: "accent" }
const TITLE: Style = { fg: "t0b", bold: true }

/** What the list is drawn from. */
export interface BrowserInput {
  browser: UiBrowser
  /** Each row's title and what goes on its right (its plugin). */
  entries: readonly { title: string; right: string }[]
}

function keysLine(keys: [string, string][]): Line {
  const out: Line = [span(" ")]
  for (const [k, label] of keys) {
    out.push(span(k, { fg: "t0", bold: true, bg: "head_bg" }))
    out.push(span(` ${label}  `, T3))
  }
  return out
}

function listLines(input: BrowserInput, columns: number): Line[] {
  const { browser, entries } = input
  if (entries.length === 0) return [[span("  No plugin shows anything here.", T3)]]
  const nameWidth = Math.min(24, Math.max(...entries.map((p) => width(p.right))))
  return entries.map((p, i) => {
    const on = i === browser.at
    return clip(
      [
        span(on ? " ▌ " : "   ", ACCENT),
        ...fill([span(cutTo(p.title, columns - nameWidth - 8), on ? TITLE : T1)], columns - nameWidth - 6),
        span(cutTo(p.right, nameWidth), T3),
      ],
      columns,
    )
  })
}

/** The list: `lines` fill the window above `hint`, scrolled so the highlighted row shows. */
export function browserScreen(input: BrowserInput, columns: number, rows: number): { lines: Line[]; hint: Line[] } {
  const hint: Line[] = [
    [],
    keysLine([
      ["↑↓", "move"],
      ["enter", "open"],
      ["esc", "close"],
    ]),
  ]
  const room = Math.max(0, rows - hint.length)
  const title = cutTo(actionInfo("actions.open_panels").label, Math.max(1, columns - 2))
  const top: Line[] = [[span(` ${title}`, TITLE)], [span("─".repeat(columns), { fg: "hair" })], []]
  const list = listLines(input, columns)
  const shown = Math.max(0, room - top.length)
  const from = Math.max(0, Math.min(input.browser.at - shown + 1, list.length - shown))
  return { lines: [...top, ...list.slice(from, from + shown)].slice(0, room), hint }
}
