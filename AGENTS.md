# AGENTS.md

Instructions for AI coding agents working in this repository.

## Project

H7 is a coding-agent CLI in Rust. It does not call model APIs: it wraps
existing agent CLIs (Claude Code, Codex) behind one server per machine and a
JSON-RPC protocol over an owner-only local socket (named pipe on Windows).
Users extend it with sandboxed Luau plugins. The binary ships no plugins;
first-party plugins are optional installs from the registry.

## Layout

- `crates/h7-protocol`: wire types, framing, `PROTOCOL_VERSION`, transport, paths.
- `crates/h7-server`: server, sessions, event bus, approvals, turn queue, plugin wiring.
  `src/backend/` holds the backends (`claude`, `codex`, `fake`).
- `crates/h7-client`: client library (connect, auto-start, handshake, requests).
- `crates/h7-plugin`: Luau plugin host and sandbox; the only crate that depends on `mlua`.
  Test-only example plugins: `tests/plugins/`.
- `h7-plugins/`: the default registry: index files in `plugins/`, first-party
  plugin sources in `plugins-source/<name>/` (optional installs, never embedded).
- `crates/h7`: the binary: `src/cmd/` subcommands, `src/tui/` terminal UI.
- `docs/superpowers/specs/`: design specs. Read
  `2026-12-12-h7-simple-architecture.md` before changing architecture.
- `docs/superpowers/plans/`: milestone implementation plans.
- `README.md` user guide, `RELEASING.md` branches and releases,
  `CONTRIBUTING.md` contributor rules, `SECURITY.md` threat model.

## Commands

Run all three before every commit; CI runs exactly these on Linux, Windows
and macOS:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Build with `cargo build` and run `target/debug/h7`. Narrow test runs:
`cargo test -p <crate> <filter>`.

## Architecture rules

These four do not bend:

1. The server owns all state; clients only display it.
2. Every agent speaks one shared language inside H7. Backends are
   translators between one agent CLI and H7's events and commands, and are
   the only agent-aware code: nothing outside `crates/h7-server/src/backend/`
   may know which agent is running.
3. Every event from an agent and every message to it goes through the one
   event bus before it is recorded. Plugins hook in there and nowhere else.
4. Plugins run in a sandbox: one thread and one Luau state each, memory and
   time limits, no native code, no bytecode, no coroutines. A failing plugin
   is stopped and cannot take the server down.

Also:

- Core holds mechanism, storage, delivery and security; plugins hold
  behaviour and policy. User-facing built-ins (`/help`, `/model`, `/mode`,
  session commands) are core; plugins cannot shadow them.
- `PROTOCOL_VERSION` stays 1. Protocol changes are additive only: new
  methods, new optional fields, new capabilities advertised in `hello`. Older
  clients must keep working.
- Approvals: only an explicit allow approves; plugins may turn an allow into
  a deny, never the reverse; interrupt, close and shutdown always win and
  never pass through plugins.
- H7 ships no plugins. Example plugins are test fixtures only; never install
  or embed them. First-party plugins live in `h7-plugins/plugins-source/` as
  optional installs (`h7 plugin install <name>`); never embed or auto-install
  them.

## Hard constraints

- Never run the real `claude` or `codex` CLI in automated tests. Use the
  `fake` backend (`H7_ENABLE_FAKE_BACKEND=1`) or a scripted stand-in such as
  `crates/h7-server/examples/fake_codex.rs`.
- No network in tests. Each test uses its own temporary `H7_HOME`; never
  touch `~/.h7` or a running server.
- Fixtures are sanitized: no user names, home paths, emails, API keys,
  tokens or account ids.
- Never kill processes by name (`taskkill /IM`, `pkill`, `killall`). Stop
  only processes you started, by pid, or use `h7 server stop` against the
  home you started.
- Never build, overwrite or run `target/release/h7.exe` (or
  `target/release/h7`) during development: the user may be running it. Use
  debug builds.
- Keep Windows, Linux and macOS at parity. Platform code goes behind `cfg`
  with every platform handled; no Unix-only paths, shells or assumptions.
- No new dependencies without a stated justification in the PR. Prefer what
  is already in `[workspace.dependencies]`.
- `cargo fmt` clean and `clippy -D warnings` clean. No `unwrap`/`expect` in
  non-test code (clippy warns).
- Repository tooling is Rust, bash, or standard-library Python 3. No Node. The shipped binary and plugins are Rust and Luau only.
- A user-visible change updates `README.md` in the same PR.

## Git

- Branch from `staging`; open the PR into `staging`. Only release and hotfix
  PRs target `master`.
- Small PRs, one change each. The PR title becomes the changelog line.
- Feature PRs into `staging`: `gh pr merge --rebase`. Release PRs and back-merges: `gh pr merge --merge`. Never squash.
- Commit messages: plain imperative, optional area prefix
  (`TUI: ...`, `Tests: ...`).
- Commit messages and PR bodies carry no `Co-Authored-By` trailer and no
  "generated with" line, and do not mention AI tools.
- Never force-push `master` or `staging`. Never rewrite published history.
