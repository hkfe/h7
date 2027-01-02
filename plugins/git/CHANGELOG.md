# git

## 0.11.0

- Provides two context sources: `@diff`, the staged and unstaged diff of the thread's folder, and `@branch`, where its branch stands with the latest commits. You pick them in the composer; the agent can search and fetch them too.
- Runs `git` for them, so it now lists `git` next to `gh` under `exec`. H7 asks again on update.
- The PR follower and its chip are unchanged.

## 0.10.1

- Specs only: they run with H7's gates. Git reads in a workspace the spec gives, and a declined consent for `gh` is expected as a refusal again. No change in behaviour.

## 0.10.0

- Plugin API 3 (`schema = 4`): needs H7 0.6.0 or newer (`[h7] min`).
- Lists the `thread` scopes `edit` (the PR follower's chip) and `send` (`auto_send`). H7 0.6 grants `thread` no scope a plugin does not list.
- No longer lists `git` `read`: it is the service's basic scope, held by declaring `git`.

## 0.9.0

- Lists the scopes its calls need: `exec` `run`, `notify` `send`, `storage` `write`. H7 0.6 grants a scope that is not basic only when the plugin lists it.

## 0.8.0

- Asks for the Git service's `read` scope. Without it H7 0.6 refused every status read (`h7/tool_not_granted` in server.log every 2 s) and no branch showed.

## 0.7.1

- Specs only: a run H7 will not make is no longer expected to show as a Warden refusal; with first-use consent (#1749) it can fail before the Warden sees it. No change in behaviour.

## 0.7.0

- The PR follower is back, off by default (`follow_pr`, `auto_send`). It reads the branch from `gh pr view` (no Git call), keeps what each thread has seen in the plugin's store, and puts its report on a chip through the thread's `attach_context`.
- A step H7 refuses or does not serve yet (running gh, a chip, sending) is logged once and the follower goes on: without a chip it still notifies.
- As on 0.5 it looks only while a thread is idle: it hears turns start and end in the thread's log.

## 0.6.0

- Runs on H7 0.6: each thread's branch is a status segment targeted at that thread, so a window shows the branch of the thread on screen. The folder comes from the thread's first log entry; Git's status is read every 2 s.
- A detached head shows as `detached`: the 0.6 Git service gives no commit. An operation under way (rebasing, merging) is not shown: the 0.6 status has none.
- `●N` adds staged, unstaged and untracked files: a partly staged file counts twice on 0.6.
- The settings are the plugin's own: a repository's `.h7/config.toml` no longer changes them.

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
