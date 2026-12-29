# Workspace

Sees which folders and repositories your threads are in

Folders as H7 sees them. One instance of a plugin serves every
folder; this is how it tells them apart. $workspace and path checks are
Fs's (see Fs.d.luau): on Windows a network share, device or
drive-relative path gives nil from its text, before any file call,
unless it is under a $workspace folder that is itself such a path.

| | |
|---|---|
| Version | 2.0.0 |
| Set | extra |
| Stability | stable |
| Sensitivity | basic: listed together |

## Workspace

### `Workspace.Folders`

```luau
Folders: ReadValue<{Folder}>
```

Folders with at least one thread, by Key, live.

Since 2.0.

### `Workspace:Describe`

```luau
function Describe(self, path: string): Folder?
```

Facts about a folder in $workspace (a thread's folder or below, by the rules of Fs.d.luau), cached and cheap. nil for any other path, and for one that is not a full path: without Fs read, a plugin cannot probe the disk through Workspace.

Since 2.0.

### `Workspace:FindUp`

```luau
function FindUp(self, dir: string, name: string): string?
```

The path of name in the nearest ancestor of dir (or dir itself) that holds it. dir must be a full path in $workspace, else nil; the walk may go above it, to find a repository root. name is one plain name, such as ".git": empty, ".", "..", or a name with /, \ or : (a path, an absolute or drive path, a network share, an alternate data stream) gives nil before any file call, on every system (v1 find_up parity).

Since 2.0.

### `Workspace:Inside`

```luau
function Inside(self, a: string, b: string): boolean
```

True if a lies inside b (or is b), by Key. Both must be full paths: anything else fails with h7/bad_argument.

Since 2.0.

## Types

### `Folder`

```luau
export type Folder = {
	--- The folder as threads report it.
	Path: string,
	--- Normalised for comparison: the same folder always gives the same Key,
	--- however it is written (no . or .., case ignored on Windows). Its form
	--- depends on the system (Windows keeps backslashes), so compare Keys
	--- with each other or use Inside, never with a literal path.
	Key: string,
	--- The repository root containing it, if any (a worktree's own root).
	Root: string?,
	--- The main repository for a linked worktree, else Root.
	MainRoot: string?,
	Trusted: boolean,
	--- Threads in it: every thread the server holds, dormant ones included
	--- (as Sessions.All); a closed thread leaves.
	Threads: number,
	--- Those threads, oldest first, as handles. Without sessions:read each
	--- is a read-only stand-in with only an Id, which is enough for
	--- Window:OpenSession, Window:OpenAgent and Windows:Showing (the
	--- worktrees plugin opens a thread that has no window); every other
	--- call that takes a Session refuses it, as it refuses a table that
	--- copies an Id.
	Sessions: { Session },
}
```

Since 2.0.
