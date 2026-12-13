# fanout

Try a task several ways at once and keep the best. `/fanout 3 <task>` gives
the task to three agents, each in its own git worktree and branch, each from
a different angle. When they finish, you compare them side by side and keep
one. It works across backends too (`--backends claude,codex`).

```
h7 plugin install worktree
h7 plugin install fanout
```

It needs the `worktree` plugin, whose library makes the worktrees: install
that first. Without it, fanout does not load and `h7 plugin list` says
`needs worktree ^0.1: not installed`.

## What it does

1. `/fanout 3 add retry with backoff to the HTTP client` makes three
   worktrees, `.h7/worktrees/fanout-<id>-1` to `-3`, on new branches from
   the main worktree's branch (or `--from <base>`).
2. It starts one session in each. Each gets the same task, its own angle
   ("the smallest change", "the most robust, with tests", "question the
   obvious design", ...), and two requests: commit on the branch, and end
   with a one-paragraph summary.
3. A bottom panel tracks the attempts: state, change size, time and angle.
   When all are done, a notice compares them, with each attempt's summary.
4. `/fanout keep 2` commits anything attempt 2 left uncommitted and merges
   its branch into the base. It then closes its session and removes its
   worktree. Enter on a row of the panel offers the same, plus opening the
   attempt's session or showing its summary.
5. `/fanout drop` closes the other attempts' sessions and removes their
   worktrees and branches.

The attempt worktrees are ordinary `worktree` plugin worktrees: `/wt list`
shows them and `/wt switch fanout-<id>-2` opens one.

## Commands

| Command | What it does |
|---|---|
| `/fanout <N> [--backends a,b] [--from <base>] <task>` | Start N attempts (2 to 6). `--backends` takes the backends in turn (`claude,codex` with N = 4: claude, codex, claude, codex). |
| `/fanout list` | This session's runs and how many attempts finished. |
| `/fanout keep <n> [--rebase]` | Keep attempt n of the newest run: commit, merge into the base (`--rebase`: rebase, then fast-forward), remove its worktree. |
| `/fanout drop` | Remove the newest run's remaining attempts (sessions, worktrees, branches). |
| `/fanout stop` | Stop the running attempts. Their worktrees stay for `keep` or `drop`. |

`keep` and `drop` read the attempts from the worktree folder, so they still
work after a plugin reload.

## Settings

| Key | Default | Meaning |
|---|---|---|
| `angles` | `""` | The angles, separated by `;`. `""` means the six built-in ones; `none` gives every attempt the same prompt. |
| `timeout_min` | `120` | Most minutes the attempts may take (1 to 240). |

```
h7 config set plugins.fanout.angles "Use the standard library only; Use the existing retry helper"
```

## Permissions

| Permission | Why |
|---|---|
| `exec = ["git"]` | The `@worktree` library runs git with this plugin's grants. |
| `fs.write = ["{project}/.h7/worktrees"]` | The library's `.gitignore` in the worktree folder. |
| `sessions = "drive"` | Start the attempt sessions, send them the task, and wait for them. |
| `[dependencies] worktree = "^0.1"` | The worktree library. |

Attempt sessions run in their backend's default mode, which asks before
tools run, so you approve what each agent does. The plugin never picks a
permission mode.

## Testing

`fanout` needs the `worktree` library, and `h7 plugin test` installs a plugin
alone. So its tests live in `crates/h7-plugin/tests/first_party_fanout.rs`,
which installs both.

## Waiting for

- **AgentTunnel** (`h7.tunnel.ask`, core §2). Today each attempt is a message
  plus a wait for its turn to end, and the summary is the last paragraph of
  the final text. On the tunnel the agent can reply with structured data
  (summary, confidence, files). The switch is one marked line in
  `init.luau` (`ask`).
- **Test results per attempt.** This needs a `run` export from the `tests`
  plugin (`h7.plugins.call("tests", "run", { cwd })`). Then the panel can
  show each attempt's passed and failed counts.
- **Tokens and cost per attempt.** Usage is not in `h7.sessions.get` yet.
- **A different model per attempt** (`--models a,b`): `model` at session
  create (GAP-2).
- **Durable runs** (`h7.job`, core T18). Today a reload ends the waiting
  (the attempts keep working, and `keep`/`drop` still work).
- **A diff widget** (GAP-1), to read one attempt's diff in the panel.
