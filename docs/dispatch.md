# /dispatch

`/dispatch <what went wrong>` reports a problem with H7 and has it fixed.
It is a registry plugin, not a default: `h7 plugin install dispatch`.

## What it does

1. Gathers debug details: H7's version and the branch it was built from,
   the system, the chat's model, mode and state, and its recent events
   (tool calls, tool errors, warnings). It scrubs them, and your message,
   of home paths, user names, emails, tokens and keys, and account and
   session ids.
2. Asks a small model (Haiku, with your Claude account) for a title and a
   summary.
3. Shows the whole issue. `enter` posts it, `e` puts it in the input to
   edit (send it back as it is: `/dispatch edit`, the title, a blank line,
   the body), `esc` or `ctrl+c` cancels. Nothing leaves your computer
   before you post. Each chat has its own issue and box: `enter` in one
   window never posts what another chat is writing, and what happens next
   (`filed ...`, the agent starting, failures) shows in the chat that
   posted it.
4. Files it on `hkfe/h7` with your own `gh`, labelled `dispatch` (without
   the label if you may not add labels).
5. Starts a Claude session of yours in the background (`ctrl+b` shows it)
   in a fresh git worktree on `dispatch/<n>-<slug>`. The agent reads the
   issue and the code, fixes the problem with a test, reviews its own diff
   for at most 3 rounds, pushes (to your fork when you cannot push to
   `hkfe/h7`) and opens a pull request that says `Fixes #<n>` and that it
   came from /dispatch.

   The agent runs in `bypassPermissions` mode: it edits files and runs
   commands without asking, so a dispatch finishes while you are away. It
   works in its own worktree, but nothing stops a command from reaching
   outside it. Set `agent_mode = "acceptEdits"` to approve its commands.

The first time, H7 asks whether the plugin may use the model, run `gh`
and `git`, and start sessions (in `bypassPermissions` mode, which needs
its own `bypass` permission); your answers are kept in `config.toml`.

## What you need

- `gh`, signed in (`gh auth login`), and `git`.
- A clone of `hkfe/h7` for the worktrees: the chat's folder if it is one,
  else `dispatch.clone`, else H7 clones it once into
  `<h7-home>/dispatch/hkfe-h7`. Worktrees go to
  `<h7-home>/dispatch/worktrees/`; remove one with
  `git worktree remove <path>` once its pull request is merged.

## Settings

```toml
[dispatch]
repo = "hkfe/h7"      # where issues and pull requests go
base = "master"       # the branch to fix; default: the one H7 was built from, if the repo has it
clone = "D:/src/h7"   # a clone of the repo for the worktrees
model = "haiku"       # writes the summary
agent_model = "opus"  # the agent's model; default: yours
agent_mode = "acceptEdits"  # the agent's permission mode; default: bypassPermissions
```

## The dispatch bot (maintainers)

`.github/workflows/dispatch-bot.yml` runs on `pull_request` (opened,
reopened, synchronize, edited) for pull requests from `dispatch/<n>`
branches of `hkfe/h7` itself; forks are skipped. If issue `#<n>` was filed
by /dispatch (its body starts with `<!-- h7-dispatch v2 -->`, or `v1` from
older versions), then, as the **H7 Dispatch** GitHub App:

1. `dispatch-link` adds the `dispatch` label and posts one status comment:
   the issue, the branch, the agent's run (the `- Agent:`, `- Time:`,
   `- Tests:` ... lines of the pull request's `## Debug` section) and
   "CI: running". Later events update the same comment.
2. `dispatch-ci` waits for the pull request's other checks (at most an
   hour), then updates the comment: passed, or failed with links to the
   jobs that failed.

It runs `.github/scripts/dispatch_bot.py` from the base commit and never
checks out or runs the pull request's code; pull request values reach it
only through `env`. `tools/test_dispatch_bot.py` tests it against a fake
`gh` (`python -m unittest discover -s tools`).

Why not `pull_request_target` or `workflow_run`: GitHub runs those only
from the default branch (`staging`), so the bot never ran while it lived on
`preview-iteration02`. A `pull_request` workflow runs from the pull
request's branch and gets the repo's secrets when that branch is in this
repo, which is where /dispatch pushes; the CI wait is a job of the same
workflow instead of a `workflow_run` follow-up.

If the App's secrets are not set, `dispatch-link` fails with "the H7
Dispatch App's secrets are not set: DISPATCH_APP_ID ..." on every dispatch
pull request; it never passes silently.

### Setup, once, by the repo owner

1. Create the App from `.github/dispatch-app.json`: on GitHub, Settings →
   Developer settings → GitHub Apps → New GitHub App, with
   - name `H7 Dispatch` (or any free name), homepage the repo's URL;
   - Webhook: **off** (uncheck Active);
   - Repository permissions: Issues **Read and write**, Pull requests
     **Read and write** (Metadata read is automatic); nothing else;
   - no events; "Only on this account".
2. On the App's page: note its **App ID**, then Generate a private key
   (a `.pem` file downloads).
3. Install App → install it on `hkfe/h7` only.
4. In `hkfe/h7` → Settings → Secrets and variables → Actions, add
   - `DISPATCH_APP_ID`: the App ID;
   - `DISPATCH_APP_PRIVATE_KEY`: the whole `.pem` file's text.
   Then delete the downloaded `.pem`.
5. The `dispatch` label already exists; keep it.

### Checking the App

- **Installed on the repo**: `hkfe/h7` → Settings → Integrations → GitHub
  Apps lists **H7 Dispatch**, with access to `hkfe/h7` (Configure shows
  "Only select repositories: hkfe/h7" or all). If it is missing,
  `dispatch-link` fails at "The App's token".
- **Secrets set**: `gh secret list --repo hkfe/h7` lists
  `DISPATCH_APP_ID` and `DISPATCH_APP_PRIVATE_KEY` (names only; values are
  never shown). If one is missing, `dispatch-link` fails at "The App's
  secrets are set", naming it.
- **End to end**: run a real `/dispatch` (or push a `dispatch/<n>` branch
  for an issue /dispatch filed and open a draft pull request). Within a
  minute, Actions → Dispatch bot shows a run, the pull request has the
  `dispatch` label and a comment by `h7-dispatch[bot]` with "CI: running";
  when CI ends, the comment says passed or failed.
