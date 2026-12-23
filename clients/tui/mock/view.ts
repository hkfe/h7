// The `view` h7-server puts on a tool call and an approval
// (`h7_backend::ToolView::of`), so the mock server and the tests that play
// the server's events send what a real server sends. The TUI itself never
// reads tool names: it shows the view.

import type { Event, ToolView } from "../src/protocol"

type Input = Record<string, unknown>

const field = (input: unknown, key: string): string => {
  const value = (input as Input | null)?.[key]
  return typeof value === "string" ? value : ""
}

/** The first line, with ` …` when there were more. */
function firstLine(t: string): string {
  const rows = t.trim().split(/\r?\n/)
  return rows.length > 1 ? `${rows[0]} …` : (rows[0] ?? "")
}

function cut(text: string, max: number): string {
  const chars = [...text]
  return chars.length <= max ? text : chars.slice(0, max - 1).join("") + "…"
}

/** `path` relative to `cwd` when it is inside it (whole folder names only). */
function relative(path: string, cwd: string): string {
  if (!cwd || !path.toLowerCase().startsWith(cwd.toLowerCase())) return path
  const rest = path.slice(cwd.length)
  if (rest && (/^[\\/]/.test(rest) || /[\\/]$/.test(cwd))) return rest.replace(/^[\\/]+/, "")
  return path
}

function compact(input: unknown): string {
  if (input === null || input === undefined) return ""
  if (typeof input === "object" && !Array.isArray(input) && Object.keys(input).length === 0) return ""
  return JSON.stringify(input)
}

/** What the server says tool `name` called with `input` does. */
export function viewOf(name: string, input: unknown, cwd = ""): ToolView {
  const path = (key: string) => relative(field(input, key), cwd)
  const raw = (input as Input | null)?.input
  // An ACP agent's input may lack the keys a view reads: its raw input
  // when it sent one, else its title (the server's fallback).
  const fallback = raw === undefined || raw === null ? field(input, "title") : firstLine(typeof raw === "string" ? raw : JSON.stringify(raw))
  const make = (kind: ToolView["kind"], verb: string, target: string): ToolView => {
    target = cut(target || fallback, 500)
    return { kind, verb, target, summary: cut(`${verb} ${target}`.trim().replace(/[\r\n]/g, " "), 120) }
  }
  // An MCP or unknown tool: no fallback, its input is its target.
  const plain = (kind: ToolView["kind"], verb: string, target: string): ToolView => ({
    kind,
    verb,
    target,
    summary: cut(`${verb} ${target}`.trim().replace(/[\r\n]/g, " "), 120),
  })
  switch (name) {
    case "Bash":
    case "PowerShell":
      return make("run", "Run", firstLine(field(input, "command")))
    case "Read":
      return make("look", "Read", path("file_path"))
    case "Write":
      return make("create", "Write", path("file_path"))
    case "Edit":
    case "MultiEdit":
      return make("edit", "Edit", path("file_path"))
    case "NotebookEdit":
      return make("edit", "Edit", path("notebook_path"))
    case "Grep": {
      const where = field(input, "path")
      const pattern = field(input, "pattern")
      return make("look", "Search", pattern ? `'${pattern}'${where ? ` in ${path("path")}` : ""}` : "")
    }
    case "Glob":
      return make("look", "Search", field(input, "pattern"))
    case "WebFetch":
      return make("web", "Fetch", field(input, "url"))
    case "WebSearch":
      return make("web", "Search", field(input, "query") ? `'${field(input, "query")}' on the web` : "")
    case "Task":
    case "Agent":
      return make("agent", "Task", field(input, "description"))
    case "Skill":
      return make("agent", "Skill", field(input, "skill"))
    case "TodoWrite": {
      const todos = (input as Input | null)?.todos
      const done = Array.isArray(todos) ? todos.filter((t) => (t as Input)?.status === "completed").length : 0
      return make("plan", "Todos", Array.isArray(todos) ? `${done}/${todos.length} done` : "")
    }
    case "AskUserQuestion": {
      const questions = (input as Input | null)?.questions
      const first = Array.isArray(questions) ? (questions[0] as Input | undefined) : undefined
      return make("plan", "Asked", typeof first?.question === "string" ? first.question : "")
    }
    case "Patch": {
      // `Write` when it only adds files, else `Edit`; the first file, ` +N more` for the rest.
      const list = (input as Input | null)?.changes
      const changes = Array.isArray(list) ? (list as Input[]) : []
      const added = (c: Input) => c?.kind === "add" || (c?.kind as Input | null)?.type === "add"
      const adds = changes.length > 0 && changes.every(added)
      const first = changes[0] ? relative(field(changes[0], "path"), cwd) : ""
      const more = changes.length > 1 ? ` +${changes.length - 1} more` : ""
      return make(adds ? "create" : "edit", adds ? "Write" : "Edit", first + more)
    }
    default: {
      const target = cut(firstLine(compact(input)), 100)
      if (name.startsWith("mcp__")) {
        const [server, ...rest] = name.slice(5).split("__")
        return plain("mcp", `${server}:${rest.join("__")}`, target)
      }
      return plain("other", name, target)
    }
  }
}

/** `event` as the server sends it: a tool call or an approval with its view. */
export function withView(event: Event, cwd = ""): Event {
  // A test may send a bad event (null): it goes as it is.
  switch (event?.kind) {
    case "tool_call":
      return event.view ? event : { ...event, view: viewOf(event.name, event.input, cwd) }
    case "approval_needed":
      return event.view ? event : { ...event, view: viewOf(event.tool, event.input, cwd) }
    case "agent_event":
      return { ...event, event: withView(event.event, cwd) }
    default:
      return event
  }
}
