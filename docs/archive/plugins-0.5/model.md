# Model

Asks AI models questions with your account (it may cost you money or usage)

One-off completions outside any thread, run with the user's own
backend CLI (v1 h7.complete). A call runs headless, with no tools, no
MCP servers, no hooks, only the user's own settings (never a folder's)
and nothing saved. Only the claude backend gives this today; another
backend serves Model once it gives the same, each point tested. At most
4 calls run at once, for all plugins together; one more fails at once
with h7/too_many, before any CLI starts. Any model; no spending cap.
Every call's tokens and cost are recorded under the plugin and shown in
/usage.

| | |
|---|---|
| Version | 2.0.0 |
| Set | power |
| Stability | stable |
| Sensitivity | powerful: one line each, marked |

## Model

### `Model:Complete`

```luau
function Complete(self, spec: CompleteSpec): Future<Answer>
```

Errors: h7/model_invalid (a bad spec, see CompleteSpec; nothing runs), h7/model_failed, h7/model_timeout, h7/too_many (4 calls already running), h7/limited (the backend's plan limit is hit, until it resets; nothing runs), h7/unavailable (no Backend given and the default one is off, or the server is stopping).

Since 2.0.

### `Model:List`

```luau
function List(self): ReadValue<{ModelInfo}>
```

Models the backends offer.

Since 2.0.

## Types

### `CompleteSpec`

```luau
export type CompleteSpec = {
	--- Not blank, else h7/model_invalid.
	Prompt: string,
	System: string?,
	--- Alias or id; default the backend's small model ("haiku" for Claude).
	--- It goes into the backend CLI's arguments, so it must be 1-64
	--- characters from A-Z a-z 0-9 . _ - [ ], not starting with '-' (v1
	--- model_name); anything else fails with h7/model_invalid.
	Model: string?,
	--- An enabled backend's id that serves Model (today only "claude"); any
	--- other value fails with h7/model_invalid. Default the backend that the
	--- invoking thread uses if it serves Model, else "claude"; with no
	--- Backend given, a default backend that is off fails with
	--- h7/unavailable.
	Backend: string?,
	--- The most the answer may use: a whole number from 1 to 64000, default
	--- 1024; anything else fails with h7/model_invalid. The answer's text is
	--- also cut to about 4 characters a token.
	MaxTokens: number?,
	--- Default 60000; at most 600000, else h7/model_invalid. Above 0; a
	--- longer one is refused, not cut. Writing the prompt counts.
	TimeoutMs: number?,
}
```

Since 2.0.

### `Answer`

```luau
export type Answer = {
	Text: string,
	Model: string,
	InputTokens: number,
	OutputTokens: number,
	CostUsd: number?,
}
```

Since 2.0.

### `ModelInfo`

```luau
export type ModelInfo = { Id: string, Alias: string?, Label: string, Backend: string }
```

Since 2.0.
