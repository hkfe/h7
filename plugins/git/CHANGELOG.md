# git

## 0.6.0

- Runs on H7 0.6: each thread's branch is a status segment targeted at that thread, so a window shows the branch of the thread on screen. The folder comes from the thread's first log entry; Git's status is read every 2 s.
- A detached head shows as `detached`: the 0.6 Git service gives no commit. An operation under way (rebasing, merging) is not shown: the 0.6 status has none.
- `●N` adds staged, unstaged and untracked files: a partly staged file counts twice on 0.6.
- The settings are the plugin's own: a repository's `.h7/config.toml` no longer changes them.
- The PR follower (`follow_pr`, `auto_send`) is not in this version: it comes back when plugins may run `gh` on H7 0.6.

## 0.5.1

- `h7 plugin check` passes with the Luau tools installed: the segment's parts and the follower's store are typed; StyLua formatting. No change in behaviour.

## 0.5.0

- Ported to the plugin API v2 (schema 3): the Git service reads the status,
  one watcher per repository shared by every plugin, and the segment draws
  per window, so two windows on two repositories each show their own.
- New: a dirty marker with a file count, commits ahead and behind, a
  detached head as `@3f9a2c1`, a rebase or merge under way, and conflicts.
- New settings `show_counts` and `show_ahead_behind`, settable per
  repository.
- New: the PR follower, off by default (`follow_pr`, `auto_send`). It puts
  a newly failing check (with its log tail), a merge conflict or a new
  comment on the thread as a chip, and notifies. A thread has one chip: a
  report before you sent the last one joins it, so a later comment never
  drops a failing check.
- It loads at start: a top-bar segment is lasting.

## 0.3.0 (unreleased build)

- The manifest moves to schema 2.
