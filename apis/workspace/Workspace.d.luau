--!strict
-- Workspace: folders as H7 sees them. One instance of a plugin serves every
-- folder; this is how it tells them apart. $workspace and path checks are
-- Fs's (see Fs.d.luau): on Windows a network share, device or
-- drive-relative path gives nil from its text, before any file call,
-- unless it is under a $workspace folder that is itself such a path.

--- @since 2.0
export type Folder = {
	--- The folder as threads report it.
	Path: string,
	--- Normalised for comparison (slashes, case on Windows/macOS, no . or ..).
	Key: string,
	--- The repository root containing it, if any (a worktree's own root).
	Root: string?,
	--- The main repository for a linked worktree, else Root.
	MainRoot: string?,
	Trusted: boolean,
	--- Live threads in it.
	Threads: number,
	--- Those live threads, oldest first, as handles. Without sessions:read
	--- only their Id can be read, which is enough for Window:OpenSession:
	--- the worktrees plugin opens a live thread that has no window.
	Sessions: { Session },
}

declare extern type Workspace with
	--- Folders with at least one thread, live.
	--- @since 2.0
	Folders: ReadValue<{ Folder }>
	--- Facts about a folder in $workspace (a thread's folder or below),
	--- cached and cheap. nil for any other path: without Fs read, a plugin
	--- cannot probe the disk through Workspace.
	--- @since 2.0
	function Describe(self, path: string): Folder?
	--- The nearest ancestor of dir (or dir itself) containing name. dir must
	--- be in $workspace, else nil; the walk may go above it, to find a
	--- repository root. name is one plain name, such as ".git": empty, ".",
	--- "..", or a name with /, \ or : (a path, an absolute or drive path, a
	--- network share) gives nil before any file call (v1 find_up parity).
	--- @since 2.0
	function FindUp(self, dir: string, name: string): string?
	--- True if a lies inside b (or is b), by Key.
	--- @since 2.0
	function Inside(self, a: string, b: string): boolean
end
