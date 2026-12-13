# git

Keeps the repository's state in view and puts the diff and the commit one
command away, for every session and backend.

```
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
  tracked file, like `git commit --all`) with your message. Hooks run as
  usual; when the commit fails, git's output comes back as a warning.
- **`git_status` tool.** The agent gets the branch, upstream, ahead/behind
  counts and the changed files as data, without a shell command to approve
  and parse.

## Commands

| Command | What it does |
|---|---|
| `/diff` | Changed files (not staged) and untracked files. |
| `/diff staged` | Staged files, compared with `HEAD`. |
| `/diff [staged] <path>` | Only under `path`. |
| `/commit <message>` | `git commit -m <message>`. `-m` before the message is allowed too. |
| `/commit --all <message>` | `git commit --all -m <message>`. |

## Tool

`git_status {}` returns:

```json
{ "root": "/work/project", "branch": "main", "detached": false, "commit": "1a2b3c4…",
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

```
h7 config set plugins.git.status false
```

## Permissions

| Permission | Why |
|---|---|
| `exec = ["git"]` | Every git command it runs. |
| `fs.read = ["{project}"]` | Watching the project's files and its `.git` folder. |

It reads no file contents except `.gitignore` (to skip ignored folders when
watching), writes nothing itself, uses no network and drives no session.

## Limits

- Up to three repositories are watched at once; more are checked every 3
  seconds.
- A diff shows its first 480 lines; longer lines are cut at 400 bytes.

## Follow-ups

These wait for H7 APIs that have not landed yet:

- `/commit` without a message: the current session writes one from the staged
  diff and the last subjects, shown in an inline picker
  (`Commit · Edit… · Cancel`). Needs a hop-safe ask of the current session
  (`h7.tunnel.ask`, core T11).
- A proper diff widget for `/diff` (line numbers, word changes), instead of a
  coloured text overlay (GAP-1).
- Clicking the status segment to open `/diff` (GAP-14).
