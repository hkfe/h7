# worktree

One git worktree and one branch per session, so several agents can work on
the same repository at once without trampling each other's files.

```
h7 plugin install worktree
```

## What it does

`/wt new fix-parser` makes `.h7/worktrees/fix-parser` on a new branch
`fix-parser`, starts a session there with the same backend, and shows it in
your window. The agent in that session edits its own checkout. When the work
is done, `/wt merge fix-parser` merges it into the branch it came from, and
`/wt rm fix-parser` closes the session and removes the worktree and branch.

The worktree folder gets a `.gitignore` of its own, so the main worktree's
`git status` stays clean.

## Commands

| Command | What it does |
|---|---|
| `/wt new <name> [--from <base>] [--backend <b>] [<task>]` | Make a worktree on a new branch `<name>` from `<base>` (default: the main worktree's branch), start a session in it and switch to it. Text after the options is the session's first message. |
| `/wt list` (or `/wt`) | List the worktrees: branch, clean or dirty, commits ahead of and behind the base, and the session. In the TUI an overlay opens too, and Enter switches to the session. |
| `/wt switch [<name>]` | Show the worktree's session, or start one if none is running. Without a name, pick from a list. |
| `/wt merge <name> [--rebase]` | Merge the branch into its base in the main worktree. `--rebase` rebases it onto the base first, then fast-forwards. |
| `/wt rm <name> [--force]` | Close the worktree's sessions and remove the worktree and its branch. Without `--force` it refuses when the worktree has uncommitted changes or commits not in its base. |
| `/wt clean` | Remove every worktree that is clean, fully merged and has no session working, and say why it kept the rest. |

A worktree session's status segment shows `⑂ <name>`.

## Safety

- **Names are checked first.** A name is 1 to 48 characters of `a-z`, `0-9`,
  `.`, `_` and `-`, starting with a letter or digit, with no `..` and no `.`
  or `.lock` at the end. It must also pass `git check-ref-format --branch`.
  No path or git argument is built from a name before that.
- **No shell.** Every git call gets its arguments as separate entries, with
  `--` or `--end-of-options` before user values. `--from` must name an
  existing commit.
- **Only its own worktrees.** `list`, `merge`, `rm` and `clean` only touch
  worktrees inside the worktree folder. Worktrees you made elsewhere are
  never listed or removed.
- **Merges never leave a mess.** A merge or rebase that hits a conflict is
  aborted and nothing changes. A merge needs the main worktree on the base
  branch with no uncommitted changes.
- **Sessions ask.** Sessions it starts run in the backend's default mode,
  which asks before tools run. It never picks a mode.

## Settings

| Key | Default | Meaning |
|---|---|---|
| `location` | `.h7/worktrees` | Folder of the worktrees, relative to the main repository. |
| `switch` | `true` | Show a new worktree's session in the window that made it. |
| `backend` | `""` | Backend of new worktree sessions; `""` means the backend of the session you typed in. |

If you change `location`, also change the `fs.write` grant in `plugin.toml`
to match. Otherwise the folder's `.gitignore` is not written and the main
worktree shows it as untracked.

## Permissions

| Permission | Why |
|---|---|
| `exec = ["git"]` | Every change goes through git. |
| `fs.write = ["{project}/.h7/worktrees"]` | The one `.gitignore` in the worktree folder. |
| `sessions = "drive"` | Start, list and close the sessions that work in the worktrees. |

## For other plugins

The git half is a library. Declare `worktree = "^0.1"` under
`[dependencies]` and ask for `exec = ["git"]` yourself, because library code
runs with your plugin's grants:

```lua
local wt = require("@worktree")
local repo = wt.repo(ctx.cwd)                  -- { root, top, dir, id, current }
local tree = wt.create(repo, "try-1", { base = "main" })
print(wt.diffstat(repo, "try-1"))
wt.merge(repo, "try-1", { rebase = true })
wt.remove(repo, "try-1", { force = true })
```

`fanout` uses it this way.

## Waiting for

- **Choosing the model** of a new session (`model` at session create,
  GAP-2). Today the session gets the backend's default model.
- **Clicking a status-line segment** to open `/wt list` (GAP-14).
