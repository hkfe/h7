# worktrees

## 0.5.2

- `h7 plugin check` passes with the Luau tools installed: path cleaning and the specs are typed; StyLua formatting. No change in behaviour.

## 0.5.1

- A default: H7 ships it and seeds it on first start, so it no longer needs installing.

## 0.5.0

- Plugin API v2: git work goes through the Git service (Worktrees,
  AddWorktree, RemoveWorktree, PruneWorktrees, DeleteBranch), so the plugin
  no longer runs git or parses its output; live threads come from Workspace.
- `/wt` is a table: branch, changes (dirty marker, ahead and behind), path
  and live thread.
- A relative `dir` starts at the main repository, not the chat's folder.
