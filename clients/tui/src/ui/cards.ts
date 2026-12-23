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
// Input too long for the box opens whole in the pager with ctrl+o. Input
// H7 had to cut to send says so, and allowing it needs `allow` typed.
//
// A question reads the same way: the questions as steps along the top,
// the options with what they mean under them, an `Other` to type into,
// and with several questions a last step to review the answers.

import type { Agent, ApproveScope } from "../protocol"
import type { Card } from "../state/app"
import type { Questions } from "../state/questions"
import { type Line, type Style, append, clip, fill, hasUnseen, plain, span, width, wrap, wrapHanging, wrapKeep } from "../view/text"
import { absolute, diffGutter, diffRows, occurrences, relative, startLine, toolView } from "../view/tools"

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

/** What allowing a cut input answers: `Yes, this once`, or the rule it keeps and where. */
function confirmLabel(card: Approval, confirm: NonNullable<Approval["confirm"]>): string {
  if (confirm.answer === "yes") return "Yes, this once"
  const option = approvalOptions(card).find((o) => o.answer === confirm.answer && o.scope === confirm.scope)
  return option?.label ?? `Yes, and don't ask again ${WHERE[confirm.scope ?? "session"]}`
}

const FIRST: Record<ApproveScope, string> = { session: "This session", folder: "In this folder", global: "Everywhere" }

/** The answer where rows are few and may be clipped: where a rule is kept comes first. */
function confirmShort(card: Approval, confirm: NonNullable<Approval["confirm"]>): string {
  if (confirm.answer === "yes") return "Yes, this once"
  return `${FIRST[confirm.scope ?? "session"]}: yes, don't ask again${card.always ? ` for ${card.always}` : ""}`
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

/**
 * True when the next ask's line shows under the card: only while the
 * card's own rows all fit, as the options and a typed `allow` come first
 * (the top edge still says `1 of 2`).
 */
const queued = (rows: Line[], max: number, queue: Queue) => queue.next !== undefined && rows.length + 2 <= Math.max(1, max - 2)

/** The rows `emberBox` draws between its edges: the last that fit in `max`. */
function boxRows(rows: Line[], max: number, queue: Queue): Line[] {
  const all = queued(rows, max, queue) ? [...rows, [], queue.next!] : rows
  const keep = Math.max(1, max - 2)
  return all.length > keep ? all.slice(all.length - keep) : all
}

/**
 * True when `emberBox` would not show all of `input`, the rows `from` on
 * in `rows`: some left out at the top, or cut at the edge.
 */
function clipped(rows: Line[], from: number, input: Line[], columns: number, max: number, queue: Queue): boolean {
  const inner = Math.max(12, columns) - 3
  const gone = rows.length + (queued(rows, max, queue) ? 2 : 0) - boxRows(rows, max, queue).length
  return (input.length > 0 && gone > from) || input.some((r) => width(plain(r)) > inner)
}

/**
 * The box: `rows` between the edges; the top rows go when it is taller
 * than `max`. The bottom edge drops the kept draft before the keys, and
 * the keys for `short` when they do not fit.
 */
export function emberBox(title: Line, right: Line, hint: Line, rows: Line[], columns: number, max: number, queue: Queue = {}, short: Line = []): Line[] {
  columns = Math.max(12, columns)
  const body = boxRows(rows, max, queue)
  const head = queue.tag ? [span(queue.tag, T1), span(" · ", T4), ...title] : title
  const draft: Line = queue.draft ? [span("your draft is kept", T3)] : []
  // A label takes its width and a space each side; the edge leaves five columns for its corners and rule.
  const fits = (...labels: Line[]) => labels.reduce((n, l) => n + (l.length > 0 ? width(plain(l)) + 2 : 0), 0) <= columns - 5
  const [left, keys] = fits(draft, hint) ? [draft, hint] : fits(hint) || short.length === 0 ? [[], hint] : fits(short) ? [[], short] : [[], short.slice(0, 1)]
  return [edge("╭", "╮", columns, head, right), ...body.map((r) => inside(r, columns)), edge("╰", "╯", columns, left, keys)]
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

/** The kind of value the box draws for a key. */
type Kind = "string" | "boolean" | "array"

/**
 * True when the box leaves out some of `input`: a key `kinds` does not
 * name, or one whose value is of another kind (an ACP command as a list).
 * ctrl+o then shows it whole.
 */
function leftOut(input: unknown, kinds: Record<string, Kind>): boolean {
  if (input === null || input === undefined) return false
  if (typeof input !== "object" || Array.isArray(input)) return true
  return Object.entries(input).some(([k, v]) => kinds[k] === undefined || (Array.isArray(v) ? "array" : typeof v) !== kinds[k])
}

/** The keys a tool's target is drawn from, the one it needs first. */
const TARGET_KEYS: Record<string, string[]> = {
  Read: ["file_path"],
  Grep: ["pattern", "path"],
  Glob: ["pattern"],
  WebFetch: ["url"],
  WebSearch: ["query"],
  Task: ["description"],
  Agent: ["description"],
  Skill: ["skill"],
  TodoWrite: ["todos"],
  AskUserQuestion: ["questions"],
}

/** A value that says something: a string or list that is not empty. */
const isGiven = (value: unknown) => (typeof value === "string" || Array.isArray(value)) && value.length > 0

/** At most `max` rows, then how many more. */
function cap(rows: Line[], max: number): Line[] {
  if (rows.length <= max) return rows
  return [...rows.slice(0, Math.max(0, max - 1)), [span(`  … +${rows.length - max + 1} lines`, T3)]]
}

/** `input` as indented JSON, a row per line. */
function jsonRows(input: unknown, inner: number): Line[] {
  const json = JSON.stringify(input ?? null, null, 2)
  return json.split("\n").flatMap((row) => wrapKeep([span(`  ${row}`, T0B)], inner))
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
  // ...and the note under it, when H7 cut the input.
  const room = Math.max(3, rows - 6 - options.length - (card.cut ? 3 : 0))
  let title = tool
  let question = "Do you want to proceed?"
  let body: Line[] = []
  // Some of the input is not drawn: the hint then says how to see all of it.
  let hidden = false
  // Rows cut to fit the box: ctrl+o shows them (`e` stays where it did: not every tool takes an edited input).
  let capped = false
  // Keys of the input the box does not draw: ctrl+o shows them too.
  let extra = false
  // An edit whose old and new rows draw the same (a tab for spaces, a final newline): ctrl+o shows how they differ.
  let drawnSame = false
  const fit = (rows: Line[], max: number): Line[] => {
    if (rows.length > max) capped = true
    return cap(rows, max)
  }
  if (tool === "Bash" || tool === "PowerShell") {
    title = tool === "Bash" ? "Bash command" : "PowerShell command"
    const command = str(input, "command").replace(/\r/g, "")
    // No command (an ACP agent's raw input): all of the input instead.
    const rows = command ? command.split("\n").flatMap((row) => wrapKeep([span(`  ${row}`, T0B)], inner)) : jsonRows(input, inner)
    hidden = rows.length > room - 1
    body = fit(rows, room - 1)
    const description = str(input, "description")
    const described = description ? wrapKeep([span(`  ${description}`, T3)], inner) : []
    if (described.length > 1) extra = true
    body.push(...described.slice(0, 1))
    extra ||= leftOut(input, { command: "string", description: "string" })
  } else if ((tool === "Edit" || tool === "MultiEdit") && !str(input, "file_path")) {
    // No file_path (an ACP agent's raw input, such as `path` and `title`):
    // all of the input, not an empty path and diff.
    title = "Edit file"
    question = "Do you want to make this edit?"
    const rows = jsonRows(input, inner)
    hidden = rows.length > room
    body = fit(rows, room)
  } else if (tool === "Edit" || tool === "MultiEdit") {
    title = "Edit file"
    const name = path.split(/[\\/]/).pop() || path
    question = `Do you want to make this edit to ${name}?`
    const edits = tool === "Edit" ? [input as Input] : Array.isArray((input as Input)?.edits) ? ((input as Input).edits as Input[]) : []
    extra = leftOut(input, tool === "Edit" ? { file_path: "string", old_string: "string", new_string: "string", replace_all: "boolean" } : { file_path: "string", edits: "array" })
    // A MultiEdit's own edits: a replace_all set on one is not drawn.
    if (tool === "MultiEdit") extra ||= edits.some((e) => e?.replace_all === true || leftOut(e, { old_string: "string", new_string: "string", replace_all: "boolean" }))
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
      // Rows that hide what changes: the same rows, or a tab, CR or space at a line's end that comes or goes.
      if (old !== fresh && (drawn(old) === drawn(fresh) || hiddenOf(old) !== hiddenOf(fresh))) drawnSame = true
      added += fresh ? fresh.replace(/\n$/, "").split("\n").length : 0
      removed += old ? old.replace(/\n$/, "").split("\n").length : 0
      const diffColumns = Math.max(8, columns - 7)
      let longest = 0
      for (const l of [old.split("\n"), fresh.split("\n")].flat()) longest = Math.max(longest, width(l.replace(/\t/g, "    ")))
      // A row is the line number, the sign and two spaces, then the line.
      const start = startLine(absolute(str(input, "file_path"), cwd), old)
      if (diffGutter(old, fresh, start) + longest > diffColumns) hidden = true
      append(diff, diffRows(old, fresh, start, diffColumns))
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
      ...fit(
        diff.map((row) => [span("  "), ...row]),
        room - 2,
      ),
    ]
  } else if (tool === "Write") {
    title = "Write file"
    extra = leftOut(input, { file_path: "string", content: "string" })
    const name = path.split(/[\\/]/).pop() || path
    question = `Do you want to create ${name}?`
    const content = str(input, "content").replace(/\r/g, "").replace(/\n$/, "")
    const lines = content ? content.split("\n") : []
    const w = String(lines.length).length
    hidden = lines.length > room - 2 || lines.some((row) => w + 6 + width(row) > inner)
    body = [
      [span(`  ${path}`, T0B), span("   "), span(`${lines.length} line${lines.length === 1 ? "" : "s"}`, T3)],
      [],
      ...fit(
        // Wrapped: a row cut at the edge would hide part of what is written.
        lines.flatMap((row, i) => wrapHanging([span(`  ${String(i + 1).padStart(w + 2)}  `, { fg: "lnum" }), span(row, T2)], inner)),
        room - 2,
      ),
    ]
  } else if (tool === "NotebookEdit") {
    // The cell's new source, not only the notebook's path.
    const source = str(input, "new_source").replace(/\r/g, "").replace(/\n$/, "")
    const mode = str(input, "edit_mode")
    extra = leftOut(input, { notebook_path: "string", new_source: "string", edit_mode: "string" })
    body = [
      [span(`  ${relative(str(input, "notebook_path"), cwd)}`, T0B), ...(mode ? [span("   "), span(mode, T3)] : [])],
      ...(source ? [[], ...fit(source.split("\n").flatMap((row) => wrapKeep([span(`  ${row}`, T2)], inner)), room - 2)] : []),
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
        rows.push(...wrapKeep([span(`    ${row}`, style)], inner))
      }
    }
    // Up to three rows of the reason; the rest of the room for the files.
    const reason = str(input, "reason")
    const why = reason ? wrapKeep([span(`  ${reason}`, T3)], inner) : []
    const shown = why.slice(0, Math.min(3, Math.max(1, room - 3)))
    const keep = room - (reason ? shown.length + 1 : 0)
    const all = changes.length > 0 ? rows : jsonRows(input, inner)
    hidden = all.length > keep || shown.length < why.length
    body = fit(all, keep)
    if (reason) body.push([], ...shown)
  } else if (tool === "ExitPlanMode") {
    const plan = str(input, "plan").replace(/\r/g, "").replace(/\n$/, "")
    extra = leftOut(input, { plan: "string" })
    body = fit((plan || tool).split("\n").flatMap((row) => wrapKeep([span(`  ${row}`, T1)], inner)), room)
  } else {
    const t = toolView(tool, card.view)
    const given = input !== null && typeof input === "object" ? Object.keys(input) : []
    // What it works on, when the input has it: `''` made up for a Grep with no pattern is not.
    const keys = TARGET_KEYS[tool]
    const found = keys !== undefined && isGiven((input as Input | null)?.[keys[0]!])
    // An input that is not an object (a string, a list) is drawn whole too.
    const bare = input !== null && input !== undefined && (typeof input !== "object" || Array.isArray(input))
    // An ACP target that is only the agent's title says nothing of the
    // input's other keys (`path`, `query`): draw those too.
    const titled = !bare && t.target === str(input, "title") && given.length > 1
    const raw = !bare && given.length > 0 && ("input" in (input as Input) || !t.target || titled)
    // A target the server cut (a long URL).
    const cut = [...t.target].length >= MAX_TARGET && t.target.endsWith("…")
    if ((t.kind === "mcp" || t.kind === "other" || (keys !== undefined && !found) || raw || cut) && (given.length > 0 || bare)) {
      // An MCP or unknown tool, input with none of the keys its view reads
      // (an ACP agent's raw input), or a cut target: all of the input, not a cut line.
      body = fit(jsonRows(input, inner), room)
    } else {
      body = fit(wrapKeep([span(`  ${t.target || tool}`, T0B)], inner), room)
      // Only what it works on is drawn, as one line: any other key, a list
      // (TodoWrite's todos) or a string of several lines shows only in part.
      const value = (k: string) => (input as Input)[k]
      extra = given.some((k) => !keys?.includes(k) || typeof value(k) !== "string" || /[\r\n]/.test(value(k) as string))
    }
  }
  // A character that draws as nothing, or as something else: its page draws it as an escape.
  // A line break the box draws as one, and a tab as spaces, are not.
  const unseen = strings(input).some((s) => hasUnseen(s.replace(/[\n\t]/g, "")))
  // H7 cut the input to send it: what shows is not all of it.
  const cutNote: Line[] = card.cut
    ? wrap([span("[h7 cut] ", ACCB), span("this input was too large to show whole: allowing it asks you to type allow", T2)], inner)
    : []
  const confirm = card.confirm
  // The answer it gives, and for how long: once, or a rule kept for this session, this folder or everywhere.
  const answer: Line | undefined = confirm ? [span("  "), span(confirmLabel(card, confirm), T0B)] : undefined
  const asked: Line[] = confirm
    ? [
        ...wrap([span("Type ", T1), span("allow", ACCB), span(" and press enter to answer, though not all of the input is shown:", T1)], inner),
        ...wrap(answer!, inner),
        [span("❯ ", ACCB), span(confirm.typed, T0B)],
      ]
    : [[span(question, T1)], ...options.map((o, i) => option(i + 1, [span(o.label, T1)], i === choice, dim))]
  const content: Line[] = [[], ...body, ...(cutNote.length > 0 ? [[], ...cutNote] : []), [], ...asked]
  const right = agent ? fromAgent(agent) : [span(tool, T3)]
  const hint = confirm
    ? [span("enter", T2), span(" allow · ", T3), span("esc", T2), span(" back", T3)]
    : [span(`1-${options.length}`, T2), span(" or ", T3), span("↑↓", T2), span(" enter", T3)]
  // Rows the box itself cuts (a long path, the top rows it has no room for): ctrl+o shows them too.
  // Typing allow, ctrl+o still opens the page.
  const seeAll = hidden || capped || extra || unseen || card.cut || drawnSame || clipped(content, 1, body, columns, rows, queue ?? {})
  if (seeAll) hint.push(span(" · ", T3), span("ctrl+o", T2), span(" see all", T3))
  if (!confirm && hidden && !card.cut) hint.push(span(" · ", T3), span("e", T2), span(" edit", T3))
  // Too narrow for all the keys: typing allow, the key that answers; else the one that shows what the box cannot.
  const short = confirm ? [span("enter", T2), span(" allow", T3)] : seeAll ? [span("ctrl+o", T2), span(" see all", T3)] : []
  // Too short for the options and the cut note even with no input shown: those come first.
  const keep = Math.max(1, rows - 2)
  const brief = confirm ? [span("  "), span(confirmShort(card, confirm), T0B)] : undefined
  const shown = content.length - keep > 1 + body.length ? compact(cutNote, asked, choice, keep, inner, brief) : content
  return emberBox([span(title, ACCB)], right, hint, shown, columns, rows, queue, short)
}

/** Text as a diff's rows draw it: tabs as spaces, no carriage returns, trailing spaces or final newline. */
function drawn(text: string): string {
  const t = endSpaces(text.replace(/\t/g, "    ").replace(/\r/g, "")).text
  let end = t.length
  while (end > 0 && t[end - 1] === "\n") end--
  return t.slice(0, end)
}

/** How many tabs, carriage returns and spaces at a line's end `text` has: what a diff's rows do not show. */
const hiddenOf = (text: string) => [text.split("\t").length - 1, text.split("\r").length - 1, endSpaces(text).count].join(" ")

/**
 * `text` without the spaces that end its lines (before a line break of
 * any kind, or the end), and how many there were. One pass: a regex for
 * them looks through the rest of a long run of spaces for each space.
 */
function endSpaces(text: string): { text: string; count: number } {
  let out = ""
  let from = 0
  let count = 0
  // Where the run of spaces before `i` starts, if there is one.
  let run = -1
  for (let i = 0; i <= text.length; i++) {
    const c = text[i]
    if (c === " ") {
      if (run < 0) run = i
      continue
    }
    if (run >= 0 && (c === undefined || c === "\n" || c === "\r" || c === "\u2028" || c === "\u2029")) {
      out += text.slice(from, run)
      count += i - run
      from = i
    }
    run = -1
  }
  return { text: out + text.slice(from), count }
}

/** Every string in `value`, however deep. */
function strings(value: unknown, out: string[] = []): string[] {
  if (typeof value === "string") out.push(value)
  else if (Array.isArray(value)) value.forEach((v) => strings(v, out))
  else if (value !== null && typeof value === "object") Object.values(value).forEach((v) => strings(v, out))
  return out
}

/**
 * The approval box's rows in `keep`, when even with no input shown they
 * do not fit: no blank rows, the cut note and the options first, the
 * question if there is room. Typing `allow` (`answer` is what it gives,
 * where a rule is kept first: clipped, the scope still shows),
 * its own rows say the input is not whole: the cut note goes, and what to
 * type comes before the answer.
 */
function compact(cutNote: Line[], asked: Line[], choice: number, keep: number, inner: number, answer?: Line): Line[] {
  if (answer) {
    if (asked.length <= keep) return asked
    const type = clip([span("Type ", T1), span("allow", ACCB), span(" and press enter to answer:", T1)], inner)
    const prompt = asked.at(-1)!
    if (keep >= 3) return [type, clip(answer, inner), prompt]
    // Two rows: what to type and the answer share one, said short when it is narrow: clipped, the scope still shows.
    const long = [span("Type ", T1), span("allow", ACCB), span(" to answer: ", T1), ...answer.slice(1)]
    const both = width(plain(long)) <= inner ? long : clip([span("allow", ACCB), span(": ", T1), ...answer.slice(1)], inner)
    return keep === 2 ? [both, prompt] : [prompt]
  }
  const [question, ...options] = asked
  if (cutNote.length + options.length + 1 <= keep) return [...cutNote, question!, ...options]
  if (cutNote.length + options.length <= keep) return [...cutNote, ...options]
  const note = cutNote.length > 0 ? [clip([span("[h7 cut] ", ACCB), span("not all of the input is shown", T2)], inner)] : []
  // The options around the chosen one.
  const room = Math.max(1, keep - note.length)
  const start = Math.max(0, Math.min(choice - Math.floor((room - 1) / 2), options.length - room))
  return [...note, ...options.slice(start, start + room)]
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
  const cut = Math.max(0, content.length + (queued(content, rows, queue ?? {}) ? 2 : 0) - Math.max(1, rows - 2))
  return { lines, cursor: cursor ? [cursor[0], cursor[1] - cut] : undefined }
}
