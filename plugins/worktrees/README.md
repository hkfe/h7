# worktrees

`/wt` starts a thread in its own git worktree, lists worktrees and their
threads, and removes finished worktrees. It works in the git repository of
the thread you run it in.

- `/wt new <branch> [task]`: checks out the branch in a new worktree (git
  makes the branch from HEAD when it does not exist). With a task, it also
  starts a thread there and gives it the task; pick it in the chat list.
- `/wt` or `/wt list`: a card with this repository's worktrees, their
  changes (`●3` changed files, `↑2` ahead, `↓1` behind) and how many threads
  were started in each.
- `/wt rm <branch>`: removes a clean worktree with no worktree nested inside
  it, then its branch. Git keeps a branch that is not merged, and `/wt rm`
  says why.
- `/wt prune`: clears git's records of worktrees whose folders are gone.

Worktrees go in `<repo>/.worktrees/<branch>`, inside the repository so they
stay in your workspace. Slashes in the branch name become dashes in the
folder name. `/wt` puts a `.gitignore` of `*` inside `.worktrees/`, so git
status leaves the folder out; the repository's own files are not changed.

H7 asks you once whether worktrees may change your repositories and run git.

## Settings

- `model`: the model for threads `/wt new` starts.
