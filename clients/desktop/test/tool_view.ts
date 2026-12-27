// The `view` h7-server puts on a tool call and an approval
// (`h7_backend::ToolView::of`), so the mock sends what a real server
// sends: the TUI's mock/view.ts, for the tools the scenes use.

import type { Event, ToolView } from "../src/protocol"

type Input = Record<string, unknown>

const field = (input: unknown, key: string): string => {
  const value = (input as Input | null)?.[key]
  return typeof value === "string" ? value : ""
}

/** The first line, with ` …` when there were more. */
function firstLine(text: string): string {
  const rows = text.trim().split(/\r?\n/)
  return rows.length > 1 ? `${rows[0]} …` : (rows[0] ?? "")
}

function cut(text: string, max: number): string {
  const chars = [...text]
  return chars.length <= max ? text : `${chars.slice(0, max - 1).join("")}…`
}

/** `path` relative to `cwd` when it is inside it (whole folder names only). */
function relative(path: string, cwd: string): string {
  if (!cwd || !path.toLowerCase().startsWith(cwd.toLowerCase())) return path
  const rest = path.slice(cwd.length)
  return rest && (/^[\\/]/.test(rest) || /[\\/]$/.test(cwd)) ? rest.replace(/^[\\/]+/, "") : path
}

function make(kind: ToolView["kind"], verb: string, whole: string): ToolView {
  const target = cut(whole, 500)
  return { kind, verb, target, summary: cut(`${verb} ${target}`.trim().replace(/[\r\n]/g, " "), 120) }
}

/** What the server says tool `name` called with `input` does. */
export function viewOf(name: string, input: unknown, cwd = ""): ToolView {
  const path = (key: string) => relative(field(input, key), cwd)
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
    case "Grep": {
      const pattern = field(input, "pattern")
      return make("look", "Search", pattern ? `'${pattern}'${field(input, "path") ? ` in ${path("path")}` : ""}` : "")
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
    case "TodoWrite": {
      const todos = (input as Input | null)?.todos
      const done = Array.isArray(todos) ? todos.filter((t) => (t as Input)?.status === "completed").length : 0
      return make("plan", "Todos", Array.isArray(todos) ? `${done}/${todos.length} done` : "")
    }
    default: {
      const target = cut(firstLine(JSON.stringify(input) ?? ""), 100)
      if (!name.startsWith("mcp__")) return make("other", name, target)
      const [server, ...rest] = name.slice(5).split("__")
      return make("mcp", `${server}:${rest.join("__")}`, target)
    }
  }
}

/** `event` as the server sends it: a tool call or an approval with its view. */
export function withView(event: Event, cwd = ""): Event {
  switch (event.kind) {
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
