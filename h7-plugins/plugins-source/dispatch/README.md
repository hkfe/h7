# dispatch

Name an issue and get a reviewed pull request back. `/dispatch <issue>`
starts a fresh fixer agent in its own git worktree. A second agent reviews
the fix, and its findings go back to the fixer until it approves (at most 3
rounds). Then H7 pushes the branch, opens the PR with `gh`, tells the fixer
the outcome, closes both sessions and removes the worktree.

```
h7 plugin install dispatch
```

It needs an h7 with AgentTunnel (`h7.tunnel`) and durable jobs (`h7.job`),
plus `git` and the GitHub CLI (`gh`, logged in) on `PATH`.

## No prompts: one line in config.toml

The fixer and the reviewer run in the permission mode of the `mode` setting,
which defaults to `bypassPermissions`. H7 lets a plugin use a mode that
doesn't ask only when you grant it. Add this to `config.toml`:

```toml
[plugins.dispatch]
allow_modes = ["bypassPermissions"]
```

With the grant, the fixer and the reviewer run commands and edit files in
their worktree **without asking you**: the fixer installs, builds, tests and
commits on its own, and nothing waits for you to come back. The worktree is
a separate checkout on its own branch, so your working copy isn't touched.
But the agents run with your user's rights, and bypass doesn't sandbox them
to that folder. Only grant it for repositories and issues you trust.

Without the grant, the sessions use the backend's asking mode and the
dispatch says so once (`D3 · running in default mode: add [plugins.dispatch]
allow_modes = ["bypassPermissions"] to config.toml for no prompts`). Every
tool call then waits for your approval in the fixer's or the reviewer's
session. The dispatch tells you in yours when one is waiting.

For Codex, the same setting and grant map `bypassPermissions` to Codex's
`full-access`, and the asking fallback is `read-only`. `acceptEdits` has no
Codex equivalent, so a Codex dispatch with `mode = "acceptEdits"` asks, and
says so. With Claude, `mode = "acceptEdits"` (granted the same way) is a
middle ground: edits go through and commands still ask.

The plugin never writes `config.toml`. Only you grant a mode.

## What it does

`/dispatch <issue>` takes free text, a GitHub issue number (`#123` or
`123`) or an issue URL. For a GitHub issue it reads the title and body with
`gh issue view --json`. Then:

1. **Numbered.** The dispatch gets the next number of the repository:
   `D1`, `D2`, ... The numbers and every dispatch's record are kept in the
   plugin's data folder (`dispatches.json`), so they survive restarts.
2. **Worktree.** A new branch `dispatch/D<n>-<slug>` starts from the
   integration branch: `staging` if the repository has one, else `origin`'s
   default branch, else `main` or `master`. The `base` setting overrides
   this. The worktree lives in the plugin's data folder
   (`worktrees/<repo id>/D<n>`), so your repository gets no extra folder.
3. **Fixer.** A fresh session (role `fixer·D<n>`) starts in the worktree,
   so the repository's own `CLAUDE.md` / `AGENTS.md` apply. It is asked over
   AgentTunnel to investigate, fix, add tests and commit, and to end with a
   summary. Its final text is the answer (H7's auto-reply when its turn
   ends), so a "done" can't get lost. Anything it leaves uncommitted is
   committed for it. If it made no change, the dispatch stops and needs you.
4. **Reviewer.** A fresh session (role `reviewer·D<n>`) in the same
   worktree reviews the diff against the base and ends with
   `VERDICT: APPROVE` or `VERDICT: CHANGES` plus `path:line:` findings. On
   CHANGES the findings go to the fixer as an ask, its answer goes to the
   reviewer with the new diff, and the change is reviewed again. After 3
   rounds without an approval, or with no clear verdict, the dispatch stops
   with `needs you`.
5. **PR.** On APPROVE the branch is pushed to `origin` and
   `gh pr create` opens a PR against the integration branch. Its body starts
   with `Received triage from internal dispatch`, then the issue link (or the
   free text, quoted), the fixer's summary, the review rounds, and
   `Closes #N` for a GitHub issue. The fixer is told the outcome over the
   tunnel, so it isn't left waiting.
6. **Cleanup.** The fixer and reviewer sessions close, the worktree is
   removed, and the local branch is deleted once it's on `origin`. The
   dispatch is `done`, with the PR link.

On a failure or a cancel, the dispatch cleans up the same way, but keeps
the local branch if it has commits that were never pushed, and says so. On
`needs you`, the sessions and the worktree stay so you can step in (switch
to the fixer and carry on). `/dispatch cancel D<n>` cleans up when you're
done.

Progress shows as lines in the session that ran `/dispatch`:
`D3 · dispatched: #171 Crash on start → dispatch/D3-crash-on-start from staging`,
`D3 · reviewing (round 2)`, `D3 · PR #172 opened: …`,
`D3 · done: PR #172 · sessions closed, worktree removed`. Its status
segment shows the running dispatches (`D3 reviewing (round 2)`). The session
switcher shows the dispatch sessions by role (`fixer·D3`, `reviewer·D3`).

Each dispatch is a durable job, so it also shows in `/jobs`. A plugin
reload or a server restart doesn't lose it: it goes on from its last step,
re-asking the fixer or the reviewer if their turn was cut off. After a
restart, its progress lines show as toasts, because the session that started
it can't be named any more.

## Commands

| Command | What it does |
|---|---|
| `/dispatch <issue>` | Start a dispatch: free text, `#123`, `123` or `https://github.com/<owner>/<repo>/issues/<n>`. |
| `/dispatch` | Open the list of the repository's dispatches (number, issue, phase, sessions, branch, PR, age). Enter shows a dispatch's details, opens its fixer or reviewer session, or cancels it after a yes/no. |
| `/dispatch list` | The same list as text. |
| `/dispatch cancel D<n>` | Cancel a dispatch: stop it, close its sessions, remove its worktree. |

## Settings

| Key | Default | Meaning |
|---|---|---|
| `mode` | `"bypassPermissions"` | Permission mode of the fixer and the reviewer. A mode that doesn't ask needs `allow_modes` (above); without the grant they use the asking mode. |
| `backend` | `""` | Backend of the fixer and the reviewer; `""` means the backend of the session that ran `/dispatch`. |
| `base` | `""` | Branch to start from and open the PR against; `""` means `staging` if it exists, else the default branch. |
| `timeout_min` | `120` | Most minutes the fixer or the reviewer may take for one turn (1 to 240). |
| `max_diff_kb` | `32` | Most KiB of diff in the review prompt (4 to 512); the reviewer reads the rest itself. |

## Permissions

- `exec = ["git", "gh"]`: worktrees, commits, push and cleanup; reading
  issues and opening the PR with your `gh` login.
- `sessions = "drive"`: starts, asks, tells and closes the fixer and
  reviewer sessions.
- `fs = { write = ["{data}"] }`: the records file in the plugin's own data
  folder.

## Not yet

- A fixer can't ask for sub-dispatches of its own. Run `/dispatch` again
  (from any session in the repository, the fixer's included).
- A dispatch that needs you can't be resumed with a click. Switch to the
  fixer and finish by hand, or cancel it.
