# git

Keeps the repository's state in view and puts the diff and the commit one
command away, for every session and backend.

```
h7 registry update
h7 plugin install git
```

## What it does

- **Status line.** Each session in a repository shows its branch and what has
  changed:

  ```
  ⎇ main ↑2 ↓1 +1 ●3 ?2
  ```

  `↑`/`↓`: commits ahead of and behind the upstream. `+`: staged files.
  `●`: files changed but not staged. `?`: untracked files. `✗`: conflicts.
  A detached HEAD shows `⎇ @1a2b3c4`. Zero counts are left out, so a clean
  branch is just `⎇ main`.

  It refreshes when the project's files, `HEAD`, the index or the refs change
  (file watching, never a timer). A repository whose `.git` folder lies
  outside the project (a linked worktree) is checked every 3 seconds instead.
  The plugin's git commands never take git's optional locks, so they never
  rewrite the index or get in the way of your own git.
- **`/diff`.** The changed files in a list with their `+added −deleted`
  counts. Enter opens that file's diff, coloured, in a second overlay; Esc
  goes back. In `h7 attach` or `h7 run`, which show no overlays, the list
  comes as a notice instead.
- **`/commit`.** Commits what is staged (or, with `--all`, every change to a
  tracked file, like `git commit --all`). Hooks run as usual. When the commit
  fails, git's output comes back as a warning.

  Without a message, an agent writes one. A short-lived helper session (same
  backend, or `message_backend`) gets the diff and the last ten subjects. It
  runs in `plan` (Claude) or `read-only` (Codex), so it changes nothing, and
  it is closed as soon as it answers. Your session's conversation is not
  touched. An inline picker shows the message: **Commit**, **Edit…** (the
  message in an input line, to change before committing) or **Cancel**.
  Nothing is committed until you pick. In `h7 attach` or `h7 run` the
  message comes as a notice to use with `/commit -m`.
- **`git_status` tool.** The agent gets the branch, upstream, ahead/behind
  counts and the changed files as data, without a shell command to approve
  and parse.

## Commands

| Command | What it does |
|---|---|
| `/diff` | Changed files (not staged) and untracked files. |
| `/diff staged` | Staged files, compared with `HEAD`. |
| `/diff [staged] <path>` | Only under `path`. |
| `/commit` | An agent writes the message from the staged diff; you confirm or edit it. |
| `/commit <message>` | `git commit -m <message>`. `-m` before the message is allowed too. |
| `/commit --all [message]` | The same with `--all`. |

## Tool

`git_status {}` returns:

```json
{ "root": "/home/user/project", "branch": "main", "detached": false, "commit": "1a2b3c4…",
  "upstream": "origin/main", "ahead": 2, "behind": 0,
  "files": [ { "path": "src/lib.rs", "staged": ".", "unstaged": "M" },
             { "path": "new.rs", "from": "old.rs", "staged": "R", "unstaged": "." } ],
  "untracked": [ "notes.txt" ], "truncated": false }
```

`staged` and `unstaged` are git's porcelain letters (`M` modified, `A` added,
`D` deleted, `R` renamed, `T` type changed, `.` unchanged). A file with
`"conflict": true` is unmerged. At most 500 files of each kind are listed.

## Settings

| Key | Default | Meaning |
|---|---|---|
| `status` | `true` | Show the branch and counts in the status line. |
| `message_backend` | `""` | Backend that writes commit messages (`claude`, `codex`). Empty: the session's own. |

```
h7 config set plugins.git.status false
```

## Permissions

| Permission | Why |
|---|---|
| `exec = ["git"]` | Every git command it runs. |
| `fs.read = ["{project}"]` | Watching the project's files and its `.git` folder. |
| `sessions = "drive"` | The helper session that writes a commit message: started, asked, closed. |

It reads no file itself except `.gitignore` (to skip ignored folders when
watching). File contents reach it only through git's diff output: `/diff`
shows it, and `/commit` without a message sends the diff to the message
writer's backend. It writes nothing itself and uses no network. The only
sessions it drives are its own message writers.

## Limits

- Up to three repositories are watched at once; more are checked every 3
  seconds.
- A diff shows its first 480 lines; longer lines are cut at 400 bytes.
- The watch skips folders matched by `.gitignore`. An edit to a tracked file
  inside such a folder shows at the next refresh that something else
  triggers.
- The message writer sees the first 48 KiB of the diff and has 3 minutes.

## Waiting for

- **Agent tunnel messages**: asking the current session itself, which knows
  why the change was made, with a hop-safe question the transcript records as
  coming from the plugin. Today a fresh helper session writes the message from
  the diff alone.
- **A diff widget**: line numbers and word-level changes in `/diff`, instead
  of a coloured text overlay.
- **Status line actions**: clicking the branch segment to open `/diff`.
