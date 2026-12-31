# Tools

Gives the agent new tools: {tools}

Tools the agent can call, served by H7 over MCP to every Claude Code
thread whose folder does not turn the plugin off (Codex and ACP threads do
not get them yet). H7 0.5.0 refused them. plugin.toml declares each:

```text
[tools.status]
description = "The git status of the thread's folder"
read_only = true      # the install prompt offers "allow without asking"
input = { type = "object", properties = { path = { type = "string" } }, required = ["path"] }
```

input is the tool's JSON Schema, inline in plugin.toml: the fixed folder
layout (spec 13.1) holds no other file for it. tools/list sends it
before the plugin loads (spec 10.1), so a lazy tool is listed with its
arguments. With no input the tool takes none: { type = "object" }.

The agent sees "mcp__h7__<plugin>_<name>". Every call goes through H7's
approval gate; approvals narrowers see it like any tool.

Names: <name> matches ^[a-z][a-z0-9_]*$, and the whole
"mcp__h7__<plugin>_<name>" is at most 64 characters (Claude refuses
longer tool names). A plugin name can be 40 characters, which leaves 14
for <name>. `h7 plugin check` refuses a name that breaks either rule, and
so does H7 when it loads the manifest: tools/list goes to every thread,
so one bad name would break them all.

Limits (spec 10.1): at most 32 tools per plugin; each input schema at
most 16 KiB as JSON; a result over 256 KiB of text is cut, with a note
saying so.

| | |
|---|---|
| Version | 2.0.0 |
| Set | extra |
| Stability | preview |
| Sensitivity | powerful: one line each, marked |

## Parameters

| Parameter | Lists | Required | Values | Notes |
|---|---|---|---|---|
| `tools` | tool-list | yes |  |  |

## Tools

### `Tools:Register`

```luau
function Register(self, spec: ToolSpec): Handle
```

Since 2.0. Needs `tools`.

### `Tools.Called`

```luau
Called: Signal<ToolContext, string, "allowed" | "denied">
```

Fires for every call of this plugin's tools, after the gate answered.

A signal. Since 2.0.

## Types

### `JsonSchema`

```luau
export type JsonSchema = { [string]: any }
```

A JSON Schema object for the tool's input (draft 2020-12 subset: type, properties, required, items, enum, description, default).

Since 2.0.

### `ToolContext`

```luau
export type ToolContext = {
	Session: { read Id: string },
	--- The subagent calling. Always nil in Tools 2.0: the MCP call does not
	--- say which subagent makes it.
	AgentId: string?,
	CallId: string,
}
```

Who calls. Session holds only the calling thread's Id, not a Session handle: Sessions:Get(cx.Session.Id) gives the handle, with the Sessions service's scopes.

Since 2.0.

### `ToolOutput`

```luau
export type ToolOutput = { read Text: string } | { read Json: Json } | { read Error: string }
```

What a handler returns: text, or JSON (sent as text), or an error the agent sees (isError). Exactly one of the three: a result with two or more (or none) is rejected when the handler returns. The agent gets the error "h7/tool_output: return one of Text, Json or Error" and the plugin's log a line naming the tool. The type does not refuse it: luau-lsp 1.71.0 then also refuses { Text = "note " .. name }.

Since 2.0.

### `ToolSpec`

```luau
export type ToolSpec = {
	--- Must match a [tools.<name>] in plugin.toml.
	Name: string,
	--- Default: the manifest's input. When given it must equal it (as
	--- JSON), else Register raises h7/tool_schema: the agent was already
	--- shown the manifest's.
	Input: JsonSchema?,
	--- May yield (Await). Two limits: each slice of the handler between
	--- yields gets 1000 ms (the call budget), and the whole call, waits
	--- included, gets 30 s unless [tools.<name>] timeout_ms says more (at
	--- most 600000 ms, 600 s).
	Handler: (input: any, cx: ToolContext) -> ToolOutput,
}
```

Since 2.0.
