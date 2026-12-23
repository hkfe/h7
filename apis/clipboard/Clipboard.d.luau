--!strict
-- Clipboard: done by the window, so it works over SSH (OSC 52).

declare extern type Clipboard with
	--- Copy in this window (default: the focused one). false if it cannot.
	--- @since 2.0
	function Copy(self, text: string, win: Window?): Future<boolean>
	--- Only during a key or command the user invoked: inside a CommandSpec
	--- or MapSpec Run, for inv.Window, and before that Run first yields
	--- (awaits a Future or waits). Anywhere else (IdleSpec.Run,
	--- CommandSpec.Complete, a timer, a signal, another window, or after
	--- the first yield) it reads nothing and the Future gives nil.
	--- @scope read
	--- @since 2.0
	function Read(self, win: Window): Future<string?>
end
