// How a tool call reads: one line saying what it did, and a short
// preview under it (a diff, the plan, or the first lines of output).

import { type Line, type Style, cut, span } from "./text"

/** Output lines a command shows under it. */
const OUTPUT_LINES = 4
/** Diff lines an edit shows under it. */
const DIFF_LINES = 6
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

/** The tool's line and its preview, under a `└`. */
export function toolLines(tool: Tool, cwd: string): Line[] {
  const head = header(tool, cwd)
  const failed = tool.result?.isError === true
  const bullet: Style = !tool.result ? { dim: true } : failed ? { fg: "red" } : { fg: "green" }
  const verb = !tool.result && !tool.ended ? head.running : head.done
  const line: Line = [span("• ", bullet), span(verb, { bold: true })]
  if (head.detail) line.push(span(` ${head.detail}`))
  line.push(...counts(tool))
  const lines = [line]
  preview(tool, failed).forEach((row, i) => lines.push([span(i === 0 ? "  └ " : "    ", { dim: true }), ...row]))
  return lines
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

/** `(+12 -3)` after an edit, `(+40)` after a write. */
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
  const out: Line = [span(" ("), span(`+${added}`, { fg: "green" })]
  if (tool.name !== "Write") out.push(span(" "), span(`-${removed}`, { fg: "red" }))
  out.push(span(")"))
  return out
}

const lines = (text: unknown): string[] =>
  typeof text === "string" && text.length > 0 ? text.replace(/\n$/, "").split("\n") : []

function preview(tool: Tool, failed: boolean): Line[] {
  const input = (tool.input ?? {}) as Input
  const rows: Line[] = []
  const diff = (oldText: unknown, newText: unknown) => {
    for (const row of lines(oldText)) rows.push([span(`-${cut(row, PREVIEW_WIDTH)}`, { fg: "red" })])
    for (const row of lines(newText)) rows.push([span(`+${cut(row, PREVIEW_WIDTH)}`, { fg: "green" })])
  }
  if (tool.name === "Edit" && !failed) diff(input.old_string, input.new_string)
  else if (tool.name === "MultiEdit" && !failed) {
    for (const edit of Array.isArray(input.edits) ? (input.edits as Input[]) : []) diff(edit.old_string, edit.new_string)
  } else if (tool.name === "Write" && !failed) diff(undefined, input.content)
  else if (tool.name === "TodoWrite" && !failed) {
    for (const todo of Array.isArray(input.todos) ? (input.todos as Input[]) : []) {
      const text = typeof todo.content === "string" ? todo.content : ""
      if (todo.status === "completed") rows.push([span(`✔ ${text}`, { dim: true, strike: true })])
      else if (todo.status === "in_progress") rows.push([span(`◐ ${text}`, { bold: true })])
      else rows.push([span(`□ ${text}`)])
    }
    return rows
  } else {
    const showsOutput = tool.name === "Bash" || tool.name === "PowerShell"
    if (!tool.result || (!showsOutput && !failed)) return rows
    const output = stripAnsi(tool.result.output).trimEnd()
    const outLines = output ? output.split("\n") : []
    if (outLines.length === 0) return [[span("(no output)", { dim: true })]]
    const style: Style = failed ? { fg: "red" } : { dim: true }
    for (const row of outLines.slice(0, OUTPUT_LINES)) rows.push([span(cut(row.replace(/\r$/, ""), PREVIEW_WIDTH), style)])
    if (outLines.length > OUTPUT_LINES) rows.push([span(`… +${outLines.length - OUTPUT_LINES} lines`, { dim: true })])
    return rows
  }
  if (rows.length > DIFF_LINES) {
    const more = rows.length - DIFF_LINES
    rows.length = DIFF_LINES
    rows.push([span(`… +${more} lines`, { dim: true })])
  }
  return rows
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
