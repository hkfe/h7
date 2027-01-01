// What an approval shows for a tool an H7 plugin gives (plugin API v3
// 14.1), the same way in every client: the tool's H7 name, the rule
// "always allow this tool" keeps, and the tool's confirm text with the
// input's fields filled in.
//
// An agent calls a plugin tool by its own form of the name (Claude and
// Codex: mcp__h7__<plugin>_<tool>). The server's ToolView names it
// <plugin>.<tool> on every backend. The rule is kept on that name, so it
// still applies after the thread moves to another backend.

/** What an agent puts before each plugin tool's name: H7's MCP server is `h7`. */
export const H7_MCP_PREFIX = "mcp__h7__"

/** The most characters of one input value a confirm text shows. */
export const MAX_HOLE = 200

/** Where an "always allow" rule is kept. */
export type RuleScope = "session" | "folder" | "global"

const WHERE: Record<RuleScope, string> = { session: "this session", folder: "in this folder", global: "everywhere" }

/** A plugin's name: it has no `_`, so the first `_` of the MCP form ends it. */
const PLUGIN = /^[a-z][a-z0-9-]*$/
/** A tool's name in its plugin's `[tools]`. */
const TOOL = /^[a-z][a-z0-9_]*$/

/** The parts of a ToolView this reads. */
export interface ToolViewLike {
  kind?: string
  verb?: string
}

/** Whether `name` is an H7 plugin tool's name, `<plugin>.<tool>`. */
export function isPluginTool(name: string): boolean {
  const dot = name.indexOf(".")
  return dot > 0 && PLUGIN.test(name.slice(0, dot)) && TOOL.test(name.slice(dot + 1))
}

/**
 * The H7 name (`notes.search`) of a call of `tool`, as the backend named
 * it: the view's verb when the server named it so, or the name read
 * back from the MCP form (`mcp__h7__notes_search`). Undefined for a tool
 * no plugin gives.
 */
export function pluginToolName(tool: string, view?: ToolViewLike): string | undefined {
  if (view?.kind === "mcp" && view.verb !== undefined && isPluginTool(view.verb)) return view.verb
  if (isPluginTool(tool)) return tool
  if (!tool.startsWith(H7_MCP_PREFIX)) return undefined
  const rest = tool.slice(H7_MCP_PREFIX.length)
  const cut = rest.indexOf("_")
  if (cut < 0) return undefined
  const name = `${rest.slice(0, cut)}.${rest.slice(cut + 1)}`
  return isPluginTool(name) ? name : undefined
}

/** One input value in a confirm text: a string as it is, anything else as JSON, on one line and cut. */
function holeText(value: unknown): string {
  const text = typeof value === "string" ? value : JSON.stringify(value)
  const line = text.replace(/[\r\n\t]+/g, " ")
  const chars = [...line]
  return chars.length > MAX_HOLE ? `${chars.slice(0, MAX_HOLE - 1).join("")}…` : line
}

/**
 * A tool's confirm text (`Search notes for {query}`) with each `{field}`
 * hole filled from `input`. A hole the input has no value for stays as
 * written, so the card never says less than the author wrote.
 */
export function fillConfirm(text: string, input: unknown): string {
  const fields = input !== null && typeof input === "object" && !Array.isArray(input) ? (input as Record<string, unknown>) : {}
  return text.replace(/\{([^{}]*)\}/g, (hole, field: string) => {
    const value = Object.hasOwn(fields, field) ? fields[field] : undefined
    return value === undefined || value === null ? hole : holeText(value)
  })
}

/** The option that keeps "always allow this tool" at `scope`. */
export function alwaysAllowLabel(scope: RuleScope): string {
  return `Yes, and always allow this tool ${WHERE[scope]}`
}

/** What an approval card shows for a plugin tool's call. */
export interface PluginToolAsk {
  /** Its H7 name, `<plugin>.<tool>`. */
  name: string
  /** The rule "always allow this tool" keeps: the H7 name, whatever backend asked. */
  rule: string
  /** The tool's confirm text with the input filled in, when the tool has one. */
  says?: string
}

/** The tools as `tools.list` gives them: each name and its confirm text. */
export interface ToolConfirm {
  name: string
  confirm?: string
}

/**
 * What the card for a call of `tool` with `input` shows, when it is a
 * plugin tool; `tools` are the tools the server lists, for the confirm
 * text. Undefined for any other tool.
 */
export function pluginToolAsk(tool: string, input: unknown, view?: ToolViewLike, tools: readonly ToolConfirm[] = []): PluginToolAsk | undefined {
  const name = pluginToolName(tool, view)
  if (name === undefined) return undefined
  const confirm = tools.find((t) => t.name === name)?.confirm
  return { name, rule: name, ...(confirm ? { says: fillConfirm(confirm, input) } : {}) }
}
