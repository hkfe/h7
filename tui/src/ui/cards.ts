// What Claude waits on, in a rounded box over the input (dimmed under
// it): an approval, or a question. The title asks; the keys are in the
// bottom border.
//
//   ╭─ run command? ─────────────────────────────────────────╮
//   │   rm -rf build                                         │
//   │                                                        │
//   │ ❯ 1. yes                                               │
//   │   2. edit the input first                              │
//   │   3. no, and tell h7 what to do instead                │
//   ╰──────────────── ↑↓ select · enter confirm · 1-3 y e n ─╯

import type { Card } from "../state/app"
import type { Questions } from "../state/questions"
import { type Line, type Style, span, wrap, wrapHanging } from "../view/text"
import { absolute, diffRows, relative, startLine, toolVerb } from "../view/tools"
import { box } from "./box"

type Approval = Extract<Card, { kind: "approval" }>
type Input = Record<string, unknown>

/** The approval's choices, in order; their keys are their numbers. */
export const APPROVAL_OPTIONS = ["yes", "edit the input first", "no, and tell h7 what to do instead"]

const BORDER: Style = { fg: "accent" }
const DIM: Style = { fg: "dim" }
const DETAIL_ROWS = 12

const str = (input: unknown, key: string) => {
  const value = (input as Input | null)?.[key]
  return typeof value === "string" ? value : ""
}

/** Rows numbered `1  …`, dim numbers. */
function numbered(text: string, columns: number): Line[] {
  const rows = text.replace(/\r/g, "").replace(/\n$/, "").split("\n")
  const w = String(rows.length).length
  return rows.flatMap((row, i) => wrapHanging([span(`${String(i + 1).padStart(w)}  `, { fg: "dim" }), span(row)], columns))
}

/** At most `max` rows, then how many more. */
function cap(rows: Line[], max: number): Line[] {
  if (rows.length <= max) return rows
  return [...rows.slice(0, Math.max(0, max - 1)), [span(`… +${rows.length - max + 1} lines`, { fg: "dim" })]]
}

/** The options, numbered, the highlighted one with an accent `❯`. */
function choices(labels: string[], choice: number): Line[] {
  return labels.map((label, i) => {
    const on = i === choice
    return [span(on ? "❯ " : "  ", BORDER), span(`${i + 1}. `, DIM), span(label, on ? BORDER : {})]
  })
}

/**
 * The approval box, `columns` wide and at most `rows` tall; `choice` is
 * the highlighted option.
 */
export function approvalBox(card: Approval, choice: number, columns: number, cwd = "", rows = 24): Line[] {
  const { tool, input } = card
  const inner = Math.max(8, columns - 4)
  const room = Math.max(1, Math.min(DETAIL_ROWS, rows - 2 - 1 - APPROVAL_OPTIONS.length))
  const path = str(input, "file_path")
  const shown = relative(path, cwd)
  let title: string
  let detail: Line[]
  if (tool === "Bash" || tool === "PowerShell") {
    title = "run command?"
    detail = str(input, "command")
      .split("\n")
      .flatMap((row) => wrap([span(row)], inner - 2))
    const description = str(input, "description")
    const say = description && description !== str(input, "command")
    detail = cap(detail, say ? room - 1 : room)
    if (say) detail.push(...wrap([span(description, DIM)], inner - 2).slice(0, 1))
  } else if (tool === "Edit" || tool === "MultiEdit") {
    title = "edit file?"
    const edits = tool === "Edit" ? [input as Input] : Array.isArray((input as Input)?.edits) ? ((input as Input).edits as Input[]) : []
    const diff: Line[] = []
    for (const edit of edits) {
      const old = str(edit, "old_string")
      diff.push(...diffRows(old, str(edit, "new_string"), startLine(absolute(path, cwd), old), inner - 2))
    }
    detail = [[span(shown, { bold: true })], ...cap(diff, room - 1)]
  } else if (tool === "Write") {
    title = "write file?"
    detail = [[span(shown, { bold: true })], ...cap(numbered(str(input, "content"), inner - 2), room - 1)]
  } else {
    const t = toolVerb(tool, input, cwd)
    title = `${t.verb}?`
    detail = cap(wrap([span(t.target || tool)], inner - 2), room)
  }
  const content: Line[] = [...detail.map((row) => [span("  "), ...row]), [], ...choices(APPROVAL_OPTIONS, choice)]
  return box(content, columns, {
    border: BORDER,
    title: [span(title, { ...BORDER, bold: true })],
    footer: [span("↑↓ select · enter confirm · 1-3 y e n", DIM)],
  })
}

/** The question box: the question, then numbered options with their descriptions. */
export function questionBox(q: Questions, columns: number): Line[] | undefined {
  const question = q.current()
  if (!question) return undefined
  const inner = Math.max(8, columns - 4)
  const content: Line[] = [...wrap([span(question.question, { bold: true })], inner), []]
  question.options.forEach((option, i) => {
    const on = i === q.cursor
    const tick = !question.multi_select ? "" : q.ticked.has(i) ? "[x] " : "[ ] "
    content.push([span(on ? "❯ " : "  ", BORDER), span(`${i + 1}. `, DIM), span(`${tick}${option.label}`, on ? BORDER : {})])
    if (option.description) content.push(...wrap([span(`     ${option.description}`, DIM)], inner))
  })
  const keys = question.multi_select ? "space tick · " : ""
  const more = q.questions.length > 1 ? `${q.index + 1}/${q.questions.length}` : ""
  return box(content, columns, {
    border: BORDER,
    title: [span((question.header || "question").toLowerCase(), { ...BORDER, bold: true })],
    note: more ? [span(more, DIM)] : [],
    footer: [span(`↑↓ select · ${keys}enter answer · esc dismiss`, DIM)],
  })
}
