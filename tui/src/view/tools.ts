// How a tool call reads, after Claude Code: a bullet (green when done,
// red when it failed, dim and blinking while it runs), the tool's name in
// bold with what it works on, and a dim summary line under it. An edit's
// diff follows, numbered, on subtle red and green lines.
//
//   ● Update(src/hello.py)
//     └ Updated src/hello.py with 2 additions and 1 removal
//        4 -    print('hello')
//        4 +    name = sys.argv[1] if len(sys.argv) > 1 else 'world'
//        5 +    print(f'hello, {name}')
//
// Cascadia Mono has no ⎿, so the summary hangs off a └.

import { readFileSync } from "node:fs"
import { isAbsolute, join } from "node:path"

import { type Line, type Style, clip, cut, fill, span, wrapHanging } from "./text"

/** Output lines a folded tool shows. */
const OUTPUT_LINES = 3
/** Diff lines a folded edit shows. */
const DIFF_LINES = 12
/** Lines a folded write shows. */
const WRITE_LINES = 5
/** The most lines an unfolded tool shows. */
const EXPANDED_LINES = 200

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

const DIM: Style = { fg: "dim" }
/** Under the bullet: the summary's elbow, then rows lined up after it. */
const ELBOW = "  └ "
const UNDER = "    "
const EXPAND = "(ctrl+o to expand)"

/** Claude Code's name for a tool, and what it works on. */
export function toolTitle(name: string, input: unknown, cwd: string): { name: string; arg: string | undefined } {
  const path = (key: string) => relative(field(input, key), cwd)
  switch (name) {
    case "Bash":
    case "PowerShell":
      return { name, arg: firstLine(field(input, "command")) }
    case "Read":
    case "Write":
      return { name, arg: path("file_path") }
    case "Edit":
    case "MultiEdit":
      return { name: "Update", arg: path("file_path") }
    case "NotebookEdit":
      return { name: "Edit Notebook", arg: path("notebook_path") }
    case "Grep": {
      const where = field(input, "path")
      return { name: "Search", arg: `pattern: "${field(input, "pattern")}"${where ? `, path: "${path("path")}"` : ""}` }
    }
    case "Glob":
      return { name: "Search", arg: `pattern: "${field(input, "pattern")}"` }
    case "WebFetch":
      return { name: "Fetch", arg: field(input, "url") }
    case "WebSearch":
      return { name: "Web Search", arg: `"${field(input, "query")}"` }
    case "Task":
    case "Agent":
      return { name: "Task", arg: field(input, "description") }
    case "Skill":
      return { name: "Skill", arg: field(input, "skill") }
    case "TodoWrite":
      return { name: "Update Todos", arg: undefined }
    default:
      if (name.startsWith("mcp__")) {
        const [server, ...rest] = name.slice(5).split("__")
        return { name: `${server} - ${rest.join("__")} (MCP)`, arg: summary(input) }
      }
      return { name, arg: summary(input) }
  }
}

/** The tool's header: `● Name(arg)`, the bullet coloured by its state. */
function header(tool: Tool, cwd: string, blink: boolean): Line {
  const failed = tool.result?.isError === true
  const busy = running(tool)
  const bullet = failed ? span("● ", { fg: "red" }) : busy ? span(blink ? "  " : "● ", DIM) : span("● ", { fg: "green" })
  const title = toolTitle(tool.name, tool.input, cwd)
  const line: Line = [bullet, span(title.name, { bold: true })]
  if (title.arg !== undefined) line.push(span(`(${cut(title.arg, 160)})`))
  return line
}

/**
 * A tool's rows at `columns`: the header, the summary and what goes under
 * it. `expanded` shows all its output; `blink` hides a running tool's bullet.
 */
export function toolRows(tool: Tool, cwd: string, columns: number, expanded = false, blink = false): Line[] {
  const rows = wrapHanging(header(tool, cwd, blink), columns)
  const body = details(tool, cwd, expanded, columns)
  body.forEach((row, i) => {
    if (row.diff) {
      rows.push([span(UNDER), ...row.line])
      return
    }
    const lead = i === 0 ? ELBOW : UNDER
    rows.push(...wrapHanging([span(lead, DIM), ...row.line], columns))
  })
  return rows
}

type Row = { line: Line; diff?: boolean }

const text = (line: string, style: Style = DIM): Row => ({ line: [span(line, style)] })

function details(tool: Tool, cwd: string, expanded: boolean, columns: number): Row[] {
  const input = (tool.input ?? {}) as Input
  const name = tool.name
  if (name === "TodoWrite") return todos(input)
  if (running(tool)) return [text("Running…")]
  const result = tool.result
  if (!result) return [text("Interrupted", { fg: "red" })]
  const output = stripAnsi(result.output).replace(/\r/g, "").trimEnd()
  const outLines = output ? output.split("\n") : []
  if (result.isError) {
    const first = outLines[0] ?? "failed"
    const rows = [text(`Error: ${cut(first, 200)}`)]
    const rest = outLines.slice(1)
    if (expanded) rows.push(...limit(rest.map((l) => text(l)), EXPANDED_LINES))
    else if (rest.length > 0) rows.push(text(`… +${rest.length} lines ${EXPAND}`))
    return rows
  }
  const path = relative(field(input, "file_path"), cwd)
  const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`
  const room = Math.max(8, columns - UNDER.length)
  switch (name) {
    case "Edit":
    case "MultiEdit": {
      const edits = name === "Edit" ? [input] : Array.isArray(input.edits) ? (input.edits as Input[]) : []
      let added = 0
      let removed = 0
      const diff: Row[] = []
      for (const edit of edits) {
        added += lines(edit.new_string).length
        removed += lines(edit.old_string).length
        const start = startLine(absolute(field(input, "file_path"), cwd), field(edit, "new_string"), output)
        for (const line of diffRows(edit.old_string, edit.new_string, start, room)) diff.push({ line, diff: true })
      }
      const head = text(`Updated ${path} with ${plural(added, "addition")} and ${plural(removed, "removal")}`)
      return [head, ...limitDiff(diff, expanded ? EXPANDED_LINES : DIFF_LINES)]
    }
    case "Write": {
      const content = lines(input.content)
      const head = text(`Wrote ${plural(content.length, "line")} to ${path}`)
      const width = String(content.length).length
      const shown = content.map((l, i) => ({ line: [span(`${String(i + 1).padStart(width)}  `, DIM), span(l)] }))
      return [head, ...limitRows(shown, expanded ? EXPANDED_LINES : WRITE_LINES)]
    }
    case "Read":
      return [text(`Read ${plural(outLines.length, "line")}`), ...(expanded ? limit(outLines.map((l) => text(l)), EXPANDED_LINES) : [])]
    case "Grep":
    case "Glob": {
      const files = name === "Glob" || field(input, "output_mode") !== "content"
      const head = text(`Found ${plural(outLines.length, files ? "file" : "line")}`)
      return [head, ...(expanded ? limit(outLines.map((l) => text(l)), EXPANDED_LINES) : [])]
    }
    default: {
      if (outLines.length === 0) return [text(name === "Bash" || name === "PowerShell" ? "(No output)" : "Done")]
      return limitRows(
        outLines.map((l) => text(l)),
        expanded ? EXPANDED_LINES : OUTPUT_LINES,
      )
    }
  }
}

function todos(input: Input): Row[] {
  const rows: Row[] = []
  for (const todo of Array.isArray(input.todos) ? (input.todos as Input[]) : []) {
    const t = typeof todo.content === "string" ? todo.content : ""
    if (todo.status === "completed") rows.push({ line: [span("■ ", DIM), span(t, { fg: "dim", strike: true })] })
    else if (todo.status === "in_progress") rows.push({ line: [span("□ "), span(t, { bold: true })] })
    else rows.push({ line: [span("□ "), span(t)] })
  }
  return rows.length > 0 ? rows : [text("(no todos)")]
}

/** At most `max` rows, then how many more there were. */
function limit(rows: Row[], max: number): Row[] {
  if (rows.length <= max) return rows
  return [...rows.slice(0, max), text(`… +${rows.length - max} lines`)]
}

/** At most `max` rows, then how many more, and that ctrl+o shows them. */
function limitRows(rows: Row[], max: number): Row[] {
  if (rows.length <= max) return rows
  return [...rows.slice(0, max), text(`… +${rows.length - max} lines ${EXPAND}`)]
}

function limitDiff(rows: Row[], max: number): Row[] {
  if (rows.length <= max) return rows
  return [...rows.slice(0, max), { line: [span(`… +${rows.length - max} lines ${EXPAND}`, DIM)], diff: true }]
}

const lines = (value: unknown): string[] =>
  typeof value === "string" && value.length > 0 ? value.replace(/\r/g, "").replace(/\n$/, "").split("\n") : []

/**
 * A diff as Claude Code draws it: removed lines, then added ones, each
 * numbered from `start`, on a red or green line `columns` wide.
 *
 *    4 -    print('hello')
 *    4 +    print(f'hello, {name}')
 */
export function diffRows(oldText: unknown, newText: unknown, start: number, columns: number): Line[] {
  const removed = lines(oldText)
  const added = lines(newText)
  const width = String(start + Math.max(removed.length, added.length, 1) - 1).length
  const row = (n: number, sign: string, line: string, bg: "added" | "removed"): Line => {
    const style: Style = { bg }
    const body = clip([span(`${String(n).padStart(width)} ${sign} ${line.replace(/\t/g, "    ")}`, style)], columns)
    return fill(body, columns, style)
  }
  return [
    ...removed.map((l, i) => row(start + i, "-", l, "removed")),
    ...added.map((l, i) => row(start + i, "+", l, "added")),
  ]
}

const starts = new Map<string, number>()

/**
 * The line an edit starts on: from the `cat -n` snippet Claude returns
 * after an edit, else where the new text is in the file now, else 1.
 */
export function startLine(path: string, newText: string, output = ""): number {
  const first = newText.replace(/\r/g, "").split("\n")[0] ?? ""
  if (first.trim()) {
    for (const row of output.split("\n")) {
      const m = /^\s*(\d+)[\t→](.*)$/.exec(row)
      if (m && m[2] === first) return Number(m[1])
    }
  }
  if (!path || !newText) return 1
  const key = `${path}\0${newText}`
  const known = starts.get(key)
  if (known !== undefined) return known
  let n = 1
  try {
    const content = readFileSync(path, "utf8").replace(/\r/g, "")
    const at = content.indexOf(newText.replace(/\r/g, ""))
    if (at >= 0) n = content.slice(0, at).split("\n").length
  } catch {
    // No file to look in: start at 1.
  }
  if (starts.size > 200) starts.clear()
  starts.set(key, n)
  return n
}

/** One line saying what a tool call works on (for approvals). */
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
  const t = typeof value === "string" ? value : summaryOf(input)
  return cut(firstLine(t), 100)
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
function firstLine(t: string): string {
  const rows = t.trim().split("\n")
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

/** `path` made absolute against `cwd`. */
export function absolute(path: string, cwd: string): string {
  return !path || isAbsolute(path) || !cwd ? path : join(cwd, path)
}

/** Text without terminal escape sequences. */
export function stripAnsi(t: string): string {
  return t.replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, "").replace(/\x1b\][^\x07\x1b]*(\x07|\x1b\\)/g, "")
}
