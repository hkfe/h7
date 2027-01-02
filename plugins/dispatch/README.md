# dispatch

`/dispatch <what went wrong>` reports a problem with H7 (or asks for
something) and has a local agent fix it, with nothing to watch.

1. It gathers debug details (H7's version, the system, the thread's
   backend and model, its recent events) and scrubs them, and your
   message, of home paths, user names, emails, tokens and ids.
2. A small model writes a title, a kind and a summary. Then a card in the
   thread asks `File "[Dispatch] <title>" on hkfe/h7?`. Cancel files
   nothing.
3. File files the issue with your own `gh`, labelled `dispatch`, its body
   opening with the Automated Internal Dispatch banner.
4. A new thread starts in a fresh worktree on `dispatch/<n>`, made from
   `origin/<base>` in `<repo>/.worktrees/dispatch-<n>` (a `.gitignore` in
   `.worktrees/` keeps it out of `git status`). It fixes the issue, pushes,
   and watches CI. The H7 Dispatch App opens the pull request. It never
   merges.
5. One note says "Dispatched #<n>". Each of the agent's turns fills the
   pull request's Debug section with its run; once the pull request is
   there, one more note gives its link. An agent thread closed without
   one is a failed dispatch.

Run it in a thread inside a clone of the repository (or set `clone`). H7
runs `git` and `gh` only in your workspaces: the folder you start a thread
in is one (from H7 0.6.2; before, add it to `workspaces.toml` in the H7 home).

- `/dispatch status`: the recent dispatches in a table, after cleaning up
  finished ones.
- `/dispatch clean`: only the cleanup, and what it did. The worktree and
  branch of each dispatch whose pull request is merged or closed go,
  unless it has uncommitted changes, commits its pull request does not
  have, or its agent still runs. The cleanup also runs when the plugin
  loads.
- `/dispatch edit`, then a newline, the title, a newline and the body:
  files that text as it is (scrubbed), without the model.

Where H7 refuses a step (running `git` or `gh`, setting the agent's
permission mode, giving it its instructions), dispatch says why in a note
and stops. An issue already filed gets a comment that no fix is being
worked on, and the worktree goes again.

## Settings

- `repo`: where issues and pull requests go (default `hkfe/h7`).
- `base`: the branch to fix. Default: your branch's upstream when it is on
  GitHub and may be a base, else the repository's default branch.
- `clone`: a clone to make worktrees in. Default: the thread's repository.
- `model`: the model that writes the summary (default `haiku`).
- `agent_model`, `agent_mode`: the agent's model and permission mode
  (default: the thread's model, and `bypassPermissions`).
- `events`: `full` also puts the thread's recent prompts, commands, paths
  and error output in the issue, scrubbed. Default: only kinds, tool names
  and sizes.
