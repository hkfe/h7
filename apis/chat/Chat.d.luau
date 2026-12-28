--!strict
-- Chat: the stored conversation behind a thread: its name, pin, fork and
-- transcript. Per-plugin data about a chat lives in Storage (thread scope).

--- @since 2.0
export type ChatInfo = {
	Id: string,
	Name: string?,
	--- "user", or the plugin that set the name.
	NamedBy: string?,
	Pinned: boolean,
	Cwd: string,
	UpdatedAtMs: number,
}

--- A stored transcript entry.
--- @since 2.0
export type Entry =
	{ Type: "user", Id: string, Text: string, AtMs: number? }
	| { Type: "text", Id: string, Text: string, AtMs: number? }
	| { Type: "tool", Id: string, Call: ToolCall, Result: ToolResult? }
	| { Type: "compacted", PreTokens: number, PostTokens: number, AtMs: number? }

--- @since 2.0
export type ForkOptions = {
	--- Default "fork: <name>".
	Name: string?,
	--- The entry the fork ends at, where the backend can.
	AtEntry: string?,
}

declare extern type Chat with
	--- @scope read
	--- @since 2.0
	function Get(self, chatId: string): ChatInfo?
	--- The chat behind a thread, once it has an id.
	--- @scope read
	--- @since 2.0
	function Of(self, session: Session): ChatInfo?
	--- The thread's stored entries, oldest first (at most `limit`, default 500,
	--- the newest kept). Claude threads only for now: another backend's fails
	--- with h7/unavailable.
	--- @scope read
	--- @since 2.0
	function Transcript(self, session: Session, limit: number?): Future<{ Entry }>
	--- Name it; "" removes the name. Returns the cleaned name.
	--- @scope write
	--- @since 2.0
	function Rename(self, session: Session, name: string): string?
	--- @scope write
	--- @since 2.0
	function Pin(self, session: Session, pinned: boolean): ()
	--- A new thread with this thread's transcript. Fails with h7/unavailable
	--- on a backend that cannot fork (only Claude's can for now).
	--- @scope write
	--- @since 2.0
	function Fork(self, session: Session, opts: ForkOptions?): Future<Session>
	--- A chat was renamed or pinned (by anyone).
	--- @scope read
	--- @signal
	--- @since 2.0
	Changed: Signal<ChatInfo>
end
