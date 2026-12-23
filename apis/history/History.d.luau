--!strict
-- History: what the backends stored on disk (every chat, not only H7's).
-- One read at a time per plugin; reads run off the plugin's VM.

--- Tokens by UTC day and model, each reply counted once.
--- @since 2.0
export type UsageRow = {
	Day: string,
	Model: string,
	Backend: string,
	InputTokens: number,
	OutputTokens: number,
	CacheCreationTokens: number,
	CacheReadTokens: number,
}

--- Model calls plugins made through the Model service.
--- @since 2.0
export type PluginUsageRow = {
	Day: string,
	Plugin: string,
	Model: string,
	Calls: number,
	InputTokens: number,
	OutputTokens: number,
	CostUsd: number,
}

--- @since 2.0
export type ChatSummary = {
	ChatId: string,
	Backend: string,
	Cwd: string,
	Title: string,
	UpdatedAtMs: number,
}

--- @since 2.0
export type HistoryBatch = {
	Chats: { ChatSummary },
	--- Pass to the next Scan; nil when done.
	Cursor: string?,
}

declare extern type History with
	--- @scope usage
	--- @since 2.0
	function Usage(self, opts: { SinceMs: number? }?): Future<{ UsageRow }>
	--- @scope usage
	--- @since 2.0
	function PluginUsage(self, opts: { SinceMs: number? }?): Future<{ PluginUsageRow }>
	--- One batch of chat summaries after cursor.
	--- @scope read
	--- @since 2.0
	function Scan(self, cursor: string?): Future<HistoryBatch>
	--- A stored chat's entries.
	--- @scope read
	--- @since 2.0
	function Read(self, chatId: string, limit: number?): Future<{ Entry }>
end
