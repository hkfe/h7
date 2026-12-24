# worktrees

## 0.5.0

- Plugin API v2: git work goes through the Git service (Worktrees,
  AddWorktree, RemoveWorktree, PruneWorktrees, DeleteBranch), so the plugin
  no longer runs git or parses its output; live threads come from Workspace.
- `/wt` is a table: branch, changes (dirty marker, ahead and behind), path
  and live thread.
- A relative `dir` starts at the main repository, not the chat's folder.
