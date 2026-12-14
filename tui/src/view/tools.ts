// How a tool call reads, H7's way: one line, a marker, a lowercase verb
// (dim, fixed-width so targets line up), what it works on, and a dim
// detail. While it runs an accent spinner takes the marker's place; a
// failure has a red `×` and the error, dim. What it showed (a diff, a
// file, output) sits indented under it, numbered, a diff on subtle red
// and green lines.
//
//   ▸ read    hello.py · 6 lines
//   ▸ edit    hello.py  +2 −1
//       4 -     print('hello')
//       4 +     name = sys.argv[1] if len(sys.argv) > 1 else 'world'
//   ▸ run     python hello.py Ada · 1 line
//       hello, Ada
//   × run     cargo test · exit 101
//
// Cascadia Mono has no ✗, so a failure is a `×`.

import { readFileSync } from "node:fs"
import { isAbsolute, join } from "node:path"

import { type Line, type Style, clip, cut, cutTo, fill, plain, span, width, wrapHanging } from "./text"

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
/** The marker of a finished tool and of a thought. */
export const MARKER = "▸"
/** A failed tool's marker: Cascadia Mono has no ✗. */
export const FAILED = "×"
/** Verbs are padded to this many columns, so targets line up. */
export const VERB_WIDTH = 6
/** What goes under a tool is indented by this much past its marker. */
const UNDER = "    "
const EXPAND = "ctrl+o to expand"

/** H7's verb for a tool, and what it works on. */
export function toolVerb(name: string, input: unknown, cwd: string): { verb: string; target: string } {
  const path = (key: string) => relative(field(input, key), cwd)
  switch (name) {
    case "Bash":
    case "PowerShell":
      return { verb: "run", target: firstLine(field(input, "command")) }
    case "Read":
      return { verb: "read", target: path("file_path") }
    case "Write":
      return { verb: "write", target: path("file_path") }
    case "Edit":
    case "MultiEdit":
      return { verb: "edit", target: path("file_path") }
    case "NotebookEdit":
      return { verb: "edit", target: path("notebook_path") }
    case "Grep": {
      const where = field(input, "path")
      return { verb: "search", target: `"${field(input, "pattern")}"${where ? ` in ${path("path")}` : ""}` }
    }
    case "Glob":
      return { verb: "search", target: field(input, "pattern") }
    case "WebFetch":
      return { verb: "fetch", target: field(input, "url") }
    case "WebSearch":
      return { verb: "search", target: `"${field(input, "query")}" on the web` }
    case "Task":
    case "Agent":
      return { verb: "task", target: field(input, "description") }
    case "Skill":
      return { verb: "skill", target: field(input, "skill") }
    case "TodoWrite":
      return { verb: "todos", target: "" }
    default:
      if (name.startsWith("mcp__")) {
        const [server, ...rest] = name.slice(5).split("__")
        return { verb: `${server}:${rest.join("__")}`.toLowerCase(), target: summary(input) }
      }
      return { verb: name.toLowerCase(), target: summary(input) }
  }
}

/** `verb` dim and padded, so the targets of short verbs line up. */
export function verbSpan(verb: string): Line {
  return [span(verb.padEnd(VERB_WIDTH), DIM), span(" ")]
}

type Row = { line: Line; diff?: boolean }

/**
 * A tool's rows at `columns` (the chat's text column on): its line and what
 * goes under it. `expanded` shows all its output; `spinner` is the frame a
 * running tool shows in its marker's place.
 */
export function toolRows(tool: Tool, cwd: string, columns: number, expanded = false, spinner = MARKER): Line[] {
  const failed = tool.result?.isError === true
  const busy = running(tool)
  const marker = failed ? span(`${FAILED} `, { fg: "red" }) : busy ? span(`${spinner} `, { fg: "accent" }) : span(`${MARKER} `, DIM)
  const { verb, target } = toolVerb(tool.name, tool.input, cwd)
  const { detail, under } = details(tool, cwd, expanded, Math.max(8, columns - UNDER.length))
  const head: Line = [marker, ...verbSpan(verb)]
  const used = width(plain(head))
  const after = detail.length > 0 ? [span(detail[0]!.text.startsWith(" ") ? "" : " · ", DIM), ...detail] : []
  const room = Math.max(4, columns - used - width(plain(after)))
  if (target) head.push(span(cutTo(target, room)))
  const rows: Line[] = [clip([...head, ...after], columns)]
  for (const row of under) {
    if (row.diff) rows.push([span(UNDER), ...row.line])
    else rows.push(...wrapHanging([span(UNDER), ...row.line], columns))
  }
  return rows
}

const text = (line: string, style: Style = DIM): Row => ({ line: [span(line, style)] })
const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`

/** The dim detail after the target, and the rows under the tool's line. */
function details(tool: Tool, cwd: string, expanded: boolean, room: number): { detail: Line; under: Row[] } {
  const input = (tool.input ?? {}) as Input
  const name = tool.name
  if (name === "TodoWrite") return { detail: [], under: todos(input) }
  if (running(tool)) return { detail: [], under: [] }
  const result = tool.result
  if (!result) return { detail: [span("interrupted", DIM)], under: [] }
  const output = stripAnsi(result.output).replace(/\r/g, "").trimEnd()
  const outLines = output ? output.split("\n") : []
  if (result.isError) {
    const first = outLines[0] ?? "failed"
    const rest = outLines.slice(1).map((l) => text(l))
    return { detail: [span(cutTo(first, 200), DIM)], under: expanded ? limit(rest, EXPANDED_LINES) : more(rest.length) }
  }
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
      const detail = [span("  "), span(`+${added}`, { fg: "green" }), span(" "), span(`−${removed}`, { fg: "red" })]
      return { detail, under: limitRows(diff, expanded ? EXPANDED_LINES : DIFF_LINES) }
    }
    case "Write": {
      const content = lines(input.content)
      return { detail: [span(plural(content.length, "line"), DIM)], under: limitRows(numbered(content), expanded ? EXPANDED_LINES : WRITE_LINES) }
    }
    case "Read": {
      const shown = expanded ? limit(numbered(outLines.map((l) => l.replace(/^\s*\d+[\t→]/, ""))), EXPANDED_LINES) : []
      return { detail: [span(plural(outLines.length, "line"), DIM)], under: shown }
    }
    case "Grep":
    case "Glob": {
      const files = name === "Glob" || field(input, "output_mode") !== "content"
      const shown = expanded ? limit(outLines.map((l) => text(l)), EXPANDED_LINES) : []
      return { detail: [span(plural(outLines.length, files ? "file" : "line"), DIM)], under: shown }
    }
    default: {
      const bash = name === "Bash" || name === "PowerShell"
      if (outLines.length === 0) return { detail: [span(bash ? "no output" : "done", DIM)], under: [] }
      const detail = bash ? [span(plural(outLines.length, "line"), DIM)] : []
      return { detail, under: limitRows(outLines.map((l) => text(l)), expanded ? EXPANDED_LINES : OUTPUT_LINES) }
    }
  }
}

/** Rows numbered from 1, the numbers dim. */
function numbered(rows: string[]): Row[] {
  const w = String(rows.length).length
  return rows.map((l, i) => ({ line: [span(`${String(i + 1).padStart(w)}  `, DIM), span(l)] }))
}

function todos(input: Input): Row[] {
  const rows: Row[] = []
  for (const todo of Array.isArray(input.todos) ? (input.todos as Input[]) : []) {
    const t = typeof todo.content === "string" ? todo.content : ""
    if (todo.status === "completed") rows.push({ line: [span("✓ ", { fg: "green" }), span(t, { fg: "dim", strike: true })] })
    else if (todo.status === "in_progress") rows.push({ line: [span("□ ", { fg: "accent" }), span(t, { bold: true })] })
    else rows.push({ line: [span("□ ", DIM), span(t)] })
  }
  return rows.length > 0 ? rows : [text("(no todos)")]
}

/** `… +N lines · ctrl+o to expand`, when there are more. */
function more(n: number): Row[] {
  return n > 0 ? [text(`… +${plural(n, "line")} · ${EXPAND}`)] : []
}

/** At most `max` rows, then how many more there were. */
function limit(rows: Row[], max: number): Row[] {
  if (rows.length <= max) return rows
  return [...rows.slice(0, max), text(`… +${plural(rows.length - max, "line")}`)]
}

/** At most `max` rows, then how many more, and that ctrl+o shows them. */
function limitRows(rows: Row[], max: number): Row[] {
  if (rows.length <= max) return rows
  return [...rows.slice(0, max), ...more(rows.length - max)]
}

const lines = (value: unknown): string[] =>
  typeof value === "string" && value.length > 0 ? value.replace(/\r/g, "").replace(/\n$/, "").split("\n") : []

/**
 * A diff: removed lines, then added ones, each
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
    const mark: Style = { bg, fg: bg === "added" ? "green" : "red" }
    const body = clip(
      [span(String(n).padStart(width), { bg, fg: "dim" }), span(` ${sign} `, mark), span(line.replace(/\t/g, "    "), style)],
      columns,
    )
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

/** One line saying what a tool call works on. */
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
