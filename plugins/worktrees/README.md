# worktrees

`/wt` starts a thread in its own git worktree, lists worktrees and their
threads, and removes finished worktrees.

- `/wt new <branch> [task]`: checks out the branch in a new worktree (git
  makes the branch from HEAD when it does not exist). With a task, it also
  starts a thread there and opens it here.
- `/wt` or `/wt list`: this repository's worktrees with their changes
  (`●3` changed files, `↑2` ahead, `↓1` behind) and whether a live thread
  runs there. Enter opens that thread.
- `/wt rm <branch>`: removes a clean worktree with no live thread and no
  worktree nested inside it, then its branch. Git keeps a branch that is not
  merged, and `/wt rm` says why.
- `/wt prune`: clears git's records of worktrees whose folders are gone.

Worktrees go in `<repo>.worktrees/` beside the main repository. Slashes in
the branch name become dashes in the folder name.

## Settings

- `dir`: puts worktrees in `<dir>/<repo>/<branch>` instead. A relative
  folder starts at the main repository.
- `model`: the model for threads `/wt new` starts.

Screenshot: `assets/list.png`.
