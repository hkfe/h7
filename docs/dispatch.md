# /dispatch

`/dispatch <what went wrong>` reports a problem with H7 and has it fixed.
It is a registry plugin, not a default: `h7 plugin install dispatch`.

## What it does

`/dispatch <text>` asks once, in one line, before anything goes to the
public repo:

```
File "[Dispatch] <title>" on hkfe/h7?  Enter file · Esc cancel
```

Enter files the issue, starts the agent, shows one toast ("Dispatched
#123") and gets out of the way. Esc files nothing: one toast ("Dispatch
cancelled") and the command goes back in the input, to edit or send
again. There is nothing to watch:
no box, panel or sidebar. When the agent is done, one more toast gives
the pull request's link ("Dispatch #123 done: https://...") or what went
wrong. `/dispatch status` lists this folder's recent dispatches when you
ask, and `/dispatch clean` removes finished ones (see "Cleanup" below).

The plugin keeps its dispatches in memory only. When H7 reloads the
scripts (any plugin installed, updated or removed, or any script edited)
while an agent runs, that dispatch's "done" or "failed" toast does not
come, `/dispatch status` no longer lists it, and the pull request's Debug
section counts only the tools and commands run after the reload. The
agent itself goes on and still opens its pull request: find it on
GitHub, from the `dispatch/<n>` branch.

1. Picks the branch to fix (see "The base branch" below) and gathers
   debug details: H7's version and the branch it was built from, the
   base and how your checkout compares with it, the system, the chat's model, mode and state, and its recent events.
   The events are only their kinds, tool names and sizes ("user: a
   prompt, 120 chars", "tool_call: Bash", "tool error"): none of your
   prompts, commands, paths, tool output or notice texts, since the issue
   is public and the chat may be about a private project. Set
   `events = "full"` to include them. It scrubs all of it, and your
   message, of home paths, user names, emails, tokens and keys, and
   account and session ids.
2. Asks a small model (Haiku, with your Claude account) for a title, a
   kind (fix, feature or chore) and a summary.
3. Files `[Dispatch] <title>` on `hkfe/h7` with your own `gh`, labelled
   `dispatch` (without the label if you may not add labels). Its body
   opens with `<!-- h7-dispatch v2 -->` and the line "Automated Internal
   Dispatch, filed from H7 by /dispatch". It is filed once you press
   Enter on the one-line ask (its title and repo; there is no preview of
   the body), so only send what may be public; the scrubbing above still
   applies. To file your own text instead, send `/dispatch edit`, the
   title, a blank line, then the body; it gets the same ask.
4. Starts a Claude session of yours in the background, in a fresh git
   worktree `<h7-home>/dispatch/worktrees/<n>` on branch `dispatch/<n>`
   (`<n>` is the issue number). The agent reads the issue and the code,
   fixes the problem with a test, reviews its own diff (at most 3 rounds)
   and runs the project's tests. It then pushes (to your fork when you
   cannot push to `hkfe/h7`) and opens `[Dispatch #<n>] Fix: <title>`
   (or Feature, Chore), whose body opens with the same marker and banner
   and says `Fixes #<n>`. It watches CI (`gh pr checks --watch`, at most
   an hour). When a check fails, it reads the failed logs, fixes and
   pushes again, at most 2 rounds, then leaves a `CI is failing:` note.
   It never merges: the pull request merges once someone with write
   access approves it and CI passes (see "Approving and merging" below).
5. When the agent's turn ends, H7 fills the pull request's `## Debug`
   section with its run: H7's version and build branch, the system, the
   worktree's HEAD and base, the agent's model, mode and effort, its
   thread and chat ids, start, end and duration, tokens and cost, the
   tools and commands it ran (counts, then the full list and the failed
   ones in `<details>`), the test commands it ran and their results, and
   any errors. Home paths become `~` (the H7 home `<h7-home>`). Secrets
   and tokens are scrubbed, and command output and the environment are
   left out. The agent adds its own test results under `### Tests`.

Each chat files one dispatch at a time ("A dispatch from this chat is
still being filed"), from the command until the ask is answered and the
issue filed. The toasts go to the chat that sent it; a chat that
went dormant keeps its dispatch, and closing the chat lets it go.

The agent runs in `bypassPermissions` mode: it edits files and runs
commands without asking, so a dispatch finishes while you are away. It
works in its own worktree, but nothing stops a command from reaching
outside it. Set `agent_mode = "acceptEdits"` to approve its commands.

The first time, H7 asks whether the plugin may use the model, run `gh`
and `git`, and start sessions (in `bypassPermissions` mode, which needs
its own `bypass` permission); your answers are kept in `config.toml`.

## What you need

- `gh`, signed in (`gh auth login`), and `git`.
- A clone of `hkfe/h7` for the worktrees: `dispatch.clone`, else the
  chat's folder if it is one, else H7 clones it once into
  `<h7-home>/dispatch/hkfe-h7`. Worktrees go to
  `<h7-home>/dispatch/worktrees/`; H7 removes them once they are done
  (below).

## The base branch

The agent's worktree starts from `origin/<base>`, where `<base>` is, in
order:

1. `dispatch.base`, if set.
2. When the chat's folder is a clone of the repo (its `origin` URL ends in
   exactly `<owner>/<name>`, with or without `.git`), the
   current branch's upstream on `origin`
   (`git rev-parse --abbrev-ref --symbolic-full-name @{u}`, e.g.
   `origin/staging`), if GitHub has that branch
   (`gh api repos/<repo>/branches/<b>`) and it may be a base: for
   `hkfe/h7`, `master` (releases only) and the frozen `preview-iteration02`
   never are. H7 compares your HEAD with
   `origin/<b>` (`git rev-list --left-right --count`) and checks for
   uncommitted changes; the issue's `- Base:` line, the agent's
   instructions and the pull request's Debug section say so, for example
   "HEAD `abc1234` is 2 commits ahead of origin/b (unpushed), with
   uncommitted changes; the fix starts from origin/b". The work is always
   based on `origin/<b>`, never on unpushed commits. A detached HEAD, a
   branch without an upstream (or one on another remote) or a branch
   GitHub does not have, or one that may not be a base, falls through to 3.
3. The repo's default branch (`gh api repos/<repo> --jq .default_branch`;
   `staging` for `hkfe/h7`), or `master` if that call fails.

## Cleanup

Nothing piles up: `/dispatch status` first cleans up finished
dispatches, and `/dispatch clean` does it on demand and says in one toast
what it removed and what it kept, and why ("Dispatch cleanup: removed
#21; kept #22 (pull request open), #23 (uncommitted changes)"). It also
runs once when the plugin loads, in the background and without a word,
if you already let it run `gh` and `git` (it never asks from there).

For each worktree `<h7-home>/dispatch/worktrees/<n>` (found with
`git worktree list` of the clones above: `dispatch.clone` or the chat's
folder, and `<h7-home>/dispatch/<owner-repo>`; plugins cannot list a
folder):

- `gh pr list --repo <repo> --head dispatch/<n> --state all --json state`
  finds its pull request. If one is open, or there is none, it stays.
- A worktree whose agent session is still running stays.
- If the pull request is merged or closed, `git status --porcelain` in
  it is empty, and neither the worktree's HEAD nor the branch
  `dispatch/<n>` has a commit that no pull request of the branch has
  (`git rev-list --count HEAD dispatch/<n> --not <head of each pull
  request>`), H7 finds its clone from the worktree itself
  (`git rev-parse --git-common-dir`) and there runs
  `git worktree remove <path>`, `git branch -D dispatch/<n>` and
  `git worktree prune`.
- With uncommitted changes, or commits its pull request does not have,
  it stays, and `/dispatch status` and `/dispatch clean` say so.

## Settings

```toml
[dispatch]
repo = "hkfe/h7"      # where issues and pull requests go
base = "master"       # the branch to fix; default: see "The base branch"
clone = "D:/src/h7"   # a clone of the repo for the worktrees
model = "haiku"       # writes the summary
agent_model = "opus"  # the agent's model; default: yours
agent_mode = "acceptEdits"  # the agent's permission mode; default: bypassPermissions
events = "full"       # put the chat's recent prompts, commands, paths and
                      # error output in the issue; default: kinds and tool names only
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
   When the pull request is opened (or reopened), it assigns the person
   who filed the dispatch and asks them to review (see below).
2. `dispatch-ci` waits for the pull request's other checks (at most an
   hour), then updates the comment: passed, or failed with links to the
   jobs that failed. If the pull request is approved, it merges it then
   (unless GitHub's auto-merge already will).

### Approving and merging

Who is asked: the issue's author, who filed the dispatch (its GitHub
login is the issue's `user`, so nothing extra is recorded). If they are a
collaborator on the repo, they are assigned and asked to review; if not,
the repo owner is. The pull request's own author is never asked (GitHub
refuses it): the owner is asked instead, or nobody when the owner opened
it.

Who opens dispatch pull requests: the person who filed the dispatch.
The agent runs on their machine with their `gh`, so the issue and the
pull request are both theirs, and GitHub never lets the author of a pull
request approve it. The pull request does not come from the App: its key
lives only in the repo's Actions secrets and must never reach anyone's
machine, and opening it from a workflow instead (on the branch's push)
would mean guessing the base branch and title, a race with the agent
that watches its CI, no pull request at all for pushes to forks, and
breaking `/dispatch status` and cleanup, which find "your" pull requests
(`gh pr list --author @me`). So the filer approves with a comment
instead:

- **A review** that approves, from anyone with write access, or
- **`/approve`** as the first line of a comment, from anyone with write
  access, the pull request's author included.

`dispatch-approve` runs on `pull_request_review` (submitted or
dismissed) and on `issue_comment` (created, starting with `/approve`). It
checks each person's permission through the API
(`repos/<repo>/collaborators/<login>/permission`: `admin`, `maintain` or
`write`); approvals from anyone else are ignored, without a comment. Each
person's latest approval, change request or dismissal counts. It then
posts one comment, or updates its earlier one:

> Approved by @a, @b. Merging when CI passes.

While anyone with write access has changes requested (a review that was
not dismissed and that they have not followed with an approval), it says
so instead, turns auto-merge off if it was on, and never merges.

Merging is always a merge commit (`staging` takes nothing else) and its
body is the pull request's title and a trailer per approver, with their
GitHub noreply address:

```
Co-authored-by: Bea Ng <42+bea@users.noreply.github.com>
Co-authored-by: hkfe <7+hkfe@users.noreply.github.com>
```

- If the repo allows auto-merge (Settings → General → Allow auto-merge),
  the bot turns on GitHub's auto-merge (`enablePullRequestAutoMerge`,
  merge method `MERGE`, that body), and GitHub merges when the required
  checks pass. A new approver turns it off and on again with the new
  trailers. If GitHub refuses (it does when the pull request can merge
  right away), the bot merges itself as below.
- If not, the bot never changes repo settings: it logs a notice that
  `allow_auto_merge` is off and merges itself once every check is
  finished, none failed, and each check the branch's rules require has
  passed (`dispatch-approve` waits for CI, at most an hour, and
  `dispatch-ci` merges after a later push's CI passes). It merges the
  head commit it checked, so a newer push is never merged unchecked.

New commits after an approval keep GitHub's behaviour: the approval
stays (the `staging` rules do not dismiss stale approvals), so the
pull request merges once the new commits' CI passes. To stop it,
request changes.

The approval runs take the App's token with `contents: write` only when
there is something to do. A review event runs the workflow as the pull
request's branch has it (like `pull_request`); a comment event runs it
as `staging` has it, for forks too, so the script itself checks that the
pull request is open, from a `dispatch/<n>` branch of this repo, for an
issue /dispatch filed, before it does anything. Reviews on forks get a
read-only token and no secrets, and are skipped.

It runs `.github/scripts/dispatch_bot.py` from the base commit and never
checks out the pull request's code; pull request values reach it only
through `env`. The workflow file is the exception: on `pull_request`
GitHub runs `dispatch-bot.yml` as the pull request's branch has it, with
the repo's secrets. A `dispatch/<n>` branch that edits that file could
read `DISPATCH_APP_PRIVATE_KEY`, a long-lived key. The dispatch agent is
told never to change anything under `.github/`, and reviewers should
treat a dispatch pull request that touches `.github/` as hostile. To keep
the key out of reach even then, store the App's secrets in an environment
rather than as repository secrets (see Setup, step 4). `tools/test_dispatch_bot.py` tests it against a fake
`gh` (`python -m unittest discover -s tools`).

Why not `pull_request_target` or `workflow_run`: GitHub runs those only
from the default branch (`staging`), so a bot that runs that way never runs
from a branch under test. A `pull_request` workflow runs from the pull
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
   - Repository permissions: Contents **Read and write** (to merge),
     Issues **Read and write**, Pull requests **Read and write**
     (Metadata read is automatic); nothing else;
   - no events; "Only on this account".
2. On the App's page: note its **App ID**, then Generate a private key
   (a `.pem` file downloads).
3. Install App → install it on `hkfe/h7` only.
4. In `hkfe/h7` → Settings → Secrets and variables → Actions, add
   - `DISPATCH_APP_ID`: the App ID;
   - `DISPATCH_APP_PRIVATE_KEY`: the whole `.pem` file's text.
   Then delete the downloaded `.pem`. Safer: add them instead as secrets
   of an environment (Settings → Environments) with required reviewers,
   or with deployment branches that exclude `dispatch/*`, so a workflow
   file edited on a dispatch branch cannot read them; the jobs then need
   `environment:` set to it.
5. The `dispatch` label already exists; keep it.
6. Optional: Settings → General → **Allow auto-merge**, so GitHub merges
   an approved pull request when its checks pass. Without it the bot
   merges itself.

An App created before approvals needs Contents **Read and write** added
(the App's page → Permissions & events), and the owner must accept the
new permission on the installation (Settings → Integrations → GitHub
Apps → H7 Dispatch). Until then, merging fails at "The App's token, to
merge".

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
  when CI ends, the comment says passed or failed. Approve it (or
  comment `/approve`): a second comment says who approved, and it merges
  when CI passes.
