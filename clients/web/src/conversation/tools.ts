// How a tool call reads in one row: a verb, what it works on, its kind
// (for the dot's colour) and, once it finished, a short outcome. Edits
// carry a line diff. The words follow the TUI's (clients/tui/src/view/tools.ts)
// so both clients name a tool the same way; the drawing is the web's own.

/** What a tool does, for its colour: the palette has one entry per kind. */
export type ToolKind = "look" | "edit" | "create" | "run" | "web" | "mcp" | "agent" | "plan"

type Input = Record<string, unknown>

export const field = (input: unknown, key: string): string => {
  const value = (input as Input | null)?.[key]
  return typeof value === "string" ? value : ""
}

/**
 * The first line of `text`, and how many lines follow it, so a command
 * whose first line looks harmless never reads as all there is.
 */
export function firstLine(text: string): string {
  const rows = text.trim().split("\n")
  const first = rows[0]!.trim()
  const more = rows.length - 1
  return more > 0 ? `${first} (+${more} more line${more === 1 ? "" : "s"})` : first
}

/** `path` inside `cwd` as a relative path; anything else as it is. */
export function relative(path: string, cwd: string): string {
  if (!path || !cwd) return path
  const norm = (p: string) => p.replaceAll("\\", "/").replace(/\/+$/, "")
  const p = norm(path)
  const base = norm(cwd)
  const same = /^[a-zA-Z]:/.test(base) ? p.toLowerCase().startsWith(`${base.toLowerCase()}/`) : p.startsWith(`${base}/`)
  return same ? p.slice(base.length + 1) : path
}

function summary(input: unknown): string {
  if (input === null || typeof input !== "object") return input === undefined ? "" : String(input)
  for (const value of Object.values(input as Input)) if (typeof value === "string" && value.trim()) return firstLine(value)
  return ""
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
      return { verb: "Search the web", target: field(input, "query"), kind: "web" }
    case "Task":
    case "Agent":
      return { verb: "Task", target: field(input, "description"), kind: "agent" }
    case "Skill":
      return { verb: "Skill", target: field(input, "skill"), kind: "agent" }
    case "TodoWrite":
      return { verb: "Update todos", target: "", kind: "plan" }
    case "AskUserQuestion":
      return { verb: "Asked", target: "", kind: "plan" }
    default:
      if (name.startsWith("mcp__")) {
        const [server, ...rest] = name.slice(5).split("__")
        return { verb: `${server}: ${rest.join("__")}`, target: summary(input), kind: "mcp" }
      }
      return { verb: name, target: summary(input), kind: "mcp" }
  }
}

/** Output as lines: no trailing newline, no `\r`, no `<system-reminder>` the CLI adds. */
export function outputLines(output: string): string[] {
  const text = output
    .replace(/<system-reminder>[\s\S]*?<\/system-reminder>/g, "")
    .replace(/\r/g, "")
    .replace(/^\n+/, "")
    .trimEnd()
  return text ? text.split("\n") : []
}

/** One line of a diff. */
export interface DiffLine {
  op: "add" | "del" | "same"
  text: string
}

const split = (text: string) => (text ? text.replace(/\r/g, "").replace(/\n$/, "").split("\n") : [])

/** Past this many lines a side, the diff is the old lines then the new (no alignment). */
const DIFF_LIMIT = 600

/** A line diff of `a` to `b` (longest common subsequence). */
export function diffLines(a: string, b: string): DiffLine[] {
  const x = split(a)
  const y = split(b)
  if (x.length > DIFF_LIMIT || y.length > DIFF_LIMIT) {
    return [...x.map((text) => ({ op: "del" as const, text })), ...y.map((text) => ({ op: "add" as const, text }))]
  }
  // Common lines at the ends need no table.
  let start = 0
  while (start < x.length && start < y.length && x[start] === y[start]) start++
  let endX = x.length
  let endY = y.length
  while (endX > start && endY > start && x[endX - 1] === y[endY - 1]) {
    endX--
    endY--
  }
  const xs = x.slice(start, endX)
  const ys = y.slice(start, endY)
  const n = xs.length
  const m = ys.length
  const table: number[][] = Array.from({ length: n + 1 }, () => new Array<number>(m + 1).fill(0))
  for (let i = n - 1; i >= 0; i--)
    for (let j = m - 1; j >= 0; j--) table[i]![j] = xs[i] === ys[j] ? table[i + 1]![j + 1]! + 1 : Math.max(table[i + 1]![j]!, table[i]![j + 1]!)
  const middle: DiffLine[] = []
  let i = 0
  let j = 0
  while (i < n && j < m) {
    if (xs[i] === ys[j]) {
      middle.push({ op: "same", text: xs[i]! })
      i++
      j++
    } else if (table[i + 1]![j]! >= table[i]![j + 1]!) middle.push({ op: "del", text: xs[i++]! })
    else middle.push({ op: "add", text: ys[j++]! })
  }
  while (i < n) middle.push({ op: "del", text: xs[i++]! })
  while (j < m) middle.push({ op: "add", text: ys[j++]! })
  return [
    ...x.slice(0, start).map((text) => ({ op: "same" as const, text })),
    ...middle,
    ...x.slice(endX).map((text) => ({ op: "same" as const, text })),
  ]
}

/** Keeps `context` unchanged lines around each change; longer unchanged runs become one `gap`. */
export function hunks(lines: DiffLine[], context = 3): (DiffLine | { op: "gap"; count: number })[] {
  const near = lines.map(() => false)
  lines.forEach((line, i) => {
    if (line.op === "same") return
    for (let k = Math.max(0, i - context); k <= Math.min(lines.length - 1, i + context); k++) near[k] = true
  })
  const out: (DiffLine | { op: "gap"; count: number })[] = []
  let gap = 0
  lines.forEach((line, i) => {
    if (near[i]) {
      if (gap > 0) out.push({ op: "gap", count: gap })
      gap = 0
      out.push(line)
    } else gap++
  })
  if (gap > 0 && out.length > 0) out.push({ op: "gap", count: gap })
  return out
}

/** The diff an Edit, MultiEdit or Write shows, or undefined for other tools. */
export function toolDiff(name: string, input: unknown): DiffLine[] | undefined {
  const value = input as Input | null
  switch (name) {
    case "Edit":
      return diffLines(field(input, "old_string"), field(input, "new_string"))
    case "MultiEdit": {
      const edits = Array.isArray(value?.edits) ? (value.edits as unknown[]) : []
      return edits.flatMap((edit, i) => {
        const lines = diffLines(field(edit, "old_string"), field(edit, "new_string"))
        return i === 0 ? lines : [{ op: "same" as const, text: "" }, ...lines]
      })
    }
    case "Write":
      return split(field(input, "content")).map((text) => ({ op: "add" as const, text }))
    default:
      return undefined
  }
}

const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : /(s|x|ch|sh)$/.test(word) ? "es" : "s"}`

/** What came of a finished tool, in a few words. */
export function toolOutcome(name: string, input: unknown, result: { output: string; isError: boolean } | undefined): string {
  if (!result) return ""
  if (result.isError) return "Failed"
  const diff = toolDiff(name, input)
  if (diff && name !== "Write") {
    const added = diff.filter((l) => l.op === "add").length
    const removed = diff.filter((l) => l.op === "del").length
    return `+${added} \u2212${removed}`
  }
  if (name === "Write") return plural(diff?.length ?? 0, "line")
  const lines = outputLines(result.output)
  if (name === "Read") return plural(lines.length, "line")
  if (name === "Grep" || name === "Glob") return lines.length === 0 ? "No matches" : plural(lines.length, name === "Glob" ? "file" : "match")
  if (lines.length === 0) return "Done"
  return plural(lines.length, "line")
}

/** The input worth showing as code: a command, a pattern, else the whole input as JSON. */
export function toolInputText(name: string, input: unknown): string {
  if (name === "Bash" || name === "PowerShell") return field(input, "command")
  try {
    return JSON.stringify(input, null, 2) ?? ""
  } catch {
    return String(input)
  }
}

/** 0.4s, 12s, 1m 05s. */
export function duration(ms: number): string {
  const s = Math.max(0, ms) / 1000
  if (s < 10) return `${s.toFixed(1)}s`
  if (s < 60) return `${Math.floor(s)}s`
  return `${Math.floor(s / 60)}m ${String(Math.floor(s % 60)).padStart(2, "0")}s`
}

/** 5m, 3h, 2d ago; "now" under a minute. */
export function ago(ms: number, now = Date.now()): string {
  const s = Math.max(0, now - ms) / 1000
  if (s < 60) return "now"
  if (s < 3600) return `${Math.floor(s / 60)}m`
  if (s < 86400) return `${Math.floor(s / 3600)}h`
  if (s < 86400 * 30) return `${Math.floor(s / 86400)}d`
  return new Date(ms).toLocaleDateString(undefined, { month: "short", day: "numeric" })
}
