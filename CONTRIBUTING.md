# Contributing

## Setup

- **Rust stable**, edition 2024 (developed with 1.95), with the `rustfmt` and
  `clippy` components: `rustup component add rustfmt clippy`.
- **A C++17 compiler**, for Luau (built by the `mlua` dependency): MSVC
  Build Tools on Windows, `clang` or `gcc` on Linux, the Xcode command line
  tools on macOS.
- **Platforms**: Windows, Linux and macOS are all first-class. CI runs on
  all three, and a change that works on one only is not done.
- `gh`, signed in, if you want to run `scripts/pr-label-and-preview.sh`.

You do not need `claude` or `codex` installed to build or test. You need one
of them only to try H7 by hand.

## Build, test, lint

CI (`.github/workflows/ci.yml`) runs exactly these, on `ubuntu-latest`,
`windows-latest` and `macos-latest`, whenever a change touches Rust (see
[CI](#ci)):

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Run all three before you push. `cargo build` gives a debug binary at
`target/debug/h7`; use that while developing.

## CI

`.github/workflows/ci.yml` runs on every pull request, on pushes to `master`
and `staging`, and when started by hand or by the release workflows. Its first
job, `changes`, lists the files the change touches (a PR: against its base; a
push: against the commit before it) and only the jobs those files need run:

| Files changed | Jobs that run |
| --- | --- |
| `crates/**`, `Cargo.toml`, `Cargo.lock`, `clippy.toml`, `rustfmt.toml`, `rust-toolchain*`, `build.rs`, `.cargo/**`, `.github/workflows/ci.yml` | `fmt and clippy` (Linux), then `test` on Linux, Windows and macOS (with clippy on Windows and macOS) |
| `.github/**` | `actionlint` |
| `*.md`, `docs/**` | `docs`: relative links in Markdown must resolve (`.github/scripts/check-md-links.sh`) |
| `h7-plugins/plugins-source/**` | the full Rust jobs: `crates/h7-plugin/tests/first_party*.rs` load the first-party plugins and `crates/h7/tests/first_party_plugins.rs` runs every plugin's `tests/*.luau` through `h7 plugin test` |
| other `h7-plugins/**` (the index, `h7-plugins/plugins/*.toml`) | nothing yet |
| `scripts/**` | `actionlint` (tooling the workflows run; no Rust jobs) |
| anything else | treated as Rust: the full Rust jobs run |

A file can match several rows (a change to `ci.yml` runs the Rust jobs and
`actionlint`). A docs-only PR therefore runs `changes`, `docs` and `ci-result`
and finishes in a minute or two.

The book and the landing page have a workflow of their own,
`.github/workflows/docs.yml`: on a change under `docs/book/`, `site/`,
`CHANGELOG.md`, `vercel.json`, its scripts or the workflow itself, it builds the book with the
pinned mdBook, runs `mdbook test docs/book` on its code samples and checks the
site's relative links.

Everything runs when:

- the run was started from **Actions → CI → Run workflow** (or by
  `gh workflow run ci.yml --ref <branch>`, which the release workflows use);
- the PR has the **`ci:full`** label (adding or removing the label re-runs
  CI);
- a push has no usable previous commit (a new branch, a force-push).

The last job, **`ci-result`**, always runs: it fails if any other job failed
or was cancelled and passes if they passed or were skipped. It is the one
check branch rules require, so a skipped job never leaves a PR waiting.

## Repository layout

| Path | Owns |
| --- | --- |
| `crates/h7-protocol` | Wire types and framing: JSON-RPC messages, methods, events, commands, `PROTOCOL_VERSION`, the pipe/socket transport and paths. No I/O policy. |
| `crates/h7-server` | The server: connections, sessions and their numbered logs, the event bus, approvals, the turn queue, plugin wiring, and the backends in `src/backend/` (`claude`, `codex`, `fake`, process-tree handling). |
| `crates/h7-client` | Client library: connect (auto-starting the server), handshake, typed requests, the notification stream. |
| `crates/h7-plugin` | The Luau plugin host: sandbox, limits, per-plugin threads, the `h7.*` API. The only crate that depends on `mlua`. Its test-only example plugins live in `tests/plugins/`. |
| `crates/h7` | The `h7` binary: subcommands (`src/cmd/`), the terminal UI (`src/tui/`), rendering, the screensaver. |
| `docs/superpowers/specs/` | Design specs. |
| `docs/superpowers/plans/` | Milestone implementation plans. |
| `scripts/` | Repository tooling (bash). |
| `.github/` | CI, PR hygiene and release workflows, the PR template. |

`README.md` is the user guide, `RELEASING.md` the branch model and release
process, `SECURITY.md` the security policy and threat model, `AGENTS.md` the
instructions for AI coding agents.

## Branches

Branch from `staging` and open the PR into `staging`. Only release and
hotfix PRs go into `master` (see `RELEASING.md`). Feature PRs into `staging` are
**rebase-merged** so every commit lands on `staging` as written; never
squash. Release PRs (`staging` into `master`) and back-merges (`master` into
`staging`) use a **merge commit**, because rebasing them would rewrite
commits and make the two branches diverge. Never force-push `master` or
`staging`.

## Pull requests

- **Keep them small.** One change per PR, so it can be reviewed in one
  sitting. Split refactors from behaviour changes. Fill in the template.
- **Write the title for the changelog.** The PR title becomes the CHANGELOG
  line.
- **Green before review.** `cargo fmt --all --check`,
  `cargo clippy --workspace --all-targets -- -D warnings` and
  `cargo test --workspace` must pass; CI runs them on Linux, Windows and macOS.
- **Labels are automatic.** The `PR hygiene` workflow labels every PR:
  - an area per part touched (`area:tui`, `area:server`, `area:protocol`,
    `area:plugins`, `area:backend-claude`, `area:backend-codex`, `area:ci`,
    `area:core`);
  - a milestone from a title starting `M5:` .. `M9:`;
  - one type: `type:release` for a title starting `Release`, `type:fix` when
    the title says fix, `type:docs` when only docs change, `type:feature`
    otherwise. Set a different type (for example `type:chore`) by hand and it
    is kept.
- **UI changes show previews.** When a PR changes `crates/h7/src/tui/` or
  `crates/h7/src/render.rs`, the workflow renders the main screens at the PR
  head (the real view and theme on a 100x30 test terminal, no real terminal
  needed), commits the SVGs to the `pr-assets` branch and fills in the
  "UI preview" section of the PR body, adding the `ui-preview` label. If a
  change adds a screen, add a scene to `crates/h7/src/tui/snapshot.rs`.
- **Rebase and merge** for feature PRs (`gh pr merge --rebase`); never
  squash. Release and back-merge PRs use *Create a merge commit*.

To render the previews yourself:

```sh
H7_SNAPSHOT_DIR=out cargo test -p h7 --bin h7 tui::snapshot::tests::write_snapshots -- --ignored --exact
```

To label (and preview) a PR by hand, with `gh` signed in:

```sh
scripts/pr-label-and-preview.sh 42          # labels, and previews if the UI changed
scripts/pr-label-and-preview.sh --labels-only 42
```

## Commit messages

Plain imperative sentences, with an optional area prefix as in the history:
`TUI: typing restarts the approval guard`, `Tests: give the plugin hook
budget test slack for loaded runners`. Say what changes and, in the body if
needed, why. No attribution trailers: no `Co-Authored-By`, no "generated
with" lines, in commits or PR descriptions.

## Tests

- **Never run the real `claude` or `codex` CLI in automated tests.** Use the
  in-process `fake` backend (registered only when the server runs with
  `H7_ENABLE_FAKE_BACKEND=1`) or a scripted stand-in process such as
  `crates/h7-server/examples/fake_codex.rs`.
- **No network in tests.** Tests talk only to their own server over its local
  pipe or socket.
- **Isolate state.** Each test uses its own temporary `H7_HOME`; never touch
  `~/.h7` or a running server.
- **Sanitize fixtures.** Recorded transcripts and other fixtures carry no
  user names, home directory paths, email addresses, API keys, tokens or
  account ids. Replace them with neutral placeholders before committing.
- New behaviour comes with a test; a fixed bug with a test that failed before
  the fix.

## H7 ships no plugins

H7 installs no plugins and embeds none in the binary. The example plugins
(`redact`, `notes`, `auto-read`, ...) are test fixtures in
`crates/h7-plugin/tests/plugins/` that prove the plugin API; they are never
installed. A feature users need out of the box goes into the core; a
behaviour or policy belongs in a plugin.

First-party plugins live in `h7-plugins/plugins-source/<name>/` with an index
entry in `h7-plugins/plugins/<name>.toml`. They are optional installs
(`h7 plugin install <name>`): the binary never embeds them and H7 never
installs them by default. `crates/h7-plugin/tests/not_shipped.rs` checks that
no crate embeds or names them. Their tests run with the plugin crate's
(`crates/h7-plugin/tests/first_party*.rs`), and
`crates/h7/tests/first_party_plugins.rs` runs each plugin's own
`tests/*.luau` through `h7 plugin test`, so a change under
`h7-plugins/plugins-source/` runs the Rust CI jobs.

## Tooling

Repository tooling may be Rust (a test, an example or a small binary), bash
that runs in Git Bash and on Linux, or Python 3 using only the standard
library (for example `.github/scripts/release.py`). No Node. The shipped `h7`
binary and plugins stay Rust and Luau only.

## Docs

A user-visible change (a command, flag, key, output format, config, file in
the H7 home, protocol method or plugin API) updates the docs in the same PR:
`README.md` for users, the spec when it changes a design decision, and
`CHANGELOG.md` under `## [Unreleased]` when the PR title alone does not say
enough.

## Security

Report vulnerabilities privately; see `SECURITY.md`.
