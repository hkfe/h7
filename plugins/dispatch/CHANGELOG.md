# dispatch

## 0.5.3

- `/dispatch <message>`, `/dispatch status` and `/dispatch clean` work
  on a real server: their work waits on Git and the model, which a
  command's Run cannot do (`h7/not_async`), so it runs in a task.

## 0.5.2

- A default: H7 ships it and seeds it on first start, so it no longer needs installing.

## 0.5.1

- Passes `h7 plugin check` with luau-lsp, StyLua and selene installed:
  formatted as H7's `stylua.toml` says, the dispatches store typed at
  the call, and no optional string joined unchecked.

## 0.5.0

- Plugin API v2. The 1,118-line `init.luau` is split into `src/gather`,
  `src/file`, `src/agent`, `src/clean` and `src/status`.
- Scrubbing is H7's own (`Secrets:Redact`); the plugin's copy of the
  scrubber is gone.
- Worktrees are added and removed through the Git service, from the
  fetched base, beside the clone (`<repo>.worktrees/dispatch/<n>`) instead
  of under the H7 home. It works from a chat in a linked worktree too, and
  when the agent cannot start, its worktree and branch go again.
- `/dispatch status` is a table; Enter on a running dispatch opens its
  thread. Dispatches are kept across restarts (the last 20). One whose
  agent ended while H7 was off is finished at load or by `/dispatch
  status`, with its done or failed toast.
- Cleanup also clears a dispatch worktree whose folder is gone: it prunes
  git's record of it and deletes its branch.
- Outside a clone of the repository it now says so and files nothing: Git
  reaches only your threads' folders, so H7 no longer clones the
  repository under its home. A `clone` setting that is not a clone of the
  repository Git reaches is refused the same way, and cleanup leaves it
  alone.
- Settings are declared in `plugin.toml` (`[plugins.dispatch]`).
