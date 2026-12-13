// The cards that take the composer's place: an approval, or a question.

import type { Card } from "../state/app"
import type { Questions } from "../state/questions"
import { type Line, span, wrap, wrapHanging } from "../view/text"
import { toolSummary } from "../view/tools"
import { hint } from "./footer"

type Approval = Extract<Card, { kind: "approval" }>

export function approvalLines(card: Approval, choice: number, columns: number): Line[] {
  const { tool, input } = card
  const shell = tool === "Bash" || tool === "PowerShell"
  const title = shell ? "Allow command?" : `Allow ${tool}?`
  const lines: Line[] = [[span("• ", { fg: "accent" }), span(title, { bold: true })]]
  const command = (input as Record<string, unknown> | null)?.command
  const detail = shell && typeof command === "string" ? `$ ${command}` : toolSummary(tool, input)
  for (const row of detail.split("\n").slice(0, 6)) lines.push(...wrapHanging([span("  "), span(row)], columns))
  const options: [string, string][] = [
    ["y", "Yes, allow"],
    ["e", "Edit the input first"],
    ["n", "No, deny"],
  ]
  options.forEach(([key, label], i) => {
    const on = i === choice
    const style = on ? { fg: "accent" as const, bold: true } : undefined
    lines.push([span(`  ${on ? "› " : "  "}`, style), span(`${label} `, style), span(`(${key})`, { dim: true })])
  })
  lines.push(hint("↑↓ select · ⏎ confirm · esc stop the turn"))
  return lines
}

export function questionLines(q: Questions, columns: number): Line[] {
  const question = q.current()
  if (!question) return []
  const lines: Line[] = [
    [
      span("• ", { fg: "accent" }),
      span(question.question, { bold: true }),
      span(`  ${question.header} (${q.index + 1}/${q.questions.length})`, { dim: true }),
    ],
  ]
  question.options.forEach((option, i) => {
    const on = i === q.cursor
    const tick = !question.multi_select ? "" : q.ticked.has(i) ? "[x] " : "[ ] "
    const style = on ? { fg: "accent" as const, bold: true } : undefined
    const line: Line = [
      span(`  ${on ? "› " : "  "}`, style),
      span(`${tick}${option.label}`, style),
      span(`  ${option.description}`, { dim: true }),
    ]
    lines.push(...wrap(line, columns))
  })
  const keys = question.multi_select ? "space tick · " : ""
  lines.push(hint(`↑↓ select · ${keys}⏎ answer · esc dismiss`))
  return lines
}
