// What Claude waits on takes the composer's place until it is answered: a
// rounded ember box the width of the window, the kind of ask on its top
// edge, what asks on the right of it, and the keys on its bottom edge.
//
// ╭─ Bash command ──────────────────────────────────────────── Bash ──╮
// │                                                                   │
// │   rm -rf build                                                    │
// │   Remove the old build output                                     │
// │                                                                   │
// │ Do you want to proceed?                                           │
// │ ❯ 1. Yes                                                          │
// │   2. Yes, and don't ask again for rm -rf build this session       │
// │   3. Yes, and don't ask again for rm -rf build in this folder     │
// │   4. No, and tell it what to do differently (esc)                 │
// ╰──────────────────────────────────────────────── 1-4 or ↑↓ enter ──╯
//
// "Don't ask again" is offered where the server says it may keep the rule:
// this session first, then this folder and everywhere.
//
// A question reads the same way: the questions as steps along the top,
// the options with what they mean under them, an `Other` to type into,
// and with several questions a last step to review the answers.

import type { Agent, ApproveScope } from "../protocol"
import type { Card } from "../state/app"
import type { Questions } from "../state/questions"
import { type Line, type Style, clip, fill, plain, span, width, wrap, wrapHanging } from "../view/text"
import { absolute, diffRows, occurrences, relative, startLine, toolView } from "../view/tools"

type Approval = Extract<Card, { kind: "approval" }>

/** The longest target the server sends (`h7_backend::ToolView`): a longer one ends in `…`. */
const MAX_TARGET = 500
type Input = Record<string, unknown>

const BORDER: Style = { fg: "accent_dim" }
const T0B: Style = { fg: "t0b", bold: true }
const T1: Style = { fg: "t1" }
const T2: Style = { fg: "t2" }
const T3: Style = { fg: "t3" }
const T4: Style = { fg: "t4" }
const ACC: Style = { fg: "accent" }
const ACCB: Style = { fg: "accent", bold: true }

const str = (input: unknown, key: string) => {
  const value = (input as Input | null)?.[key]
  return typeof value === "string" ? value : ""
}

/** How an approval is answered: "always" keeps its rule where `scope` says. */
export type ApprovalAnswer = "yes" | "always" | "no"

const WHERE: Record<ApproveScope, string> = { session: "this session", folder: "in this folder", global: "everywhere" }

/** The options an approval offers, in order: their keys are their numbers. */
export function approvalOptions(card: Approval): { label: string; answer: ApprovalAnswer; scope?: ApproveScope }[] {
  const always = card.always
  // A server that names no scopes keeps the rule for the session only.
  const scopes: ApproveScope[] = (card.scopes ?? ["session"]).filter((s) => s in WHERE)
  return [
    { label: "Yes", answer: "yes" },
    ...(always
      ? (["session", "folder", "global"] as const)
          .filter((s) => scopes.includes(s))
          .map((scope) => ({ label: `Yes, and don't ask again for ${always} ${WHERE[scope]}`, answer: "always" as const, scope }))
      : []),
    { label: "No, and tell it what to do differently (esc)", answer: "no" },
  ]
}

/** `from agent 2 · audit the auth module`, for what an agent asks. */
function fromAgent(agent: Agent | undefined): Line {
  if (!agent) return []
  return [span("from ", T3), span(`agent ${agent.n}`, { fg: "agent", bold: true }), span(" · ", T4), span(agent.name, { fg: "agent" })]
}

/** More than one ask waiting: `1 of 2` on the top edge, the next one under the options, and a kept draft. */
export interface Queue {
  tag?: string
  next?: Line
  draft?: boolean
}

/** An edge: `left` corner, `─`, the left label, a rule, the right label, `──`, `right` corner. */
function edge(left: string, right: string, columns: number, leftLabel: Line, rightLabel: Line): Line {
  const label = (l: Line): Line => (l.length > 0 ? [span(" ", BORDER), ...l, span(" ", BORDER)] : [])
  let a = label(leftLabel)
  let b = label(rightLabel)
  const room = columns - 5
  if (width(plain([...a, ...b])) > room) b = []
  if (width(plain(a)) > room) a = clip(a, room)
  const rule = Math.max(0, room - width(plain([...a, ...b])))
  return [span(`${left}─`, BORDER), ...a, span("─".repeat(rule), BORDER), ...b, span(`──${right}`, BORDER)]
}

/** A row inside: `│`, the content from the third column, `│`. */
function inside(row: Line, columns: number): Line {
  const inner = columns - 3
  return [span("│ ", BORDER), ...fill(clip(row, inner), inner), span("│", BORDER)]
}

/** The box: `rows` between the edges; the top rows go when it is taller than `max`. */
function emberBox(title: Line, right: Line, hint: Line, rows: Line[], columns: number, max: number, queue: Queue = {}): Line[] {
  columns = Math.max(12, columns)
  const all = queue.next ? [...rows, [], queue.next] : rows
  const keep = Math.max(1, max - 2)
  const body = all.length > keep ? all.slice(all.length - keep) : all
  const head = queue.tag ? [span(queue.tag, T1), span(" · ", T4), ...title] : title
  const draft = queue.draft ? [span("your draft is kept", T3)] : []
  return [edge("╭", "╮", columns, head, right), ...body.map((r) => inside(r, columns)), edge("╰", "╯", columns, draft, hint)]
}

/**
 * An option row: `❯ 1. Yes`, the chosen one in the accent; `dim` while
 * the card still ignores its answer keys (just shown, or the user typing).
 */
function option(n: number, label: Line, on: boolean, dim = false): Line {
  if (dim) return [span(on ? "❯" : " ", T4), span(" ", T4), span(`${n}. `, T4), ...label.map((s) => span(s.text, T4))]
  return [span(on ? "❯" : " ", ACCB), span(" ", T1), span(`${n}. `, on ? ACC : T3), ...label.map((s) => (on ? span(s.text, ACCB) : s))]
}

/** The end of `text` in at most `columns`, with `…` first when its start is cut. */
function tailTo(text: string, columns: number): string {
  if (width(text) <= columns) return text
  const chars = [...text]
  let out = ""
  let used = 0
  for (let i = chars.length - 1; i >= 0; i--) {
    const w = width(chars[i]!)
    if (used + w + 1 > columns) break
    out = chars[i]! + out
    used += w
  }
  return `…${out}`
}

/** At most `max` rows, then how many more. */
function cap(rows: Line[], max: number): Line[] {
  if (rows.length <= max) return rows
  return [...rows.slice(0, Math.max(0, max - 1)), [span(`  … +${rows.length - max + 1} lines`, T3)]]
}

/** `input` as indented JSON, a row per line. */
function jsonRows(input: unknown, inner: number): Line[] {
  const json = JSON.stringify(input ?? null, null, 2)
  return json.split("\n").flatMap((row) => wrap([span(`  ${row}`, T0B)], inner))
}

/** A Codex change's kind: `add`, `update`, `delete`, or "". */
function patchKind(change: Input): string {
  const kind = change?.kind
  if (typeof kind === "string") return kind
  const type = (kind as Input | null)?.type
  return typeof type === "string" ? type : ""
}

/**
 * The approval box, `columns` wide and at most `rows` tall; `choice` is
 * the highlighted option. `agent` when a subagent asks; `dim` while the
 * options do not take keys yet.
 */
export function approvalBox(
  card: Approval,
  choice: number,
  columns: number,
  cwd = "",
  rows = 24,
  agent?: Agent,
  queue?: Queue,
  dim = false,
): Line[] {
  const { tool, input } = card
  const inner = Math.max(8, columns - 3)
  const path = relative(str(input, "file_path"), cwd)
  // The body gets what the borders, the question and the options leave.
  const options = approvalOptions(card)
  const room = Math.max(3, rows - 6 - options.length)
  let title = tool
  let question = "Do you want to proceed?"
  let body: Line[] = []
  // Some of the input is not drawn: the hint then says how to see all of it.
  let hidden = false
  if (tool === "Bash" || tool === "PowerShell") {
    title = tool === "Bash" ? "Bash command" : "PowerShell command"
    const command = str(input, "command").replace(/\r/g, "")
    // No command (an ACP agent's raw input): all of the input instead.
    const rows = command ? command.split("\n").flatMap((row) => wrap([span(`  ${row}`, T0B)], inner)) : jsonRows(input, inner)
    hidden = rows.length > room - 1
    body = cap(rows, room - 1)
    const description = str(input, "description")
    if (description) body.push(...wrap([span(`  ${description}`, T3)], inner).slice(0, 1))
  } else if ((tool === "Edit" || tool === "MultiEdit") && !str(input, "file_path")) {
    // No file_path (an ACP agent's raw input, such as `path` and `title`):
    // all of the input, not an empty path and diff.
    title = "Edit file"
    question = "Do you want to make this edit?"
    const rows = jsonRows(input, inner)
    hidden = rows.length > room
    body = cap(rows, room)
  } else if (tool === "Edit" || tool === "MultiEdit") {
    title = "Edit file"
    const name = path.split(/[\\/]/).pop() || path
    question = `Do you want to make this edit to ${name}?`
    const edits = tool === "Edit" ? [input as Input] : Array.isArray((input as Input)?.edits) ? ((input as Input).edits as Input[]) : []
    // replace_all changes every occurrence: say how many, and count them all.
    const all = tool === "Edit" && (input as Input | null)?.replace_all === true
    const times = all ? occurrences(absolute(str(input, "file_path"), cwd), str(input, "old_string")) : undefined
    if (all) question = times ? `Do you want to replace all ${times} occurrences in ${name}?` : `Do you want to replace every occurrence in ${name}?`
    let added = 0
    let removed = 0
    const diff: Line[] = []
    for (const edit of edits) {
      const old = str(edit, "old_string")
      const fresh = str(edit, "new_string")
      added += fresh ? fresh.replace(/\n$/, "").split("\n").length : 0
      removed += old ? old.replace(/\n$/, "").split("\n").length : 0
      const diffColumns = Math.max(8, columns - 7)
      const longest = Math.max(0, ...[...old.split("\n"), ...fresh.split("\n")].map((l) => width(l.replace(/\t/g, "    "))))
      // A row is the line number, the sign and two spaces (seven columns), then the line.
      if (7 + longest > diffColumns) hidden = true
      diff.push(...diffRows(old, fresh, startLine(absolute(str(input, "file_path"), cwd), old), diffColumns))
    }
    if (times) {
      added *= times
      removed *= times
    }
    const scope = all ? [span("   "), span(times ? `replace all (${times} occurrences)` : "replace all", ACC)] : []
    if (diff.length > room - 2) hidden = true
    body = [
      [span(`  ${path}`, T0B), span("   "), span(`+${added}`, { fg: "add_fg" }), span(" ", T1), span(`−${removed}`, { fg: "del_fg" }), ...scope],
      [],
      ...cap(
        diff.map((row) => [span("  "), ...row]),
        room - 2,
      ),
    ]
  } else if (tool === "Write") {
    title = "Write file"
    const name = path.split(/[\\/]/).pop() || path
    question = `Do you want to create ${name}?`
    const content = str(input, "content").replace(/\r/g, "").replace(/\n$/, "")
    const lines = content ? content.split("\n") : []
    const w = String(lines.length).length
    hidden = lines.length > room - 2 || lines.some((row) => w + 6 + width(row) > inner)
    body = [
      [span(`  ${path}`, T0B), span("   "), span(`${lines.length} line${lines.length === 1 ? "" : "s"}`, T3)],
      [],
      ...cap(
        // Wrapped: a row cut at the edge would hide part of what is written.
        lines.flatMap((row, i) => wrapHanging([span(`  ${String(i + 1).padStart(w + 2)}  `, { fg: "lnum" }), span(row, T2)], inner)),
        room - 2,
      ),
    ]
  } else if (tool === "NotebookEdit") {
    // The cell's new source, not only the notebook's path.
    const source = str(input, "new_source").replace(/\r/g, "").replace(/\n$/, "")
    const mode = str(input, "edit_mode")
    body = [
      [span(`  ${relative(str(input, "notebook_path"), cwd)}`, T0B), ...(mode ? [span("   "), span(mode, T3)] : [])],
      ...(source ? [[], ...cap(source.split("\n").flatMap((row) => wrap([span(`  ${row}`, T2)], inner)), room - 2)] : []),
    ]
  } else if (tool === "Patch") {
    // A Codex patch: each file with its diff, then why it is asked.
    const changes = Array.isArray((input as Input | null)?.changes) ? ((input as Input).changes as Input[]) : []
    const adds = changes.length > 0 && changes.every((c) => patchKind(c) === "add")
    title = adds ? "Write files" : "Edit files"
    question = changes.length === 1 ? `Do you want to make this change to ${relative(str(changes[0], "path"), cwd)}?` : "Do you want to make these changes?"
    const rows: Line[] = []
    for (const change of changes) {
      const kind = patchKind(change)
      rows.push([span(`  ${relative(str(change, "path"), cwd)}`, T0B), ...(kind ? [span("   "), span(kind, T3)] : [])])
      const diff = str(change, "diff").replace(/\r/g, "").replace(/\n$/, "")
      for (const row of diff ? diff.split("\n") : []) {
        const style: Style = row.startsWith("+") ? { fg: "add_fg" } : row.startsWith("-") ? { fg: "del_fg" } : T2
        rows.push(...wrap([span(`    ${row}`, style)], inner))
      }
    }
    // Up to three rows of the reason; the rest of the room for the files.
    const reason = str(input, "reason")
    const why = reason ? wrap([span(`  ${reason}`, T3)], inner) : []
    const shown = why.slice(0, Math.min(3, Math.max(1, room - 3)))
    const keep = room - (reason ? shown.length + 1 : 0)
    const all = changes.length > 0 ? rows : jsonRows(input, inner)
    hidden = all.length > keep || shown.length < why.length
    body = cap(all, keep)
    if (reason) body.push([], ...shown)
  } else if (tool === "ExitPlanMode") {
    const plan = str(input, "plan").replace(/\r/g, "").replace(/\n$/, "")
    body = cap((plan || tool).split("\n").flatMap((row) => wrap([span(`  ${row}`, T1)], inner)), room)
  } else {
    const t = toolView(tool, card.view)
    const some = input !== null && typeof input === "object" && Object.keys(input).length > 0
    // An MCP or unknown tool, input with none of the keys its view reads
    // (an ACP agent's raw input), or a target the server cut (a long URL):
    // all of the input, not a cut line.
    // An ACP target that is only the agent's title says nothing of the
    // input's other keys (`path`, `query`): draw those too.
    const titled = t.target === str(input, "title") && some && Object.keys(input as Input).length > 1
    const raw = some && ("input" in (input as Input) || !t.target || titled)
    const cut = [...t.target].length >= MAX_TARGET && t.target.endsWith("…")
    if (some && (t.kind === "mcp" || t.kind === "other" || raw || cut)) {
      const rows = jsonRows(input, inner)
      hidden = rows.length > room
      body = cap(rows, room)
    } else {
      const rows = wrap([span(`  ${t.target || tool}`, T0B)], inner)
      hidden = rows.length > room
      body = cap(rows, room)
    }
  }
  const content: Line[] = [
    [],
    ...body,
    [],
    [span(question, T1)],
    ...options.map((o, i) => option(i + 1, [span(o.label, T1)], i === choice, dim)),
  ]
  const right = agent ? fromAgent(agent) : [span(tool, T3)]
  const hint = [span(`1-${options.length}`, T2), span(" or ", T3), span("↑↓", T2), span(" enter", T3)]
  if (hidden && !card.cut) hint.push(span(" · ", T3), span("e", T2), span(" see all, edit", T3))
  return emberBox([span(title, ACCB)], right, hint, content, columns, rows, queue)
}

/**
 * The question box, `columns` wide and at most `rows` tall, with the cursor
 * (relative to the box) while an answer is typed into `Other`.
 */
export function questionBox(
  q: Questions,
  columns: number,
  rows = 24,
  agent?: Agent,
  queue?: Queue,
  dim = false,
): { lines: Line[]; cursor?: [number, number] } | undefined {
  const inner = Math.max(8, columns - 3)
  const several = q.questions.length > 1
  const content: Line[] = [[]]
  if (several) {
    // The steps: ← ○ Location   ○ Settings   ► Submit →
    const steps: Line = [span("← ", T3)]
    q.questions.forEach((question, i) => {
      const done = q.answered(i)
      const on = i === q.index
      const name = question.header || `Question ${i + 1}`
      steps.push(span(done ? "✓ " : "○ ", done ? { fg: "ok" } : on ? ACC : T3), span(name, on ? ACCB : done ? T1 : T2), span("   "))
    })
    const review = q.reviewing()
    steps.push(span("► ", review ? ACC : T3), span("Submit", review ? ACCB : T2), span(" →", T3))
    content.push(steps, [])
  }
  let hint: Line
  let cursor: [number, number] | undefined
  if (q.reviewing()) {
    content.push([span("Review your answers", T0B)], [])
    q.questions.forEach((question, i) => {
      const name = question.header || `Question ${i + 1}`
      content.push([span("  ● ", ACC), span(name, T1), span("  "), span(q.answers[question.question] ?? "", T2)])
    })
    content.push([], [span("Ready to submit your answers?", T1)])
    content.push(option(1, [span("Submit answers", T1)], q.cursor === 0, dim), option(2, [span("Cancel", T1)], q.cursor === 1, dim))
    hint = [span("enter", T2), span(" submit · ", T3), span("↑↓", T2), span(" move · ", T3), span("shift+tab", T2), span(" back · ", T3), span("esc", T2), span(" cancel", T3)]
  } else {
    const question = q.current()
    if (!question) return undefined
    // Room for the options: the steps and the question always show, so
    // the options and their descriptions are what is cut to fit.
    const room = Math.max(1, rows - 2) - (queue?.next ? 2 : 0)
    const asked = wrap([span(question.question, T0B)], inner)
    content.push(...cap(asked, Math.max(1, room - content.length - 2)), [])
    const multi = question.multi_select
    const other = question.options.length
    const typing = q.typing !== undefined
    // The end of what is typed, as much as fits with the cursor after it; `…` when its start is cut.
    const lead = width(plain(option(other + 1, [], true)))
    const typedShown = typing ? tailTo(q.typing!, Math.max(2, inner - lead - 1)) : ""
    /** The options' rows, with their descriptions or not, and the row of the highlighted one. */
    const optionRows = (described: boolean): { rows: Line[]; at: number; cursorRow?: number } => {
      const out: Line[] = []
      let at = 0
      let cursorRow: number | undefined
      question.options.forEach((o, i) => {
        const on = i === q.cursor
        if (on) at = out.length
        const tick = multi ? [span(q.ticked.has(i) ? "[✓] " : "[ ] ", q.ticked.has(i) ? { fg: "ok" } : T3)] : []
        out.push(option(i + 1, [...tick, span(o.label, T1)], on, dim))
        if (o.description && described) out.push(...wrap([span(`       ${o.description}`, T3)], inner))
      })
      if (typing) {
        at = out.length
        cursorRow = out.length
        out.push(option(other + 1, [span(typedShown, T0B)], true))
      } else if (!q.cut) {
        if (q.cursor === other) at = out.length
        out.push(option(other + 1, [span(q.typed(q.index) ?? "Other", T1)], q.cursor === other, dim))
        if (described) out.push([span("       type your own answer", T3)])
      }
      return { rows: out, at, cursorRow }
    }
    const left = Math.max(1, room - content.length)
    let shown = optionRows(true)
    if (shown.rows.length > left) shown = optionRows(false)
    // Still too many: a window around the highlighted one, saying how many more.
    let first = 0
    let rowsShown = shown.rows
    if (rowsShown.length > left) {
      const fit = Math.max(1, left - 2)
      first = Math.min(Math.max(0, shown.at - Math.floor(fit / 2)), rowsShown.length - fit)
      const above = first
      const below = rowsShown.length - first - fit
      rowsShown = [
        ...(above > 0 ? [[span(`  … ${above} more`, T3)]] : []),
        ...rowsShown.slice(first, first + fit),
        ...(below > 0 ? [[span(`  … ${below} more`, T3)]] : []),
      ]
      if (above > 0) first -= 1
    }
    const top = content.length
    content.push(...rowsShown)
    if (typing) {
      // One row down for the top edge.
      cursor = [2 + lead + width(typedShown), top + (shown.cursorRow ?? 0) - first + 1]
      hint = [span("enter", T2), span(" save · ", T3), span("esc", T2), span(" back", T3)]
    } else {
      const count = q.choices()
      hint = [
        span(`1-${count}`, T2),
        span(" or ", T3),
        span("↑↓", T2),
        span(" enter", T3),
        ...(multi ? [span(" · ", T3), span("space", T2), span(" tick", T3)] : []),
        ...(several ? [span(" · ", T3), span("tab", T2), span(" next", T3)] : []),
        span(" · ", T3),
        span("esc", T2),
        span(" cancel", T3),
      ]
    }
  }
  const title = several ? "h7 has questions" : q.current()?.header || "Question"
  const lines = emberBox([span(title, ACCB)], fromAgent(agent), hint, content, columns, rows, queue)
  // The cursor sits one row down for the top edge, less the rows cut from
  // the top (counted as emberBox counts them: with the next ask under).
  const cut = Math.max(0, content.length + (queue?.next ? 2 : 0) - Math.max(1, rows - 2))
  return { lines, cursor: cursor ? [cursor[0], cursor[1] - cut] : undefined }
}
