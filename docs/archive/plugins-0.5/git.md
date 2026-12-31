# Git

Git in your threads' folders

Repository state, computed once per repository by H7 and shared.

Only your threads' folders: a string folder must be in $workspace (a
folder a thread runs in, or below it), compared as Fs compares paths
(see Fs.d.luau). For a tier that may not use $home, a thread in the
user's home or a folder holding it adds nothing, as in Fs.d.luau.
Outside it Watch and Status give nil, and Worktrees and the write calls
fail with h7/git_denied. A Session is always in it, unless its thread
runs in such a home folder and the tier may not use $home. As in Fs, a
network share, device or drive-relative path on Windows is refused from
its text, before any file or git call, unless it is under a $workspace
folder that is itself such a path.

String arguments are never read as git options: `git fetch
--upload-pack=<cmd>` would run a program, so Git write would give Exec.
A branch must pass `git check-ref-format --branch` and not start with
'-'; from goes after --end-of-options; remote must be the name of a
remote configured in that repository. Anything else fails with
h7/git_denied before git runs.

| | |
|---|---|
| Version | 2.0.0 |
| Set | extra |
| Stability | stable |
| Sensitivity | sensitive: one line each |

## Scopes

| Scope | What it lets a plugin do | Implies | Notes |
|---|---|---|---|
| `read` | Reads the git status, branches and worktrees of your threads' folders |  |  |
| `write` | Adds, removes and prunes git worktrees, deletes branches, and fetches | `read` |  |

## Git

### `Git:Watch`

```luau
function Watch(self, folder: string | Session): ReadValue<GitStatus?>
```

Live status of the repository containing folder (nil outside one). Updates on git changes and after each turn in a thread there. A Session stands for its thread's folder, so a plugin with git.read but not sessions.read can follow a window's thread (Window.Session).

Since 2.0. Needs `read`.

### `Git:Status`

```luau
function Status(self, folder: string | Session): Future<GitStatus?>
```

A fresh read now. A Session stands for its thread's folder.

Since 2.0. Needs `read`.

### `Git:Worktrees`

```luau
function Worktrees(self, folder: string): Future<{Worktree}>
```

Since 2.0. Needs `read`.

### `Git:AddWorktree`

```luau
function AddWorktree(self, folder: string, branch: string, path: string, from: string?): Future<Worktree>
```

Creates the branch when it does not exist, at from (a revision such as "origin/main", default HEAD); from with a branch that exists fails with h7/git_branch_exists. path must be in a worktree root, else it fails with h7/git_denied. The roots: $workspace; <MainRoot>.worktrees/ (the folder beside the main repository that holds its worktrees); the plugin's own $data; and the folder the calling plugin's `dir` setting names, which the user sets in config.toml (a plugin cannot save its own settings), on any drive, but never the user's home or a folder holding it. path is never a path Fs:Write refuses (the list in Fs.d.luau). branch and from follow the rule in the header (from goes after --end-of-options), else h7/git_denied.

Since 2.0. Needs `write`.

### `Git:RemoveWorktree`

```luau
function RemoveWorktree(self, folder: string, path: string): Future<boolean>
```

Refuses a dirty worktree or one with untracked files (git also deletes its ignored files). path must be in a worktree root, as for AddWorktree, else it fails with h7/git_denied.

Since 2.0. Needs `write`.

### `Git:PruneWorktrees`

```luau
function PruneWorktrees(self, folder: string | Session): Future<boolean>
```

Clears git's records of worktrees whose folder is gone (`git worktree prune`, for /wt prune). Never removes a folder. A Session stands for its thread's folder.

Since 2.0. Needs `write`.

### `Git:DeleteBranch`

```luau
function DeleteBranch(self, folder: string, branch: string, force: boolean?): Future<boolean>
```

force = false keeps an unmerged branch (h7/git_unmerged). branch follows the rule in the header, else h7/git_denied.

Since 2.0. Needs `write`.

### `Git:Fetch`

```luau
function Fetch(self, folder: string, remote: string?): Future<boolean>
```

remote, when given, must be the name of a remote configured in the repository, else h7/git_denied.

Since 2.0. Needs `write`.

## Types

### `GitStatus`

```luau
export type GitStatus = {
	--- The repository root (a worktree's own).
	Root: string,
	--- nil when detached.
	Branch: string?,
	--- The commit, full; short with string.sub(Head, 1, 7).
	Head: string,
	Detached: boolean,
	Upstream: string?,
	Ahead: number,
	Behind: number,
	--- Files by bucket, as `git status` lists them. Staged and Unstaged
	--- overlap: a partially staged file counts in both. Do not add them up
	--- for a file count; use Changed.
	Staged: number,
	Unstaged: number,
	Untracked: number,
	Conflicted: number,
	--- Files with any change (staged, unstaged, untracked or conflicted),
	--- each counted once: the "●3" of the git segment.
	Changed: number,
	--- Changed > 0.
	Dirty: boolean,
	--- A rebase, merge, cherry-pick or bisect in progress.
	Operation: ("rebase" | "merge" | "cherry-pick" | "bisect")?,
	--- The main repository's root, for a linked worktree.
	MainRoot: string?,
	--- origin's URL, with any user or password removed.
	Remote: string?,
}
```

Since 2.0.

### `Worktree`

```luau
export type Worktree = {
	Path: string,
	Branch: string?,
	Head: string,
	Main: boolean,
	Locked: boolean,
	Prunable: boolean,
	--- As GitStatus: files with any change, each counted once.
	Changed: number?,
	--- Changed > 0.
	Dirty: boolean?,
	Upstream: string?,
	Ahead: number?,
	Behind: number?,
}
```

One worktree of a repository, with its status: Worktrees reads it through the repository in $workspace, so a worktree outside it (a sibling in <repo>.worktrees/ with no thread) still has its /wt dirty marker and ahead/behind. The status fields are nil when Prunable (the folder is gone).

Since 2.0.
