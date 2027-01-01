# Backends

Sees which agent CLIs are available and what they can do

Agent CLIs and what each can do. Labels for modes, models and
efforts come from here, never from a plugin's own list of Claude names.

| | |
|---|---|
| Version | 2.1.0 |
| Set | extra |
| Stability | preview |
| Sensitivity | basic: listed together |

## Scopes

| Scope | What it lets a plugin do | Implies | Notes |
|---|---|---|---|
| `hooks` | Sees the raw hook events of the agent CLIs, with your prompts and every tool's input and output |  | powerful |

## Backends

### `Backends.All`

```luau
All: ReadValue<{BackendInfo}>
```

Since 2.0.

### `Backends:Get`

```luau
function Get(self, id: string): BackendInfo?
```

Since 2.0.

### `Backends:Of`

```luau
function Of(self, session: Session): BackendInfo
```

The backend a thread runs on.

Since 2.0.

### `Backends:ModelLabel`

```luau
function ModelLabel(self, backend: string, model: string): string
```

A short label for a model id ("claude-opus-5-5[1m]" -> "opus 5.5").

Since 2.0.

### `Backends:Usage`

```luau
function Usage(self, id: string): Future<UsageLimits?>
```

How much of its plan a backend has used, without a thread on it. Claude Code and Codex are asked now, which can take a few seconds; for another backend, and one that is off, it is what one of its threads last reported. nil if nothing is known. It fails with h7/unavailable, saying why, when the backend gives no answer (signed out, an older CLI, too slow).

Since 2.1.

### `Backends.Hook`

```luau
Hook: Signal<Session, RawHook>
```

Raw backend hook events (Claude's PreToolUse...). Observe only.

A signal. Since 2.0. Needs `hooks`.

## Types

### `Caps`

```luau
export type Caps = {
	Steer: boolean,
	Fork: boolean,
	Resume: boolean,
	Effort: boolean,
	Plan: boolean,
	Mcp: boolean,
	Subagents: boolean,
	UsageLimits: boolean,
}
```

Since 2.0.

### `Choice`

```luau
export type Choice = { Id: string, Label: string, Description: string }
```

Since 2.0.

### `BackendInfo`

```luau
export type BackendInfo = {
	Id: string,
	Name: string,
	Enabled: boolean,
	Experimental: boolean,
	Why: string?,
	Caps: Caps,
	Modes: { Choice },
	Models: { Choice },
	Efforts: { Choice },
}
```

Since 2.0.

### `RawHook`

```luau
export type RawHook = { Name: string, Payload: any }
```

Since 2.0.
