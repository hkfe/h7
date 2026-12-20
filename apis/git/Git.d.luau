--!strict
-- Git: repository state, computed once per repository by H7 and shared.
--
-- Only your threads' folders: a string folder must be in $workspace (a
-- folder a thread runs in, or below it), compared as Fs compares paths
-- (see Fs.d.luau). Outside it Watch and Status give nil, and Worktrees and
-- the write calls fail with h7/git_denied. A Session is always in it.

--- @since 2.0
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

--- @since 2.0
export type Worktree = {
	Path: string,
	Branch: string?,
	Head: string,
	Main: boolean,
	Locked: boolean,
	Prunable: boolean,
}

declare extern type Git with
	--- Live status of the repository containing folder (nil outside one).
	--- Updates on git changes and after each turn in a thread there.
	--- A Session stands for its thread's folder, so a plugin with git.read
	--- but not sessions.read can follow a window's thread (Window.Session).
	--- @scope read
	--- @since 2.0
	function Watch(self, folder: string | Session): ReadValue<GitStatus?>
	--- A fresh read now. A Session stands for its thread's folder.
	--- @scope read
	--- @since 2.0
	function Status(self, folder: string | Session): Future<GitStatus?>
	--- @scope read
	--- @since 2.0
	function Worktrees(self, folder: string): Future<{ Worktree }>
	--- Creates the branch from HEAD when it does not exist. path must be in
	--- $workspace or in <MainRoot>.worktrees/ (the folder beside the main
	--- repository that holds its worktrees), and never a path Fs:Write
	--- refuses (the list in Fs.d.luau); else it fails with h7/git_denied.
	--- @scope write
	--- @since 2.0
	function AddWorktree(self, folder: string, branch: string, path: string): Future<Worktree>
	--- Refuses a dirty worktree or one with untracked files.
	--- @scope write
	--- @since 2.0
	function RemoveWorktree(self, folder: string, path: string): Future<boolean>
	--- Clears git's records of worktrees whose folder is gone (`git
	--- worktree prune`, for /wt prune). Never removes a folder. A Session
	--- stands for its thread's folder.
	--- @scope write
	--- @since 2.0
	function PruneWorktrees(self, folder: string | Session): Future<boolean>
	--- force = false keeps an unmerged branch (h7/git_unmerged).
	--- @scope write
	--- @since 2.0
	function DeleteBranch(self, folder: string, branch: string, force: boolean?): Future<boolean>
	--- @scope write
	--- @since 2.0
	function Fetch(self, folder: string, remote: string?): Future<boolean>
end
