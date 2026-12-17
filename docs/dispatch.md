# /dispatch

`/dispatch <what went wrong>` reports a problem with H7 and has it fixed.
It is a registry plugin, not a default: `h7 plugin install dispatch`.

## What it does

1. Gathers debug details: H7's version and the branch it was built from,
   the system, the chat's model, mode and state, and its recent events
   (tool calls, tool errors, warnings). It scrubs them, and your message,
   of home paths, user names, emails, tokens and keys, and account and
   session ids.
2. Asks a small model (Haiku, with your Claude account) for a title and a
   summary.
3. Shows the whole issue. `enter` posts it, `e` puts it in the input to
   edit (send it back as it is: `/dispatch edit`, the title, a blank line,
   the body), `esc` cancels. Nothing leaves your computer before you post.
4. Files it on `hkfe/h7` with your own `gh`, labelled `dispatch` (without
   the label if you may not add labels).
5. Starts a Claude session of yours in the background (`ctrl+b` shows it)
   in a fresh git worktree on `dispatch/<n>-<slug>`. The agent reads the
   issue and the code, fixes the problem with a test, reviews its own diff
   for at most 3 rounds, pushes (to your fork when you cannot push to
   `hkfe/h7`) and opens a pull request that says `Fixes #<n>` and that it
   came from /dispatch.

The first time, H7 asks whether the plugin may use the model, run `gh`
and `git`, and start sessions; your answers are kept in `config.toml`.

## What you need

- `gh`, signed in (`gh auth login`), and `git`.
- A clone of `hkfe/h7` for the worktrees: the chat's folder if it is one,
  else `dispatch.clone`, else H7 clones it once into
  `<h7-home>/dispatch/hkfe-h7`. Worktrees go to
  `<h7-home>/dispatch/worktrees/`; remove one with
  `git worktree remove <path>` once its pull request is merged.

## Settings

```toml
[dispatch]
repo = "hkfe/h7"      # where issues and pull requests go
base = "master"       # the branch to fix; default: the one H7 was built from, if the repo has it
clone = "D:/src/h7"   # a clone of the repo for the worktrees
model = "haiku"       # writes the summary
agent_model = "opus"  # the agent's model; default: yours
```
