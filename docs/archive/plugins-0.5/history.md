# History

The chats stored on this computer

What the backends stored on disk (every chat, not only H7's).
One read at a time per plugin, in the order asked, shared with
Chat:Transcript; reads run off the plugin's VM. A plugin may have 64 reads
waiting: one more raises h7/too_many. A backend whose files cannot be read
fails the Future with h7/history_failed.

| | |
|---|---|
| Version | 2.0.0 |
| Set | power |
| Stability | stable |
| Sensitivity | powerful: one line each, marked |

## Scopes

| Scope | What it lets a plugin do | Implies | Notes |
|---|---|---|---|
| `usage` | Reads token counts and costs of your stored chats (no text) |  |  |
| `read` | Reads every stored chat on this computer, including its text | `usage` |  |

## History

### `History:Usage`

```luau
function Usage(self, opts: {SinceMs: number?}?): Future<{UsageRow}>
```

Every backend's tokens, sorted by day, backend and model. With `SinceMs` (Unix ms, 0 or more), only replies from then on. Raises h7/bad_argument for another `SinceMs`.

Since 2.0. Needs `usage`.

### `History:PluginUsage`

```luau
function PluginUsage(self, opts: {SinceMs: number?}?): Future<{PluginUsageRow}>
```

Model's per-plugin ledger, every plugin's calls. `SinceMs` as for Usage, and raises h7/bad_argument the same way.

Since 2.0. Needs `usage`.

### `History:Scan`

```luau
function Scan(self, cursor: string?): Future<HistoryBatch>
```

One batch of at most 200 chat summaries after `cursor` (nil: from the start). The order is stable but not by time: backend, then chat id, so finding the newest chats means reading every batch and sorting by UpdatedAtMs. A chat with no user message yet is left out (Read still finds it).

Since 2.0. Needs `read`.

### `History:Read`

```luau
function Read(self, chatId: string, limit: number?): Future<{Entry}>
```

A stored chat's entries, a list of Chat's [Entry](chat.md#entry), oldest first: at most `limit` (default 500, at most 5000), the newest kept. Raises h7/bad_argument when `limit` is less than 1. The Future fails with h7/not_found when no backend has the chat.

Since 2.0. Needs `read`.

## Types

### `UsageRow`

```luau
export type UsageRow = {
	Day: string,
	Model: string,
	Backend: string,
	InputTokens: number,
	OutputTokens: number,
	CacheCreationTokens: number,
	CacheReadTokens: number,
}
```

Tokens by UTC day and model, each reply counted once.

Since 2.0.

### `PluginUsageRow`

```luau
export type PluginUsageRow = {
	Day: string,
	Plugin: string,
	Model: string,
	Calls: number,
	InputTokens: number,
	OutputTokens: number,
	CostUsd: number,
}
```

Model calls plugins made through the Model service.

Since 2.0.

### `ChatSummary`

```luau
export type ChatSummary = {
	ChatId: string,
	--- The backend that stored it, like "claude".
	Backend: string,
	--- The folder the chat ran in; "" when the backend did not record it.
	Cwd: string,
	Title: string,
	--- When its file last changed, in Unix ms.
	UpdatedAtMs: number,
}
```

Since 2.0.

### `HistoryBatch`

```luau
export type HistoryBatch = {
	Chats: { ChatSummary },
	--- Pass to the next Scan; nil when done. Opaque: do not build one.
	Cursor: string?,
}
```

Since 2.0.
