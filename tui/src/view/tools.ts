// How a tool call reads: one line with its state (a spinner while it
// runs, a green check when done, a red cross when it failed), what it did
// in bold, what it worked on, and a short result (`+2 −1`, `6 lines`).
// Under it, in a dim block: an edit's diff, the plan, or a failure's first
// line; expanded, the whole output.

import { type Line, type Span, type Style, cut, span } from "./text"

/** Diff lines an edit shows under it while folded. */
const DIFF_LINES = 6
/** The most lines an expanded tool shows. */
const EXPANDED_LINES = 200
/** Characters of one preview line. */
const PREVIEW_WIDTH = 160

export interface Tool {
  id: string
  name: string
  input: unknown
  /** Output and whether it failed, once it finished. */
  result?: { output: string; isError: boolean }
  /** The turn ended without a result. */
  ended: boolean
}

type Input = Record<string, unknown>

const field = (input: unknown, key: string): string => {
  const value = (input as Input | null)?.[key]
  return typeof value === "string" ? value : ""
}

/** True while the tool runs. */
export const running = (tool: Tool) => !tool.result && !tool.ended

/**
 * The tool's line and the block under it; `expanded` shows all of its
 * output, `spinner` is the running tool's icon.
 */
export function toolLines(tool: Tool, cwd: string, expanded = false, spinner = "•"): Line[] {
  const head = header(tool, cwd)
  const failed = tool.result?.isError === true
  const busy = running(tool)
  const icon = failed ? span("✗", { fg: "red" }) : busy ? span(spinner, { fg: "magenta" }) : span("✓", { fg: "green" })
  const line: Line = [icon, span(" "), span(busy ? head.running : head.done, { bold: true, fg: "fg" })]
  if (head.detail) line.push(span(` ${head.detail}`, { fg: "muted" }))
  line.push(...counts(tool), ...outcome(tool))
  const lines = [line]
  for (const row of preview(tool, failed, expanded)) lines.push([span("  "), span("│ ", { fg: "border" }), ...row])
  return lines
}

/** What a running tool does, for the working line: `Running cargo test`. */
export function toolActivity(tool: Tool, cwd: string): string {
  const head = header(tool, cwd)
  return cut(head.detail ? `${head.running} ${head.detail}` : head.running, 60)
}

function header(tool: Tool, cwd: string): { done: string; running: string; detail: string } {
  const input = tool.input
  const path = (key: string) => relative(field(input, key), cwd)
  let [done, running, detail]: [string, string, string] = ["Used", "Using", ""]
  switch (tool.name) {
    case "Bash":
    case "PowerShell":
      ;[done, running, detail] = ["Ran", "Running", firstLine(field(input, "command"))]
      break
    case "Read":
      ;[done, running, detail] = ["Read", "Reading", path("file_path")]
      break
    case "Write":
      ;[done, running, detail] = ["Wrote", "Writing", path("file_path")]
      break
    case "Edit":
    case "MultiEdit":
      ;[done, running, detail] = ["Edited", "Editing", path("file_path")]
      break
    case "NotebookEdit":
      ;[done, running, detail] = ["Edited", "Editing", path("notebook_path")]
      break
    case "Grep":
    case "Glob": {
      let d = field(input, "pattern")
      if (field(input, "path")) d = `${d} in ${path("path")}`
      ;[done, running, detail] = ["Searched", "Searching", d]
      break
    }
    case "WebFetch":
      ;[done, running, detail] = ["Fetched", "Fetching", field(input, "url")]
      break
    case "WebSearch":
      ;[done, running, detail] = ["Searched the web for", "Searching the web for", field(input, "query")]
      break
    case "Task":
    case "Agent":
      ;[done, running, detail] = ["Ran agent", "Running agent", field(input, "description")]
      break
    case "Skill":
      ;[done, running, detail] = ["Used skill", "Using skill", field(input, "skill")]
      break
    case "TodoWrite":
      ;[done, running, detail] = ["Updated the plan", "Updating the plan", ""]
      break
    default:
      if (tool.name.startsWith("mcp__")) {
        ;[done, running, detail] = ["Called", "Calling", tool.name.slice(5).replace("__", ".")]
      } else {
        detail = `${tool.name} ${summary(input)}`
      }
  }
  return { done, running, detail: cut(detail.trim(), 120) }
}

const lineCount = (text: unknown) => (typeof text === "string" && text.length > 0 ? text.replace(/\n$/, "").split("\n").length : 0)

/** `  +12 −3` after an edit, `  +40` after a write. */
function counts(tool: Tool): Line {
  const input = (tool.input ?? {}) as Input
  let added = 0
  let removed = 0
  if (tool.name === "Edit") {
    added = lineCount(input.new_string)
    removed = lineCount(input.old_string)
  } else if (tool.name === "MultiEdit") {
    for (const edit of Array.isArray(input.edits) ? (input.edits as Input[]) : []) {
      added += lineCount(edit.new_string)
      removed += lineCount(edit.old_string)
    }
  } else if (tool.name === "Write") {
    added = lineCount(input.content)
  } else {
    return []
  }
  const out: Line = [span("  "), span(`+${added}`, { fg: "green" })]
  if (tool.name !== "Write") out.push(span(" "), span(`−${removed}`, { fg: "red" }))
  return out
}

/** A finished tool's result in a few words: ` · 6 lines`. */
function outcome(tool: Tool): Span[] {
  if (!tool.result || tool.result.isError) return []
  const n = lines(stripAnsi(tool.result.output).replace(/\r/g, "").trimEnd()).length
  const plural = (word: string) => `${n} ${word}${n === 1 ? "" : "s"}`
  let text: string | undefined
  if (tool.name === "Read") text = plural("line")
  else if (tool.name === "Grep" || tool.name === "Glob") text = plural("result")
  else if ((tool.name === "Bash" || tool.name === "PowerShell") && n > 0) text = plural("line")
  return text ? [span(` · ${text}`, { fg: "dim" })] : []
}

const lines = (text: unknown): string[] =>
  typeof text === "string" && text.length > 0 ? text.replace(/\n$/, "").split("\n") : []

function preview(tool: Tool, failed: boolean, expanded: boolean): Line[] {
  const input = (tool.input ?? {}) as Input
  const rows: Line[] = []
  const diff = (oldText: unknown, newText: unknown) => {
    for (const row of lines(oldText)) rows.push([span(`- ${cut(row, PREVIEW_WIDTH)}`, { fg: "red" })])
    for (const row of lines(newText)) rows.push([span(`+ ${cut(row, PREVIEW_WIDTH)}`, { fg: "green" })])
  }
  if (tool.name === "Edit" && !failed) diff(input.old_string, input.new_string)
  else if (tool.name === "MultiEdit" && !failed) {
    for (const edit of Array.isArray(input.edits) ? (input.edits as Input[]) : []) diff(edit.old_string, edit.new_string)
  } else if (tool.name === "Write" && !failed) {
    if (!expanded) return []
    diff(undefined, input.content)
  } else if (tool.name === "TodoWrite" && !failed) {
    for (const todo of Array.isArray(input.todos) ? (input.todos as Input[]) : []) {
      const text = typeof todo.content === "string" ? todo.content : ""
      if (todo.status === "completed") rows.push([span(`✓ ${text}`, { fg: "dim", strike: true })])
      else if (todo.status === "in_progress") rows.push([span(`› ${text}`, { bold: true, fg: "fg" })])
      else rows.push([span(`• ${text}`, { fg: "muted" })])
    }
    return rows
  } else {
    if (!tool.result) return rows
    const output = stripAnsi(tool.result.output).replace(/\r/g, "").trimEnd()
    const outLines = output ? output.split("\n") : []
    const style: Style = failed ? { fg: "red" } : { fg: "dim" }
    if (expanded) {
      if (outLines.length === 0) return [[span("(no output)", { fg: "dim" })]]
      return limit(outLines.map((row) => [span(row, style)]), EXPANDED_LINES)
    }
    if (!failed || outLines.length === 0) return []
    const more = outLines.length > 1 ? [span(` … +${outLines.length - 1} lines`, { fg: "dim" })] : []
    return [[span(cut(outLines[0]!, PREVIEW_WIDTH), style), ...more]]
  }
  return limit(rows, expanded ? EXPANDED_LINES : DIFF_LINES)
}

/** At most `max` rows, then how many more there were. */
function limit(rows: Line[], max: number): Line[] {
  if (rows.length <= max) return rows
  const more = rows.length - max
  return [...rows.slice(0, max), [span(`… +${more} lines`, { fg: "dim" })]]
}

/** One line saying what a tool call works on (for approval cards). */
export function toolSummary(name: string, input: unknown): string {
  const key: Record<string, string> = {
    Bash: "command",
    PowerShell: "command",
    Read: "file_path",
    Write: "file_path",
    Edit: "file_path",
    MultiEdit: "file_path",
    NotebookEdit: "file_path",
    Grep: "pattern",
    Glob: "pattern",
    WebFetch: "url",
    WebSearch: "query",
    Task: "description",
    Agent: "description",
    Skill: "skill",
  }
  const k = key[name]
  const value = k ? (input as Input | null)?.[k] : undefined
  const text = typeof value === "string" ? value : summaryOf(input)
  return cut(firstLine(text), 100)
}

function summary(input: unknown): string {
  return cut(firstLine(summaryOf(input)), 100)
}

function summaryOf(input: unknown): string {
  if (input === null || input === undefined) return ""
  if (typeof input === "object" && !Array.isArray(input) && Object.keys(input).length === 0) return ""
  return JSON.stringify(input)
}

/** The first line, with `…` when there were more. */
function firstLine(text: string): string {
  const rows = text.trim().split("\n")
  return rows.length > 1 ? `${rows[0]} …` : (rows[0] ?? "")
}

/** `path` relative to `cwd` when it is inside it. */
export function relative(path: string, cwd: string): string {
  if (!cwd) return path
  const base = cwd.replace(/[\\/]+$/, "")
  if (path.toLowerCase().startsWith(base.toLowerCase())) {
    const rest = path.slice(base.length)
    if (rest.startsWith("/") || rest.startsWith("\\")) return rest.slice(1)
  }
  return path
}

/** Text without terminal escape sequences. */
export function stripAnsi(text: string): string {
  return text.replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, "").replace(/\x1b\][^\x07\x1b]*(\x07|\x1b\\)/g, "")
}
