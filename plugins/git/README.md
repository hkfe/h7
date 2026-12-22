# git

The folder's git branch at the right of the top line, for each window:

```
h7.dev  fix the login button                      feature/login ●3 ↑2
```

![A branch with changes and a commit to push](assets/dirty.png)

- `●3`: three changed files (staged, unstaged or untracked).
- `↑2 ↓1`: commits to push and to pull, against the upstream branch.
- `@3f9a2c1`: a detached head, by its commit.
- `rebasing !2`: an operation under way (rebasing, merging, picking,
  bisecting), with two conflicted files.

Outside a repository nothing shows.

## Settings

`[plugins.git]` in `config.toml`, or a repository's own
`.h7/config.toml` for that repository only:

- `show_counts` (default true): `●3` for three changed files; off shows
  `●` alone.
- `show_ahead_behind` (default true): show `↑2 ↓1`.
- `follow_pr` (default false): turns the PR follower on (below).
- `auto_send` (default false): the follower also sends what it found.

## The PR follower

Off until you set `follow_pr = true`. Every 2 minutes, while a thread is
idle, it asks `gh` about the open pull request of the thread's branch. When
a check newly fails, the PR starts to have a merge conflict, or someone
comments, it puts a chip on the thread, such as
`git: PR #212 · 2 failing checks`, with the failing job's last log lines
or the comment, and sends a notification. The chip goes with your next
message; open it to read it, or remove it.

With `auto_send = true` it also sends a message, so the agent takes it up
between turns. It stops following a PR once it is merged or closed.

The comments a PR already has when the follower first sees it are not
reported. It needs [gh](https://cli.github.com), signed in. Because H7 asks
for a plugin's permissions when you install it, the follower's (running
`gh`, chips, sending messages, notifications) are asked for even while it
is off.
