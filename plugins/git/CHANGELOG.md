# git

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
