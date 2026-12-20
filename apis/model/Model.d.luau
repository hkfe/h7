--!strict
-- Model: one-off completions outside any thread, run with the user's own
-- backend CLI, no tools. Any model; no cap. Every call's tokens and cost are
-- recorded under the plugin and shown in /usage.

--- @since 2.0
export type CompleteSpec = {
	Prompt: string,
	System: string?,
	--- Alias or id; default the backend's small model ("haiku" for Claude).
	--- It goes into the backend CLI's arguments, so it must be 1-64
	--- characters from A-Z a-z 0-9 . _ - [ ], not starting with '-' (v1
	--- model_name); anything else fails with h7/model_invalid.
	Model: string?,
	--- An enabled backend's id ("claude", "codex"); any other value fails
	--- with h7/model_invalid. Default the backend that the invoking thread
	--- uses, else "claude".
	Backend: string?,
	MaxTokens: number?,
	--- Default 60000.
	TimeoutMs: number?,
}

--- @since 2.0
export type Answer = {
	Text: string,
	Model: string,
	InputTokens: number,
	OutputTokens: number,
	CostUsd: number?,
}

--- @since 2.0
export type ModelInfo = { Id: string, Alias: string?, Label: string, Backend: string }

declare extern type Model with
	--- Errors: h7/model_invalid, h7/model_failed, h7/model_timeout,
	--- h7/limited (plan limit hit).
	--- @since 2.0
	function Complete(self, spec: CompleteSpec): Future<Answer>
	--- Models the backends offer.
	--- @since 2.0
	function List(self): ReadValue<{ ModelInfo }>
end
