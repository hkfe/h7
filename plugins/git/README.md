# git

Each thread's git branch in the status line, shown while that thread is on
screen:

```
feature/login ●3 ↑2
```

- `●3`: three changed files (staged, unstaged and untracked are added up,
  so a partly staged file counts twice).
- `↑2 ↓1`: commits to push and to pull, against the upstream branch.
- `detached`: a detached head.
- `!2`: two conflicted files.

The folder is the one the thread was created in. Outside a repository, or
outside your workspaces, nothing shows. The status is read every 2 seconds.

## Context: @diff and @branch

The plugin provides two context sources. You pick one in the composer
with `@diff:` or `@branch:`, and it goes with your next message as a
chip. The agent can also search and fetch them itself when it needs to.

- `diff`: the diff of the thread's folder. `all` is the staged and
  unstaged changes together, against `HEAD`; `staged` and `unstaged` are
  one side alone. Untracked files are not in it: the title says how many
  there are.
- `branch`: one item, `current`. It gives the branch, its upstream with
  the commits to push and to pull, what changed, and the latest 20
  commits.

Both read the folder the thread was created in. Outside a repository, or
outside your workspaces, a search finds nothing. H7 must let the plugin
run `git`, in a workspace it may write to: without that, `diff` fails
and `branch` says it could not read the upstream and the commits.

## Settings

- `show_counts` (default true): `●3` for three changed files; off shows `●`
  alone.
- `show_ahead_behind` (default true): show `↑2 ↓1`.
- `follow_pr` (default false): turns the PR follower on (below).
- `auto_send` (default false): the follower also sends what it found.

## The PR follower

Off until you set `follow_pr = true`. Every 2 minutes, while a thread is
idle, it asks `gh` about the open pull request of the branch in the
thread's folder. When a check
newly fails, the PR starts to have a merge conflict, or someone comments,
it puts a chip on the thread, such as `git: PR #212 · 2 failing checks`,
with the failing job's last log lines or the comment, and sends a
notification. The chip goes with your next message. A thread has one chip
from the follower: what it finds before you sent the last one goes on that
chip, with what the last one said that still holds.

With `auto_send = true` it also sends a message, so the agent takes it up.
Once a PR is merged or closed, it looks only every 30 minutes, in case it
is reopened or a new PR is opened from the branch. The comments a PR
already has when the follower first sees it are not reported.

It needs [gh](https://cli.github.com), signed in, and H7 must let the
plugin run `gh`. Where H7 refuses a step (running gh, adding the chip,
sending the message), the follower writes why to the plugin's log once and
goes on with the rest: a chip it cannot add still comes as a notification.
