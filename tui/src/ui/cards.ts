// The cards Claude waits on: an approval, or a question.

import type { Card } from "../state/app"
import type { Questions } from "../state/questions"
import { type Line, span, wrap, wrapHanging } from "../view/text"
import { toolSummary } from "../view/tools"
import type { Popup } from "./popup"

type Approval = Extract<Card, { kind: "approval" }>

export function approvalPopup(card: Approval, choice: number, columns: number): Popup {
  const { tool, input } = card
  const shell = tool === "Bash" || tool === "PowerShell"
  const title = shell ? "Allow command?" : `Allow ${tool}?`
  const lines: Line[] = []
  const command = (input as Record<string, unknown> | null)?.command
  const detail = shell && typeof command === "string" ? `$ ${command}` : toolSummary(tool, input)
  for (const row of detail.split("\n").slice(0, 6)) lines.push(...wrapHanging([span(""), span(row, { bold: true })], columns))
  lines.push([])
  const options: [string, string][] = [
    ["y", "Yes, allow"],
    ["e", "Edit the input first"],
    ["n", "No, deny"],
  ]
  options.forEach(([key, label], i) => {
    const on = i === choice
    const style = on ? { fg: "accent" as const, bold: true } : undefined
    lines.push([span(on ? "› " : "  ", style), span(`${label} `, style), span(`(${key})`, { dim: true })])
  })
  return { title, lines, hint: "up/down select · enter confirm · esc stop the turn" }
}

export function questionPopup(q: Questions, columns: number): Popup | undefined {
  const question = q.current()
  if (!question) return undefined
  const lines: Line[] = [...wrapHanging([span(""), span(question.question, { bold: true })], columns), []]
  question.options.forEach((option, i) => {
    const on = i === q.cursor
    const tick = !question.multi_select ? "" : q.ticked.has(i) ? "[x] " : "[ ] "
    const style = on ? { fg: "accent" as const, bold: true } : undefined
    const line: Line = [
      span(on ? "› " : "  ", style),
      span(`${tick}${option.label}`, style),
      span(`  ${option.description}`, { dim: true }),
    ]
    lines.push(...wrap(line, columns))
  })
  const keys = question.multi_select ? "space tick · " : ""
  return {
    title: `${question.header || "Question"} (${q.index + 1}/${q.questions.length})`,
    lines,
    hint: `up/down select · ${keys}enter answer · esc dismiss`,
  }
}
