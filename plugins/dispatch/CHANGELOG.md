# dispatch

## 0.9.4

- No longer a default plugin: a new H7 does not install it. It files issues on hkfe/h7 and runs its agent with `bypassPermissions`, a tool for H7's maintainers. `h7 plugin install dispatch` adds it; a copy you already have stays installed.

## 0.9.3

- Runs `gh` in the clone's folder. H7 0.6 runs a program only in a folder of a workspace, so every `gh` call (filing the issue, reading the default branch, finding the pull request) was refused and `/dispatch` could not file anything.
- Where H7 will not run `git` in the thread's folder, the note says so and why, instead of "run it in a thread inside a clone".
- Cleanup looks only in the clone setting and the clones dispatches were filed from, not in the folder of every thread, so it no longer makes refusals (and "plugin refused" notices) for folders outside your workspaces.

## 0.9.2

- With several accounts of one agent: the model call says which thread it is for, so its text goes only to the account that thread is on, and an issue names the agent without the account.

## 0.9.1

- Specs only: they run with H7's gates, and a declined consent for `git` is expected as a refusal again. No change in behaviour.

## 0.9.0

- Plugin API 3 (`schema = 4`): needs H7 0.6.0 or newer (`[h7] min`).
- Lists the `thread` scopes `control` (the agent's permission mode) and `send` (its instructions). H7 0.6 grants `thread` no scope a plugin does not list.

## 0.8.0

- Lists the scopes its calls need: `files` `write`, `git` `remote`, `threads` `create`, `backends` `complete`, `exec` `run`, `storage` `write`. H7 0.6 grants a scope that is not basic only when the plugin lists it.

## 0.7.0

- `/dispatch status` opens its table in the window that ran it, again each time, also after you closed it.
- Its notes are H7 notes (`UI:Notify`) instead of toast mounts: they show in the window that ran the command, and a newer note replaces an older one of the same dispatch.

## 0.6.1

- Specs only: a run H7 will not make is no longer expected to show as a Warden refusal; with first-use consent (#1749) it can fail before the Warden sees it. No change in behaviour.

## 0.6.0

- Runs on H7 0.6. The model call is `Backends:Complete`. The agent is a new thread (`Threads:Create`, then `Thread:At(t):SetMode` and `Send`), and its run is read from its log at each turn's end. Records are kept in the plugin's store.
- The question is a card in the thread with File and Cancel. Cancel no longer puts the command back in the input. `/dispatch status` is a screen with a table, and it no longer opens the agent's thread.
- Worktrees go in `<repo>/.worktrees/dispatch-<n>`, inside the repository and so in your workspace, as `/wt` puts its own.
- Scrubbing is the plugin's own again (`src/scrub.luau`): on 0.6 `Secrets:Redact` is for I0 callers only.
- A step H7 refuses or does not serve yet stops the dispatch with a toast that says why. Until H7 serves `thread.send`, an issue is filed but its agent does not start: the issue gets a comment saying so, and the worktree goes again.
- The chat details in the issue are the thread's backend and model; 0.6 gives plugins no context, cost or subagent counts.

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
