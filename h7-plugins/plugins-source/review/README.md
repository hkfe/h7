# review

A second agent reviews your change, and the verdict comes back to you. With
`--loop`, the findings go back to the agent that made the change until the
reviewer approves. It works the same for Claude and Codex, and across them
(`--backend codex` has Codex review Claude's work).

```
h7 plugin install review
```

It needs an h7 with AgentTunnel (`h7.tunnel`).

## What it does

`/review` collects the change with git:

- on a branch, everything since it left the default branch (`origin/HEAD`,
  else `main` or `master`), uncommitted changes included;
- on the default branch, the uncommitted changes;
- with `--base <ref>`, everything since the fork point with `<ref>`.

New untracked files are listed by name, so the reviewer reads them. A diff
larger than `max_diff_kb` is cut, and the reviewer is told how to see the
rest.

A reviewer session starts in the same folder, labelled `role=reviewer`. It
is reused for later reviews of the same session, so it remembers its earlier
findings. It gets the diff, the review instructions and a fixed reply shape:
one `path:line: finding` per line and a last line `VERDICT: APPROVE` or
`VERDICT: CHANGES`.

Everything moves over AgentTunnel. The review is an ask to the reviewer,
answered by H7 with the final text of its turn (the reviewer may also answer
with `h7_reply`, adding `data = { verdict, findings }`). Either way the
answer comes back, so a verdict can't get lost. The prompt says `h7_reply`
is not needed, so the reviewer doesn't stop for a tool approval.

The verdict and findings show:

- in your agent's session, as a message from the plugin. An approval after
  `--loop` fixes starts a turn (the agent was waiting for it); every other
  outcome (approved, changes requested, no verdict, the loop stopped) goes to
  the agent's inbox, which it reads at its next turn. So the agent knows the
  review's result, even when you don't send the findings;

- in a notice in your session, with the first five findings;
- in a sidebar panel. Enter on a finding sends it to your agent to fix.
- in the status segment: `reviewing…`, `review ✓`, `review ✗ 3` or `review ?`
  (no verdict).

With `--loop [N]`, findings go to your session as an ask from the plugin.
The agent fixes them and ends its turn with what it fixed and skipped; that
answers the ask, the change is reviewed again, and the reviewer reads the
agent's answer. This repeats up to `N` rounds (the
`rounds` setting without a number). The loop stops when the
reviewer approves, when it gives no verdict, after `N` rounds, or when the
agent changed nothing since the last round.

If the reviewer wants to run a tool, it waits for your approval in its own
session. The plugin tells you so in yours.

## Commands

| Command | What it does |
|---|---|
| `/review [--base <ref>] [--backend <b>] [--loop [N]] [<focus>]` | Review the change. Text after the options is a focus for the reviewer (`/review the error handling in src/net`). |
| `/review stop` | Stop the running review (and the reviewer's turn). |
| `/review send` | Send the last review's findings to your agent as a turn, to fix them (without `--loop` the agent only has them in its inbox). |
| `/review reset` | Close the reviewer session; the next review starts a fresh one. |

## Settings

| Key | Default | Meaning |
|---|---|---|
| `backend` | `""` | Backend of the reviewer; `""` means the same as the session under review. |
| `instructions` | `""` | What the reviewer looks for. `""` means correctness first, then tests, then style, and real problems only. |
| `rounds` | `3` | Rounds of `--loop` without a number (1 to 10). |
| `max_diff_kb` | `32` | Most KiB of diff in the prompt (4 to 512). |
| `timeout_min` | `60` | Most minutes for one `/review` with all its rounds (1 to 240). |

```
h7 config set plugins.review.backend codex
```

## Permissions

| Permission | Why |
|---|---|
| `exec = ["git"]` | `git diff`, `merge-base`, `ls-files` and `rev-parse`; it never changes the repository. |
| `sessions = "drive"` | Start the reviewer, ask it over AgentTunnel, and send its findings and verdict to your session. |

The reviewer runs in its backend's default mode, which asks before tools
run. The plugin never picks a permission mode.

## Waiting for

- **Durable loops** (`h7.job`, core T18). A plugin reload or a server
  restart today ends a running `--loop`.
- **Choosing the reviewer's model** (`model` at session create, GAP-2).
- **A reply-shape hint** for asks (GAP-3). It would replace the format
  paragraph in the prompt.
- **A diff widget** (GAP-1), to show the reviewed diff beside the findings.
