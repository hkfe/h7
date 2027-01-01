# worktrees

## 0.9.2

- `/wt new` raises its own `worktrees/git_failed`, declared in `plugin.toml` `[errors]`, when git cannot check a branch out, instead of making H7's `h7/git_failed`. It matches `h7/git_not_repo` with `h7:Is`, which follows renames.

## 0.9.1

- Specs only: they run with H7's gates, and expect Git's `h7/no_workspace` refusal where the spec gives no workspace. No change in behaviour.

## 0.9.0

- Plugin API 3 (`schema = 4`): needs H7 0.6.0 or newer (`[h7] min`).
- Lists the `thread` scope `send`, which gives the new thread your task. H7 0.6 grants `thread` no scope a plugin does not list.

## 0.8.0

- Lists the scopes its calls need: `files` `write`, `exec` `run`, `threads` `create`. H7 0.6 grants a scope that is not basic only when the plugin lists it.

## 0.7.0

- `/wt`'s notes are H7 notes (`UI:Notify`) instead of toast mounts: they show in the window that ran it, a newer one replacing the older.

## 0.6.0

- Runs on H7 0.6, in the repository of the thread the command ran in (its folder comes from the thread's first log entry).
- Worktrees go in `<repo>/.worktrees/<branch>` instead of `<repo>.worktrees/` beside the repository: H7 0.6 keeps plugins inside your workspace. A `.gitignore` of `*` inside `.worktrees/` keeps them out of git status. The `dir` setting is gone for the same reason.
- `/wt new` with a task starts the thread and sends it the task; pick it in the chat list (a plugin cannot open it in your window on 0.6).
- `/wt list` is a card on the thread. It counts the threads started in each worktree; 0.6 does not tell plugins whether a thread is live, so enter no longer opens one and `/wt rm` no longer checks for a live thread (git still refuses a worktree with changes).
- A branch that already exists is checked out with `git worktree add` (the 0.6 Git service makes new branches only).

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
