# tests

Runs the project's tests beside the agent. The output streams into a panel,
the result stays in the status line, and the failures go to the agent in a
compact form, the same way for Claude and Codex.

```
h7 registry update
h7 plugin install tests
```

## What it does

- **Finds the test command.** From the session's folder up to the project root
  it looks for:

  | File | Command |
  |---|---|
  | `Cargo.toml` | `cargo test` |
  | `package.json` with a `test` script | `pnpm test` (with `pnpm-lock.yaml`), `yarn test` (with `yarn.lock`), else `npm test` |
  | `go.mod` | `go test ./...` |
  | `pytest.ini`, `conftest.py`, or `pytest` in `pyproject.toml`, `setup.cfg` or `tox.ini` | `pytest` |
  | `Makefile` with a `test:` target | `make test` |

  `/test use <command>` sets the command for one project. The `command`
  setting sets it for every project. The project command wins over the
  setting, and the setting wins over detection.
- **Runs it in the background.** The window stays free while tests run. The
  output streams into a bottom panel with colours removed and failure lines
  highlighted. On success the panel closes; after a failure it stays open.
- **Keeps the result in view.** The session's status line shows
  `● testing…`, then `✓ 604 passed`, `✗ 3 failed` or `✗ build failed`
  (with `⟳` while watching). The same text is the plugin's `h7.status`
  segment, for status lines that show the `status` value.
- **Reads the failures.** It recognises the output of `cargo test`, pytest,
  Jest, Vitest and `go test`: counts, failing test names and each failure's
  output (its first 40 lines). When the run breaks before any test runs (a
  compile error, say), it keeps the diagnostic.
- **Hands them to the agent.** `/test fix` sends the last run's failures to
  the session's agent as one AgentTunnel message from `plugin:tests` (8 KiB
  at most), so the transcript shows who sent it. An idle agent starts on it at
  once; a busy one gets it with your next message, or after its turn. The `run_tests` tool lets the
  agent run the tests itself and get the result as data.

## Commands

| Command | What it does |
|---|---|
| `/test [args]` | Run the tests. `args` go after the command: `/test parser::` runs `cargo test parser::`. |
| `/test run [args]` | The same, for arguments that look like a subcommand (`/test run fix`). |
| `/test fix` | Send the last run's failures to the agent. |
| `/test stop` | Stop the running tests and the watch. |
| `/test watch` | Run the tests again whenever a file in the project changes. Run it again (or `/test watch off`) to stop. |
| `/test use [command]` | Set this project's test command (`/test use cargo test --workspace`). Without a command, go back to detection. |
| `/test which` | Show the command that would run, where, and why. |

A command line is split into words like a shell would, with `'...'` and
`"..."` quoting, but no shell runs: there are no variables, globs, pipes or
`&&`. A command that needs them belongs in a script or a `Makefile` target.

`/test watch` ignores `.git`, `target`, `node_modules`, Python caches,
virtual environments, editor swap files and the simple patterns of the
project's `.gitignore`. A change made while the tests run queues one more run.

## Tool

`run_tests { filter? }` runs the suite and returns:

```json
{ "command": "cargo test", "ok": false, "passed": 41, "failed": 1, "ignored": 0, "seconds": 3.2,
  "failures": [ { "name": "parser::tests::rejects_tabs", "output": "thread 'parser::tests::rejects_tabs' panicked at ..." } ] }
```

When the command fails before any test runs, `error` and `output` (the
diagnostic) replace `failures`. `filter` becomes `cargo test <filter>`,
`pytest -k <filter>`, `go test -run <filter>` or `npm test -- -t <filter>`.
Like every plugin tool, each call asks for approval first, so you see what
the agent runs. A run takes at most 10 minutes.

## Settings

| Key | Default | Meaning |
|---|---|---|
| `command` | `""` | Test command for every project; `""` means detect. |
| `panel` | `true` | Stream the output into a bottom panel. |

```
h7 config set plugins.tests.command "cargo nextest run"
```

The first word must be a program in the `exec` list (`cargo` here). Any
other program fails with a message that says so; add it to `exec` in
`plugin.toml` and approve the plugin again.

## Permissions

| Permission | Why |
|---|---|
| `exec = ["cargo", "npm", "pnpm", "yarn", "pytest", "python", "go", "make"]` | The runners it can start. Remove the ones you never use. Add the program a custom command starts with. |
| `fs.read = ["{project}"]` | Detection reads the project's manifest files; `/test watch` watches the project. |
| `memory = ["project"]` | `/test use` keeps the project's command in project memory. |
| `sessions = "drive"` | `/test fix` sends the failures to the agent of the session it runs in, over AgentTunnel. |

It writes no files and uses no network. The only session it messages is the
one you run `/test fix` in. It needs an h7 with AgentTunnel (`h7.tunnel`).

## Tests

`h7 plugin test h7-plugins/plugins-source/tests --yes` runs `tests/fix.luau`
(it needs `python` on the PATH). The parser and real `cargo test` runs are
tested in `crates/h7-plugin/tests/first_party.rs`.

## Notes

- Runners get `NO_COLOR=1` and `CARGO_TERM_COLOR=never`, and their standard
  input is closed. A runner that watches by default (`vitest` without `run`,
  `react-scripts test`) needs a command that runs once, for example
  `/test use npm test -- --run`.
- Other plugins can use the output parser as a library:
  `require("@tests/parse")` after declaring `tests` under `[dependencies]`.

## Waiting for

- **Asking for a program on first use**: approving a runner the first time a
  project needs it, instead of listing every runner in `exec` up front.
- **Status line actions**: running the tests with a click or a key on the
  segment.
- **Text helpers in the host**: built-in ANSI stripping instead of the
  plugin's own patterns.

Planned next: a `run` export (`h7.plugins.call("tests", "run", ...)`) so
that `fanout` can run each worker's tests.
