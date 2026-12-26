// How a tool call reads, as data: the TUI's view/tools.ts without its rows.
// One line (the verb, what it works on, what came of it), a small diff
// under an edit, and what opens with a click. src/ui/rows.tsx draws it.

import type { ToolKind, ToolView } from "../protocol"
import { lineEndings } from "./unseen"
import { dur } from "./words"

/** The most rows an open tool shows until all of them are asked for. */
export const OPEN_ROWS = 200
/** Diffs up to this many rows show under an edit without opening it. */
export const INLINE_DIFF = 8
/** Lines of a running command's output that show under it. */
export const LIVE_ROWS = 3

export interface Tool {
  id: string
  name: string
  input: unknown
  /** What it does, as the server says it for every backend. */
  view?: ToolView
  /** Output and whether it failed, once it finished. */
  result?: { output: string; isError: boolean }
  /** The turn ended without a result. */
  ended: boolean
  /** When it started and finished, when seen live. */
  started?: number
  finished?: number
  /** Output while it runs, line by line: the last 20 lines. */
  live?: string[]
  /** How many earlier lines of `live` were not kept. */
  liveCut?: number
  /** The last line of `live` has not ended yet: more of it may come. */
  liveOpen?: boolean
  /** The open line ended on a lone \r: the next text takes its place. */
  liveBack?: boolean
  /** An ask about it came cut, so its revised input is not known here: `input` may be an earlier draft. */
  draft?: boolean
}

/** True while the tool runs. */
export const running = (tool: Tool) => !tool.result && !tool.ended

/** A tool's view: the server's, else (from an older server) its name alone. */
export function toolView(name: string, view?: ToolView): ToolView {
  return view ?? { kind: "other", verb: name, target: "", summary: name }
}

const COLOURED = new Set<string>(["run", "look", "edit", "create", "web", "agent", "plan", "mcp"])

/** The colour of a kind: any other tool, or a kind from a newer server, looks like an MCP one. */
export function kindColour(kind: ToolKind): Exclude<ToolKind, "other"> {
  return COLOURED.has(kind) ? (kind as Exclude<ToolKind, "other">) : "mcp"
}

/** What a few words mean: the drawing picks the colour. */
export type Tone = "plain" | "dim" | "ok" | "err" | "add" | "del"
export interface Bit {
  text: string
  tone: Tone
}

/** One row under a tool. */
export interface Row {
  /** Its line number, when known. */
  n?: number
  /** In a diff: removed, added, or neither. */
  sign?: "-" | "+" | " "
  text: string
  /** The row says text was cut, and by whom: H7, or the CLI before it. */
  cut?: "h7" | "upstream"
  /** The row says something of the text, and is none of its lines. */
  note?: boolean
}

/** The rows under a tool: a diff, or lines of a file or of output. */
export interface Body {
  kind: "diff" | "lines"
  rows: Row[]
  /** How many more there are, not in `rows` (see `OPEN_ROWS`), and which end they are missing from. */
  hidden: number
  hiddenAt: "start" | "end"
}

/** What came of a tool that no longer runs. */
export interface Outcome {
  /** At the right end of its line, joined without a space: `+2`, ` `, `−1`. */
  right: Bit[]
  /** After it, dim: how long a command took. */
  time?: string
  /** Always shown under it: a small diff. */
  shown?: Body
  /** Shown once it is open; none when there is nothing more to see. */
  open?: Body
}

type Input = Record<string, unknown>

const isRecord = (value: unknown): value is Input => value !== null && typeof value === "object" && !Array.isArray(value)

const field = (input: unknown, key: string): string => {
  const value = isRecord(input) ? input[key] : undefined
  return typeof value === "string" ? value : ""
}

const bit = (text: string, tone: Tone = "plain"): Bit => ({ text, tone })
const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`

/** The sizes, in bytes, the server cuts a long text to: its `KEEP`, then harder (events.rs). */
const KEEPS = [64 * 1024, 4 * 1024, 256]
const CUT_NOTE = /\n\[(\d+) more bytes cut\]$/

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

/** True for a row that says the CLI cut the text. */
function cutUpstream(line: string): boolean {
  const t = line.trim()
  if (/^\(Results are truncated\b/.test(t)) return true
  // The whole row, as the CLI writes it (`... [123 lines truncated] ...`): not a line that quotes it.
  if (/^(?:\.\.\.\s*)?\[\d+ (?:more )?(?:lines?|characters?|chars|bytes) truncated\](?:\s*\.\.\.)?$/i.test(t)) return true
  return /^<response clipped>/.test(t) || /^\[?Output (?:was )?truncated\b/i.test(t)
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

/** Control characters but tab and newline, and the bidi controls that reorder what follows. */
const CONTROLS = /[\x00-\x08\x0b-\x1f\x7f-\x9f\u202a-\u202e\u2066-\u2069]/g

/** Text safe to draw and to copy: no escapes, no control characters. */
export const clean = (text: string): string => stripAnsi(text).replace(CONTROLS, "")

/** At most `max` characters, with `…` when cut. */
export function cutTo(text: string, max: number): string {
  // Only the start is split: a line may be a megabyte.
  const chars = [...text.slice(0, max * 2 + 2)]
  return chars.length <= max ? text : `${chars.slice(0, max - 1).join("")}…`
}

/** What a running command printed last, for the rows under it. */
export function liveRows(tool: Tool): Row[] {
  return (tool.live ?? []).slice(-LIVE_ROWS).map((line) => ({ text: clean(line) }))
}

/** A text's lines, and the server's note when it cut the text: it is no line of it. */
interface Lines {
  lines: string[]
  note?: Row
}

/** The lines of an input's text. */
function linesOf(value: unknown): Lines {
  if (typeof value !== "string" || value === "") return { lines: [] }
  const cut = serverCut(value)
  const lines = clean(value).replace(/\n$/, "").split("\n")
  return cut ? { note: { text: lines.pop()!, cut: "h7" }, lines } : { lines }
}

const noteRows = (...notes: (Row | undefined)[]) => notes.filter((note) => note !== undefined)

/**
 * At most `OPEN_ROWS` of `items`, from the start or the end, unless `all`;
 * then `notes`, which always show. Only the rows given are made: a
 * 300,000-line output makes 200.
 */
function capped<T>(items: readonly T[], all: boolean, row: (item: T, i: number) => Row, notes: Row[] = [], hiddenAt: Body["hiddenAt"] = "end"): Body | undefined {
  if (items.length + notes.length === 0) return undefined
  const hidden = all ? 0 : Math.max(0, items.length - OPEN_ROWS)
  const skip = hiddenAt === "start" ? hidden : 0
  const rows = items.slice(skip, skip + items.length - hidden).map((item, i) => row(item, skip + i))
  for (const note of notes) rows.push(note)
  return { kind: "lines", rows, hidden, hiddenAt }
}

/** A row of output, marked where the CLI says it cut it. */
const outputRow = (text: string): Row => (cutUpstream(text) ? { text, cut: "upstream" } : { text })

/** `14 passed` from test output, with the failures first. */
function testCount(output: string): Bit | undefined {
  // `(?<!\d)`: or a long number would be read again from each of its digits.
  const all = (re: RegExp, text: string) => [...text.matchAll(re)].map((m) => Number(m[1]))
  let passed: number | undefined
  let failed: number | undefined
  // cargo prints a `test result:` per test binary (and the doc-tests): they add up.
  const results = output.split("\n").filter((l) => /^\s*test result:/.test(l)).join("\n")
  if (results) {
    const sum = (re: RegExp) => {
      const found = all(re, results)
      return found.length > 0 ? found.reduce((a, b) => a + b, 0) : undefined
    }
    passed = sum(/(?<!\d)(\d+) passed/g)
    failed = sum(/(?<!\d)(\d+) failed/g)
  } else {
    // Other runners print one summary: the last count, but a failure anywhere shows.
    passed = all(/(?<!\d)(\d+) passed/g, output).pop()
    const fails = all(/(?<!\d)(\d+) failed/g, output)
    failed = fails.pop() || fails.reduce((a, b) => Math.max(a, b), 0)
  }
  if (failed) return bit(`${failed} failed${passed !== undefined ? `, ${passed} passed` : ""}`, "err")
  if (passed !== undefined) return bit(`${passed} passed`, "ok")
  return undefined
}

/**
 * A Read or Grep result without what the CLI adds to it: its
 * `<system-reminder>` blocks, Grep's `Found N files` header and count
 * footer, and its `(Results are truncated…)` line. `found` is the CLI's
 * own count, when it said one; `cut` the line that says the CLI cut it.
 */
function cliOutput(output: string): { lines: string[]; found?: number; cut?: Row } {
  const text = output.replace(/<system-reminder>[\s\S]*?<\/system-reminder>/g, "").replace(/^\n+/, "").trimEnd()
  let found: number | undefined
  let cut: Row | undefined
  const lines = (text ? text.split("\n") : []).filter((line, i) => {
    const t = line.trim()
    // Only the first line is the CLI's header: a later one is a hit.
    const header = i === 0 ? /^Found (\d+) (?:files?|lines?|matches?)\b/.exec(t) : null
    if (header) {
      found = Number(header[1])
      return false
    }
    if (/^\(Results are truncated/.test(t)) {
      cut ??= { text: t, cut: "upstream" }
      return false
    }
    return !/^Found \d+ total occurrences? across \d+ files?\.?$/.test(t)
  })
  while (lines.length > 0 && lines[lines.length - 1]!.trim() === "") lines.pop()
  return { lines, found, cut }
}

/**
 * A Task's result: the agent's answer, and the time and tokens the CLI's
 * `<usage>` block gives. Its `agentId:` line and the tags are dropped.
 */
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
const tokens = (n: number) => (n >= 1000 ? `${Math.round(n / 1000)}k` : String(n))

/** The edits of an Edit's or a MultiEdit's input. */
const editsOf = (name: string, input: Input): unknown[] => (name === "Edit" ? [input] : Array.isArray(input.edits) ? input.edits : [])

/**
 * The line an edit starts on, from the `cat -n` snippet Claude returns
 * after an edit; undefined where it is not known.
 */
function knownStart(added: readonly string[], output: readonly string[]): number | undefined {
  const first = added[0] ?? ""
  if (!first.trim()) return undefined
  for (const row of output) {
    const m = /^\s*(\d+)[\t→](.*)$/.exec(row)
    if (m && m[2] === first) return Number(m[1])
  }
  return undefined
}

/** A diff: removed lines, then added ones, numbered from `start` when it is known. */
function diffRows(removed: readonly string[], added: readonly string[], start?: number): Row[] {
  const row = (sign: "-" | "+", text: string, i: number): Row => (start === undefined ? { sign, text } : { n: start + i, sign, text })
  // Line for line, each old line over its new one; else the old lines, then the new.
  if (removed.length === added.length && removed.length > 1) return removed.flatMap((l, i) => [row("-", l, i), row("+", added[i]!, i)])
  return [...removed.map((l, i) => row("-", l, i)), ...added.map((l, i) => row("+", l, i))]
}

const diffBody = (rows: Row[], all: boolean): Body | undefined => {
  const body = capped(rows, all, (row) => row)
  return body && { ...body, kind: "diff" }
}

/** A Read's rows with the line numbers the CLI gave them (`   N\t` or `N→`); a row without one follows on from the row before. */
function fileRow(): (line: string) => Row {
  let n = 0
  return (line) => {
    const m = /^\s*(\d+)[\t→]/.exec(line)
    n = m ? Number(m[1]) : n + 1
    return { n, text: m ? line.slice(m[0].length) : line }
  }
}

const isCommand = (tool: Tool) => tool.name === "Bash" || tool.name === "PowerShell"

/** What came of `tool`; `all`: every row, however many. Not cheap: call it when the tool changed, not on each frame. */
export function outcome(tool: Tool, all = false): Outcome {
  if (running(tool)) return { right: [] }
  const result = tool.result
  if (!result) return { right: [bit("interrupted", "dim")] }
  const input = isRecord(tool.input) ? tool.input : {}
  // The server's own note ends an output it cut: it is no line of it.
  const h7Cut = serverCut(result.output)
  const said = clean(result.output).trimEnd()
  const noteAt = h7Cut ? said.lastIndexOf("\n") : said.length
  const note: Row | undefined = h7Cut ? { text: said.slice(noteAt + 1), cut: "h7" } : undefined
  const output = said.slice(0, noteAt).trimEnd()
  const outLines = output ? output.split("\n") : []
  if (result.isError) {
    const code = /exit code (\d+)/i.exec(output)?.[1]
    const count = testCount(output)
    const first = outLines.find((l) => l.trim() && !/^exit code \d+$/i.test(l.trim())) ?? "failed"
    const right = code ? [bit(`exit ${code}`, "err"), ...(count ? [bit(" · ", "err"), bit(count.text, "err")] : [])] : [bit(cutTo(first.trim(), 48), "err")]
    return { right, open: capped(outLines, all, outputRow, noteRows(note), "start") }
  }
  switch (tool.name) {
    case "Edit":
    case "MultiEdit": {
      let added = 0
      let removed = 0
      const rows: Row[] = []
      for (const edit of editsOf(tool.name, input)) {
        const from = linesOf(isRecord(edit) ? edit.old_string : undefined)
        const to = linesOf(isRecord(edit) ? edit.new_string : undefined)
        removed += from.lines.length
        added += to.lines.length
        // One at a time: a huge edit pushed as arguments overflows the stack.
        for (const row of diffRows(from.lines, to.lines, knownStart(to.lines, outLines))) rows.push(row)
        for (const row of noteRows(from.note, to.note)) rows.push(row)
      }
      const right = [bit(`+${added}`, "add"), bit(" "), bit(`−${removed}`, "del")]
      if (tool.name === "Edit" && input.replace_all === true) right.push(bit(" · ", "dim"), bit("replace all"))
      const body = diffBody(rows, all)
      return rows.length <= INLINE_DIFF ? { right, shown: body } : { right, open: body }
    }
    case "Write": {
      const content = linesOf(input.content)
      return { right: [bit(plural(content.lines.length, "line"))], open: capped(content.lines, all, (text, i) => ({ n: i + 1, text }), noteRows(content.note)) }
    }
    case "Read": {
      const { lines, cut } = cliOutput(output)
      return { right: [bit(plural(lines.length, "line"))], open: capped(lines, all, fileRow(), noteRows(cut, note)) }
    }
    case "Grep":
    case "Glob": {
      const { lines, found, cut } = cliOutput(output)
      if (lines.length === 0 || /^no (files|matches) found/i.test(output.trim())) return { right: [bit("0 hits")] }
      const files = tool.name === "Glob" || field(input, "output_mode") !== "content"
      return { right: [bit(plural(found ?? lines.length, files ? "file" : "hit"))], open: capped(lines, all, outputRow, noteRows(cut, note)) }
    }
    case "TodoWrite":
      return { right: [] }
    case "Task":
    case "Agent": {
      // How long it took and what it spent; the answer, without the CLI's tags, when it opens.
      const task = taskResult(output)
      const spent: string[] = []
      if (task.ms !== undefined) spent.push(dur(task.ms))
      if (task.tokens !== undefined) spent.push(`${tokens(task.tokens)} tokens`)
      const lines = task.text ? task.text.split("\n") : []
      const first = lines.find((l) => l.trim())?.trim()
      const right = spent.length > 0 ? bit(spent.join(" · ")) : first ? bit(cutTo(first, 40)) : bit("done", "dim")
      return { right: [right], open: capped(lines, all, outputRow, noteRows(note)) }
    }
    default: {
      const time = tool.started !== undefined && tool.finished !== undefined ? dur(tool.finished - tool.started) : undefined
      if (outLines.length === 0) return { right: [bit(isCommand(tool) ? "no output" : "done", "dim")], time }
      const last = outLines.findLast((l) => l.trim()) ?? ""
      const right = (isCommand(tool) && testCount(output)) || bit(cutTo(last.trim(), 40))
      return { right: [right], time, open: capped(outLines, all, outputRow, noteRows(note)) }
    }
  }
}

/** A folded batch's line: `3 tools`, `2 Edit · 1 Bash`, and what came of it. */
export interface BatchLine {
  count: number
  words: string
  right: Bit[]
  time?: string
}

export function batchLine(tools: readonly Tool[]): BatchLine {
  // By kind, the most first: `6 Task · 3 Read · 1 Bash`.
  const counts = new Map<string, number>()
  for (const tool of tools) {
    const kind = tool.name.startsWith("mcp__") ? tool.name.split("__").pop()! : tool.name
    counts.set(kind, (counts.get(kind) ?? 0) + 1)
  }
  const words = [...counts].sort((a, b) => b[1] - a[1]).map(([kind, n]) => `${n} ${kind}`)
  const last = tools[tools.length - 1]
  const start = tools[0]?.started
  const end = last?.finished
  return {
    count: tools.length,
    words: words.join(" · "),
    // The last command's result, without its time: the batch has its own.
    right: last && isCommand(last) ? outcome(last).right : [],
    time: start !== undefined && end !== undefined ? dur(end - start) : undefined,
  }
}

/**
 * The lines an ask would take away and put in place, as they are: the card
 * makes a character that draws as nothing visible. A final newline only one
 * of them has shows as an empty line. How the lines end is a note
 * (`endingNote`), not a mark on each.
 */
function askedLines(from: string, to: string): [string[], string[]] {
  from = from.replaceAll("\r\n", "\n")
  to = to.replaceAll("\r\n", "\n")
  const drop = from === "" || to === "" || from.endsWith("\n") === to.endsWith("\n")
  const lines = (text: string) => (text === "" ? [] : (drop ? text.replace(/\n$/, "") : text).split("\n"))
  return [lines(from), lines(to)]
}

/** What a change does to the line endings, when its rows do not show it. */
function endingNote(from: string, to: string): Row[] {
  const [was, now] = [lineEndings(from), lineEndings(to)]
  const says = was && now && was !== now ? `line endings change from ${was} to ${now}` : (now ?? was ?? "LF") === "LF" ? undefined : `line endings: ${now ?? was}`
  return says ? [{ text: says, note: true }] : []
}

/** One file of a Codex patch: the whole file when it comes or goes, else a unified diff. */
function patchRows(change: Input): Row[] {
  const kind = isRecord(change.kind) ? field(change.kind, "type") : field(change, "kind")
  const rows: Row[] = [{ text: kind ? `${field(change, "path")} · ${kind}` : field(change, "path") }]
  const diff = field(change, "diff")
  for (const row of endingNote("", diff)) rows.push(row)
  const lines = diff.replaceAll("\r\n", "\n").replace(/\n$/, "").split("\n")
  if (kind === "add" || kind === "delete") {
    const sign = kind === "add" ? "+" : "-"
    lines.forEach((text, i) => rows.push({ n: i + 1, sign, text }))
    return rows
  }
  let was: number | undefined
  let now: number | undefined
  for (const line of lines) {
    const at = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(line)
    // An empty line of context may come without its space.
    const sign = line[0] ?? " "
    if (at) {
      was = Number(at[1])
      now = Number(at[2])
      rows.push({ text: line })
    } else if (now === undefined || was === undefined || (sign !== "+" && sign !== "-" && sign !== " ")) {
      // A header, or no hunk to count from: as it is.
      rows.push({ text: line })
    } else {
      rows.push({ n: sign === "-" ? was : now, sign, text: line.slice(1) })
      if (sign !== "+") was++
      if (sign !== "-") now++
    }
  }
  return rows
}

/** The keys of an input that `askedDiff` draws; the card shows the others by their names. */
export const DIFF_KEYS: Record<string, readonly string[]> = {
  Edit: ["old_string", "new_string"],
  MultiEdit: ["edits"],
  Write: ["content"],
  Patch: ["changes"],
}

/** True when `value` has nothing but `keys`: a diff that left one out would hide it. */
const onlyHas = (value: Input, keys: readonly string[]) => Object.entries(value).every(([key, v]) => keys.includes(key) || v === null || v === undefined || v === false)

/**
 * What an approval would change, for its card: all that `DIFF_KEYS` hold, or
 * nothing. None for an input that is no edit, says more than a diff can
 * show, or is longer than `OPEN_ROWS`: the card shows it as it is.
 */
export function askedDiff(tool: string, input: unknown): Body | undefined {
  if (!isRecord(input)) return undefined
  let body: Body | undefined
  switch (tool) {
    case "Edit":
    case "MultiEdit": {
      const rows: Row[] = []
      for (const edit of editsOf(tool, input)) {
        if (!isRecord(edit) || typeof edit.old_string !== "string" || typeof edit.new_string !== "string") return undefined
        if (tool === "MultiEdit" && !onlyHas(edit, DIFF_KEYS.Edit!)) return undefined
        const [from, to] = askedLines(edit.old_string, edit.new_string)
        for (const row of endingNote(edit.old_string, edit.new_string)) rows.push(row)
        for (const row of diffRows(from, to)) rows.push(row)
      }
      body = diffBody(rows, false)
      break
    }
    case "Write": {
      if (typeof input.content !== "string") return undefined
      const [, lines] = askedLines("", input.content)
      body = capped(lines, false, (text, i) => ({ n: i + 1, text }), endingNote("", input.content))
      break
    }
    case "Patch": {
      const changes = input.changes
      const whole = (c: unknown) =>
        isRecord(c) && typeof c.path === "string" && typeof c.diff === "string" && onlyHas(c, ["path", "kind", "diff"]) && (!isRecord(c.kind) || onlyHas(c.kind, ["type"]))
      if (!Array.isArray(changes) || !changes.every(whole)) return undefined
      body = diffBody(changes.flatMap(patchRows), false)
      break
    }
  }
  return body?.hidden ? undefined : body
}
