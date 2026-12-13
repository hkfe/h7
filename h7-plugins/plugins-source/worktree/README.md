# worktree

One branch and one folder per session, so several agents can work on the
same repository at once without trampling each other's files. Each worktree
gets its own session, and the plugin takes it from creation to merge to
clean-up.

```
h7 plugin install worktree
```

## What it does

- **`/wt new <name>`** creates branch `<name>` and a git worktree for it,
  starts a session there (same backend and permission mode as yours, when a
  plugin may use that mode), labels it `role = <name>` and
  `worktree = <name>`, and switches your window to it. With `--from <base>`
  the branch starts at `<base>`; without, at the current branch. If branch
  `<name>` already exists, it is checked out instead.
- **`/wt ls`** lists the worktrees the plugin made: their session's state,
  uncommitted changes, and commits ahead of the base branch. Enter on a row
  goes to its session. In `h7 attach` the list comes as a notice.
- **`/wt merge <name>`** merges the branch into the base branch it came from
  (`git merge --no-ff`). With `--rebase` it rebases the branch onto the base
  first and fast-forwards. It refuses while either side has uncommitted
  changes, or while the base branch is not the one checked out in the main
  worktree. A merge or rebase that fails is undone and git's output comes
  back as a warning.
- **`/wt rm <name>`** closes the worktree's session, removes the worktree and
  deletes its branch. It refuses while the worktree has uncommitted changes or
  commits that are not in the base branch. `--force` discards both.

## Where worktrees go

By default, beside the repository: `<parent>/<repo>.worktrees/<name>`. A
folder inside the repository would show up as untracked files in it, and in
every tool that searches or watches the repository. The `location` setting
changes it. If you choose a folder inside the repository, add it to
`.gitignore`.

## Safety

- A name is 1 to 48 characters of `a-z`, `0-9`, `.`, `_` and `-`, starting
  with a letter or digit, without `..` and not ending in `.` or `.lock`. It
  must also pass `git check-ref-format --branch`. It is checked before it is
  used in any path or git argument.
- The worktree's path is built from the checked name and must lie inside the
  worktree folder.
- `--from <base>` must name a commit (`git rev-parse --verify`).
- git gets every argument as a separate word (never through a shell), with
  `--` or `--end-of-options` before user values.
- `merge` and `rm` act only on worktrees this plugin made. It keeps that list
  per repository in H7's global memory. A worktree you made by hand is never
  touched.

## Commands

| Command | What it does |
|---|---|
| `/wt new <name> [--from <base>] [--backend <name>]` | New branch, worktree and session. |
| `/wt ls` (or `/wt`) | The plugin's worktrees. |
| `/wt merge <name> [--rebase]` | Merge into the base branch. |
| `/wt rm <name> [--force]` | Close the session, remove the worktree and the branch. |

Tab completes the subcommands and, for `merge` and `rm`, the names.

## Settings

| Key | Default | Meaning |
|---|---|---|
| `location` | `../{repo}.worktrees` | Folder for new worktrees, relative to the repository root, or absolute. `{repo}` is the repository's folder name. |

## Permissions

| Permission | Why |
|---|---|
| `exec = ["git"]` | `git worktree`, `merge`, `rebase`, `branch`, `status`. |
| `sessions = "drive"` | Starting, labelling and closing the worktrees' sessions. |
| `memory = ["global"]` | The list of worktrees it made, per repository (keys `worktree/<id>/<repo>`). |

It reads and writes no files itself (git does, in the repository and the
worktree folder) and uses no network.

## Permission modes

Like every plugin, it starts sessions only in a mode in which the agent asks
first, unless `[plugins.worktree] allow_modes` in `config.toml` grants more.
When your mode is not allowed, the new session starts in the backend's
asking default and a warning says so.

## Follow-ups

- Keeping your model in the new session. This needs `model` at session
  create (GAP-2), which has not landed yet.
- A `lib/` that `fanout` and `review` can `require("@worktree")`, written
  together with those plugins.
