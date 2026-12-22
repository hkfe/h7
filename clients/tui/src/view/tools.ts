// How a tool call reads: one line, a dot in the colour of what it does,
// the verb, what it works on, and on the right what came of it, with a
// row of leaders between. While it runs a spinner takes the dot's place,
// the right says for how long, and the command's last three lines of
// output scroll under it. A failure is one red line. A small edit shows
// its diff under it; anything else it showed opens with a click or
// Alt+O (`▸` says it opens, `−` that it is open).
//
//  ● Read hello.py ……………………………………………………………………………………………… 6 lines  ▸
//  ● Edit hello.py ……………………………………………………………………………………………… +2 −1
//    │   5 -      print('hello')
//    │   5 +      name = sys.argv[1] if len(sys.argv) > 1 else 'world'
//  ⠸ Run cargo test                                                     0.4s
//    │    Compiling hello v0.1.0
//  × Run cargo test ……………………………………………………… exit 101 · 1 failed, 13 passed  ▸

import { readFileSync } from "node:fs"
import { isAbsolute, join } from "node:path"

import { type Line, type Style, append, clip, cut, cutTo, fill, plain, span, width, wrap } from "./text"

/** The most lines an open tool shows; the pager shows all of them. */
const OPEN_LINES = 200
/** What the row under a cut tool says opens the pager. */
export const SEE_ALL = "click to see all"
/** The style of that row's spans: a click on any of its screen rows, however wrapped, opens the pager. */
const SEE_ALL_STYLE: Style = { fg: "t2", action: "see-all" }
/** True for a screen row of the row under a cut tool. */
export const seesAll = (row: Line) => row.some((s) => s.style?.action === "see-all")

/** Who cut the text a row stands for: H7, or the CLI before it. */
export type Mark = "h7" | "upstream"

/** The sizes, in bytes, the server cuts a long text to: its `KEEP`, then harder (events.rs). */
const KEEPS = [64 * 1024, 4 * 1024, 256]
export const CUT_NOTE = /\n\[(\d+) more bytes cut\]$/

/**
 * True when `text` is a string the server cut: its start, cut where the
 * server cuts (back to a character's start), then its note. Text that only
 * ends in a note like it is not.
 */
export function serverCut(text: unknown): boolean {
  if (typeof text !== "string") return false
  const note = CUT_NOTE.exec(text)
  if (!note || Number(note[1]) === 0) return false
  const kept = new TextEncoder().encode(text.slice(0, note.index)).length
  // Cut back to a character's start, and only where the whole was longer.
  return KEEPS.some((keep) => kept <= keep && kept > keep - 4 && kept + Number(note[1]) > keep)
}

/** A row that says text was cut, and by whom; undefined for any other row. */
export function markOf(line: string): Mark | undefined {
  const t = line.trim()
  // The server's cut: the whole row, as it ends a string it cut. The
  // TUI's own rows carry their mark; nothing else can pose as H7's.
  if (/^\[\d+ more bytes cut\]$/.test(t)) return "h7"
  if (/^\(Results are truncated\b/.test(t)) return "upstream"
  // The whole row, as the CLI writes it (`... [123 lines truncated] ...`): not a line that quotes it.
  if (/^(?:\.\.\.\s*)?\[\d+ (?:more )?(?:lines?|characters?|chars|bytes) truncated\](?:\s*\.\.\.)?$/i.test(t)) return "upstream"
  if (/^<response clipped>/.test(t) || /^\[?Output (?:was )?truncated\b/i.test(t)) return "upstream"
  return undefined
}

/** A row of output, `[cut upstream]` first where the CLI says it cut it. */
function outputRow(text: string, style: Style = T2): Line {
  return markOf(text) === "upstream" ? [span("[cut upstream] ", { fg: "t2", bold: true }), span(text, T3)] : [span(text, style)]
}
/** Diffs up to this many lines show under an edit without opening it. */
export const INLINE_DIFF = 8
/** Lines of a running command's output that show under it. */
const LIVE_LINES = 3

export interface Tool {
  id: string
  name: string
  input: unknown
  /** Output and whether it failed, once it finished. */
  result?: { output: string; isError: boolean }
  /** The turn ended without a result. */
  ended: boolean
  /** When it started and finished, when seen live. */
  started?: number
  finished?: number
  /** Output while it runs, line by line: the last 20 lines. */
  live?: string[]
  /** How many times output came. */
  outputs?: number
  /** How many earlier lines of `live` were not kept. */
  liveCut?: number
  /** Which lines of `live` are the server's note that it cut the output there. */
  liveNotes?: boolean[]
  /** The last line of `live` has not ended yet: more of it may come. */
  liveOpen?: boolean
  /** The open line ended on a lone \r: the next text takes its place. */
  liveBack?: boolean
  /** An ask about it came cut, so its revised input is not known here: `input` may be an earlier draft. */
  draft?: boolean
  /** An Edit's or MultiEdit's first line, per edit: found once, when its result came. */
  starts?: (number | undefined)[]
}

type Input = Record<string, unknown>

const field = (input: unknown, key: string): string => {
  const value = (input as Input | null)?.[key]
  return typeof value === "string" ? value : ""
}

/** True while the tool runs. */
export const running = (tool: Tool) => !tool.result && !tool.ended

const T1: Style = { fg: "t1" }
const T2: Style = { fg: "t2" }
const T3: Style = { fg: "t3" }
const T4: Style = { fg: "t4" }
const ERR: Style = { fg: "err" }
/** A tool's verb and target: a step dimmer than the answer's text, so the answer stands out. */
const TOOL_VERB: Style = { fg: "tool_text", bold: true }
const TOOL_TARGET: Style = { fg: "tool_text" }
const RAIL = "│ "

/** What a tool does, for its colour. */
export type ToolKind = "look" | "edit" | "create" | "run" | "web" | "mcp" | "agent" | "plan"

/** 0.4s, 12s, 1:05. */
export function dur(ms: number): string {
  const s = Math.max(0, ms) / 1000
  if (s < 10) return `${s.toFixed(1)}s`
  if (s < 60) return `${Math.floor(s)}s`
  return `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`
}

/** The tool's verb, what it works on, and its kind. */
export function toolVerb(name: string, input: unknown, cwd: string): { verb: string; target: string; kind: ToolKind } {
  const path = (key: string) => relative(field(input, key), cwd)
  switch (name) {
    case "Bash":
    case "PowerShell":
      return { verb: "Run", target: firstLine(field(input, "command")), kind: "run" }
    case "Read":
      return { verb: "Read", target: path("file_path"), kind: "look" }
    case "Write":
      return { verb: "Write", target: path("file_path"), kind: "create" }
    case "Edit":
    case "MultiEdit":
      return { verb: "Edit", target: path("file_path"), kind: "edit" }
    case "NotebookEdit":
      return { verb: "Edit", target: path("notebook_path"), kind: "edit" }
    case "Grep": {
      const where = field(input, "path")
      return { verb: "Search", target: `'${field(input, "pattern")}'${where ? ` in ${path("path")}` : ""}`, kind: "look" }
    }
    case "Glob":
      return { verb: "Search", target: field(input, "pattern"), kind: "look" }
    case "WebFetch":
      return { verb: "Fetch", target: field(input, "url"), kind: "web" }
    case "WebSearch":
      return { verb: "Search", target: `'${field(input, "query")}' on the web`, kind: "web" }
    case "Task":
    case "Agent":
      return { verb: "Task", target: field(input, "description"), kind: "agent" }
    case "Skill":
      return { verb: "Skill", target: field(input, "skill"), kind: "agent" }
    case "TodoWrite":
      return { verb: "Todos", target: todoCount(input), kind: "plan" }
    case "AskUserQuestion":
      return { verb: "Asked", target: firstQuestion(input), kind: "plan" }
    default:
      if (name.startsWith("mcp__")) {
        const [server, ...rest] = name.slice(5).split("__")
        return { verb: `${server}:${rest.join("__")}`, target: summary(input), kind: "mcp" }
      }
      return { verb: name, target: summary(input), kind: "mcp" }
  }
}

function todoCount(input: unknown): string {
  const todos = (input as Input | null)?.todos
  if (!Array.isArray(todos)) return ""
  const done = todos.filter((t) => (t as Input)?.status === "completed").length
  return `${done}/${todos.length} done`
}

function firstQuestion(input: unknown): string {
  const questions = (input as Input | null)?.questions
  const first = Array.isArray(questions) ? (questions[0] as Input | undefined) : undefined
  return typeof first?.question === "string" ? first.question : ""
}

/** What came of a tool, and the rows that open under it. */
export interface Outcome {
  /** On the right of its line. */
  right: Line
  /** After it: how long a command took. */
  time?: Line
  /** Rows always shown under it: a small diff. */
  shown: Line[]
  /** Rows shown when it is open. */
  open: Line[]
}

const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`

const lines = (value: unknown): string[] =>
  typeof value === "string" && value.length > 0 ? value.replace(/\r/g, "").replace(/\n$/, "").split("\n") : []

/** `14 passed` from test output, with the failures first. */
function testCount(output: string): Line | undefined {
  const all = (re: RegExp, text: string) => [...text.matchAll(re)].map((m) => Number(m[1]))
  let passed: string | undefined
  let failed: string | undefined
  // cargo prints a `test result:` per test binary (and the doc-tests): they add up.
  const results = output.split("\n").filter((l) => /^\s*test result:/.test(l)).join("\n")
  if (results) {
    const sum = (re: RegExp) => {
      const found = all(re, results)
      return found.length > 0 ? String(found.reduce((a, b) => a + b, 0)) : undefined
    }
    passed = sum(/(\d+) passed/g)
    failed = sum(/(\d+) failed/g)
  } else {
    // Other runners print one summary: the last count, but a failure anywhere shows.
    passed = all(/(\d+) passed/g, output).pop()?.toString()
    const fails = all(/(\d+) failed/g, output)
    const last = fails[fails.length - 1]
    failed = last !== undefined && last > 0 ? String(last) : fails.some((n) => n > 0) ? String(fails.reduce((a, b) => Math.max(a, b), 0)) : last?.toString()
  }
  if (failed && Number(failed) > 0) return [span(`${failed} failed${passed ? `, ${passed} passed` : ""}`, ERR)]
  if (passed) return [span(`${passed} passed`, { fg: "ok" })]
  return undefined
}

/**
 * A Read or Grep result without what the CLI adds to it: its
 * `<system-reminder>` blocks, Grep's `Found N files` header and count
 * footer, and its `(Results are truncated…)` line. `found` is the CLI's
 * own count, when it said one; `cut` the line that says the CLI cut it.
 */
export function cliOutput(output: string): { lines: string[]; found?: number; cut?: string } {
  const text = output.replace(/<system-reminder>[\s\S]*?<\/system-reminder>/g, "").replace(/^\n+/, "").trimEnd()
  let found: number | undefined
  let cut: string | undefined
  const lines = (text ? text.split("\n") : []).filter((line, i) => {
    // Only the first line is the CLI's header: a later one is a hit.
    const header = i === 0 ? /^Found (\d+) (?:files?|lines?|matches?)\b/.exec(line.trim()) : null
    if (header) {
      found ??= Number(header[1])
      return false
    }
    if (/^\(Results are truncated/.test(line.trim())) {
      cut ??= line.trim()
      return false
    }
    return !/^Found \d+ total occurrences? across \d+ files?\.?$/.test(line.trim())
  })
  while (lines.length > 0 && lines[lines.length - 1]!.trim() === "") lines.pop()
  return cut === undefined ? { lines, found } : { lines, found, cut }
}

/**
 * At most `OPEN_LINES` of `items` drawn, from the start (or the end), and
 * a row that says how many more H7 left out and how to see them. Only
 * what shows is drawn: a 300,000-line output draws 200.
 */
function capped<T>(items: T[], draw: (item: T, i: number) => Line, fromEnd = false): Line[] {
  if (items.length <= OPEN_LINES) return items.map(draw)
  const more: Line = [span("[h7 cut] ", { ...SEE_ALL_STYLE, fg: "accent", bold: true }), span(`${items.length - OPEN_LINES} more lines · `, { ...SEE_ALL_STYLE, fg: "t3" }), span(SEE_ALL, SEE_ALL_STYLE)]
  const skip = items.length - OPEN_LINES
  return fromEnd ? [more, ...items.slice(skip).map((item, i) => draw(item, skip + i))] : [...items.slice(0, OPEN_LINES).map(draw), more]
}

/** The CLI's own note that it cut a result, as a marked row. */
const upstreamRow = (cut: string | undefined): Line[] => (cut ? [outputRow(cut)] : [])

/** What came of a finished tool. */
export function outcome(tool: Tool, cwd: string, columns: number): Outcome {
  const input = (tool.input ?? {}) as Input
  const name = tool.name
  const result = tool.result
  const took = tool.started !== undefined && tool.finished !== undefined ? tool.finished - tool.started : undefined
  if (!result) return { right: [span("interrupted", T3)], shown: [], open: [] }
  const output = stripAnsi(result.output).replace(/\r/g, "").trimEnd()
  const outLines = output ? output.split("\n") : []
  const text = (rows: string[]) => capped(rows, (l) => outputRow(l))
  if (result.isError) {
    const code = /exit code (\d+)/i.exec(output)?.[1]
    const count = testCount(output)
    const first = outLines.find((l) => l.trim() && !/^exit code \d+$/i.test(l.trim())) ?? "failed"
    const right: Line = code
      ? [span(`exit ${code}`, ERR), ...(count ? [span(" · ", ERR), span(plain(count), ERR)] : [])]
      : [span(cutTo(first.trim(), 48), ERR)]
    return { right, shown: [], open: capped(outLines, (l) => outputRow(l), true) }
  }
  switch (name) {
    case "Edit":
    case "MultiEdit": {
      const edits = name === "Edit" ? [input] : Array.isArray(input.edits) ? (input.edits as Input[]) : []
      let added = 0
      let removed = 0
      const diff: Line[] = []
      for (const [i, edit] of edits.entries()) {
        added += lines(edit.new_string).length
        removed += lines(edit.old_string).length
        // Never a file read while drawing: the start found when the result came, else the output's.
        const start = tool.starts?.[i] ?? startLine("", field(edit, "new_string"), output)
        append(diff, diffRows(edit.old_string, edit.new_string, start, columns))
      }
      const right: Line = [span(`+${added}`, { fg: "add_fg" }), span(" ", T1), span(`−${removed}`, { fg: "del_fg" })]
      if (name === "Edit" && input.replace_all === true) right.push(span(" · ", T4), span("replace all", T2))
      return diff.length <= INLINE_DIFF ? { right, shown: diff, open: [] } : { right, shown: [], open: capped(diff, (l) => l) }
    }
    case "Write": {
      const content = lines(input.content)
      return { right: [span(plural(content.length, "line"), T2)], shown: [], open: numbered(content) }
    }
    case "Read": {
      const { lines: read, cut } = cliOutput(output)
      return {
        right: [span(plural(read.length, "line"), T2)],
        shown: [],
        open: [...fileRows(read), ...upstreamRow(cut)],
      }
    }
    case "Grep":
    case "Glob": {
      const { lines: hits, found, cut } = cliOutput(output)
      if (hits.length === 0 || /^no (files|matches) found/i.test(output.trim())) return { right: [span("0 hits", T2)], shown: [], open: [] }
      const files = name === "Glob" || field(input, "output_mode") !== "content"
      return { right: [span(plural(found ?? hits.length, files ? "file" : "hit"), T2)], shown: [], open: [...text(hits), ...upstreamRow(cut)] }
    }
    case "TodoWrite":
      return { right: [], shown: [], open: [] }
    case "Task":
    case "Agent": {
      // How long it took and what it spent, from the CLI's `<usage>`
      // block; the answer, without the CLI's tags, when it opens.
      const task = taskResult(output)
      const said: string[] = []
      if (task.ms !== undefined) said.push(dur(task.ms))
      if (task.tokens !== undefined) said.push(`${tokens(task.tokens)} tokens`)
      const first = task.text.split("\n").find((l) => l.trim())?.trim() ?? ""
      const right: Line = said.length > 0 ? [span(said.join(" · "), T2)] : [span(first ? cutTo(first, 40) : "done", first ? T2 : T3)]
      return { right, shown: [], open: text(task.text ? task.text.split("\n") : []) }
    }
    default: {
      const bash = name === "Bash" || name === "PowerShell"
      const time: Line = took !== undefined ? [span(" · ", T4), span(dur(took), T3)] : []
      if (outLines.length === 0) return { right: [span(bash ? "no output" : "done", T3)], time, shown: [], open: [] }
      const last = outLines.filter((l) => l.trim()).pop() ?? ""
      const said: Line = (bash && testCount(output)) || [span(cutTo(last.trim(), 40), T2)]
      return { right: said, time, shown: [], open: text(outLines) }
    }
  }
}

/**
 * A Read's rows with the line numbers the CLI gave them (`   N\t` or
 * `N→`), so a read from an offset shows the file's own numbers; a row
 * without one follows on from the row before.
 */
function fileRows(rows: string[]): Line[] {
  // Only the rows that show are parsed: a number follows from the rows before it.
  let n = 0
  let w = 1
  const parsed = rows.slice(0, OPEN_LINES).map((l) => {
    const m = /^\s*(\d+)[\t→]/.exec(l)
    n = m ? Number(m[1]) : n + 1
    w = Math.max(w, String(n).length)
    return { n, text: m ? l.slice(m[0].length) : l }
  })
  return capped(rows, (_, i) => [span(`${String(parsed[i]!.n).padStart(w)}  `, { fg: "lnum" }), span(parsed[i]!.text, T2)])
}

/** Rows numbered from 1, the numbers dim. */
function numbered(rows: string[]): Line[] {
  const w = String(rows.length).length
  return capped(rows, (l, i) => [span(`${String(i + 1).padStart(w)}  `, { fg: "lnum" }), span(l, T2)])
}

/**
 * A tool's line, `columns` wide: the marker and verb and target on the
 * left, `right` on the right with leaders between (none while it runs).
 */
export function toolLine(marker: Line, verb: Line, target: Line, right: Line, columns: number, leaders: boolean): Line {
  const rightWidth = width(plain(right))
  const left: Line = [...marker, span(" ", T1), ...verb, ...(target.length > 0 ? [span(" ", T1), ...target] : [])]
  const room = Math.max(4, columns - rightWidth - 2)
  const head = clip(left, room)
  const used = width(plain(head))
  const gap = Math.max(1, columns - 1 - rightWidth - used)
  const between = leaders && gap >= 3 ? [span(" "), span("…".repeat(gap - 2), T4), span(" ")] : [span(" ".repeat(gap))]
  return [...head, ...between, ...right, span(" ")]
}

/**
 * A tool's rows `columns` wide: its line, then the rows under it on a
 * rail. `open` shows what it showed; `spinner` is the frame a running tool
 * shows in its dot's place; `now` times it.
 */
export function toolRows(tool: Tool, cwd: string, columns: number, open = false, spinner = "●", now?: number, waits = false): Line[] {
  const { verb, target, kind } = toolVerb(tool.name, tool.input, cwd)
  const busy = running(tool)
  const failed = tool.result?.isError === true
  if (busy && waits) {
    // Waiting on the user's approval: an accent ◆, and what it waits for.
    return [toolLine([span("◆", { fg: "accent", bold: true })], [span(verb, TOOL_VERB)], [span(target, TOOL_TARGET)], [span("waiting for you", T3), span("  ")], columns, false)]
  }
  if (busy) {
    const elapsed = tool.started !== undefined && now !== undefined ? dur(now - tool.started) : ""
    const line = toolLine([span(spinner, { fg: kind })], [span(verb, TOOL_VERB)], [span(target, TOOL_TARGET)], [span(elapsed, T2), span("  ")], columns, false)
    const live = (tool.live ?? []).slice(-LIVE_LINES).map((l) => clip([span("  "), span(RAIL, T4), span(stripAnsi(l), T3)], columns))
    return [line, ...live]
  }
  const result = outcome(tool, cwd, Math.max(8, columns - 4))
  const opens = result.open.length > 0
  const sign = span(opens ? (open ? "−" : "▸") : " ", T3)
  const said = [...result.right, ...(result.time ?? [])]
  const right: Line = said.length > 0 ? [...said, span("  "), sign] : [sign]
  const line = failed
    ? toolLine([span("×", ERR)], [span(verb, { fg: "err", bold: true })], [span(target, ERR)], right, columns, true)
    : toolLine([span("●", { fg: kind })], [span(verb, TOOL_VERB)], [span(target, TOOL_TARGET)], right, columns, true)
  const under = [...result.shown, ...(open ? result.open : [])]
  return [line, ...under.flatMap((row) => railed(row, columns))]
}

/** A row under a tool, on its rail; a diff row keeps its background to the edge. */
function railed(row: Line, columns: number): Line[] {
  const bg = row.find((s) => s.style?.bg)?.style?.bg
  if (bg) return [[span("  "), span(RAIL, T4), ...fill(clip(row, columns - 4), columns - 4, { bg })]]
  // Every wrapped row keeps the rail.
  return wrap(row, columns - 4).map((r) => [span("  "), span(RAIL, T4), ...r])
}

/**
 * A diff: removed lines, then added ones, each numbered from `start`, on
 * a red or green row `columns` wide.
 *
 *    4 -  print('hello')
 *    4 +  print(f'hello, {name}')
 */
/** The columns of a diff row before its line: the line number (three wide, or as wide as the last one), the sign and spaces. */
export function diffGutter(oldText: unknown, newText: unknown, start: number): number {
  const last = start + Math.max(lines(oldText).length, lines(newText).length, 1) - 1
  return Math.max(3, String(last).length) + 4
}

export function diffRows(oldText: unknown, newText: unknown, start: number, columns: number): Line[] {
  const removed = lines(oldText)
  const added = lines(newText)
  const row = (n: number, sign: "-" | "+", line: string, bg: "add_bg" | "del_bg") => diffRow(n, sign, line, columns)
  // Line for line, each old line over its new one; else the old lines, then the new.
  if (removed.length === added.length && removed.length > 1) {
    return removed.flatMap((l, i) => [row(start + i, "-", l, "del_bg"), row(start + i, "+", added[i]!, "add_bg")])
  }
  return [...removed.map((l, i) => row(start + i, "-", l, "del_bg")), ...added.map((l, i) => row(start + i, "+", l, "add_bg"))]
}

/**
 * One row of a diff `columns` wide: line `n`, its sign and text; a removed
 * line on red, an added one on green, a context line (` `) on neither.
 * The number is right-aligned in `numbers` cells (at least 3).
 */
export function diffRow(n: number, sign: "-" | "+" | " ", line: string, columns: number, numbers = 3): Line {
  const bg = sign === "+" ? "add_bg" : sign === "-" ? "del_bg" : undefined
  const on = (style: Style): Style | undefined => (bg ? { bg, ...style } : Object.keys(style).length > 0 ? style : undefined)
  const full: Line = [
    span(String(n).padStart(numbers), on({ fg: "lnum" })),
    span(" ", on({})),
    span(sign, on({ fg: sign === "+" ? "add_fg" : "del_fg" })),
    span("  ", on({})),
    span(line.replace(/\t/g, "    "), on({ fg: "diff_txt" })),
  ]
  // A line wider than the row ends in `…`, so two cut lines never look the same.
  const body = width(plain(full)) > columns ? [...clip(full, Math.max(0, columns - 1)), span("…", on({ fg: "t3" }))] : full
  return fill(body, columns, bg ? { bg } : undefined)
}

const starts = new Map<string, number | undefined>()
const counts = new Map<string, number>()

/** How many times `text` is in the file at `path`, or undefined when it cannot be read. */
export function occurrences(path: string, text: string): number | undefined {
  if (!path || !text) return undefined
  const key = `${path}\0${text}`
  const known = counts.get(key)
  if (known !== undefined) return known
  let content: string
  try {
    content = readFileSync(path, "utf8")
  } catch {
    return undefined
  }
  let n = 0
  for (let at = content.indexOf(text); at >= 0; at = content.indexOf(text, at + text.length)) n++
  if (counts.size > 200) counts.clear()
  counts.set(key, n)
  return n
}

/**
 * Where each edit of a finished Edit or MultiEdit starts. `live`: the
 * edit was just made, so the file as it is now may be looked in; a stored
 * chat's file has changed since, so only the output's numbers are used.
 */
export function editStarts(tool: Tool, cwd: string, live: boolean): (number | undefined)[] | undefined {
  if (tool.name !== "Edit" && tool.name !== "MultiEdit") return undefined
  const input = (tool.input ?? {}) as Input
  const edits = tool.name === "Edit" ? [input] : Array.isArray(input.edits) ? (input.edits as Input[]) : []
  const output = stripAnsi(tool.result?.output ?? "").replace(/\r/g, "")
  const path = live ? absolute(field(input, "file_path"), cwd) : ""
  return edits.map((edit) => knownStart(path, field(edit, "new_string"), output))
}

/**
 * The line an edit starts on: from the `cat -n` snippet Claude returns
 * after an edit, else where the new text is in the file now, else 1.
 */
export function startLine(path: string, newText: string, output = ""): number {
  return knownStart(path, newText, output) ?? 1
}

/** `startLine`, but undefined where it is not known, for a page that says so. */
export function knownStart(path: string, newText: string, output = ""): number | undefined {
  const first = newText.replace(/\r/g, "").split("\n")[0] ?? ""
  if (first.trim()) {
    for (const row of output.split("\n")) {
      const m = /^\s*(\d+)[\t→](.*)$/.exec(row)
      if (m && m[2] === first) return Number(m[1])
    }
  }
  if (!path || !newText) return undefined
  const key = `${path}\0${newText}`
  if (starts.has(key)) return starts.get(key)
  let n: number | undefined
  try {
    const content = readFileSync(path, "utf8").replace(/\r/g, "")
    const at = content.indexOf(newText.replace(/\r/g, ""))
    if (at >= 0) n = content.slice(0, at).split("\n").length
  } catch {
    // No file to look in: not known.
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
  return (
    t
      // CSI, as ESC [ or C1, and OSC.
      .replace(/(\x1b\[|\x9b)[0-?]*[ -/]*[@-~]/g, "")
      .replace(/\x1b\][^\x07\x1b]*(\x07|\x1b\\)/g, "")
      // Character set choices (ESC ( B, as `tput sgr0` prints) and ESC 7, 8, =, >.
      .replace(/\x1b[()*+][0-~]/g, "")
      .replace(/\x1b[78=>]/g, "")
  )
}

/** A Task's result: the agent's answer, and the time and tokens the CLI's
 * `<usage>` block gives. Its `agentId:` line and the tags are dropped. */
export function taskResult(output: string): { text: string; ms?: number; tokens?: number } {
  const usage = /<usage>([\s\S]*?)(<\/usage>|$)/.exec(output)
  const number = (key: string) => {
    const found = usage ? new RegExp(`${key}:\\s*(\\d+)`).exec(usage[1]!) : null
    return found ? Number(found[1]) : undefined
  }
  const text = output
    .replace(/<usage>[\s\S]*?(<\/usage>|$)/, "")
    .split("\n")
    .filter((l) => !/^\s*agentId:/.test(l) && !/^\s*<\/?[a-z_]+>\s*$/.test(l))
    .join("\n")
    .trim()
  return { text, ms: number("duration_ms"), tokens: number("total_tokens") }
}

/** 28123 -> "28k", 950 -> "950". */
function tokens(n: number): string {
  return n >= 1000 ? `${Math.round(n / 1000)}k` : String(n)
}
