# gh

Shows the pull request of the branch each session is on, through the GitHub
CLI. Its CI state is in the status line, a toast appears when CI finishes,
`/pr` lists the checks, and `/pr fix` hands the failed jobs' logs to the agent.

```
h7 registry update
h7 plugin install gh
```

It needs [`gh`](https://cli.github.com) on your `PATH`, logged in
(`gh auth login`).

## What it does

- **Status line.** A session on a branch with a pull request shows it:

  ```
  #12 ✓            every check passed
  #12 ● 3/7        checks running: 3 of 7 done
  #12 ✗ 2          two checks failed
  #12 draft ✓  changes requested  conflicts
  #12 merged
  ```

  Skipped checks are not counted. A rerun replaces the earlier run of the
  same check. A branch without a pull request shows nothing.
- **Toast when CI finishes.** When the last running check of a pull
  request finishes: `#12 CI passed: Add a thing`, or a warning that names the failed
  checks and suggests `/pr fix`.
- **`/pr`.** The pull request's title, review state and checks in an overlay.
  Enter on a failed check opens the end of its log. In `h7 attach` or
  `h7 run`, the same list comes as a notice, with the pull request's URL.
- **`/pr fix`.** Fetches the failed GitHub Actions jobs' logs (the last 120
  lines of each, for up to three jobs) and sends them to the agent with the
  pull request's number and branch, as an AgentTunnel message from
  `plugin:gh`, so the transcript shows who sent it. Checks from other CI systems are listed with their link.
- **`pr_status` tool.** Gives the agent the pull request's state, review
  decision, mergeability and each check's state as data.

## How it looks

It runs `gh pr view` in the session's repository, which follows the branch
checked out there:

- every 15 seconds while any check runs;
- every `poll_seconds` (default 60) otherwise;
- 5 seconds after each of the agent's turns, since the agent may have pushed;
- every 5 minutes after `gh` failed (not logged in, not a GitHub remote,
  offline). `/pr` shows the error.

Sessions in the same repository share one poll. No poll runs for a folder
outside a git repository.

## Commands

| Command | What it does |
|---|---|
| `/pr` | The branch's pull request and its checks. |
| `/pr fix` | Send the failed CI jobs' logs to the agent. |

## Settings

| Key | Default | Meaning |
|---|---|---|
| `status` | `true` | Show the pull request and its CI in the status line. |
| `notify` | `true` | Toast when a pull request's CI finishes. |
| `poll_seconds` | `60` | How often to look while no checks run (15 to 3600). |

```
h7 config set plugins.gh.poll_seconds 120
```

## Permissions

| Permission | Why |
|---|---|
| `exec = ["gh", "git"]` | `gh pr view` and `gh run view --log-failed`; `git rev-parse` to find the repository. |
| `sessions = "drive"` | `/pr fix` sends the failed logs to the agent of the session it runs in, over AgentTunnel. |

`gh` reaches GitHub with your own gh login: the plugin itself makes no
network requests and never sees your token. It reads and writes no files.
The only session it messages is the one you run `/pr fix` in. It needs an h7
with AgentTunnel (`h7.tunnel`).

## Tests

`h7 plugin test h7-plugins/plugins-source/gh --yes` runs `tests/pr.luau`.
The logic over gh's JSON (`lib/checks.luau`: classifying checks, reruns, the
segments, log tails) is tested in `crates/h7-plugin/tests/first_party.rs`.
No test calls gh or reaches the network.

## Waiting for

- **Status line actions**: clicking the segment to open `/pr`.
- **Opening links**: Enter on a check opening it in the browser (the OS
  bridge, `h7.os`).
