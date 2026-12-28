--!strict
-- Backends: agent CLIs and what each can do. Labels for modes, models and
-- efforts come from here, never from a plugin's own list of Claude names.

--- @since 2.0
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

--- @since 2.0
export type Choice = { Id: string, Label: string, Description: string }

--- @since 2.0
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

--- @since 2.0
export type RawHook = { Name: string, Payload: any }

declare extern type Backends with
	--- @since 2.0
	All: ReadValue<{ BackendInfo }>
	--- @since 2.0
	function Get(self, id: string): BackendInfo?
	--- The backend a thread runs on.
	--- @since 2.0
	function Of(self, session: Session): BackendInfo
	--- A short label for a model id ("claude-opus-5-5[1m]" -> "opus 5.5").
	--- @since 2.0
	function ModelLabel(self, backend: string, model: string): string
	--- How much of its plan a backend has used, without a thread on it. Claude
	--- Code and Codex are asked now, which can take a few seconds; for another
	--- backend, and one that is off, it is what one of its threads last
	--- reported. nil if nothing is known. It fails with h7/unavailable, saying why, when the
	--- backend gives no answer (signed out, an older CLI, too slow).
	--- @since 2.1
	function Usage(self, id: string): Future<UsageLimits?>
	--- Raw backend hook events (Claude's PreToolUse...). Observe only.
	--- @scope hooks
	--- @signal
	--- @since 2.0
	Hook: Signal<Session, RawHook>
end
