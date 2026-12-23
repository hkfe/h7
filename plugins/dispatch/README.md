# dispatch

`/dispatch <what went wrong>` reports a problem with H7 (or asks for
something) and has a local agent fix it, with nothing to watch.

1. It gathers debug details (H7's version, the system, the chat's model
   and state, its recent event kinds) and scrubs them, and your message,
   of home paths, user names, emails, tokens and ids.
2. A small model writes a title, a kind and a summary. Then one line asks
   `File "[Dispatch] <title>" on hkfe/h7?`. Esc files nothing and puts the
   command back in your input.
3. Enter files the issue with your own `gh`, labelled `dispatch`, its body
   opening with the Automated Internal Dispatch banner.
4. A background thread starts in a fresh worktree on `dispatch/<n>`, made
   from `origin/<base>` beside your clone
   (`<repo>.worktrees/dispatch/<n>`). It fixes the issue, pushes, and
   watches CI. The H7 Dispatch App opens the pull request. It never merges.
5. One toast says "Dispatched #<n>". When the agent is done, one more: the
   pull request's link, or what failed. Each of its turns fills the pull
   request's Debug section with its run.

Run it in a chat inside a clone of the repository (or set `clone`).

- `/dispatch status`: the recent dispatches in a table, after cleaning up
  finished ones. Enter on a running one opens its thread.
- `/dispatch clean`: only the cleanup, and what it did. The worktree and
  branch of each dispatch whose pull request is merged or closed go,
  unless it has uncommitted changes, commits its pull request does not
  have, or a thread still works there. The cleanup also runs when the
  plugin loads.
- `/dispatch edit`, then a newline, the title, a newline and the body:
  files that text as it is (scrubbed), without the model.

## Settings

- `repo`: where issues and pull requests go (default `hkfe/h7`).
- `base`: the branch to fix. Default: your branch's upstream when it is on
  GitHub and may be a base, else the repository's default branch.
- `clone`: a clone to make worktrees in. Default: the chat's repository.
- `model`: the model that writes the summary (default `haiku`).
- `agent_model`, `agent_mode`: the agent's model and permission mode
  (default: yours, and `bypassPermissions`).
- `events`: `full` also puts the chat's recent prompts, commands, paths and
  error output in the issue, scrubbed. Default: only kinds, tool names and
  sizes.
