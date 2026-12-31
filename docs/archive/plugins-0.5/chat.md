# Chat

Your chats

The stored conversation behind a thread: its name, pin, fork and
transcript. Per-plugin data about a chat lives in Storage (thread scope).

| | |
|---|---|
| Version | 2.0.0 |
| Set | core |
| Stability | stable |
| Sensitivity | sensitive: one line each |

## Scopes

| Scope | What it lets a plugin do | Implies | Notes |
|---|---|---|---|
| `read` | Reads your chats' names and their messages, including the commands the agent ran and their output, such as file contents |  |  |
| `write` | Renames, pins and forks your chats | `read` |  |

## Chat

### `Chat:Get`

```luau
function Get(self, chatId: string): ChatInfo?
```

Since 2.0. Needs `read`.

### `Chat:Of`

```luau
function Of(self, session: Session): ChatInfo?
```

The chat behind a thread, once it has an id.

Since 2.0. Needs `read`.

### `Chat:Transcript`

```luau
function Transcript(self, session: Session, limit: number?): Future<{Entry}>
```

The thread's stored entries, oldest first (at most `limit`, default 500, the newest kept). Claude threads only for now: another backend's fails with h7/unavailable.

Since 2.0. Needs `read`.

### `Chat:Rename`

```luau
function Rename(self, session: Session, name: string): string?
```

Name it; "" removes the name. Returns the cleaned name.

Since 2.0. Needs `write`.

### `Chat:Pin`

```luau
function Pin(self, session: Session, pinned: boolean): ()
```

Since 2.0. Needs `write`.

### `Chat:Fork`

```luau
function Fork(self, session: Session, opts: ForkOptions?): Future<Session>
```

A new thread with this thread's transcript. Fails with h7/unavailable on a backend that cannot fork (only Claude's can for now).

Since 2.0. Needs `write`.

### `Chat.Changed`

```luau
Changed: Signal<ChatInfo>
```

A chat was renamed or pinned (by anyone).

A signal. Since 2.0. Needs `read`.

## Types

### `ChatInfo`

```luau
export type ChatInfo = {
	Id: string,
	Name: string?,
	--- "user", or the plugin that set the name.
	NamedBy: string?,
	Pinned: boolean,
	Cwd: string,
	UpdatedAtMs: number,
}
```

Since 2.0.

### `Entry`

```luau
export type Entry =
	{ Type: "user", Id: string, Text: string, AtMs: number? }
	| { Type: "text", Id: string, Text: string, AtMs: number? }
	| { Type: "tool", Id: string, Call: ToolCall, Result: ToolResult? }
	| { Type: "compacted", PreTokens: number, PostTokens: number, AtMs: number? }
```

A stored transcript entry.

Since 2.0.

### `ForkOptions`

```luau
export type ForkOptions = {
	--- Default "fork: <name>".
	Name: string?,
	--- The entry the fork ends at, where the backend can.
	AtEntry: string?,
}
```

Since 2.0.
