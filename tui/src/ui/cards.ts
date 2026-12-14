// What Claude waits on, in the input's place, after Claude Code's
// permission prompts: an approval, or a question.
//
//   ╭──────────────────────────────────────────────────────╮
//   │ Bash command                                         │
//   │                                                      │
//   │   rm -rf build                                       │
//   │                                                      │
//   │ Do you want to proceed?                              │
//   │ ❯ 1. Yes                                             │
//   │   2. Edit the input first                            │
//   │   3. No, and tell H7 what to do differently (esc)    │
//   ╰──────────────────────────────────────────────────────╯

import type { Card } from "../state/app"
import type { Questions } from "../state/questions"
import { type Line, type Style, span, wrap, wrapHanging } from "../view/text"
import { absolute, diffRows, relative, startLine, toolTitle } from "../view/tools"
import { box } from "./box"
import type { Popup } from "./popup"

type Approval = Extract<Card, { kind: "approval" }>
type Input = Record<string, unknown>

/** The approval's choices, in order; their keys are their numbers. */
export const APPROVAL_OPTIONS = ["Yes", "Edit the input first", "No, and tell H7 what to do differently (esc)"]

const BORDER: Style = { fg: "violet" }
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

/**
 * The approval box, `columns` wide and at most `rows` tall; `choice` is
 * the highlighted option.
 */
export function approvalPopup(card: Approval, choice: number, columns: number, cwd = "", rows = 24): Popup {
  const { tool, input } = card
  const inner = Math.max(8, columns - 4)
  const room = Math.max(1, Math.min(DETAIL_ROWS, rows - 2 - 1 - 2 - 1 - APPROVAL_OPTIONS.length))
  const path = str(input, "file_path")
  const shown = relative(path, cwd)
  let title: string
  let question = "Do you want to proceed?"
  let detail: Line[]
  if (tool === "Bash" || tool === "PowerShell") {
    title = `${tool} command`
    detail = str(input, "command")
      .split("\n")
      .flatMap((row) => wrap([span(row)], inner - 2))
    const description = str(input, "description")
    detail = cap(detail, description ? room - 1 : room)
    if (description) detail.push(...wrap([span(description, { fg: "dim" })], inner - 2).slice(0, 1))
  } else if (tool === "Edit" || tool === "MultiEdit") {
    title = "Edit file"
    question = `Do you want to make this edit to ${shown}?`
    const edits = tool === "Edit" ? [input as Input] : Array.isArray((input as Input)?.edits) ? ((input as Input).edits as Input[]) : []
    const diff: Line[] = []
    for (const edit of edits) {
      const old = str(edit, "old_string")
      diff.push(...diffRows(old, str(edit, "new_string"), startLine(absolute(path, cwd), old), inner - 2))
    }
    detail = [[span(shown, { bold: true })], ...cap(diff, room - 1)]
  } else if (tool === "Write") {
    title = "Create file"
    question = `Do you want to create ${shown}?`
    detail = [[span(shown, { bold: true })], ...cap(numbered(str(input, "content"), inner - 2), room - 1)]
  } else {
    title = "Tool use"
    const t = toolTitle(tool, input, cwd)
    detail = cap(wrapHanging([span(t.name, { bold: true }), span(t.arg !== undefined ? `(${t.arg})` : "")], inner - 2), room)
  }
  const content: Line[] = [[span(title, { ...BORDER, bold: true })], [], ...detail.map((row) => [span("  "), ...row]), []]
  content.push(...wrap([span(question)], inner))
  APPROVAL_OPTIONS.forEach((label, i) => {
    const on = i === choice
    content.push(on ? [span("❯ ", { fg: "accent" }), span(`${i + 1}. ${label}`, { fg: "accent" })] : [span(`  ${i + 1}. ${label}`)])
  })
  return { lines: box(content, columns, { border: BORDER }), hint: "↑↓ to select · enter to confirm · 1-3 or y/e/n" }
}

/** The question box: the question, then numbered options with their descriptions. */
export function questionPopup(q: Questions, columns: number): Popup | undefined {
  const question = q.current()
  if (!question) return undefined
  const inner = Math.max(8, columns - 4)
  const more = q.questions.length > 1 ? ` (${q.index + 1}/${q.questions.length})` : ""
  const content: Line[] = [[span(`${question.header || "Question"}${more}`, { ...BORDER, bold: true })], []]
  content.push(...wrap([span(question.question, { bold: true })], inner), [])
  question.options.forEach((option, i) => {
    const on = i === q.cursor
    const tick = !question.multi_select ? "" : q.ticked.has(i) ? "[x] " : "[ ] "
    const label = `${i + 1}. ${tick}${option.label}`
    content.push(on ? [span("❯ ", { fg: "accent" }), span(label, { fg: "accent" })] : [span(`  ${label}`)])
    if (option.description) content.push(...wrap([span(`     ${option.description}`, { fg: "dim" })], inner))
  })
  const keys = question.multi_select ? "space to tick · " : ""
  return { lines: box(content, columns, { border: BORDER }), hint: `↑↓ to select · ${keys}enter to answer · esc to dismiss` }
}
