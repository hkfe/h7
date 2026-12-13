# dispatch

`/dispatch <what's wrong>` turns a one-line problem into a merged fix on
hkfe/h7:

1. It files a GitHub issue on hkfe/h7 (label `dispatch`) with your text and
   scrubbed debug info: emails, tokens, keys, your user name and home paths
   are removed before anything leaves your machine.
2. It starts a fix session in a fresh worktree on branch `dispatch/<N>`; the
   agent fixes the issue with tests and opens a PR against `staging` titled
   `(dispatch/#N): …`; its body opens with "Received triage from internal
   dispatch" and `Fixes #N`.
3. A second, fresh session reviews the PR. Requested changes go back to the
   fix session, at most 3 rounds.
4. When the review approves and every CI check is green, the plugin merges
   the PR with `--rebase` and removes the worktree. Otherwise it stops and
   tells you.

A **Dispatch** panel lists the jobs. `/dispatch-stop N` stops one;
`/dispatch-selftest` runs the scrubber's tests (they also run at every load).

## Permissions

`exec = ["gh", "git"]` and `sessions = "drive"`. `gh` must be logged in with
access to hkfe/h7.

The fix and review sessions ask for your approval in your H7 window. To let
them run unattended, grant bypass to this plugin in `config.toml` (plugins
cannot write this):

```toml
[plugins.dispatch]
allow_modes = ["bypassPermissions"]
```

With that grant a dispatch goes from your text to a merge into `staging`
with no person approving agent actions; the review session and CI are the
only checks.

## Settings

`h7 config get plugins.dispatch`: `dry_run` (print GitHub-changing commands
instead of running them), `fix` (false: only file the issue), `checkout`
(local clone; default `<H7_HOME>/dispatch/h7`), `backend`, `max_rounds` (3),
`ci_timeout_min` (90).

## Needs

The H7 UI branch's plugin API (`h7.ui.pick`, `permission_mode` on
`h7.sessions.create` and the `allow_modes` grant). Saving the plugin's files
reloads it, which stops running dispatches.
