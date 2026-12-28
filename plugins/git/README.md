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

## Settings

- `show_counts` (default true): `●3` for three changed files; off shows `●`
  alone.
- `show_ahead_behind` (default true): show `↑2 ↓1`.

The PR follower of H7 0.5 is not in this version yet.
