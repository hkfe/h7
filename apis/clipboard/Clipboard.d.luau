--!strict
-- Clipboard: done by the window, so it works over SSH (OSC 52).

declare extern type Clipboard with
	--- Copy in this window (default: the focused one). false if it cannot.
	--- @since 2.0
	function Copy(self, text: string, win: Window?): Future<boolean>
	--- Only during a key or command the user invoked.
	--- @scope read
	--- @since 2.0
	function Read(self, win: Window): Future<string?>
end
