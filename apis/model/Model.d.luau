--!strict
-- Model: one-off completions outside any thread, run with the user's own
-- backend CLI, no tools. Any model; no cap. Every call's tokens and cost are
-- recorded under the plugin and shown in /usage.

--- @since 2.0
export type CompleteSpec = {
	Prompt: string,
	System: string?,
	--- Alias or id; default the backend's small model ("haiku" for Claude).
	Model: string?,
	--- Default the backend that the invoking thread uses, else "claude".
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
	--- Errors: h7/model_failed, h7/model_timeout, h7/limited (plan limit hit).
	--- @since 2.0
	function Complete(self, spec: CompleteSpec): Future<Answer>
	--- Models the backends offer.
	--- @since 2.0
	function List(self): ReadValue<{ ModelInfo }>
end
