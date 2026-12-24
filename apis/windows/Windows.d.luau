--!strict
-- Windows: the clients attached to this server, one Window per TUI window (or
-- other client view). UI surfaces render once per window.

--- @since 2.0
export type Size = { Columns: number, Rows: number }

--- What a client says it is.
--- @since 2.0
export type ClientInfo = {
	Kind: "tui" | "remote" | "other",
	Name: string,
	Version: string,
	--- The terminal or host, when the client knows it ("wezterm", "ssh").
	Host: string?,
}

--- One window.
--- @since 2.0
declare extern type Window with
	--- Stable for the window's life; never reused while the server runs.
	--- @since 2.0
	Id: number
	--- @since 2.0
	Client: ClientInfo
	--- Best-effort: 0 by 0 until the client reports its size (none does
	--- yet).
	--- @since 2.0
	Size: ReadValue<Size>
	--- The thread it shows, or nil on the home screen.
	--- @since 2.0
	Session: ReadValue<Session?>
	--- False when the terminal reported it lost focus. Best-effort: true
	--- while the window is open until the client reports focus (none does
	--- yet).
	--- @since 2.0
	Focused: ReadValue<boolean>
	--- Milliseconds since the last key or click, updated about once a second.
	--- Best-effort: 0 until the client reports input (none does yet), so a
	--- window counts as watched.
	--- @since 2.0
	IdleMs: ReadValue<number>
	--- False once the window closed: handles to it then do nothing.
	--- @since 2.0
	Open: ReadValue<boolean>

	--- Show another thread.
	--- @scope drive
	--- @since 2.0
	function OpenSession(self, session: Session): ()
	--- Open a subagent's transcript; Esc there runs `back` (an Input action id)
	--- or returns to the chat.
	--- @scope drive
	--- @since 2.0
	function OpenAgent(self, session: Session, agentId: string, opts: { Back: string? }?): ()
	--- Put text in the window's input, ready to edit and send.
	--- @scope drive
	--- @since 2.0
	function Compose(self, text: string): ()
	--- Start a new chat in the folder of the thread the window shows, or in
	--- cwd. cwd must be the folder of an open thread (compared as Fs
	--- compares paths, see Fs.d.luau), so a plugin cannot widen its own
	--- $workspace; any other folder, a subfolder too, fails with
	--- h7/unavailable. Without cwd, a window on the home screen (no thread)
	--- fails with h7/unavailable too.
	--- @scope drive
	--- @since 2.0
	function NewChat(self, cwd: string?): ()
	--- Open the chat picker.
	--- @scope drive
	--- @since 2.0
	function Resume(self): ()
	--- Carry on in session's folder with another coding agent: start a new,
	--- empty thread there on backend (an id from Backends.All) and show it.
	--- Nothing of the chat is carried over. Its permission mode (plan mode
	--- too) is session's when both backends name modes as Claude Code does,
	--- unless approvals are off; else the backend's default. opts.Name names
	--- the new thread. session is left as it was: a running turn finishes in
	--- the background. Fails with h7/unavailable, saying why, for a backend
	--- that is unknown, turned off or cannot start; no thread is added then.
	--- @scope drive
	--- @since 2.0
	function SwitchBackend(self, session: Session, backend: string, opts: { Name: string? }?): ()
end

declare extern type Windows with
	--- Every open window.
	--- @since 2.0
	All: ReadValue<{ Window }>
	--- The window that last had a key or click. Best-effort: until clients
	--- report input (none does yet), the window that connected last; nil
	--- with no window open.
	--- @since 2.0
	Focused: ReadValue<Window?>
	--- @signal
	--- @since 2.0
	Opened: Signal<Window>
	--- @signal
	--- @since 2.0
	Closed: Signal<Window>
	--- @since 2.0
	function Get(self, id: number): Window?
	--- Windows showing the thread.
	--- @since 2.0
	function Showing(self, session: Session): { Window }
end
