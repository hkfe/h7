# Contributing to H7

## Setup

- Rust 1.95 or newer (`rust-version` in `Cargo.toml`). In the repo,
  rustup uses the release `rust-toolchain.toml` pins, the one CI uses;
  bump it on purpose, in its own pull request.
- Node.js with npm. The TUI's Bun and TypeScript come from npm:
  `cd clients/tui` then `npm ci`.
- The desktop app needs more, only if you work on it: `npm ci` in
  `clients/desktop`, and Tauri's system libraries. Its
  [README](../clients/desktop/README.md) says what to install, and how to run
  and test it.
- Python: 3.9 or newer runs the plugin install handler (`packaging/h7pkg`)
  and the installer (`install.py`, `packaging/h7up`); 3.11 or newer runs
  `devtools/scripts/registry.py`. All use the standard library only.

`devtools/scripts/build` (or `devtools\scripts\build.cmd`) builds everything into `dist/`
(or `H7_DIST`); see the [README](../README.md#install). To run your
branch as your everyday H7, `python install.py` from your clone installs
it into `~/.h7/versions/`; set `H7_HOME` to try it in another home first.
`h7 update` follows the branch you installed from (not one checked out
since) and refuses while the clone has uncommitted or unpushed work.

### How install and update work

`packaging/h7up` does the work; `install.py` only finds (or clones) the
clone and calls it, and `h7 update` runs it the way `h7 plugin` runs
h7pkg (`clients/tui/src/update.ts`). It is separate from h7pkg because it manages
H7 itself, not plugins, and must run before any H7 exists.

- `core.py`: the home's `versions/`, `current`, `bin/` and `install.json`;
  stopping the server and waiting for it to exit (`h7 stop`, then its
  pipe or socket closing and `<home>/server.lock` coming free);
  switching; keeping the current and previous versions; the user `PATH`
  (HKCU\Environment, written whole, not with `setx`).
- `source.py`: source mode. `check` fetches and compares HEAD with its
  upstream, `take` fast-forwards (or refuses), `stage` runs devtools/scripts/build
  with `H7_DIST` set to a folder under `versions/`.

On Windows, `bin\h7.cmd` reads `current` and runs
`versions\<name>\h7.exe`, so `h7` still finds `h7-server` and `h7pkg`
next to itself and no file in `bin` is locked while H7 runs. Elsewhere
`bin/` holds symlinks into the version folder.

A release mode (prebuilt archives from GitHub Releases, checked against
their SHA-256) would be a second origin next to `source.py` with the same
`check`, `take` and `stage`, and `mode = "release"` in `install.json`;
everything after `stage` is shared.

## Keep builds light

A full Rust build is heavy. On a machine you are also using, limit it, and
keep each worktree's build in its own target folder:

```
set CARGO_BUILD_JOBS=3
set CARGO_INCREMENTAL=0
set CARGO_TARGET_DIR=C:\path\to\target
```

(`export ...` in bash.) Run one build at a time, and don't run `bun` while
`cargo` is busy.

## Layout

```
server/            the Rust server, one crate per folder
  h7-server/       the server binary (serve, check, pair)
  kernel/ wire/ identity/ warden/ store/ statetree/ threads/ gateway/
  placement/       the 0.6 core (its design is in docs/archive/0.6/)
  config/ errors/ trace/    the L0 crates every other one builds on
  services/        schema/ (the service definitions), gen/, api/, host/,
                   impl/<service>/, e2e/
  backends/        the agent CLI drivers: claude/ codex/ acp/ api/, and
                   contract/ runtime/ services/
  plugins/         host/ (manifests, packages) and runtime/ (Luau)
  commands/        the built-in commands
  discord/ notify/ Discord Rich Presence, desktop notifications
clients/
  tui/             the terminal UI (Bun, OpenTUI, Solid)
  desktop/         the desktop app (Tauri 2, Solid); its Rust core,
                   src-tauri/, is a Cargo workspace of its own
sdk/ts/            the TypeScript client SDK (@h7/client)
plugins/           every plugin, the defaults too: <name>/ and registry.toml
devtools/          dev-only crates and tools, each with its tests
  scripts/         what a person runs: build, dev, check-deps.py,
                   registry.py, site-build.sh, check-site-links.sh,
                   coverage-06.sh
  plugins/         the plugin authoring tools: sign_plugin.py,
                   plugin-toolchain.toml, plugin-keys-setup.ps1
  registry/ docs/ dev/ drift/ tokens/ test-rules/ sanitizers/
  bench/           the criterion benches (a workspace of their own),
                   their baselines and run.sh
  fake-claude/     a stand-in for `claude` in tests
  fuzz/ h7-fuzz-targets/   cargo-fuzz drivers, targets and seed tests
  h7-snap/         the TUI snapshot crate
  lints/           the 0.6 core lints, run as tests (h7-lints)
  test-support/ wire-chaos/   dev-only crates for the core's tests
  e2e/             the release layer's end-to-end scenarios (h7-e2e)
  manifest/        the manifest checker's CLI, for the registry scripts
  qa/              fixtures/ (shared test cases), parity/ (the client
                   parity tools)
packaging/         docker/ install/ scoop/ systemd/ winget/
  h7up/ h7pkg/     the Python that ships in every release archive:
                   install.py and h7 update, the plugin install handler
infra/devboxes/    the dev boxes, one folder per deployment
  devbox-us-1/     the current box: terraform/ nixos/ secrets/
  shared/          nixos/ modules and VM test, scheduler/ bench/ bootstrap/
  cli/             the `devbox` CLI, with its tests
infra/devbox/      only nixos/flake.nix, a forwarder for the box's
                   autoUpgrade (the old flake path); it goes in 0.6.2
site/              the public site h7.adam.lol and its Vercel project's
                   root: vercel.json (its Vercel settings), api/ (its
                   Vercel functions), tests/ (their tests); the build
                   serves site/dist/
HomebrewFormula/   the Homebrew formula: hkfe/h7 is its own tap
docs/              guide/ plugins/ reference/ design/ architecture/
                   contributing/ brand/ images/ superpowers/{specs,plans}/
                   archive/<version>/ (shipped plans and specs)
.github/           workflows/, scripts/ (CI-only helpers, tests in
                   scripts/tests/), oss-scanner/, this file, SECURITY.md
.claude/           skills/, and CLAUDE.md (it imports AGENTS.md)
.cargo/            config.toml, clippy.toml (CLIPPY_CONF_DIR points here)
scripts/ tools/    forwarders for older `h7 update` (scripts/build,
                   build.cmd) and older devbox shims (tools/devbox);
                   they go in 0.6.2
install.py         builds and installs H7 from a clone (packaging/h7up);
                   it stays at the root because the released install.sh
                   and install.ps1 run `<clone>/install.py`
```

### Dependency rules

`devtools/scripts/check-deps.py` checks them on every pull request (CI's `changes`
job), from the files alone: `python devtools/scripts/check-deps.py`.

- `server/` crates depend only on `server/` (their tests may also use
  `devtools/test-support`); only
  `devtools/` may depend on `h7-server`. The 0.6 crates have
  stricter rules of their own (the L0 crates, no 0.5 crate in 0.6 code),
  which `devtools/lints/tests/it/imports.rs` checks.
- A client under `clients/<name>/` uses no other H7 crate (Rust) and
  imports only its own files and the SDK (TypeScript).
- `devtools/` may use anything except clients.
- Every crate is listed by name in the root `members`, except the three
  with a workspace of their own (the script's `STANDALONE`):
  `devtools/fuzz/`, `devtools/bench/` (so no pull request build compiles
  criterion) and `clients/desktop/src-tauri/` (so building H7 needs none
  of Tauri's system libraries). The rules above hold for them too.
- Nothing is tracked under the old `crates/` or `tui/`. The public paths
  that shipped tools, installers and old updaters read (`PUBLIC_PATHS`:
  `scripts/build` and `scripts/build.cmd`,
  `install.py`, `packaging/install/install.sh`, ...) stay where they are.

An exception goes in the script's `ALLOW`, with the reason.

The design is
[`docs/superpowers/specs/2026-12-13-h7-architecture-v2-design.md`](../docs/superpowers/specs/2026-12-13-h7-architecture-v2-design.md).

## The docs site

[h7.adam.lol/docs](https://h7.adam.lol/docs) is built from `docs/guide/*.md` by
`devtools/docs/build.py` (Python 3.9, standard library only) in the
landing page's look (`site/docs.css`). Each page starts with front
matter (`title`, optional `order` and `description`); links to another
guide page are written as `keys.md` and come out as `/docs/guide/keys`.
Build and check it as Vercel does:

```
bash devtools/scripts/site-build.sh
python -m unittest discover -s devtools/docs -t devtools/docs
```

`/docs/plugins` is for plugin authors: the guides in `docs/plugins/guide/`,
the components gallery and the API reference in `docs/plugins/api/`. In the guides a ```` ```luau ```` block is a whole file, so its
first line is `--!strict`, as `h7 plugin check` requires (a spec has
`-- tests/<name>.spec.luau` on line 2), ```` ```luau-fragment ````
is a few lines out of one, and ```` ```lua ```` is real Lua. CI parses the
guides' Luau blocks and type-checks the whole files
(`devtools/docs/examples.py`); the reference's blocks are declarations, not
checked.
The plugin directory, `/docs/plugins/directory`, lists the plugins in
`plugins/` and links each to its page in the library, h7.adam.lol/plugins
(`devtools/docs/library.py`); the docs keep no page per plugin. A plugin
still cannot take a guide's name. `site/docs.js` adds search (`/`, over
`/docs/search.json`) and keys (`[` `]` previous and next page, `g` the
index, `?` the keys). The link check also checks `#anchors` under
`/docs`. The output, `site/docs/`, is not committed.

Vercel deploys h7.adam.lol from `master` through its Git integration:
each push to `master` builds and goes to production. Other branches are
skipped by the project's ignored-build-step setting, so there are no
preview deployments. `site/vercel.json` holds the build (`buildCommand`,
`outputDirectory`) and the headers; the project's Root Directory is
`site` (since 0.6.0), with files outside it included in the build.
Pull requests only build and check the site (`site.yml`).

## Tests

The 0.6 crates follow [docs/contributing/testing.md](../docs/contributing/testing.md):
layers, contracts, fakes and the bug-fix rule. The rest of this section
describes the 0.5 suite, kept as it is while 0.5 is maintained.

From the repo root:

```
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cd clients\tui
npm ci
node_modules\.bin\tsc --noEmit -p .
node_modules\.bin\bun test
cd ..\..
python devtools\scripts\registry.py check
python -m unittest discover -s .github/scripts/tests
```

Discord Rich Presence is the `discord` feature of `h7-server` (on by
default). `cargo build -p h7-server --no-default-features` builds a server
that never looks for Discord; plugins' `h7.presence` then shows nothing.
CI builds it so once, on Linux.

Tests never run the real `claude`: they use `fake-claude`, which replays
recorded output from `server/backends/claude/tests/fixtures`. Run the Rust tests
with `--workspace` so that binary is built. The TUI's end-to-end test runs
against the real server when `H7_SERVER` names a built `h7-server` with
`fake-claude` next to it:

```
cargo build -p h7-server -p fake-claude
set H7_SERVER=%CD%\target\debug\h7-server.exe
cd clients\tui
node_modules\.bin\bun test
```

CI runs what a change needs (see [CI](#ci) below); run the rest
yourself before you open a pull request.

### Test tiers

| Tier | What | Run it |
| --- | --- | --- |
| unit | Rust tests inside the crates (`src/`, `#[cfg(test)]`); every TUI test except `*.e2e.test.ts` | `cargo nextest run -P unit`; `cd clients/tui`, `node_modules\.bin\bun test` |
| integration | each crate's `tests/` folder: a real server in process, or a `claude` process (fake-claude) | `cargo build -p fake-claude`, then `cargo nextest run -P integration` |
| desktop | the page's tests; its Rust core's | see [clients/desktop](../clients/desktop/README.md#test) |

The TUI's and the desktop app's tests against the real server
(`*.e2e.test.ts`, the desktop smoke test) were written for the 0.5
server and do not run in CI until the clients move to 0.6.

The profiles are in `.config/nextest.toml`
([cargo-nextest](https://nexte.st): `cargo install cargo-nextest`).
`cargo test --workspace` still runs both Rust tiers. To test one crate and
what depends on it, as CI does: `cargo nextest run -p h7-store -p h7-server`
(`python .github/scripts/affected.py --help`).

CI retries a failing test once. A test that passes only on the retry is
**flaky**: CI says so in a `Flaky: ...` comment on the pull request and
adds it to the open issue labelled `flaky`. Fix it rather than living
with it. The installer's tests
(`packaging/h7up/tests`) use local git repos, a stub `devtools/scripts/build` and
stand-ins for `h7` and `h7-server`; they never build, touch your `PATH`
or use `~/.h7`.

### Snapshot scenes

`clients/tui/snap/scenes/*.scene.ts` are screens of the real TUI (home,
a chat, an approval, ...) in a made-up world on a fixed clock, drawn as
cell grids (`.snap`) and compared with `clients/tui/snap/baselines/`.
They play over the SDK's `FakeGateway` (`snap/stage.tsx`), with no
server; CI's `tui` job draws them on Linux and posts what a pull request
changes. To take a change:

```
cd clients\tui
npm run snap -- --update
```

and commit the baselines. `devtools/h7-snap` compares grids
(`h7-snap check --baseline <dir> --current <dir>`) and draws them
(`h7-snap render x.snap -o x.png`, `h7-snap report`).

### Fuzzing

`cargo test -p h7-fuzz-targets` writes seeds to `devtools/fuzz/seeds/`,
runs the targets on them and replays saved crashes. For a local run with
nightly Rust, see [devtools/fuzz](../devtools/fuzz/README.md). Triage a crash
privately and commit its input in `devtools/fuzz/regressions/<target>/`
with the fix.

### The README's images

`docs/images/*.svg` are frames of the real TUI, drawn by OpenTUI's test
renderer against the real server and `fake-claude` playing a made-up
session; no terminal or window opens. After a change to how the TUI looks,
build as for the end-to-end test above, then:

```
cd clients\tui
node_modules\.bin\bun scripts\render-readme-images.tsx
```

## CI

`.github/workflows/ci.yml` runs on every pull request, in the merge
queue, and on pushes to `staging`, `master` and `v2`. Its first job,
`changes`, reads the pull request's changed paths, or for a push to
`staging` or `v2` the paths changed since the branch's last green CI run
(`.github/scripts/changes.py`), and the other jobs run only when the
change needs them. Its last job, **`ci`**, is one of the two required
check: it passes when every job that had
to run passed. A job skipped as irrelevant counts as passed; a failed or
cancelled one fails it. A pull request's newer run cancels its older
one. A push's run is never cancelled (a newer push to the same branch
only replaces a run still waiting to start), nor is a release workflow's.

The Rust jobs restore one cache per system and job kind
(`Swatinem/rust-cache`, `.github/actions/rust`), saved only by pushes to
`staging` (and `core-0.6`, `v2`), so every pull request starts warm from
its base branch's and never saves a copy of its own. The release build
saves the caches of the two targets pull requests build only, which keeps
the repository under GitHub's 10 GB of caches.

| Change | Jobs that run |
| --- | --- |
| a crate under `server/` or `devtools/`, `rust-toolchain.toml`, `.cargo/` (with `clippy.toml`), `.config/nextest.toml` | rust |
| a `Cargo.toml` or `Cargo.lock` change | rust, every crate |
| `clients/tui/` | tui |
| `clients/tui/src/`, `sdk/ts/src/` (h7-lints' `client_facts.rs` reads them; only `h7-lints` is tested) | rust too |
| `clients/desktop/` | desktop (`src-tauri/Cargo.lock`: python too) |
| `Cargo.toml`, `rust-toolchain.toml`, `.cargo/` (with `clippy.toml`; what the desktop's Rust core builds with), `Cargo.lock`, `server/*/Cargo.toml` (its installers name their licences) | desktop too, on pushes only (a pull request runs it only for `clients/desktop/`) |
| `clients/desktop/test/fixtures/golden/` (recorded 0.5 event streams the desktop's transcript test reads) | desktop |
| `plugins/` | plugins (the publish gates, `plugins.yml`, for each changed plugin), index |
| `plugins/registry.toml`, a default plugin's folder | rust too |
| a plugin's folder that a Rust file under `server/` names as `plugins/<name>` (its tests read it) | rust too |
| `devtools/registry/` | python, index |
| `devtools/test-rules/` (the testing rules check) | python (its unittests); the `lint` job runs the check itself on every change |
| `devtools/registry/gates.py`, `devtools/registry/fixture/`, `plugins.yml` | plugins too (on the fixture plugin) |
| `.github/CODEOWNERS` (the gates read the maintainers from it) | python |
| `docs/plugins/api/` (the reference pages), `devtools/docs/types/` (the bundle the guides' examples are checked against) | python |
| `packaging/h7pkg/` | python, index, rust |
| `infra/devboxes/cli/`, `tools/devbox/`, `packaging/h7up/`, `install.py`, `.github/scripts/`, `devtools/scripts/registry.py`, `devtools/dev/`, `devtools/scripts/dev*`, `infra/devboxes/shared/bench/` | python |
| `AGENTS.md`, `.claude/CLAUDE.md`, `.github/CONTRIBUTING.md`, the pull request template, `pr-hygiene.yml` (the co-author check's tests read them) | python |
| `infra/devboxes/` (the rest), `infra/devbox/` | none here: the separate `devbox` workflow (`devbox.yml`) tests it, outside `ci` |
| `sdk/ts/` (the TS SDK) | none here: `sdk/ts/scripts/check.sh` on the devbox gates it (`sdk/ts/src/gen/`: rust, where `h7-services-gen`'s `sdk_ts_fresh` checks it against `server/services/schema/`) |
| `devtools/qa/fixtures/` (shared cases: the plugin host's manifest tests, the Python ones) | python, rust |
| `devtools/qa/parity/` (the 0.5 plugin behaviour ledger, a record) | none |
| `server/plugins/host/src/manifest/` (the manifest checker), `devtools/manifest/` (its CLI for the registry scripts) | rust, luau, index |
| `server/plugins/host/src/manifest/services.rs` (`devtools/scripts/registry.py` reads it) | rust, luau, index, python |
| `.github/workflows/` | actionlint |
| `Cargo.lock`, `build.rs` (not `clients/desktop/`'s), `devtools/scripts/build*`, `.cargo/`, `rust-toolchain.toml`, `clients/tui/package.json`, `clients/tui/package-lock.json`, `clients/tui/scripts/`, the build and release workflows and `release.py` | build (the 4 release targets), besides the jobs above |
| label `build` | build |
| label `preview` | build, and its archives are uploaded (artifacts `h7-<target>`, 14 days) for `h7 update --pr N` |
| `ci.yml` or CI's own scripts | every test job |
| a release pull request (into `master`, or from `release/`) | everything, on every system |
| `devtools/e2e/` (the release layer's end-to-end scenarios) | none here: they run on release pull requests |
| `devtools/bench/` (the bench baselines) | none here: the nightly benches compare against them |
| docs, `*.md`, `site/`, `packaging/` and the rest of `NO_JOB` in `changes.py` | none (`changes` and `ci` only); every other path must plan a job (`.github/scripts/tests/test_changes.py` checks) |

Zones. Rust tests run only for the crates a change touches and every
crate that depends on them (`.github/scripts/affected.py`). Docs run
nothing. CI's own files, the workspace `Cargo.toml` and `Cargo.lock`, the
toolchain and cargo settings test every crate. Clippy covers the whole workspace on
Linux; on Windows and macOS it covers the tested crates. The `changes`
job also checks that `ci.yml` agrees with `changes.py` (`changes.py
check-workflow`: every gated job is in `ci`'s needs, every plan key is
an output, every macOS leg, the rust job's Windows leg and the python job's Windows leg follow the
plan). The TUI always runs all its tests: they are fast.

Small checks share a job, since at busy times each job waits minutes for
a runner: `lint` holds the testing rules, client parity, `actionlint`,
`apis` and `luau` (each step runs when the plan says so); `ts` holds the
TUI's and the TS SDK's steps, one job per system; `ci` reports flaky tests
and then gates. On a pull request clippy covers the affected packages, as
the tests do (the whole workspace on a push or when all are affected).
An ordinary pull request that changes a build input builds two release
targets (x86_64 Linux and Windows); pushes, the nightly, the `build` and
`preview` labels and release pull requests build all six.

On a pull request, `rust` runs on Linux only, as three jobs side by side:
`rust (ubuntu-latest, lint)` (fmt and clippy) and `rust (ubuntu-latest,
tests 1/2)` and `tests 2/2`, nextest shards (`--partition count:N/2`)
that each build the tests and run half of them; together they run every
test the single job ran. Windows (18 to 25 minutes) never runs on an
ordinary pull request by itself. macOS runs on one only when the change
is Unix or macOS specific: a toolchain or build input
(`rust-toolchain.toml`, `.cargo/`, `build.rs`), a diff (outside
`.github/` and the docs, which only name them) that branches on Unix or
macOS (`cfg(unix)`, `cfg(not(windows))`, `target_os = "macos"`,
`std::os::unix`, `libc::`, `nix::`, `process.platform === "darwin"` and
the like), or a source file or folder named `unix`, `macos`, `darwin` or
`apple`. A change that may behave differently on a system that does not
run (the wider net: also `cfg(windows)`, files named `windows`,
`platform`, `sys`, `os`, `ipc`, `pipe`, `process`, `spawn`, `pty`,
`signal`, `path` or `fs`, and packaging inputs) gets a notice naming the
`ci:windows` or `ci:macos` label. Both legs run on a pull request with the
`ci:windows` or `ci:macos` label (`ci:full` runs both); the desktop job's
macOS leg follows the same rule. A release pull request (into `master`,
or from a `release/` branch) is a full run: every job on every system, the
desktop app and all six release targets, whatever it changes.
Every push to `staging`, `core-0.6`, `master` or `v2` runs all three
systems for the jobs it runs, so each merge is checked on Windows and
macOS right after it lands, and the nightly (`nightly.yml`) starts a full
CI run on `staging` and `core-0.6`. The `python` job runs on Windows only
when Python code changes (`.py`, `.cmd`, `.ps1`, `packaging/h7up/`,
`packaging/h7pkg/`, `devtools/dev/`, `devtools/scripts/dev`), not when only what its
tests read changes. The required check is `ci` alone.

A draft pull request runs the lints only (`changes` and `lint`: the
testing rules, client parity, `actionlint`, `apis`), and the path-filtered workflows
(nightly suites, devbox, docker, install, site, upgrade) skip it. Marking
it ready for review starts the full run. Open a pull request as a draft
while you are still pushing to it.

The sync pull request (`core-0.6` into another branch, such as #1406)
runs no pull request workflow unless it is labelled `ci:sync`: each push
to `core-0.6` is tested by its own push run, and a full run of the sync on
every system took a fifth of all CI time. Its `ci` check fails until the
label is added, so before merging the sync add `ci:sync` and push (or
re-run `ci`) for one full run.

A push to `staging`, `core-0.6` or `v2` runs the jobs its paths need, as a pull
request does (the publish gates, `plugins`, run on pull requests only;
the build only for a build input, since the nightly builds anyway). Its
paths are those changed since the branch's last green CI run, usually
just the merge, so the changes of a run that was replaced by a newer push
or went red are checked again. It runs everything when that cannot be
worked out: a new branch, a force push, no green run, a compare that fails
or lists 300 files or more. Pushes to `master`, the merge queue, a manual
run (*Run workflow*, which is how the release workflows start CI on
`release/` and `back-merge/` branches) and the `ci:full` label run
everything, the build too; the build also runs nightly. Labels are read when the run starts: after
adding one, push or use *Re-run all jobs*.

*Upgrade smoke* (`.github/workflows/upgrade.yml`) installs the last
release before the source-tree move (`v0.2.1`) from source on Linux,
Windows and macOS, runs `h7 update` to the pull request's commit, and
checks that the new build is clean and up to date. It is a release-layer
check: it runs on pull requests into `staging` or `master` that change
`devtools/scripts/build*`, `packaging/h7up/`, `install.py`, `.gitignore`, `Cargo.toml`
or the TUI's `package.json` (a version bump touches `Cargo.toml`, so every
release pull request runs it), and from *Run workflow* with another
`from` tag. Pull requests into other branches, `core-0.6` included, do
not start it: use *Run workflow* on your branch if your change touches
those paths. It is not required and not part of `ci`.

The parity ledger (`devtools/qa/parity/`) is a record of the 0.5 default
plugins; its gate went with the 0.5 server.

Reports:

- Each test job's summary lists its tests' time and the slowest ones.
- Pushes to `staging` that run `rust` also run `coverage` (cargo-llvm-cov
  over every Rust test): a summary, and the artifact `coverage`
  (`lcov.info`, the HTML report).
- Every Monday, *CI stats* (`.github/workflows/ci-stats.yml`) adds a
  comment to the issue labelled `ci-stats`: the week's job minutes per
  runner OS and per workflow, and the flaky tests.
- The Rust caches are saved only from `staging` (pull requests restore
  them but never save, so they cannot evict them); a pull request's older
  runs are cancelled when it is pushed again.

## Pull requests

- Keep them small: one change each.
- Branch from `staging` and open the pull request into `staging`.
  Releases go from `staging` to `master`.
- Labels: one `type:` (`type:feature`, `type:fix`, `type:docs`,
  `type:chore`, `type:release`), the `area:` labels it touches
  (`area:tui`, `area:server`, `area:plugins`, `area:protocol`,
  `area:core`, `area:ci`, ...), and `ui-preview` when it changes what the
  TUI shows, with an image of it in the description.
  `.github/scripts/pr-label.sh <number>` adds them from the title and the changed
  paths; the `PR hygiene` workflow runs it on pull requests into
  `staging` and `master`.
- Merge with **Create a merge commit** (`gh pr merge --merge`): the
  `staging` and `master` rulesets allow merge commits only, so a rebase
  or a squash is refused.
- The `## Changelog` block of the description is the pull request's
  CHANGELOG entry: one bold line for users ending with a period, one or
  two short sentences, an optional `Technical:` line (for plugin or
  client authors) and `Upgrading:` line, or `none` for internal work.
  `Group: <key>` folds several pull requests of one day into one entry.
  The release files it under the merge day (UTC) and adds
  `Done by: Adam Bell (@hkfe)`, `Ultan Breslin (@Bressie10)` or `@login`
  from the author itself. See [The changelog](../docs/contributing/releasing.md#the-changelog).
- Releases, the branches and the version: see [docs/contributing/releasing.md](../docs/contributing/releasing.md).
  Security reports: see [SECURITY.md](SECURITY.md).
- Commits and pull requests made by a coding agent end with the h7-agent
  `Co-authored-by` line and carry no other AI attribution
  ([AGENTS.md](../AGENTS.md)). H7 Dispatch runs are the exception: their
  prompt asks for no `Co-Authored-By` line.

## Writing a plugin

Plugins for H7 0.5 use the plugin API v2: start at
[h7.adam.lol/docs/plugins](https://h7.adam.lol/docs/plugins) (its sources are
`docs/plugins/guide/`), and publish with its
[Publishing](https://h7.adam.lol/docs/plugins/publishing) guide. The rest of
this section and the next describe the v1 API of H7 0.4, which does not
load on 0.5 (`h7 plugin migrate` ports a v1 plugin).

A plugin is a Luau file, `<name>.luau`, or a folder, `<name>/init.luau`
plus any other files. The server loads them from `~/.h7/scripts` (or
`$H7_HOME/scripts`) and reloads them when a file changes. A loose script
replaces a plugin folder of the same name. A chat folder's own
`.h7/scripts` no longer load (0.5.0): H7 shows a notice once instead. An
error shows in the chat; it never stops H7.

```lua
-- ~/.h7/scripts/standup.luau
h7.command("standup", "Summarize what changed today", function(args, ctx)
  ctx.session:send("Summarize today's commits in this repo. " .. args)
end)

h7.on("turn_ended", function(event, ctx)
  ctx.status(string.format("turn %.1fs", event.duration_ms / 1000))
end)
```

- `h7.command(name, description, fn(args, ctx))` adds a `/` command.
- `h7.on(kind, fn(event, ctx))` hears events by their `kind` (`user`,
  `text`, `tool_call`, `tool_result`, `approval_needed`, `question`,
  `turn_ended`, `status`, `goal`, `ended`, ...; `opened` when a chat opens,
  before its first message, and for each open chat when the scripts
  reload; `attached` and `detached` when a window
  starts or stops showing it (a switch is both); `closed` when it ends,
  once: a window or plugin closed it (`session.close`), or nobody used
  it and its last window left, or it sat idle with no chat yet; then
  `h7.sessions()` no longer lists it;
  `dormant` when an idle one with a chat stops its `claude` but stays
  listed, and `woke` when it reads its chat again; `*` for all).
  Every event has `at_ms`, the Unix ms the server passed it on. A
  `turn_ended` also has `is_error` (the turn failed), `cost_delta_usd`
  (this turn's cost; `cost_usd` is the chat's total), `model`,
  `chat_id`, `turn` (1, 2, ... in this thread since the server started)
  and `id`, unique to the turn, to count it once. `session:history()`
  rows have `at_ms` when their line said; `h7.now_ms()` is the clock.
- `h7.approvals.on_request(fn(req, ctx))` reviews each tool approval
  before it is shown (one hook per plugin; no permission needed). `req`
  is read only: `tool`, `input`, `cwd`, `mode`, `agent_id`, `eligible`
  (the user's rules that would allow it) and `offer` (the "don't ask
  again" offer). Return nil to pass, `{verdict = "ask"}` to always show
  it, `{verdict = "deny", reason = "..."}` to refuse it (Claude and the
  user are told who and why), and `offer = false` or `offer = {scopes =
  {...}}` to remove or narrow the offer. A hook can only narrow: `allow`
  counts as pass. One that errors or takes longer than 250 ms counts as
  asking; one whose plugin is turned off keeps every request asking until
  it loads again or is disabled. The default `approvals` plugin is one:
  `[plugins.approvals] deny`, `ask` and `offer_scopes` in config.toml.
- `ctx.session:send(text)`, `:interrupt()`, `:set_model(m)`,
  `:set_mode(m)` (`bypassPermissions` needs the `bypass` permission, see
  below), `:set_effort(e)` (from the next message), `:status()`,
  `:history()` (the stored transcript of a reopened chat), `:key()` (a
  number for the session, known before Claude's id), `:agents()`,
  `:todos()`.
- `ctx.notify(text, level?)` shows a line in the chat;
  `ctx.status(text_or_spans, style?, {slot})` sets this plugin's segment
  of the status line (`slot = "top"`: the top line's right end); `ctx.panel(key, title, lines)` shows a block above the
  input; `ctx.pick(title, options, fn(index, ctx))` asks the user to pick
  (an option is a string or `{label, description, current}`);
  `ctx.action(name, arg?, {session_id?, back?}?)` runs `resume`, `help`,
  `quit`, `clear_screen`, `open_agent`, `open_session` (a session id),
  `open_chat` (a stored chat id, opened in the window's folder),
  `compose` (puts `arg` in the input for the user to edit and send) or
  `toast` (shows `arg` for a moment, outside the transcript). For
  `open_agent`, `session_id` names the agent's thread when it is not the
  window's (the window moves there first), and `back` is a key the window
  sends the scripts when Esc closes the agent (`ctrl+b` brings the list
  back).
- `ctx.list(key, spec, fn(key, ctx))` shows a list the window lays out:
  `spec` is `{title, placement ("screen" or "popup"), columns, rows,
  selected, right, keys, empty, width, transition}`. A column is `{key,
  min, max, flex, drop, align ("left"|"right"), kind ("text"|"ago")}`: a
  narrow window drops the column with the highest `drop` first. A row is
  `{id, depth, mark, glyph, cells, dim, heading}`; a cell is spans (or a
  string), `{ago_ms = t}`, which the window prints as `41s`, `9m`, `2h`,
  `1d` and counts up itself, or a bar `{start = 0.2, len = 0.5, style =
  {fg = "ok"}}`: fractions of the cell's width, drawn in half cells and
  stopped at its edge. `keys` is `{{"enter", "open"}, ...}`. The
  window moves the selection with the arrows (it skips headings and keeps
  it on its row id across redraws); other keys reach `fn`, and `ctx.row`
  is the selected row's id. `selected` counts when the list first shows.
- `h7.chat(id)` is `{name, pinned, named_by}` or nil. Its `:meta()` is
  what this plugin keeps about the chat (a table, `{}` at first) and
  `:set_meta(key, value, {inherit = true}?)` sets a key (`nil` removes
  it; with `inherit`, a fork of the chat gets it too). A plugin sees only
  its own, at most 4 KiB per chat; folder plugins keep none
  (`E_META_FOLDER`). `ctx.session:meta()` and `:set_meta` do the same for
  the thread's chat, once it has one.
- `ctx.session:fork({name, at_entry}?)` opens a new thread with the
  thread's transcript, named `name` or `fork: <the thread's name>`, and
  returns `{session_id}` or `{error}`. Its first message starts a new
  chat (`claude --fork-session`); the thread forked keeps its chat. The
  fork keeps the mode (approvals turned off become `default`), model and
  effort, not "don't ask again" rules, and of each plugin's meta only the
  keys marked `inherit`. A fork that never ran is held again after a
  restart, by its id and name, still to start. `at_entry` (a message's id) needs a `claude` with
  `--resume-session-at`, else it is an error. Another plugin's thread
  only with what driving it needs (`sessions`).
- `h7.clients()` lists every connected client that has said hello. Each
  entry has `conn` (the connection id), `kind`, `name`, `version`, `label`
  (optional), `platform` (`os`, `arch`, optional `runtime` and `terminal`),
  `caps` (the capabilities H7 granted), `instance` (kept across reconnects
  on protocol 7), `protocol`, `session` (the thread id, or nil), `window`
  and `since` (Unix time in milliseconds at hello). Plugins count `tui`,
  `web`, `desktop`, `mobile`, `qa` and every protocol-6 client as windows.
  A `debug` or `cli` client has `window = false`.
  Like `h7.sessions()`, every plugin sees every client, a folder's
  plugins too: nothing in an entry is a secret, and the server grants
  nothing on it.
- In a command or key handler, `ctx.client` is the caller's entry, if
  known. Only global plugins hear `client_joined` and `client_left` through
  `h7.on`, and only for windows (a `debug` or `cli` client is no event). Both carry the entry in `event.client`. When a client leaves,
  `event.client.session` names the thread it was showing at disconnect,
  if any. By then `h7.clients()` no longer lists the client.
- `ctx.window` is the id of the window a command or key came from (nil for an
  event); `h7.window(id, fn(ctx))` runs `fn` as in that window, its thread
  as `ctx.session`, so a timer can redraw one window's list. It returns
  false, and forgets that window's views, once the window is gone.
  Screens, popups and lists a key opens are that window's alone.
- `h7.about()` is `{version, ref, os, arch, home}`: H7's version, the
  branch it was built from, the system, and the H7 home.
- `h7.scrub(text, names?)` takes home paths, user names (those in the
  text's home paths and `names`), emails, tokens, keys and account ids out
  of text before it leaves the machine; `h7.scrub_names(text)` lists the
  user names in its home paths. Pure, so no permission; feature `scrub`.
  Rust has the same scrubber (`h7_lua::Scrubber`), and so does
  `h7-server scrub [--json] [--name NAME]` (stdin to stdout).
- `h7.theme(name, colors)` sets the palette; `h7.key(key, description,
  fn(ctx), {after_ms})` binds a key (`idle` fires after a quiet spell);
  `ctx.screen(...)` and `ctx.popup(...)` show a full-window view or a box
  that takes keys (`close` when the window closed it with Ctrl+C: forget
  it, do not draw it again); `ctx.label(id, text)` names a transcript item;
  `h7.config(key)` reads `config.toml`; `h7.sessions()` lists every session H7 holds (`busy`,
  `waiting`, `since_ms` when that last changed, `action` from the latest
  tool call, `attached_clients`, ...);
  `h7.fs.read(path)`, `h7.fs.parent(path)` and `h7.fs.join(dir, path)`
  read small text files; `h7.fs.exists(path)` says whether a file or
  folder is there, and `h7.fs.find_up(dir, name)` returns `dir/name` or
  the nearest one in a folder above it (`nil` if none), as for `.git`
  (never on a network share);
  `h7.working_words(words, {every_ms, style})` sets the words the working
  line shows while Claude thinks.
- `h7.complete({model, prompt, max_tokens}, fn(answer, ctx))` asks a
  model through the user's own `claude` (headless, no tools, no MCP
  servers, nothing saved, at most $0.05 and 60 s a call); `answer` is
  `{text}` or `{error}`. Only a plugin whose file has a
  `--! permissions: model` line may, and the first time H7 asks the user
  whether it can; the answer is kept under `[plugins.allowed]` in
  `config.toml` (`name = ["model"]`). H7's default plugins may without
  asking: only H7's own copy in `<h7-home>/scripts`.
- `h7.presence.set{details, state, start, large_image, large_text,
  small_image, small_text, buttons}` shows an activity on the user's
  Discord profile (`start` is Unix time in seconds; `buttons` is at most
  two `{label, url}`), `h7.presence.clear()` takes it away, and
  `h7.presence.status()` is `{state, text}` (`connected`, `waiting`,
  ...). Only a plugin with a `--! permissions: presence` line may, once
  the user allows it, as for `model`. H7 keeps one connection to the
  local Discord: it sends at most one update every 5 s (the latest),
  retries quietly every 30 s when Discord is not running, and clears the
  activity when H7 exits. The app id is the plugin's (`app_id` in the
  table), else H7's own.
- `h7.run({cmd, args, cwd, timeout, input}, fn(result, ctx))` runs a
  program: `cmd` is a bare name (`gh`, `git`) found on `PATH` (on Windows
  only an `.exe`), started with `args` as they are, never through a
  shell; `cwd` defaults to the chat's folder (a relative one is from
  there); `timeout` is in seconds (60 by default, at most 600); `input`
  goes to its stdin. `result` is `{code, stdout, stderr}` (each at most
  1 MiB) or `{error}`. Only a plugin with `--! permissions: run` and the
  program in a `--! run: gh, git` line may, once the user allows it; the
  answer is kept as `name = ["run:gh", "run:git"]` under
  `[plugins.allowed]`. Programs get no terminal and are told not to
  prompt (`GIT_TERMINAL_PROMPT=0`, `GCM_INTERACTIVE=never`,
  `GH_PROMPT_DISABLED=1`).
- `h7.agents.start({cwd, prompt, name, model, mode}, fn(result, ctx))`
  starts a Claude session in the background in `cwd` (from the chat's
  folder) with `prompt` as its first message; `result` is `{session_id}`
  or `{error}`. It runs with no window attached and the threads list
  shows it under `name`. When its turn ends (or its `claude` does), the
  plugins of the folder that started it hear `background_ended`, as about
  the chat that started it: `{session_id, name, by, started_at, tools,
  reason}`, with `cost_usd`, `duration_ms` and `usage` for `reason =
  "turn_ended"` and `text` for `"ended"`. `mode` is `default`, `acceptEdits`, `plan` or,
  with the `bypass` permission, `bypassPermissions`. Only a plugin with
  `--! permissions: agents` may, once the user allows it (`agents` under
  `[plugins.allowed]`).
- `bypassPermissions` turns every approval off: Claude runs any tool
  without asking. A plugin may set it (`session:set_mode` or
  `h7.agents.start`'s `mode`) only with a `--! permissions: bypass` line,
  and once the user allows it (`bypass` under `[plugins.allowed]`; H7's
  default plugins may). Without the line it is an error. The first time,
  `session:set_mode` asks the user and changes the mode once they allow
  it; after "Don't allow" it is an error until H7 restarts.
- Two permissions reach past a thread: `notify` (OS notifications;
  H7's defaults have it) and `history` (read every Claude Code chat on
  the computer; always asked, H7's defaults too). `index` is not a
  permission: the full-text chat index was removed in 0.5. Do not
  declare `index`.
- `h7.history.scan(cursor, fn(batch, ctx))`, with `history`: what was
  added to Claude's stored chats since `cursor` (nil: everything), at
  most 4 MiB of chat lines a call, read off the plugin thread. `batch` is
  `{cursor, done, restarted, reset, gone, items}` or `{error}`: call
  again with `batch.cursor` until `done`. Clear the index if `restarted`,
  a chat's items if it is in `reset` (they come again) or in `gone`.
  Each item is `{chat_id, cwd, entry_id, at_ms, role, text}`, `role`
  being `user`, `assistant` or `tool` (the tool's name). One scan at a
  time per plugin; the cursor is opaque.
- `h7.history.usage({since_ms}?, fn(rows, ctx))`, with `history`: the
  tokens Claude used, from its stored chats, by day (UTC) and model,
  oldest first: `{day, model, input_tokens, output_tokens,
  cache_creation_tokens, cache_read_tokens, messages}` each, or
  `{error}`. Subagents' transcripts count too. A reply is counted once
  however many lines or chats repeat it, with the most tokens any of its
  lines reports. `since_ms` is whole milliseconds since 1970
  (`h7.now_ms()`). It shares the one-at-a-time limit with `scan`.
- `h7.require(name)` returns another plugin's module (what its file
  returns), loading it first: `local motion = h7.require("motion")`.
  Inside a plugin folder, `h7.require("sparkle/palette")` loads
  `sparkle/palette.luau`.
- Things that move are declared, not drawn frame by frame: a span's `anim`
  (`motion.span("⠋", "agent", "spinner")`, a pulse, a sweep, a fade) and a
  screen's or popup's `transition` (`motion.transition("dissolve",
  "generation")`). The TUI runs them on its own frame clock.

The defaults (`default = true` in `plugins/registry.toml`) are full examples, and the
spec's "Plugins" and "Plugin UI pieces" sections have the details.

## Publishing a plugin

Plugins reach the registry by pull request to this repo:

1. Add `plugins/<name>/` with `init.luau`, any other files, and a
   `plugin.toml`:

   ```toml
   name = "celebrate"          # the folder's name: a-z, 0-9 and -
   version = "0.1.0"           # raise it with every change
   description = "/celebrate <what>: a small popup that sparkles"
   author = "you"
   requires = ["motion", "sparkle"]   # registry or default plugins
   min_h7 = "0.2.0"            # the oldest H7 it works with
   permissions = ["model"]     # optional (model, presence, run, agents, bypass, sessions,
                               # notify, history, manage, guard); must match
                               # the `--! permissions:` lines of its .luau files
   run = ["gh"]                # with the run permission: the programs, as in
                               # the `--! run:` lines of its .luau files
   ```

2. Add it to `plugins/registry.toml` with `tier = "community"`. What the
   author does not set lives there: the tier (`official` or `community`),
   `verified`, `default` and yanked versions. Add only the `tier` line;
   a maintainer sets or changes the rest.

   H7's own plugins are `default = true` there (and in their
   `plugin.toml`, until manifests drop the key); the 0.5 server embedded
   and seeded them, the 0.6 server does not. A default is official, may require only other defaults, and
   its `version` is H7's (the workspace version in `Cargo.toml`): after
   raising H7's version, `python devtools/scripts/registry.py bump` sets the
   defaults' `version` and `min_h7` to it.

3. Add a `## <version>` section to the plugin's `CHANGELOG.md` when you
   raise its version. Defaults can use H7's changelog.
4. Check it: `python devtools/scripts/registry.py check` (names are unique,
   dependencies resolve without cycles, the frozen v1 indexes are
   unchanged), `python devtools/registry/build_index.py check`
   (`registry.toml` follows its schema and matches the folders) and
   `cargo test -p h7-server --test registry` (the server seeds exactly
   the `default = true` plugins, with the hashes the index lists). CI runs the first two on every plugin
   change, and the third (with every plugin's specs, the snapshot scenes
   and the QA scenarios) when `plugins/registry.toml`, a default plugin
   or the server changes: the server embeds the defaults.

CI runs the publish gates on every pull request that changes
`plugins/<name>/` (`.github/workflows/plugins.yml`, spec 14.2), for each
changed plugin: at least one `tests/*.spec.luau`, a README that mentions
every setting, action, command and tool, a screenshot in `assets/` for a
plugin with the UI service (2 MiB each, 8 MiB in all), a version above
the base's with a CHANGELOG entry (a minor bump for a change to services,
scopes or parameters, a breaking one for a new powerful service), then
`h7 plugin check` and `h7 plugin test` (120 s). Run the first part
locally with `python devtools/registry/gates.py check --base <a copy of
the base's tree> <name>`. A first publish, a new service and a new scope
are labelled `needs-review`: the review job fails until a maintainer
(the `/plugins/registry.toml` owners in `.github/CODEOWNERS`) approves the latest
commit, with a review or a comment `/approve <sha>` (its first 7 or more
characters), and is then re-run. A maintainer's own pull request needs
no approval there. A change to the gates that touches no plugin runs
them on `devtools/registry/fixture/plugins/hello`. A community plugin's first pull request adds
a `/plugins/<name>/ @<author>` line to `.github/CODEOWNERS`.

`python devtools/registry/build_index.py build` writes `plugins/marketplace.json`,
the index H7 reads; it is generated, never committed or edited by
hand. Publishing passes `--previous <last published marketplace.json>` so older
versions stay listed; it then fails if a plugin's version went down, or
kept its number with other files. The plugins-publish job signs it and
publishes it on the `plugin-index` branch (h7.adam.lol/plugins/) as
`marketplace.json`, and the same bytes as `index.json` for H7 0.6.0 and
older until 0.6.2. The v1 indexes 0.4 clients read (`plugin-registry/`)
were deleted in 0.6.1.

To try a plugin before it is merged, copy its folder into
`<H7 home>/scripts/<name>/`.
