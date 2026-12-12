# M9 — Profiles and Plugin Registry Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The H7 home splits into a shareable profile (a git repository holding `config.toml`, `plugins/`, `plugins.lock`, `registries.toml`) and machine-only state, and plugins can be searched, installed, updated, removed and synced from git registries of index files, every tree verified by a deterministic checksum and every permission approved again on each machine.

**Architecture:** A new library crate `h7-profile` holds everything that touches git or the profile: a runner for the system `git` executable, profile operations (`init`, `clone`, `pull`, `push`, `status`), the plugin tree checksum, the registry index and cache, the lockfile and the installer. It depends on `h7-protocol` only; the `h7` binary wires it to clap subcommands (`h7 profile …`, `h7 registry …`, new `h7 plugin search|install|update|remove|sync`) and passes it the `plugin.toml` reader from `h7-plugin`. `h7-protocol::paths` learns the one precedence rule (profile folder if present, else the home) so the server reads `config.toml` and `plugins/` from the right place without knowing about git. After files change, the CLI asks the running server to load them through the existing M4/M5 methods (`plugin.enable`, `plugin.reload`, `plugin.approve`): approval stays M5's flow, stored in machine-only `plugins.json`.

**Tech Stack:** Rust 2024, serde, `toml = "0.9"` (already a workspace dependency), `thiserror`, `fs4` (already in the tree), clap; the system `git` executable; one new dependency, `sha2`.

Spec: `docs/superpowers/specs/2026-12-12-h7-simple-architecture.md` §2 (the four rules, binding), §9 (opinionated core; H7 ships no plugins) and §9.5 (this milestone). The M4 plan (`2026-12-12-m4-plugins.md`, merged) and the M5 plan (`2026-12-12-m5-core-primitives.md`, branch `m5-plan`) stay binding except where this plan changes them.

**Owner decisions applied (2026-12-12):**

- H7 ships **no** plugins. The default registry is the folder `h7-plugins/` inside the main repository `hkfe/h7` (index files only; never embedded in the binary; nothing installed from it by default). Task 6 creates that folder with a `registry.toml` and a `README.md` describing the index format, and no plugin entry. `hkfe/h7` is **private**: fetching the default registry needs the user's normal git access to it (credential helper or SSH key); H7 never stores credentials.
- A registry is "a git URL plus an optional subdirectory and branch". The default registry is `https://github.com/hkfe/h7.git`, path `h7-plugins`, **no branch pinned**: H7 fetches the remote's default branch, which is `main` today and `master` after the planned rename, so neither the rename nor this plan needs a code change. `h7 registry add` accepts `--path` and `--branch`.
- No GitHub repository is created by this plan. Tests never touch the network: every registry, plugin source and profile remote in tests is a local bare repository reached through a `file://` URL.
- Many small PRs: each task below is one PR into `staging` (the integration branch after the planned `main`→`master` rename), each independently testable and green on CI.

## Global Constraints

- Rust edition 2024. `thiserror` for library errors (`h7-profile`); `anyhow` only in the `h7` binary.
- Minimise new dependencies. Exactly one is added: **`sha2 = "0.10"`** under `[workspace.dependencies]`, used by `h7-profile` only (Task 5). Why: the owner-approved design pins every plugin by a SHA-256 of its tree. SHA-256 is not in `std`, nor in any crate already in `Cargo.lock` (checked on `m5-plan`: no `sha2`, `digest`, `ring` or `blake3`). `sha2` is RustCrypto's pure-Rust implementation (no C, no build script beyond `cpufeatures`), builds on all three CI platforms, and pulls only small crates (`digest`, `block-buffer`, `crypto-common`, `generic-array`, `typenum`, `cpufeatures`, `cfg-if`). Rejected: a hand-written SHA-256 (a cryptographic primitive is not worth owning), git's own object ids (SHA-1 in most repositories, and tied to git's object format, not to the files), spawning `sha256sum`/`certutil` (not portable). Hex encoding is hand-written; no `hex` crate.
- Already in the dependency tree and allowed in `h7-profile`: `serde`, `toml`, `thiserror`, `fs4` (the install lock, as `h7-server` uses it), `tempfile` (tests and the `test-support` feature only), `h7-protocol`.
- Every git operation runs the **system `git` executable** (`$H7_GIT` if set and non-empty, else `git` on `PATH`) through `h7_profile::git::Git`. No git library, no `git2`, no `gix`. A missing git is `GitError::Missing`, whose message says to install git or set `H7_GIT`.
- Registry and plugin-source fetches run git with `GIT_ALLOW_PROTOCOL=file:git:ssh:https`, refuse a URL that starts with `-` or contains a control character, and pass ids only after validating them as full hex. Plugin trees are read from git objects (`ls-tree`, `cat-file`), never from a checkout.
- Only the `h7` CLI runs git, and only inside a command the user typed. The server never fetches. Plugins keep `network = false`. Nothing installs or updates automatically: `h7 profile pull` reports lockfile changes and does not sync; `h7 plugin update` reads the cached index and does not fetch it.
- Permissions are always approved per machine: `plugins.json` (approvals and the disabled set) is machine-only and never written into the profile; the profile's `.gitignore` lists it defensively.
- No `unwrap()`/`expect()` outside tests, except on values proven infallible with a comment saying why.
- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass at the end of every task. CI: ubuntu-latest, windows-latest, macos-latest (`.github/workflows/ci.yml`). No platform-only code without a `cfg` twin. All three runners have git; tests that need git still begin with `skip_without_git!()` so a developer machine without git passes.
- `PROTOCOL_VERSION` stays 1. M9 adds no protocol method, notification or field: the CLI uses `plugin.list`, `plugin.reload`, `plugin.enable`, `plugin.approve` as they are.
- Tests always set `H7_HOME` to a temp dir (`h7_protocol::test_support::TempHome` in-process, the `h7(home)` helper in the e2e tests) and run git through `h7_profile::test_support::git()` / `git_envs()`: no system or global git config (`GIT_CONFIG_NOSYSTEM=1`, `GIT_CONFIG_GLOBAL` = an empty file), a fixed identity `h7 test <test@example.invalid>`, `GIT_TERMINAL_PROMPT=0`.
- Fixtures are sanitised: no real user paths, emails or keys; the only email in tests is `test@example.invalid`; URLs are `file://` URLs of temp dirs created at run time. No recorded fixture is added.
- H7 ships no plugins. Test plugins are written by the tests into temp repositories at run time; `crates/h7-plugin/tests/not_shipped.rs` is extended to cover `h7-profile` and the `h7-plugins/` folder (Task 6).
- TDD: failing test, see it fail, implement, see it pass, commit. Commit messages are plain: no `Co-Authored-By`, no tool or assistant attribution lines.
- One task = one branch from `staging` named `m9-<task number>-<slug>` = one PR into `staging`. A PR is opened only after the previous task it depends on is merged (see "Task order and PRs").

## Interfaces consumed

M9 starts from `staging` with M4 and M5 merged. Names below were checked against `origin/main` (M4) and `m5-plan` (M5) on 2026-12-12. Where a later step still differs from the merged code in a name or path, adjust the `use` lines and call sites, not the design.

### From M4 (merged on `main`)

- `h7_protocol::paths::{home_dir, explicit_home, logs_dir, sessions_dir, lock_file, plugins_dir, plugins_file}`; `h7_protocol::test_support::{TempHome, env_lock}` (`TempHome::new()`, `.path()`).
- `h7_protocol::plugin::{PluginState, PluginInfo { name, state, detail, commands, tools, status, permissions }, PluginListResult { plugins }, PluginNameParams { name }, PluginReloadParams { name: Option<String> }, is_plugin_name}`.
- `h7_protocol::methods::{method::{PLUGIN_LIST, PLUGIN_RELOAD, PLUGIN_ENABLE, PLUGIN_DISABLE}, capability::PLUGINS, Empty}`; `h7_protocol::rpc::code::{PLUGIN_NOT_FOUND, PLUGIN_FAILED, METHOD_NOT_FOUND}`.
- `h7_plugin::config::{PluginsFile { disabled, approved }, discover}` (discovery skips dot-directories: staging folders rely on it); `h7_plugin::manager::{ManagerOptions::from_home, PluginManager::new}` (reads `paths::plugins_dir()` and `paths::plugins_file()` once, at server start).
- `h7_client::{Client, ClientError}`: `Client::request`, `Client::has_capability`.
- `crates/h7/src/cmd/mod.rs`: `runtime()`, `connect(autostart)`; `crates/h7/src/cmd/plugin.rs`: `PluginCommand`, `run`, `list_text`, private helpers `call`, `answer`, `approve`, `state_name`; `crates/h7/src/render.rs`: `pub(crate) fn printable(&str) -> String`; `crates/h7/src/cmd/server.rs`: `run_foreground(lock_held)`, `ServerCommand::Restart`.
- `crates/h7/tests/e2e.rs`: `h7(home) -> Command`, `ServerGuard::new(home)`, `stdout(&Output)`, `describe(&Output)`.

### From M5 (branch `m5-plan`)

- `h7_protocol::paths::{config_file, memory_dir, plugin_data_dir}`.
- `h7_protocol::plugin::{PermissionSet { fs_read, fs_write, exec, sessions, memory }, SessionAccess, MemoryScope, PluginApproveParams { name, permissions, approved }}`; `PermissionSet::{is_empty, normalized, describe}` (`describe` gives lines such as `run git`, `read files in {project}`); `PluginState::NeedsApproval`.
- `h7_protocol::methods::method::PLUGIN_APPROVE`; `h7_protocol::rpc::code::APPROVAL_STALE`.
- `h7_plugin::permissions::{read_manifest, Manifest { description, permissions }}`: `read_manifest(dir) -> Result<Option<Manifest>, String>`, `permissions` already `normalized()`.
- `PluginManager` behaviour relied on: `plugin.enable` discovers a new directory and loads it or leaves it `needs_approval`; `plugin.reload { name }` reloads one plugin (a changed `plugin.toml` asks again) and, when the directory is gone, drops it and answers `PLUGIN_NOT_FOUND`; `plugin.approve { approved: false }` removes the approval and disables the plugin.
- `h7_server::state` builds `ConfigStore::new(h7_protocol::paths::config_file())` at server start (`crates/h7-server/src/state.rs:177`).
- `h7 plugin approve <name> [--yes]`, `h7 config get|set|unset` exist.

## File Structure

```
Cargo.toml                                  + sha2 under [workspace.dependencies] (Task 5)
h7-plugins/                     (new)       the default registry's index (Task 6): registry.toml, README.md; no plugin
crates/h7-protocol/src/paths.rs             PROFILE_DIR, SHAREABLE, shareable_root(_of), plugins_lock_file,
                                            registries_file, cache_dir, profile_dir, ignored_legacy_of (Task 1)
crates/h7-profile/              (new crate) never linked by h7-server
  Cargo.toml                                features: test-support
  src/lib.rs
  src/git.rs                                Git runner, GitError (Task 2)
  src/starter.rs                            STARTER_CONFIG, write_starter_config (Task 2)
  src/test_support.rs                       isolated git, Repo with bare remote, skip_without_git! (Task 2, grows)
  src/fsutil.rs                             write_atomic, unique_suffix, now_secs, remove_tree (Task 3)
  src/layout.rs                             Layout: where things are for one home (Task 3)
  src/profile.rs                            init, status, .gitignore (Task 3); clone, pull, push (Task 4);
                                            plugin_status, push guard, lock diff on pull (Task 10)
  src/tree.rs                               Tree, TreeFile, checksum, path rules, from_git, from_dir (Task 5)
  src/version.rs                            Version, h7_version (Task 6)
  src/index.rs                              IndexEntry, IndexVersion, read_index, validate_url, search, resolve (Task 6)
  src/registry.rs                           RegistrySpec, RegistriesFile, cache update/load, add, remove (Task 6)
  src/lock.rs                               Lockfile, Locked, LockDiff (Task 7)
  src/install.rs                            fetch_tree, source cache, Installer::install (Task 7), update/remove (Task 9), sync (Task 10)
crates/h7/
  Cargo.toml                                + h7-profile (dev: features = ["test-support"])
  src/main.rs                               + Profile, Registry subcommands
  src/cmd/mod.rs                            + pub mod profile, registry, install
  src/cmd/server.rs                         starter config.toml on first run (Task 2)
  src/cmd/profile.rs            (new)       h7 profile init|status (Task 3), clone|pull|push (Task 4)
  src/cmd/registry.rs           (new)       h7 registry add|remove|list|update (Task 6), entry (Task 8)
  src/cmd/install.rs            (new)       search, install (Task 8), update, remove (Task 9), sync (Task 10); server glue
  src/cmd/plugin.rs                         new variants dispatched before connecting; call/approve pub(crate)
  tests/e2e.rs                              starter config test (Task 2)
  tests/profiles.rs             (new)       two homes, one profile remote, one registry, end to end (Task 11)
crates/h7-plugin/tests/not_shipped.rs       + h7-profile sources, h7-plugins/ holds no code (Task 6)
README.md                                   Profiles, Plugin registries, Files, "What changed in milestone 9" (Task 11)
```

## Shared contracts

These are fixed here so tasks written by different people agree. Each task repeats what it needs.

### Home layout (spec §9.5)

```
<home>/                          $H7_HOME or ~/.h7
  profile/                       optional; when it is a directory, the shareable files live here
    .git/  .gitignore
    config.toml  plugins/  plugins.lock  registries.toml
  config.toml plugins/ plugins.lock registries.toml   only when there is no profile/ (ignored otherwise)
  plugins.json                   machine-only: disabled set and approvals
  sessions/ logs/ memory/ plugin-data/ server.lock    machine-only
  cache/registries/<name>/{checkout/, fetched.toml}   machine-only
  cache/sources/<16 hex>.git                          machine-only bare repos
  install.lock                                        machine-only
```

`h7_protocol::paths::SHAREABLE == ["config.toml", "plugins", "plugins.lock", "registries.toml"]`.

### Index (one registry)

```
<registry root>/registry.toml          format = 1
<registry root>/plugins/<name>.toml    one IndexEntry
```

```toml
name = "hello"                         # == file stem, is_plugin_name
description = "Says hello"
source = "https://example.invalid/hello.git"   # validate_url
path = ""                              # optional; relative folder in the source repo
[[versions]]
version = "1.0.0"                      # MAJOR.MINOR.PATCH
commit = "<40 or 64 lowercase hex>"
sha256 = "<64 lowercase hex>"          # Tree::checksum of the plugin tree at commit:path
min_h7 = "0.1.0"
[versions.permissions]                 # PermissionSet; must equal plugin.toml's, normalised
exec = ["git"]
```

### `registries.toml` (shareable)

```toml
[[registry]]
name = "default"
url = "https://github.com/hkfe/h7.git"
path = "h7-plugins"
# branch = "master"                    # optional; absent = the remote's default branch
```

Absent file: the default registry alone. Present file: exactly what it lists (an empty list is allowed).

### `plugins.lock` (shareable)

```toml
# Written by h7. ...
format = 1

[plugins.hello]
version = "1.0.0"
registry = "default"
source = "https://example.invalid/hello.git"
commit = "<hex>"
sha256 = "<hex>"
# path = "plugins/hello"               # only when not ""
```

### Tree checksum

`sha256` = lowercase hex of SHA-256 over `b"h7-tree-v1\0"` followed, for each file in ascending byte order of its path, by `path bytes, 0x00, (file size as u64).to_be_bytes(), file bytes`. Paths are UTF-8, `/`-separated, relative to the plugin root. Regular files only; mode bits ignored; empty folders do not exist. Test vectors (Task 5):

- `{ "init.luau": "return 1\n" }` → `27c2f4121f9487e56a7ab9d944bc76743f7c7e71bbb80acd1e4ce03053daf271`
- `{ "init.luau": "local m = require(\"lib/m\")\n", "lib/m.luau": "return {}\n", "plugin.toml": "[permissions]\nexec = [\"git\"]\n" }` → `d8af7e927f5812c7ef96806fad9528b3579c8ed016975453cc51e0f5ed26d829`

### Installed plugin folder

`plugins/<name>/` holds exactly the tree's files plus `plugins/<name>/.h7-installed`, a one-line file with the checksum. The marker is not part of the tree (ignored by `Tree::from_dir`; a tree containing it at its root is refused). A plugin folder with a marker was put there by h7; one without is the user's own.

### Profile `.gitignore`

```
# Written by h7. Machine-only state (sessions, logs, memory, plugin data,
# approvals in plugins.json, caches) lives outside this folder and never belongs here.
*.tmp
*.corrupt-*
plugins.json

# >>> h7: installed plugins, fetched again from plugins.lock
/plugins/hello/
# <<< h7
```

The block between the two marker lines is rewritten from the lockfile on every lockfile write; every other line is the user's and is kept.

## Task order and PRs

| PR | Task | Depends on | Ships |
|---|---|---|---|
| 1 | Task 1: profile precedence in `paths` | — | server and CLI read shareable files from `<home>/profile` when it exists |
| 2 | Task 2: `h7-profile` crate, git runner, starter config | 1 | crate skeleton, `Git`, first-run `config.toml` |
| 3 | Task 3: `h7 profile init` and `status` | 2 | migration, `.gitignore`, status |
| 4 | Task 4: `h7 profile clone`, `pull`, `push` | 3 | sharing a profile through git |
| 5 | Task 5: plugin tree checksum | 2 | `sha2`, `Tree` |
| 6 | Task 6: registries and the index | 5 | `h7 registry add|remove|list|update`, `h7-plugins/` folder |
| 7 | Task 7: lockfile and installer library | 3, 6 | fetch, verify, place, lock (no CLI yet) |
| 8 | Task 8: `h7 plugin search` and `install`, `h7 registry entry` | 7 | user-facing install with approval |
| 9 | Task 9: `h7 plugin update` and `remove` | 8 | |
| 10 | Task 10: `h7 plugin sync`, drift in status, push guard, lock diff on pull | 4, 9 | new-machine flow |
| 11 | Task 11: two homes end to end; README | 10 | the "done when" proof and docs |

Tasks 3–4 and 5–6 can be worked in parallel after Task 2. Every PR targets `staging`, carries its own tests, and leaves fmt, clippy and tests green on all three platforms.

---

### Task 1: Profile precedence in `paths`

PR 1, branch `m9-1-profile-paths`. The one rule every reader of shareable files follows: if `<home>/profile` is a directory, shareable files come from there and nowhere else. Nothing creates the folder yet, so behaviour without a profile is unchanged.

**Files:**
- Modify: `crates/h7-protocol/src/paths.rs`

**Interfaces:**
- Consumes: `home_dir()`, `TempHome`, `env_lock` (M4).
- Produces: `pub const PROFILE_DIR: &str = "profile"`, `pub const SHAREABLE: [&str; 4]`, `pub fn profile_dir() -> PathBuf`, `pub fn shareable_root_of(home: &Path) -> PathBuf`, `pub fn shareable_root() -> PathBuf`, `pub fn plugins_lock_file() -> PathBuf`, `pub fn registries_file() -> PathBuf`, `pub fn cache_dir() -> PathBuf`, `pub fn ignored_legacy_of(home: &Path) -> Vec<PathBuf>`. `config_file()` and `plugins_dir()` keep their names and now go through `shareable_root()`.

- [ ] **Step 1: Write the failing tests**

Append to the `tests` module of `crates/h7-protocol/src/paths.rs`:

```rust
    #[test]
    fn a_profile_folder_holds_the_shareable_files() {
        let home = TempHome::new();
        let profile = home.path().join("profile");
        std::fs::create_dir(&profile).unwrap();
        assert_eq!(profile_dir(), profile);
        assert_eq!(shareable_root(), profile);
        assert_eq!(config_file(), profile.join("config.toml"));
        assert_eq!(plugins_dir(), profile.join("plugins"));
        assert_eq!(plugins_lock_file(), profile.join("plugins.lock"));
        assert_eq!(registries_file(), profile.join("registries.toml"));
        // Machine-only state stays in the home.
        assert_eq!(plugins_file(), home.path().join("plugins.json"));
        assert_eq!(sessions_dir(), home.path().join("sessions"));
        assert_eq!(logs_dir(), home.path().join("logs"));
        assert_eq!(memory_dir(), home.path().join("memory"));
        assert_eq!(lock_file(), home.path().join("server.lock"));
        assert_eq!(cache_dir(), home.path().join("cache"));
        assert_eq!(
            plugin_data_dir("p"),
            home.path().join("plugin-data").join("p")
        );
    }

    #[test]
    fn without_a_profile_folder_the_home_holds_them() {
        let home = TempHome::new();
        // A file named `profile` is not a profile.
        std::fs::write(home.path().join("profile"), "").unwrap();
        assert_eq!(shareable_root(), home.path());
        assert_eq!(plugins_lock_file(), home.path().join("plugins.lock"));
        assert_eq!(registries_file(), home.path().join("registries.toml"));
    }

    #[test]
    fn legacy_files_are_ignored_only_beside_a_profile() {
        let home = TempHome::new();
        std::fs::write(home.path().join("config.toml"), "").unwrap();
        std::fs::create_dir(home.path().join("plugins")).unwrap();
        std::fs::write(home.path().join("plugins.json"), "{}").unwrap();
        assert!(ignored_legacy_of(home.path()).is_empty());
        std::fs::create_dir(home.path().join("profile")).unwrap();
        assert_eq!(
            ignored_legacy_of(home.path()),
            vec![home.path().join("config.toml"), home.path().join("plugins")]
        );
    }

    #[test]
    fn shareable_names_are_fixed() {
        assert_eq!(
            SHAREABLE,
            ["config.toml", "plugins", "plugins.lock", "registries.toml"]
        );
    }
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p h7-protocol paths::`
Expected: compile errors: `profile_dir`, `shareable_root`, `plugins_lock_file`, `registries_file`, `cache_dir`, `ignored_legacy_of`, `SHAREABLE` not found.

- [ ] **Step 3: Implement**

In `crates/h7-protocol/src/paths.rs` change the import to `use std::path::{Path, PathBuf};` and replace `plugins_dir` and `config_file` with:

```rust
/// The profile folder inside the home: the shareable files, usually a git repository.
pub const PROFILE_DIR: &str = "profile";

/// The shareable files and folders, by name. They live in the profile folder
/// when there is one, otherwise directly in the home. Everything else in the
/// home is machine-only and never shared.
pub const SHAREABLE: [&str; 4] = ["config.toml", "plugins", "plugins.lock", "registries.toml"];

pub fn profile_dir() -> PathBuf {
    home_dir().join(PROFILE_DIR)
}

/// Where the shareable files of `home` are read: `<home>/profile` if it is a
/// directory, otherwise `home` itself. Never a mix of both.
pub fn shareable_root_of(home: &Path) -> PathBuf {
    let profile = home.join(PROFILE_DIR);
    if profile.is_dir() {
        profile
    } else {
        home.to_path_buf()
    }
}

/// [`shareable_root_of`] the current home. The server resolves it once, at start.
pub fn shareable_root() -> PathBuf {
    shareable_root_of(&home_dir())
}

/// Shareable files directly under `home` that are ignored because a profile
/// folder is in use, in [`SHAREABLE`] order.
pub fn ignored_legacy_of(home: &Path) -> Vec<PathBuf> {
    if !home.join(PROFILE_DIR).is_dir() {
        return Vec::new();
    }
    SHAREABLE
        .iter()
        .map(|name| home.join(name))
        .filter(|path| path.exists())
        .collect()
}

pub fn plugins_dir() -> PathBuf {
    shareable_root().join("plugins")
}

pub fn config_file() -> PathBuf {
    shareable_root().join("config.toml")
}

pub fn plugins_lock_file() -> PathBuf {
    shareable_root().join("plugins.lock")
}

pub fn registries_file() -> PathBuf {
    shareable_root().join("registries.toml")
}

/// Machine-only: registry checkouts and plugin source repositories.
pub fn cache_dir() -> PathBuf {
    home_dir().join("cache")
}
```

Update the module doc comment's first line to: `//! The H7 home directory and the files inside it: shareable files (in the profile folder when there is one) and machine-only state.`

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p h7-protocol paths::`
Expected: PASS (including the existing `derived_from_h7_home`, which has no profile folder).

Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
Expected: all green; no other crate changes behaviour without a profile folder.

- [ ] **Step 5: Commit**

```bash
git add crates/h7-protocol/src/paths.rs
git commit -m "Paths: shareable files come from <home>/profile when it exists"
```

---

### Task 2: The `h7-profile` crate, the git runner, the starter config

PR 2, branch `m9-2-profile-crate`. A new library crate, a runner for the system git that fails clearly when git is missing, test helpers that isolate git from the developer's configuration, and the commented `config.toml` written on first run.

**Files:**
- Create: `crates/h7-profile/Cargo.toml`, `crates/h7-profile/src/lib.rs`, `crates/h7-profile/src/git.rs`, `crates/h7-profile/src/starter.rs`, `crates/h7-profile/src/test_support.rs`
- Modify: `crates/h7/Cargo.toml`, `crates/h7/src/cmd/server.rs`, `crates/h7/tests/e2e.rs`

**Interfaces:**
- Consumes: `paths::config_file()` (Task 1); `run_foreground` in `cmd/server.rs`; `h7(home)`, `ServerGuard`, `describe` in `tests/e2e.rs`.
- Produces:
  - `h7_profile::git::{Git, GitError, GIT_ENV}`; `Git::from_env() -> Git`, `Git::with_program(impl Into<OsString>) -> Git`, `Git::env(self, key, value) -> Git`, `Git::run(&self, dir: Option<&Path>, args) -> Result<Vec<u8>, GitError>` (captured, stdin null, `GIT_TERMINAL_PROMPT=0`), `Git::run_text(..) -> Result<String, GitError>` (stdout, trailing whitespace trimmed), `Git::run_visible(..) -> Result<(), GitError>` (inherits the terminal: prompts, progress, git's own errors), `Git::version() -> Result<String, GitError>`. `args` is `impl IntoIterator<Item = S>, S: AsRef<OsStr>`.
  - `GitError::{Missing { program }, Failed { args, status, stderr }, Spawn(io::Error)}`.
  - `h7_profile::starter::{STARTER_CONFIG, write_starter_config(&Path) -> io::Result<bool>}`.
  - `h7_profile::test_support` (cfg `test` or feature `test-support`): `git_envs() -> Vec<(&'static str, String)>`, `git() -> Git`, `have_git() -> bool`, macro `h7_profile::skip_without_git!()`, `file_url(&Path) -> String`, `path_str(&Path) -> &str`, `bare_repo() -> (tempfile::TempDir, PathBuf)`, `Repo { new, write, remove, commit, commit_index, push_branch, url, bare, work }`.

- [ ] **Step 1: Create the crate and write the failing tests**

`crates/h7-profile/Cargo.toml`:

```toml
[package]
name = "h7-profile"
version.workspace = true
edition.workspace = true

[features]
# Test helpers (isolated git, throwaway repositories) for this crate's tests and h7's.
test-support = ["dep:tempfile"]

[dependencies]
h7-protocol = { path = "../h7-protocol" }
serde.workspace = true
thiserror.workspace = true
toml.workspace = true
tempfile = { workspace = true, optional = true }

[dev-dependencies]
tempfile.workspace = true

[lints]
workspace = true
```

`crates/h7-profile/src/lib.rs`:

```rust
//! Profiles, registries and plugin installs for the `h7` CLI.
//!
//! Every git operation runs the system `git` executable ([`git::Git`]); no git
//! library is linked. The server never links this crate: only the CLI fetches.

pub mod git;
pub mod starter;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
```

`crates/h7-profile/src/git.rs`, tests first (the implementation follows in Step 3, above them in the same file):

```rust
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::test_support::{git, path_str};

    #[test]
    fn a_missing_git_says_what_to_install() {
        let error = Git::with_program("h7-no-such-git-program")
            .version()
            .unwrap_err();
        assert!(matches!(error, GitError::Missing { .. }), "{error:?}");
        let text = error.to_string();
        assert!(text.contains("install git"), "{text}");
        assert!(text.contains("H7_GIT"), "{text}");
    }

    #[test]
    fn a_failing_command_reports_its_arguments_and_stderr() {
        crate::skip_without_git!();
        let dir = tempfile::tempdir().unwrap();
        let error = git()
            .run(Some(dir.path()), ["rev-parse", "--verify", "no-such-ref"])
            .unwrap_err();
        let GitError::Failed { args, stderr, .. } = &error else {
            panic!("{error:?}");
        };
        assert_eq!(args, "rev-parse --verify no-such-ref");
        assert!(!stderr.is_empty());
        assert!(error.to_string().starts_with("`git rev-parse --verify no-such-ref` failed"));
    }

    #[test]
    fn run_text_trims_the_trailing_newline() {
        crate::skip_without_git!();
        let dir = tempfile::tempdir().unwrap();
        git().run(None, ["init", "--quiet", path_str(dir.path())]).unwrap();
        let inside = git()
            .run_text(Some(dir.path()), ["rev-parse", "--is-inside-work-tree"])
            .unwrap();
        assert_eq!(inside, "true");
    }

    #[test]
    fn h7_git_names_the_program() {
        let _lock = h7_protocol::test_support::env_lock();
        // SAFETY: the env lock is held.
        unsafe { std::env::set_var(GIT_ENV, "h7-no-such-git-program") };
        let error = Git::from_env().version().unwrap_err();
        // SAFETY: the env lock is held.
        unsafe { std::env::remove_var(GIT_ENV) };
        let GitError::Missing { program } = error else {
            panic!("{error:?}");
        };
        assert_eq!(program, "h7-no-such-git-program");
    }
}
```

`crates/h7-profile/src/starter.rs`, tests first:

```rust
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn the_starter_is_comments_only() {
        let table: toml::Table = STARTER_CONFIG.parse().unwrap();
        assert!(table.is_empty());
        assert!(STARTER_CONFIG.lines().all(|l| l.is_empty() || l.starts_with('#')));
    }

    #[test]
    fn written_once_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("config.toml");
        assert!(write_starter_config(&path).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), STARTER_CONFIG);
        std::fs::write(&path, "[plugins.x]\na = 1\n").unwrap();
        assert!(!write_starter_config(&path).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[plugins.x]\na = 1\n");
    }
}
```

Add the crate to `crates/h7/Cargo.toml`:

```toml
# under [dependencies]
h7-profile = { path = "../h7-profile" }
# under [dev-dependencies]
h7-profile = { path = "../h7-profile", features = ["test-support"] }
```

Append to `crates/h7/tests/e2e.rs`:

```rust
/// First run: the server writes a commented config.toml where H7 reads it,
/// and never replaces one the user has.
#[test]
fn the_first_server_start_writes_a_starter_config() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());
    let start = h7(home.path()).args(["server", "start"]).output().unwrap();
    assert!(start.status.success(), "{}", describe(&start));
    let text = std::fs::read_to_string(home.path().join("config.toml")).unwrap();
    assert!(text.starts_with("# H7 settings"), "{text}");

    let stop = h7(home.path()).args(["server", "stop"]).output().unwrap();
    assert!(stop.status.success(), "{}", describe(&stop));
    std::fs::write(home.path().join("config.toml"), "[plugins.x]\na = 1\n").unwrap();
    let again = h7(home.path()).args(["server", "start"]).output().unwrap();
    assert!(again.status.success(), "{}", describe(&again));
    assert_eq!(
        std::fs::read_to_string(home.path().join("config.toml")).unwrap(),
        "[plugins.x]\na = 1\n"
    );
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p h7-profile`
Expected: compile errors (`Git`, `GitError`, `STARTER_CONFIG`, `test_support` items missing).

- [ ] **Step 3: Implement**

`crates/h7-profile/src/git.rs` (above the tests):

```rust
//! The system `git`, run as a program. H7 links no git library.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

/// Names the git program to run instead of `git` on `PATH`.
pub const GIT_ENV: &str = "H7_GIT";

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error(
        "git was not found (looked for {program:?}). H7 uses the system git for profiles, \
         registries and plugin installs: install git, or set H7_GIT to its path"
    )]
    Missing { program: String },
    #[error("`git {args}` failed ({status}){}", stderr_suffix(.stderr))]
    Failed {
        args: String,
        status: String,
        stderr: String,
    },
    #[error("cannot run git: {0}")]
    Spawn(std::io::Error),
}

fn stderr_suffix(stderr: &str) -> String {
    let stderr = stderr.trim();
    if stderr.is_empty() {
        String::new()
    } else {
        format!(": {stderr}")
    }
}

fn status_text(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("exit {code}"),
        None => "stopped by a signal".to_owned(),
    }
}

/// How to run git: which program, and extra environment for every call.
#[derive(Debug, Clone)]
pub struct Git {
    program: OsString,
    envs: Vec<(OsString, OsString)>,
}

impl Git {
    /// `$H7_GIT` if set and not empty, otherwise `git` on `PATH`.
    pub fn from_env() -> Self {
        let program = std::env::var_os(GIT_ENV)
            .filter(|program| !program.is_empty())
            .unwrap_or_else(|| OsString::from("git"));
        Self::with_program(program)
    }

    pub fn with_program(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
            envs: Vec::new(),
        }
    }

    /// Adds `key=value` to the environment of every git this runs.
    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.envs.push((key.into(), value.into()));
        self
    }

    fn command<I, S>(&self, dir: Option<&Path>, args: I) -> (Command, String)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut command = Command::new(&self.program);
        if let Some(dir) = dir {
            command.arg("-C").arg(dir);
        }
        let mut shown = Vec::new();
        for arg in args {
            shown.push(arg.as_ref().to_string_lossy().into_owned());
            command.arg(arg.as_ref());
        }
        command.envs(self.envs.iter().map(|(k, v)| (k, v)));
        (command, shown.join(" "))
    }

    fn spawn_error(&self, error: std::io::Error) -> GitError {
        if error.kind() == std::io::ErrorKind::NotFound {
            GitError::Missing {
                program: self.program.to_string_lossy().into_owned(),
            }
        } else {
            GitError::Spawn(error)
        }
    }

    /// Runs git without a terminal: no input, no prompts, output captured.
    /// Returns stdout.
    pub fn run<I, S>(&self, dir: Option<&Path>, args: I) -> Result<Vec<u8>, GitError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let (mut command, shown) = self.command(dir, args);
        command
            .stdin(Stdio::null())
            .env("GIT_TERMINAL_PROMPT", "0");
        let output = command.output().map_err(|e| self.spawn_error(e))?;
        if output.status.success() {
            return Ok(output.stdout);
        }
        Err(GitError::Failed {
            args: shown,
            status: status_text(output.status),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    /// [`Git::run`], stdout as text without its trailing whitespace.
    pub fn run_text<I, S>(&self, dir: Option<&Path>, args: I) -> Result<String, GitError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let stdout = self.run(dir, args)?;
        Ok(String::from_utf8_lossy(&stdout).trim_end().to_owned())
    }

    /// Runs git attached to the user's terminal, for commands that may need
    /// credentials (clone, fetch, pull, push). Git prints its own errors.
    pub fn run_visible<I, S>(&self, dir: Option<&Path>, args: I) -> Result<(), GitError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let (mut command, shown) = self.command(dir, args);
        let status = command.status().map_err(|e| self.spawn_error(e))?;
        if status.success() {
            return Ok(());
        }
        Err(GitError::Failed {
            args: shown,
            status: status_text(status),
            stderr: String::new(),
        })
    }

    /// `git --version`: also the check that git runs at all.
    pub fn version(&self) -> Result<String, GitError> {
        self.run_text(None, ["--version"])
    }
}
```

`crates/h7-profile/src/starter.rs` (above the tests):

```rust
//! The commented `config.toml` written on first run.

use std::io::Write;
use std::path::Path;

pub const STARTER_CONFIG: &str = "\
# H7 settings.
#
# Plugins declare settings; each plugin has its own table here:
#
# [plugins.example]
# greeting = \"hello\"
#
# `h7 config get` lists every setting the loaded plugins declare;
# `h7 config set <key> <value>` changes one (and rewrites this file
# without these comments).
#
# With a profile (`h7 profile init`), this file lives in <home>/profile
# and travels with it; approvals and other machine state never do.
";

/// Writes [`STARTER_CONFIG`] at `path` unless a file is already there.
/// Returns whether it wrote.
pub fn write_starter_config(path: &Path) -> std::io::Result<bool> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => {
            file.write_all(STARTER_CONFIG.as_bytes())?;
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}
```

`crates/h7-profile/src/test_support.rs`:

```rust
//! Test helpers: git isolated from the developer's configuration, and
//! throwaway repositories with a bare remote. Not part of the API.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::git::Git;

/// Skips the calling test (with a message) when git cannot run.
#[macro_export]
macro_rules! skip_without_git {
    () => {
        if !$crate::test_support::have_git() {
            eprintln!("skipped: git is not installed");
            return;
        }
    };
}

fn empty_config() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let path = std::env::temp_dir().join(format!("h7-test-gitconfig-{}", std::process::id()));
        std::fs::write(&path, "").unwrap();
        path
    })
}

/// The environment for every git a test runs, in-process or in a child `h7`:
/// no system or user configuration, a fixed identity, never a prompt.
pub fn git_envs() -> Vec<(&'static str, String)> {
    vec![
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GIT_CONFIG_GLOBAL", empty_config().display().to_string()),
        ("GIT_AUTHOR_NAME", "h7 test".into()),
        ("GIT_AUTHOR_EMAIL", "test@example.invalid".into()),
        ("GIT_COMMITTER_NAME", "h7 test".into()),
        ("GIT_COMMITTER_EMAIL", "test@example.invalid".into()),
        ("GIT_TERMINAL_PROMPT", "0".into()),
    ]
}

pub fn git() -> Git {
    git_envs()
        .into_iter()
        .fold(Git::from_env(), |git, (key, value)| git.env(key, value))
}

pub fn have_git() -> bool {
    git().version().is_ok()
}

pub fn path_str(path: &Path) -> &str {
    path.to_str().expect("test paths are UTF-8")
}

/// A `file://` URL for a local path (`file:///C:/...` on Windows).
pub fn file_url(path: &Path) -> String {
    let path = path_str(path).replace('\\', "/");
    if path.starts_with('/') {
        format!("file://{path}")
    } else {
        format!("file:///{path}")
    }
}

/// An empty bare repository whose HEAD is `main`. Keep the `TempDir`.
pub fn bare_repo() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let bare = dir.path().join("remote.git");
    git()
        .run(None, ["init", "--quiet", "--bare", path_str(&bare)])
        .unwrap();
    git()
        .run(Some(&bare), ["symbolic-ref", "HEAD", "refs/heads/main"])
        .unwrap();
    (dir, bare)
}

/// A work tree and a bare remote. [`Repo::commit`] commits everything and
/// pushes it to the remote's `main`.
pub struct Repo {
    _dir: tempfile::TempDir,
    work: PathBuf,
    bare: PathBuf,
}

impl Default for Repo {
    fn default() -> Self {
        Self::new()
    }
}

impl Repo {
    pub fn new() -> Self {
        let (dir, bare) = bare_repo();
        let work = dir.path().join("work");
        git()
            .run(None, ["init", "--quiet", path_str(&work)])
            .unwrap();
        git()
            .run(Some(&work), ["symbolic-ref", "HEAD", "refs/heads/main"])
            .unwrap();
        Self {
            _dir: dir,
            work,
            bare,
        }
    }

    pub fn write(&self, rel: &str, text: &str) {
        let path = self.work.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    pub fn remove(&self, rel: &str) {
        std::fs::remove_file(self.work.join(rel)).unwrap();
    }

    /// `git add -A`, then [`Repo::commit_index`].
    pub fn commit(&self, message: &str) -> String {
        git().run(Some(&self.work), ["add", "-A"]).unwrap();
        self.commit_index(message)
    }

    /// Commits the index as it is, pushes to the remote's `main`, returns the commit id.
    pub fn commit_index(&self, message: &str) -> String {
        git()
            .run(Some(&self.work), ["commit", "--quiet", "--allow-empty", "-m", message])
            .unwrap();
        self.push_branch("main");
        git()
            .run_text(Some(&self.work), ["rev-parse", "HEAD"])
            .unwrap()
    }

    /// Pushes the current commit to the remote branch `branch`.
    pub fn push_branch(&self, branch: &str) {
        let refspec = format!("HEAD:refs/heads/{branch}");
        git()
            .run(
                Some(&self.work),
                ["push", "--quiet", "--force", path_str(&self.bare), refspec.as_str()],
            )
            .unwrap();
    }

    pub fn url(&self) -> String {
        file_url(&self.bare)
    }

    pub fn bare(&self) -> &Path {
        &self.bare
    }

    pub fn work(&self) -> &Path {
        &self.work
    }
}
```

In `crates/h7/src/cmd/server.rs`, at the top of `run_foreground`, before building the plugin manager:

```rust
    // First run: a commented config.toml where H7 reads it (never replacing
    // one). Best effort: a read-only home must not stop the server.
    let _ = h7_profile::starter::write_starter_config(&paths::config_file());
```

(`paths` is already imported in `server.rs`.)

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p h7-profile && cargo test -p h7 --test e2e the_first_server_start_writes_a_starter_config`
Expected: PASS.

Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
Expected: all green.

- [ ] **Step 5: Commit**

```bash
git add Cargo.lock crates/h7-profile crates/h7/Cargo.toml crates/h7/src/cmd/server.rs crates/h7/tests/e2e.rs
git commit -m "h7-profile: system git runner, test helpers, starter config.toml on first run"
```

---

### Task 3: `h7 profile init` and `h7 profile status`

PR 3, branch `m9-3-profile-init`. Creates the profile folder as a git repository, moves the shareable files into it, writes the `.gitignore`, and shows where H7 reads its files.

**Files:**
- Create: `crates/h7-profile/src/fsutil.rs`, `crates/h7-profile/src/layout.rs`, `crates/h7-profile/src/profile.rs`, `crates/h7/src/cmd/profile.rs`
- Modify: `crates/h7-profile/src/lib.rs`, `crates/h7/src/cmd/mod.rs`, `crates/h7/src/main.rs`

**Interfaces:**
- Consumes: `paths::{PROFILE_DIR, SHAREABLE, shareable_root_of, ignored_legacy_of, home_dir}` (Task 1); `Git`, `GitError`, `write_starter_config`, `test_support::{git, path_str}` (Task 2); `cmd::{runtime, connect}` (M4).
- Produces:
  - `h7_profile::fsutil::{write_atomic(&Path, &[u8]) -> io::Result<()>, unique_suffix() -> String, now_secs() -> u64, remove_tree(&Path) -> io::Result<()>}` (`pub(crate)` except `remove_tree`, which is `pub`).
  - `h7_profile::layout::Layout` with `current()`, `at(home)`, `home()`, `profile_dir()`, `profile_in_use()`, `shareable_root()`, `config_file()`, `plugins_dir()`, `lock_file()`, `registries_file()`, `cache_dir()`, `install_lock_file()`, `ignored_legacy()`.
  - `h7_profile::profile::{ProfileError, InitReport { moved, wrote_starter }, ProfileStatus { dir, in_use, repo, branch, remote, changes, ahead_behind, ignored_legacy }, init(&Layout, &Git), status(&Layout, &Git), write_gitignore(&Path, &[&str]), GITIGNORE_BEGIN, GITIGNORE_END}`.
  - CLI: `ProfileCommand::{Init, Status}`; `cmd::profile::{run, status_text, server_running_hint}`.

- [ ] **Step 1: Write the failing tests**

`crates/h7-profile/src/layout.rs` tests:

```rust
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use h7_protocol::paths;
    use h7_protocol::test_support::TempHome;

    use super::*;

    /// The CLI's layout and the server's paths must never disagree.
    #[test]
    fn agrees_with_protocol_paths_with_and_without_a_profile() {
        let home = TempHome::new();
        for with_profile in [false, true] {
            if with_profile {
                std::fs::create_dir(home.path().join("profile")).unwrap();
            }
            let layout = Layout::current();
            assert_eq!(layout.home(), home.path());
            assert_eq!(layout.profile_in_use(), with_profile);
            assert_eq!(layout.config_file(), paths::config_file());
            assert_eq!(layout.plugins_dir(), paths::plugins_dir());
            assert_eq!(layout.lock_file(), paths::plugins_lock_file());
            assert_eq!(layout.registries_file(), paths::registries_file());
            assert_eq!(layout.cache_dir(), paths::cache_dir());
        }
    }
}
```

`crates/h7-profile/src/profile.rs` tests:

```rust
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::test_support::git;

    fn home() -> (tempfile::TempDir, Layout) {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::at(dir.path());
        (dir, layout)
    }

    #[test]
    fn init_moves_shareable_files_and_leaves_machine_state() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let h = layout.home();
        std::fs::write(h.join("config.toml"), "[plugins.a]\nx = 1\n").unwrap();
        std::fs::create_dir_all(h.join("plugins").join("a")).unwrap();
        std::fs::write(h.join("plugins").join("a").join("init.luau"), "").unwrap();
        std::fs::write(h.join("plugins.json"), "{}").unwrap();
        std::fs::create_dir_all(h.join("sessions")).unwrap();

        let report = init(&layout, &git()).unwrap();

        assert_eq!(report.moved, ["config.toml", "plugins"]);
        assert!(!report.wrote_starter);
        let p = layout.profile_dir();
        assert!(p.join(".git").is_dir());
        assert_eq!(
            std::fs::read_to_string(p.join("config.toml")).unwrap(),
            "[plugins.a]\nx = 1\n"
        );
        assert!(p.join("plugins").join("a").join("init.luau").is_file());
        assert!(!h.join("config.toml").exists());
        assert!(!h.join("plugins").exists());
        // Machine-only state stays where it was and never enters the profile.
        assert!(h.join("plugins.json").is_file());
        assert!(h.join("sessions").is_dir());
        assert!(!p.join("plugins.json").exists());
        let ignore = std::fs::read_to_string(p.join(".gitignore")).unwrap();
        assert!(ignore.lines().any(|l| l == "plugins.json"), "{ignore}");
        assert!(ignore.contains(GITIGNORE_BEGIN) && ignore.contains(GITIGNORE_END));
        // Staged, not committed.
        let s = status(&layout, &git()).unwrap();
        assert!(s.in_use && s.repo);
        assert_eq!(s.branch.as_deref(), Some("main"));
        assert!(s.changes.iter().any(|l| l.starts_with("A ") && l.ends_with("config.toml")));
    }

    #[test]
    fn init_writes_a_starter_config_when_there_is_none() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let report = init(&layout, &git()).unwrap();
        assert!(report.moved.is_empty());
        assert!(report.wrote_starter);
        let text = std::fs::read_to_string(layout.profile_dir().join("config.toml")).unwrap();
        assert_eq!(text, crate::starter::STARTER_CONFIG);
    }

    #[test]
    fn init_refuses_an_existing_profile() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        std::fs::create_dir_all(layout.profile_dir()).unwrap();
        assert!(matches!(init(&layout, &git()), Err(ProfileError::Exists(_))));
    }

    #[test]
    fn init_without_git_changes_nothing() {
        let (_dir, layout) = home();
        std::fs::write(layout.home().join("config.toml"), "").unwrap();
        let error = init(&layout, &Git::with_program("h7-no-such-git-program")).unwrap_err();
        assert!(matches!(error, ProfileError::Git(GitError::Missing { .. })), "{error:?}");
        assert!(!layout.profile_dir().exists());
        assert!(layout.home().join("config.toml").is_file());
        let leftovers: Vec<_> = std::fs::read_dir(layout.home()).unwrap().collect();
        assert_eq!(leftovers.len(), 1, "only config.toml: {leftovers:?}");
    }

    #[test]
    fn the_managed_block_is_replaced_and_user_lines_kept() {
        let current = format!(
            "{GITIGNORE_HEAD}\nmy-notes.txt\n\n{GITIGNORE_BEGIN}\n/plugins/old/\n{GITIGNORE_END}\n"
        );
        let text = with_block(&current, &["a", "b"]);
        assert!(text.contains("my-notes.txt\n"));
        assert!(!text.contains("/plugins/old/"));
        assert!(text.ends_with(&format!(
            "{GITIGNORE_BEGIN}\n/plugins/a/\n/plugins/b/\n{GITIGNORE_END}\n"
        )));
        assert_eq!(with_block(&text, &["a", "b"]), text, "idempotent");
    }

    #[test]
    fn status_without_a_profile_and_with_ignored_legacy_files() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let s = status(&layout, &git()).unwrap();
        assert!(!s.in_use && !s.repo && s.ignored_legacy.is_empty());
        init(&layout, &git()).unwrap();
        std::fs::create_dir(layout.home().join("plugins")).unwrap();
        let s = status(&layout, &git()).unwrap();
        assert_eq!(s.ignored_legacy, vec![layout.home().join("plugins")]);
        assert_eq!(s.remote, None);
        assert_eq!(s.ahead_behind, None);
    }
}
```

`crates/h7/src/cmd/profile.rs` tests:

```rust
#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use h7_profile::profile::ProfileStatus;

    use super::*;

    fn base() -> ProfileStatus {
        ProfileStatus {
            dir: PathBuf::from("/h/profile"),
            in_use: true,
            repo: true,
            branch: Some("main".into()),
            remote: Some("file:///r.git".into()),
            changes: vec![" M config.toml".into()],
            ahead_behind: Some((1, 0)),
            ignored_legacy: vec![PathBuf::from("/h/plugins")],
        }
    }

    #[test]
    fn status_text_names_location_git_state_and_ignored_files() {
        assert_eq!(
            status_text(&base(), std::path::Path::new("/h")),
            "profile: /h/profile\n\
             git: branch main, remote file:///r.git, 1 ahead, 0 behind\n\
             changes:\n   M config.toml\n\
             ignored while the profile is in use: /h/plugins\n"
        );
    }

    #[test]
    fn status_text_without_a_profile_says_how_to_make_one() {
        let s = ProfileStatus {
            in_use: false,
            repo: false,
            branch: None,
            remote: None,
            changes: vec![],
            ahead_behind: None,
            ignored_legacy: vec![],
            ..base()
        };
        assert_eq!(
            status_text(&s, std::path::Path::new("/h")),
            "no profile: H7 reads config.toml and plugins/ from /h\n\
             `h7 profile init` makes one; `h7 profile clone <url>` fetches one\n"
        );
    }
}
```

(The expected strings use `/`-separated paths built from `PathBuf::from("/h/...")`; `status_text` prints paths with `display()`, which keeps them as given on every platform.)

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p h7-profile && cargo test -p h7 cmd::profile`
Expected: compile errors (`Layout`, `init`, `status`, `with_block`, `ProfileStatus`, `status_text` missing).

- [ ] **Step 3: Implement**

`crates/h7-profile/src/fsutil.rs`:

```rust
//! Small file helpers shared by the profile, registry and install code.

use std::path::{Path, PathBuf};

/// Writes `bytes` to a temp file beside `path`, then renames it over `path`.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut temp = path.as_os_str().to_owned();
    temp.push(format!(".{}.tmp", unique_suffix()));
    let temp = PathBuf::from(temp);
    let written = std::fs::write(&temp, bytes).and_then(|()| std::fs::rename(&temp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

/// Unique enough for sibling temp names: milliseconds and the process id.
pub(crate) fn unique_suffix() -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    format!("{millis}-{}", std::process::id())
}

pub(crate) fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Removes a folder and everything in it; a missing folder is fine. Git
/// writes read-only object files, which Windows refuses to delete: on a
/// first failure the tree is made writable and removed again.
pub fn remove_tree(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => {
            make_writable(path);
            match std::fs::remove_dir_all(path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            }
        }
    }
}

fn make_writable(path: &Path) {
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if meta.is_dir() {
            make_writable(&path);
        }
        let mut permissions = meta.permissions();
        if permissions.readonly() {
            // Only to delete the file right after; never left writable for use.
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            let _ = std::fs::set_permissions(&path, permissions);
        }
    }
}
```

`crates/h7-profile/src/layout.rs` (above the tests):

```rust
//! Where the profile, the shareable files and the machine-only files are, for one home.

use std::path::{Path, PathBuf};

use h7_protocol::paths;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    home: PathBuf,
}

impl Layout {
    /// The current home (`$H7_HOME` or `~/.h7`).
    pub fn current() -> Self {
        Self::at(paths::home_dir())
    }

    pub fn at(home: impl Into<PathBuf>) -> Self {
        Self { home: home.into() }
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn profile_dir(&self) -> PathBuf {
        self.home.join(paths::PROFILE_DIR)
    }

    pub fn profile_in_use(&self) -> bool {
        self.profile_dir().is_dir()
    }

    pub fn shareable_root(&self) -> PathBuf {
        paths::shareable_root_of(&self.home)
    }

    pub fn config_file(&self) -> PathBuf {
        self.shareable_root().join("config.toml")
    }

    pub fn plugins_dir(&self) -> PathBuf {
        self.shareable_root().join("plugins")
    }

    pub fn lock_file(&self) -> PathBuf {
        self.shareable_root().join("plugins.lock")
    }

    pub fn registries_file(&self) -> PathBuf {
        self.shareable_root().join("registries.toml")
    }

    /// Machine-only.
    pub fn cache_dir(&self) -> PathBuf {
        self.home.join("cache")
    }

    /// Machine-only: held while plugins are installed, updated, removed or synced.
    pub fn install_lock_file(&self) -> PathBuf {
        self.home.join("install.lock")
    }

    pub fn ignored_legacy(&self) -> Vec<PathBuf> {
        paths::ignored_legacy_of(&self.home)
    }
}
```

`crates/h7-profile/src/profile.rs` (above the tests):

```rust
//! `h7 profile`: the shareable files of a home as a git repository.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use h7_protocol::paths::{PROFILE_DIR, SHAREABLE};

use crate::fsutil::{remove_tree, unique_suffix, write_atomic};
use crate::git::{Git, GitError};
use crate::layout::Layout;
use crate::starter::write_starter_config;

pub const GITIGNORE_BEGIN: &str = "# >>> h7: installed plugins, fetched again from plugins.lock";
pub const GITIGNORE_END: &str = "# <<< h7";
const GITIGNORE_HEAD: &str = "\
# Written by h7. Machine-only state (sessions, logs, memory, plugin data,
# approvals in plugins.json, caches) lives outside this folder and never belongs here.
*.tmp
*.corrupt-*
plugins.json
";

#[derive(Debug, thiserror::Error)]
pub enum ProfileError {
    #[error("no profile at {}; `h7 profile init` makes one, `h7 profile clone <url>` fetches one", .0.display())]
    NoProfile(PathBuf),
    #[error("a profile already exists at {}", .0.display())]
    Exists(PathBuf),
    #[error("{} is not a git repository", .0.display())]
    NotARepo(PathBuf),
    #[error("the profile has no remote named origin; add one with `git -C {} remote add origin <url>`", .0.display())]
    NoRemote(PathBuf),
    #[error(transparent)]
    Git(#[from] GitError),
    #[error("{}: {source}", .path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

pub(crate) fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> ProfileError + '_ {
    move |source| ProfileError::Io {
        path: path.to_owned(),
        source,
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct InitReport {
    /// Shareable files moved from the home into the profile, in `SHAREABLE` order.
    pub moved: Vec<String>,
    pub wrote_starter: bool,
}

/// Makes `<home>/profile` a git repository holding the shareable files.
/// Moves those that exist under the home into it; writes a starter
/// `config.toml` if none was moved, and the `.gitignore`; stages everything
/// (`git add -A`) without committing. A missing git fails before anything moves.
pub fn init(layout: &Layout, git: &Git) -> Result<InitReport, ProfileError> {
    let profile = layout.profile_dir();
    if profile.exists() {
        return Err(ProfileError::Exists(profile));
    }
    git.version()?;
    let home = layout.home();
    std::fs::create_dir_all(home).map_err(io_error(home))?;
    // Built beside the home's files, renamed into place once it is a repository.
    let staging = home.join(format!("{PROFILE_DIR}.init-{}", unique_suffix()));
    let made = std::fs::create_dir(&staging)
        .map_err(io_error(&staging))
        .and_then(|()| {
            git.run(None, [OsStr::new("init"), OsStr::new("--quiet"), staging.as_os_str()])?;
            git.run(Some(&staging), ["symbolic-ref", "HEAD", "refs/heads/main"])?;
            write_gitignore(&staging, &[])
        })
        .and_then(|()| std::fs::rename(&staging, &profile).map_err(io_error(&profile)));
    if let Err(error) = made {
        let _ = remove_tree(&staging);
        return Err(error);
    }

    let mut report = InitReport::default();
    for name in SHAREABLE {
        let from = home.join(name);
        if !from.exists() {
            continue;
        }
        let to = profile.join(name);
        if let Err(source) = std::fs::rename(&from, &to) {
            // Put back what already moved, then remove the half-made profile.
            for moved in &report.moved {
                let _ = std::fs::rename(profile.join(moved), home.join(moved));
            }
            let _ = remove_tree(&profile);
            return Err(ProfileError::Io { path: from, source });
        }
        report.moved.push(name.to_owned());
    }
    let config = profile.join("config.toml");
    report.wrote_starter = write_starter_config(&config).map_err(io_error(&config))?;
    git.run(Some(&profile), ["add", "-A"])?;
    Ok(report)
}

/// Writes the profile's `.gitignore`: the lines already there (or the fixed
/// head for a new file), then the managed block listing `installed` plugin
/// folders. Lines outside the block are the user's and are kept.
pub fn write_gitignore(profile: &Path, installed: &[&str]) -> Result<(), ProfileError> {
    let path = profile.join(".gitignore");
    let current = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => GITIGNORE_HEAD.to_owned(),
        Err(source) => return Err(ProfileError::Io { path, source }),
    };
    let text = with_block(&current, installed);
    write_atomic(&path, text.as_bytes()).map_err(io_error(&path))
}

pub(crate) fn with_block(current: &str, installed: &[&str]) -> String {
    let mut kept = Vec::new();
    let mut inside = false;
    for line in current.lines() {
        if line == GITIGNORE_BEGIN {
            inside = true;
        } else if inside {
            inside = line != GITIGNORE_END;
        } else {
            kept.push(line);
        }
    }
    while kept.last().is_some_and(|line| line.is_empty()) {
        kept.pop();
    }
    let mut text = kept.join("\n");
    if !text.is_empty() {
        text.push_str("\n\n");
    }
    text.push_str(GITIGNORE_BEGIN);
    text.push('\n');
    for name in installed {
        text.push_str(&format!("/plugins/{name}/\n"));
    }
    text.push_str(GITIGNORE_END);
    text.push('\n');
    text
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileStatus {
    pub dir: PathBuf,
    /// `<home>/profile` is a directory: H7 reads the shareable files from it.
    pub in_use: bool,
    /// It has a `.git`.
    pub repo: bool,
    pub branch: Option<String>,
    /// The URL of `origin`.
    pub remote: Option<String>,
    /// `git status --porcelain` lines.
    pub changes: Vec<String>,
    /// Commits only here, commits only upstream; `None` without an upstream.
    pub ahead_behind: Option<(u32, u32)>,
    pub ignored_legacy: Vec<PathBuf>,
}

pub fn status(layout: &Layout, git: &Git) -> Result<ProfileStatus, ProfileError> {
    let dir = layout.profile_dir();
    let mut status = ProfileStatus {
        dir: dir.clone(),
        in_use: layout.profile_in_use(),
        repo: false,
        branch: None,
        remote: None,
        changes: Vec::new(),
        ahead_behind: None,
        ignored_legacy: layout.ignored_legacy(),
    };
    // `.git` itself, not `rev-parse`: a home inside another repository must
    // not count as a profile repository.
    if !status.in_use || !dir.join(".git").exists() {
        return Ok(status);
    }
    status.repo = true;
    status.branch = git
        .run_text(Some(&dir), ["symbolic-ref", "--short", "-q", "HEAD"])
        .ok()
        .filter(|branch| !branch.is_empty());
    status.remote = git
        .run_text(Some(&dir), ["remote", "get-url", "origin"])
        .ok();
    let porcelain = git.run_text(Some(&dir), ["status", "--porcelain"])?;
    status.changes = porcelain.lines().map(str::to_owned).collect();
    if let Ok(counts) = git.run_text(
        Some(&dir),
        ["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
    ) {
        let mut numbers = counts.split_whitespace().map(str::parse::<u32>);
        if let (Some(Ok(ahead)), Some(Ok(behind))) = (numbers.next(), numbers.next()) {
            status.ahead_behind = Some((ahead, behind));
        }
    }
    Ok(status)
}
```

`git.run(None, [OsStr::new("init"), OsStr::new("--quiet"), staging.as_os_str()])` puts strings and a path in one array of `&OsStr`; use that form wherever a path is an argument.

`crates/h7-profile/src/lib.rs` gains:

```rust
pub mod fsutil;
pub mod layout;
pub mod profile;
```

`crates/h7/src/cmd/profile.rs` (above the tests):

```rust
//! `h7 profile`: share config.toml, plugins/ and plugins.lock between machines through git.

use std::path::Path;
use std::process::ExitCode;

use h7_profile::git::Git;
use h7_profile::layout::Layout;
use h7_profile::profile::{self, ProfileStatus};

#[derive(Debug, clap::Subcommand)]
pub enum ProfileCommand {
    /// Make <home>/profile a git repository holding config.toml, plugins/ and plugins.lock.
    Init,
    /// Show where H7 reads its shareable files, and the profile's git state.
    Status,
}

pub fn run(command: ProfileCommand) -> anyhow::Result<ExitCode> {
    let layout = Layout::current();
    let git = Git::from_env();
    match command {
        ProfileCommand::Init => {
            let report = profile::init(&layout, &git)?;
            let dir = layout.profile_dir();
            println!("created profile at {}", dir.display());
            if !report.moved.is_empty() {
                println!("moved into it: {}", report.moved.join(", "));
            }
            if report.wrote_starter {
                println!("wrote a starter config.toml");
            }
            println!(
                "next: `git -C {} remote add origin <url>`, then `h7 profile push`",
                dir.display()
            );
            server_running_hint();
            Ok(ExitCode::SUCCESS)
        }
        ProfileCommand::Status => {
            let status = profile::status(&layout, &git)?;
            print!("{}", status_text(&status, layout.home()));
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// The server reads the shareable files' location once, at start.
pub fn server_running_hint() {
    let running = super::runtime()
        .ok()
        .is_some_and(|rt| rt.block_on(super::connect(false)).is_ok());
    if running {
        println!(
            "a server is running and still reads the old location; \
             `h7 server restart` switches it (open sessions end)"
        );
    }
}

pub fn status_text(status: &ProfileStatus, home: &Path) -> String {
    let mut text = String::new();
    if !status.in_use {
        text.push_str(&format!(
            "no profile: H7 reads config.toml and plugins/ from {}\n\
             `h7 profile init` makes one; `h7 profile clone <url>` fetches one\n",
            home.display()
        ));
        return text;
    }
    text.push_str(&format!("profile: {}\n", status.dir.display()));
    if status.repo {
        let mut parts = vec![format!(
            "branch {}",
            status.branch.as_deref().unwrap_or("(detached)")
        )];
        parts.push(match &status.remote {
            Some(url) => format!("remote {url}"),
            None => "no remote".to_owned(),
        });
        if let Some((ahead, behind)) = status.ahead_behind {
            parts.push(format!("{ahead} ahead, {behind} behind"));
        }
        text.push_str(&format!("git: {}\n", parts.join(", ")));
    } else {
        text.push_str("git: not a repository\n");
    }
    if !status.changes.is_empty() {
        text.push_str("changes:\n");
        for line in &status.changes {
            text.push_str(&format!("  {line}\n"));
        }
    }
    for path in &status.ignored_legacy {
        text.push_str(&format!(
            "ignored while the profile is in use: {}\n",
            path.display()
        ));
    }
    text
}
```

`crates/h7/src/cmd/mod.rs`: add `pub mod profile;`.

`crates/h7/src/main.rs`: add `use cmd::profile::ProfileCommand;`, the variant

```rust
    /// Share config.toml, plugins/ and plugins.lock between machines through git.
    #[command(subcommand)]
    Profile(ProfileCommand),
```

after `Config`, and the arm `Some(Command::Profile(command)) => cmd::profile::run(command),`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p h7-profile && cargo test -p h7 cmd::profile && cargo test -p h7 cli_definition_is_valid`
Expected: PASS.

Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
Expected: all green.

- [ ] **Step 5: Commit**

```bash
git add crates/h7-profile crates/h7/src
git commit -m "h7 profile init and status: shareable files move into a git repository"
```

---

### Task 4: `h7 profile clone`, `pull` and `push`

PR 4, branch `m9-4-profile-sync`. Sharing the profile through any git remote. Credentials are git's business: these commands run git attached to the terminal.

**Files:**
- Modify: `crates/h7-profile/src/profile.rs`, `crates/h7/src/cmd/profile.rs`

**Interfaces:**
- Consumes: `init`, `status`, `ProfileError`, `io_error`, `Layout`, `remove_tree`, `unique_suffix` (Task 3); `test_support::{git, bare_repo, file_url, path_str}` (Task 2).
- Produces: `CloneReport { dir, looks_like_profile, ignored_legacy }`, `clone(&Layout, &Git, url: &str) -> Result<CloneReport, ProfileError>`; `PullReport { lock_changed: bool }`, `pull(&Layout, &Git) -> Result<PullReport, ProfileError>` (Task 10 replaces `lock_changed` with a `LockDiff`); `PushReport { committed: bool }`, `push(&Layout, &Git, message: Option<&str>) -> Result<PushReport, ProfileError>`; `DEFAULT_PUSH_MESSAGE`; `ProfileError::BadUrl(String)`; `pub(crate) fn repo_dir(&Layout) -> Result<PathBuf, ProfileError>`. CLI: `ProfileCommand::{Clone { url }, Pull, Push { message }}`.

- [ ] **Step 1: Write the failing tests**

Append to the `tests` module of `crates/h7-profile/src/profile.rs`:

```rust
    use crate::test_support::{bare_repo, file_url};

    /// A home with an initialised profile whose origin is a fresh bare repo.
    fn home_with_remote() -> (tempfile::TempDir, Layout, tempfile::TempDir, String) {
        let (dir, layout) = home();
        init(&layout, &git()).unwrap();
        let (remote_dir, bare) = bare_repo();
        let url = file_url(&bare);
        git()
            .run(Some(&layout.profile_dir()), ["remote", "add", "origin", url.as_str()])
            .unwrap();
        (dir, layout, remote_dir, url)
    }

    #[test]
    fn push_then_clone_on_another_home_then_pull() {
        crate::skip_without_git!();
        let (_a, a, _remote, url) = home_with_remote();
        std::fs::write(a.profile_dir().join("config.toml"), "[plugins.x]\nv = 1\n").unwrap();
        assert!(push(&a, &git(), None).unwrap().committed);
        assert!(!push(&a, &git(), None).unwrap().committed, "nothing new");

        let (_b, b) = home();
        let cloned = clone(&b, &git(), &url).unwrap();
        assert!(cloned.looks_like_profile);
        assert_eq!(
            std::fs::read_to_string(b.profile_dir().join("config.toml")).unwrap(),
            "[plugins.x]\nv = 1\n"
        );
        assert!(!b.profile_dir().join("plugins.json").exists());
        let s = status(&b, &git()).unwrap();
        assert_eq!(s.ahead_behind, Some((0, 0)));
        assert_eq!(s.remote.as_deref(), Some(url.as_str()));

        std::fs::write(a.profile_dir().join("plugins.lock"), "format = 1\n").unwrap();
        push(&a, &git(), Some("lock")).unwrap();
        assert!(pull(&b, &git()).unwrap().lock_changed);
        assert!(!pull(&b, &git()).unwrap().lock_changed);
        assert!(b.profile_dir().join("plugins.lock").is_file());
    }

    #[test]
    fn clone_refuses_an_existing_profile_and_a_failed_clone_leaves_nothing() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let missing = file_url(&layout.home().join("no-such.git"));
        assert!(clone(&layout, &git(), &missing).is_err());
        assert!(!layout.profile_dir().exists());
        let names: Vec<_> = std::fs::read_dir(layout.home()).unwrap().collect();
        assert!(names.is_empty(), "no staging folder left: {names:?}");

        init(&layout, &git()).unwrap();
        assert!(matches!(
            clone(&layout, &git(), &missing),
            Err(ProfileError::Exists(_))
        ));
    }

    #[test]
    fn clone_refuses_an_option_disguised_as_a_url() {
        let (_dir, layout) = home();
        assert!(matches!(
            clone(&layout, &git(), "--upload-pack=evil"),
            Err(ProfileError::BadUrl(_))
        ));
    }

    #[test]
    fn push_needs_a_profile_repository_and_a_remote() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        assert!(matches!(push(&layout, &git(), None), Err(ProfileError::NoProfile(_))));
        std::fs::create_dir(layout.profile_dir()).unwrap();
        assert!(matches!(push(&layout, &git(), None), Err(ProfileError::NotARepo(_))));
        std::fs::remove_dir(layout.profile_dir()).unwrap();
        init(&layout, &git()).unwrap();
        assert!(matches!(push(&layout, &git(), None), Err(ProfileError::NoRemote(_))));
    }
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p h7-profile profile::`
Expected: compile errors (`clone`, `pull`, `push`, `ProfileError::BadUrl` missing).

- [ ] **Step 3: Implement**

Add to `ProfileError`:

```rust
    #[error("{0:?} is not a git URL H7 accepts")]
    BadUrl(String),
```

Add to `crates/h7-profile/src/profile.rs`:

```rust
pub const DEFAULT_PUSH_MESSAGE: &str = "Update H7 profile";

/// A URL git must not read as an option or a command.
pub(crate) fn url_ok(url: &str) -> bool {
    !url.trim().is_empty() && !url.starts_with('-') && !url.chars().any(char::is_control)
}

/// The profile folder, checked to be a git repository.
pub(crate) fn repo_dir(layout: &Layout) -> Result<PathBuf, ProfileError> {
    let dir = layout.profile_dir();
    if !dir.is_dir() {
        return Err(ProfileError::NoProfile(dir));
    }
    if !dir.join(".git").exists() {
        return Err(ProfileError::NotARepo(dir));
    }
    Ok(dir)
}

#[derive(Debug, PartialEq, Eq)]
pub struct CloneReport {
    pub dir: PathBuf,
    /// It holds at least one shareable file; otherwise the URL may be the wrong repository.
    pub looks_like_profile: bool,
    pub ignored_legacy: Vec<PathBuf>,
}

/// Clones `url` into `<home>/profile`. The clone is made beside it and
/// renamed into place, so a failed clone leaves nothing behind.
pub fn clone(layout: &Layout, git: &Git, url: &str) -> Result<CloneReport, ProfileError> {
    if !url_ok(url) {
        return Err(ProfileError::BadUrl(url.to_owned()));
    }
    let profile = layout.profile_dir();
    if profile.exists() {
        return Err(ProfileError::Exists(profile));
    }
    git.version()?;
    let home = layout.home();
    std::fs::create_dir_all(home).map_err(io_error(home))?;
    let staging = home.join(format!("{PROFILE_DIR}.clone-{}", unique_suffix()));
    let cloned = git.run_visible(
        None,
        [
            OsStr::new("clone"),
            OsStr::new("--quiet"),
            OsStr::new("--"),
            OsStr::new(url),
            staging.as_os_str(),
        ],
    );
    if let Err(error) = cloned {
        let _ = remove_tree(&staging);
        return Err(error.into());
    }
    if let Err(source) = std::fs::rename(&staging, &profile) {
        let _ = remove_tree(&staging);
        return Err(ProfileError::Io {
            path: profile,
            source,
        });
    }
    Ok(CloneReport {
        looks_like_profile: SHAREABLE.iter().any(|name| profile.join(name).exists()),
        dir: profile,
        ignored_legacy: layout.ignored_legacy(),
    })
}

#[derive(Debug, PartialEq, Eq)]
pub struct PullReport {
    pub lock_changed: bool,
}

/// `git pull --ff-only`. Reports whether `plugins.lock` changed; installs nothing.
pub fn pull(layout: &Layout, git: &Git) -> Result<PullReport, ProfileError> {
    let dir = repo_dir(layout)?;
    let lock = dir.join("plugins.lock");
    let before = std::fs::read(&lock).ok();
    git.run_visible(Some(&dir), ["pull", "--quiet", "--ff-only"])?;
    let after = std::fs::read(&lock).ok();
    Ok(PullReport {
        lock_changed: before != after,
    })
}

#[derive(Debug, PartialEq, Eq)]
pub struct PushReport {
    pub committed: bool,
}

/// Commits every change in the profile (`git add -A`) and pushes to origin.
pub fn push(layout: &Layout, git: &Git, message: Option<&str>) -> Result<PushReport, ProfileError> {
    let dir = repo_dir(layout)?;
    if git.run(Some(&dir), ["remote", "get-url", "origin"]).is_err() {
        return Err(ProfileError::NoRemote(dir));
    }
    git.run(Some(&dir), ["add", "-A"])?;
    let committed = !git.run_text(Some(&dir), ["status", "--porcelain"])?.is_empty();
    if committed {
        let message = message.unwrap_or(DEFAULT_PUSH_MESSAGE);
        git.run_visible(Some(&dir), ["commit", "--quiet", "-m", message])?;
    }
    git.run_visible(Some(&dir), ["push", "--quiet", "-u", "origin", "HEAD"])?;
    Ok(PushReport { committed })
}
```

In `crates/h7/src/cmd/profile.rs`, add the variants:

```rust
    /// Clone a profile into <home>/profile (on a new machine).
    Clone { url: String },
    /// Fetch and fast-forward the profile; reports plugins.lock changes.
    Pull,
    /// Commit every change in the profile and push it.
    Push {
        /// Commit message.
        #[arg(short, long)]
        message: Option<String>,
    },
```

and the arms:

```rust
        ProfileCommand::Clone { url } => {
            let report = profile::clone(&layout, &git, &url)?;
            println!("cloned {url} into {}", report.dir.display());
            if !report.looks_like_profile {
                println!("note: it holds no config.toml, plugins/, plugins.lock or registries.toml");
            }
            for path in &report.ignored_legacy {
                println!("ignored while the profile is in use: {}", path.display());
            }
            println!(
                "next: `h7 plugin sync` installs what plugins.lock lists; \
                 each plugin asks for its permissions on this machine"
            );
            server_running_hint();
            Ok(ExitCode::SUCCESS)
        }
        ProfileCommand::Pull => {
            let report = profile::pull(&layout, &git)?;
            println!("profile up to date");
            if report.lock_changed {
                println!("plugins.lock changed: `h7 plugin sync` installs and removes to match");
            }
            println!("changed plugins take effect after `h7 plugin reload`");
            Ok(ExitCode::SUCCESS)
        }
        ProfileCommand::Push { message } => {
            let report = profile::push(&layout, &git, message.as_deref())?;
            println!(
                "{}",
                if report.committed {
                    "committed and pushed"
                } else {
                    "pushed (nothing new to commit)"
                }
            );
            Ok(ExitCode::SUCCESS)
        }
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p h7-profile profile:: && cargo test -p h7 cli_definition_is_valid`
Expected: PASS.

Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
Expected: all green.

- [ ] **Step 5: Commit**

```bash
git add crates/h7-profile/src/profile.rs crates/h7/src/cmd/profile.rs
git commit -m "h7 profile clone, pull and push through the system git"
```

---

### Task 5: The plugin tree checksum

PR 5, branch `m9-5-tree-checksum`. One definition of "the files of a plugin", read the same way from git objects and from disk, with the safety rules, and its SHA-256.

**Files:**
- Modify: `Cargo.toml` (workspace), `crates/h7-profile/Cargo.toml`, `crates/h7-profile/src/lib.rs`, `crates/h7-profile/src/test_support.rs`
- Create: `crates/h7-profile/src/tree.rs`

**Interfaces:**
- Consumes: `Git`, `GitError`, `test_support::{git, Repo, path_str}` (Task 2).
- Produces: `h7_profile::tree::{Tree, TreeFile { path, bytes }, TreeError, MARKER, MAX_FILES, MAX_TOTAL_BYTES, validate_path, checksum_dir, hex}`; `Tree::new(Vec<TreeFile>) -> Result<Tree, TreeError>`, `Tree::from_dir(&Path)`, `Tree::from_git(&Git, repo: &Path, commit: &str, path: &str)`, `Tree::checksum(&self) -> String`, `Tree::write_to(&self, dir: &Path)`, `Tree::files(&self) -> &[TreeFile]`; `test_support::Repo::add_symlink_entry(name, target)`.

- [ ] **Step 1: Add `sha2` and write the failing tests**

Workspace `Cargo.toml`, under `[workspace.dependencies]` (alphabetical):

```toml
sha2 = "0.10"
```

`crates/h7-profile/Cargo.toml`, under `[dependencies]`: `sha2.workspace = true`. (If a newer `sha2` major is current when this lands, keep `0.10` unless the reviewer agrees to move: the code uses only `Sha256::new`, `update`, `finalize`, `digest`.)

Add to `Repo` in `crates/h7-profile/src/test_support.rs`:

```rust
    /// Stages a symbolic-link entry `name` -> `target` without touching the
    /// file system (works on Windows). Commit it with [`Repo::commit_index`].
    pub fn add_symlink_entry(&self, name: &str, target: &str) {
        let blob = self.work.join(".h7-link-target");
        std::fs::write(&blob, target).unwrap();
        let oid = git()
            .run_text(Some(&self.work), ["hash-object", "-w", path_str(&blob)])
            .unwrap();
        std::fs::remove_file(&blob).unwrap();
        let info = format!("120000,{oid},{name}");
        git()
            .run(Some(&self.work), ["update-index", "--add", "--cacheinfo", info.as_str()])
            .unwrap();
    }
```

`crates/h7-profile/src/tree.rs` tests:

```rust
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::test_support::{Repo, git};

    fn file(path: &str, text: &str) -> TreeFile {
        TreeFile {
            path: path.into(),
            bytes: text.as_bytes().to_vec(),
        }
    }

    #[test]
    fn checksum_matches_the_documented_vectors() {
        let one = Tree::new(vec![file("init.luau", "return 1\n")]).unwrap();
        assert_eq!(
            one.checksum(),
            "27c2f4121f9487e56a7ab9d944bc76743f7c7e71bbb80acd1e4ce03053daf271"
        );
        let three = Tree::new(vec![
            file("plugin.toml", "[permissions]\nexec = [\"git\"]\n"),
            file("lib/m.luau", "return {}\n"),
            file("init.luau", "local m = require(\"lib/m\")\n"),
        ])
        .unwrap();
        assert_eq!(
            three.checksum(),
            "d8af7e927f5812c7ef96806fad9528b3579c8ed016975453cc51e0f5ed26d829"
        );
    }

    #[test]
    fn one_changed_byte_or_name_changes_the_checksum() {
        let base = Tree::new(vec![file("init.luau", "return 1\n")]).unwrap().checksum();
        let byte = Tree::new(vec![file("init.luau", "return 2\n")]).unwrap().checksum();
        let extra = Tree::new(vec![file("init.luau", "return 1\n"), file("a", "")])
            .unwrap()
            .checksum();
        assert_ne!(base, byte);
        assert_ne!(base, extra);
    }

    #[test]
    fn unsafe_paths_are_refused() {
        for bad in [
            "", "/abs", "a/", "a//b", "./a", "a/../b", "..", "a\\b", "c:x", ".git/config",
            "sub/.GIT/x", "a\0b",
        ] {
            assert!(
                matches!(validate_path(bad), Err(TreeError::BadPath(_))),
                "{bad:?} accepted"
            );
        }
        assert!(matches!(validate_path(MARKER), Err(TreeError::Reserved(_))));
        assert!(validate_path("sub/.h7-installed").is_ok(), "only the root name is reserved");
        assert!(validate_path("lib/util.luau").is_ok());
    }

    #[test]
    fn case_clashes_too_many_files_too_large_and_no_init_are_refused() {
        let clash = Tree::new(vec![file("init.luau", ""), file("A.luau", ""), file("a.luau", "")]);
        assert!(matches!(clash, Err(TreeError::Duplicate(_))));
        let many: Vec<_> = (0..=MAX_FILES).map(|i| file(&format!("f{i}"), "")).collect();
        assert!(matches!(Tree::new(many), Err(TreeError::TooManyFiles)));
        let big = TreeFile {
            path: "init.luau".into(),
            bytes: vec![0; usize::try_from(MAX_TOTAL_BYTES).unwrap() + 1],
        };
        assert!(matches!(Tree::new(vec![big]), Err(TreeError::TooLarge)));
        assert!(matches!(Tree::new(vec![file("x.luau", "")]), Err(TreeError::NoInit)));
    }

    #[test]
    fn written_then_read_back_from_disk_gives_the_same_checksum_marker_ignored() {
        let tree = Tree::new(vec![file("init.luau", "x\r\n"), file("lib/m.luau", "y")]).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("p");
        tree.write_to(&target).unwrap();
        std::fs::write(target.join(MARKER), "anything\n").unwrap();
        assert_eq!(checksum_dir(&target).unwrap(), tree.checksum());
        std::fs::write(target.join("lib").join("m.luau"), "z").unwrap();
        assert_ne!(checksum_dir(&target).unwrap(), tree.checksum());
    }

    /// Read from objects, never a checkout: an attribute asking for CRLF on
    /// checkout cannot change the bytes, so the checksum is the same on every OS.
    #[test]
    fn from_git_reads_raw_objects_below_a_path() {
        crate::skip_without_git!();
        let repo = Repo::new();
        repo.write(".gitattributes", "*.luau text eol=crlf\n");
        repo.write("plugins/hello/init.luau", "a\nb\n");
        repo.write("plugins/hello/lib/m.luau", "return {}\n");
        repo.write("README.md", "outside the plugin\n");
        let commit = repo.commit("one");
        let tree = Tree::from_git(&git(), repo.bare(), &commit, "plugins/hello").unwrap();
        let paths: Vec<_> = tree.files().iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["init.luau", "lib/m.luau"]);
        assert_eq!(tree.files()[0].bytes, b"a\nb\n");
        let expected = Tree::new(vec![file("init.luau", "a\nb\n"), file("lib/m.luau", "return {}\n")])
            .unwrap()
            .checksum();
        assert_eq!(tree.checksum(), expected);
    }

    #[test]
    fn from_git_refuses_a_symlink() {
        crate::skip_without_git!();
        let repo = Repo::new();
        repo.write("init.luau", "");
        repo.commit("one");
        repo.add_symlink_entry("link", "init.luau");
        let commit = repo.commit_index("link");
        let error = Tree::from_git(&git(), repo.bare(), &commit, "").unwrap_err();
        assert!(matches!(error, TreeError::Symlink(ref p) if p == "link"), "{error:?}");
    }

    #[cfg(unix)]
    #[test]
    fn from_dir_refuses_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("init.luau"), "").unwrap();
        std::os::unix::fs::symlink("/etc/hosts", dir.path().join("link")).unwrap();
        assert!(matches!(Tree::from_dir(dir.path()), Err(TreeError::Symlink(_))));
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p h7-profile tree::`
Expected: compile errors (`tree` module missing).

- [ ] **Step 3: Implement**

`crates/h7-profile/src/tree.rs` (above the tests):

```rust
//! Plugin trees: the files of one plugin, checked and checksummed the same
//! way whether read from git objects or from disk.
//!
//! Checksum: SHA-256 over `b"h7-tree-v1\0"`, then for each file in ascending
//! byte order of its path: the path's UTF-8 bytes, `0x00`, the size as a
//! big-endian u64, the bytes. Lowercase hex. Mode bits are ignored.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::git::{Git, GitError};

pub const MAX_FILES: usize = 1000;
pub const MAX_TOTAL_BYTES: u64 = 16 * 1024 * 1024;
/// Written by an install at the root of a plugin folder (the checksum, one
/// line). Not part of the tree; a tree may not contain it at its root.
pub const MARKER: &str = ".h7-installed";
const DOMAIN: &[u8] = b"h7-tree-v1\0";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeFile {
    /// UTF-8, `/`-separated, relative to the plugin root.
    pub path: String,
    pub bytes: Vec<u8>,
}

/// Validated files, sorted by path bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tree {
    files: Vec<TreeFile>,
}

#[derive(Debug, thiserror::Error)]
pub enum TreeError {
    #[error("{0:?} is not an allowed path in a plugin")]
    BadPath(String),
    #[error("{0:?} appears twice (paths that differ only in case clash on Windows and macOS)")]
    Duplicate(String),
    #[error("{0:?} is a symbolic link; a plugin holds regular files only")]
    Symlink(String),
    #[error("{0:?} is a git submodule; a plugin holds regular files only")]
    Submodule(String),
    #[error("{0:?} is reserved for h7")]
    Reserved(String),
    #[error("more than {MAX_FILES} files")]
    TooManyFiles,
    #[error("more than {} MiB", MAX_TOTAL_BYTES / (1024 * 1024))]
    TooLarge,
    #[error("no init.luau at the plugin's root")]
    NoInit,
    #[error("{}: {source}", .path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(transparent)]
    Git(#[from] GitError),
    #[error("unexpected output from git: {0:?}")]
    GitOutput(String),
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> TreeError + '_ {
    move |source| TreeError::Io {
        path: path.to_owned(),
        source,
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A relative, `/`-separated path that is safe to create on every platform.
pub fn validate_path(path: &str) -> Result<(), TreeError> {
    let bad = || TreeError::BadPath(path.to_owned());
    if path.is_empty() || path.contains(['\\', ':', '\0']) {
        return Err(bad());
    }
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.eq_ignore_ascii_case(".git") {
            return Err(bad());
        }
    }
    if path == MARKER {
        return Err(TreeError::Reserved(path.to_owned()));
    }
    Ok(())
}

impl Tree {
    pub fn new(mut files: Vec<TreeFile>) -> Result<Tree, TreeError> {
        if files.len() > MAX_FILES {
            return Err(TreeError::TooManyFiles);
        }
        let mut total = 0u64;
        for file in &files {
            validate_path(&file.path)?;
            total += file.bytes.len() as u64;
        }
        if total > MAX_TOTAL_BYTES {
            return Err(TreeError::TooLarge);
        }
        files.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
        let mut seen = HashSet::new();
        for file in &files {
            if !seen.insert(file.path.to_lowercase()) {
                return Err(TreeError::Duplicate(file.path.clone()));
            }
        }
        if !files.iter().any(|file| file.path == "init.luau") {
            return Err(TreeError::NoInit);
        }
        Ok(Tree { files })
    }

    pub fn files(&self) -> &[TreeFile] {
        &self.files
    }

    pub fn checksum(&self) -> String {
        let mut hash = Sha256::new();
        hash.update(DOMAIN);
        for file in &self.files {
            hash.update(file.path.as_bytes());
            hash.update([0u8]);
            hash.update((file.bytes.len() as u64).to_be_bytes());
            hash.update(&file.bytes);
        }
        hex(&hash.finalize())
    }

    /// The files under `dir`, ignoring the root [`MARKER`]. A symbolic link
    /// or a name that is not UTF-8 refuses the tree.
    pub fn from_dir(dir: &Path) -> Result<Tree, TreeError> {
        let mut files = Vec::new();
        let mut total = 0u64;
        walk(dir, "", &mut files, &mut total)?;
        Tree::new(files)
    }

    /// The tree of `commit` below `path` (`""` = the root), read from the
    /// objects of `repo`: `ls-tree` for names, modes and sizes, `cat-file`
    /// for bytes. No checkout, so no filter or line-ending conversion applies.
    pub fn from_git(git: &Git, repo: &Path, commit: &str, path: &str) -> Result<Tree, TreeError> {
        let spec = if path.is_empty() {
            commit.to_owned()
        } else {
            format!("{commit}:{path}")
        };
        let listing = git.run(Some(repo), ["ls-tree", "-r", "-l", "-z", spec.as_str()])?;
        let mut entries = Vec::new();
        let mut total = 0u64;
        for record in listing.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            let record = std::str::from_utf8(record)
                .map_err(|_| TreeError::BadPath(String::from_utf8_lossy(record).into_owned()))?;
            let (meta, name) = record
                .split_once('\t')
                .ok_or_else(|| TreeError::GitOutput(record.to_owned()))?;
            let fields: Vec<&str> = meta.split_whitespace().collect();
            let &[mode, kind, oid, size] = fields.as_slice() else {
                return Err(TreeError::GitOutput(record.to_owned()));
            };
            match (mode, kind) {
                ("100644" | "100755", "blob") => {}
                ("120000", _) => return Err(TreeError::Symlink(name.to_owned())),
                (_, "commit") => return Err(TreeError::Submodule(name.to_owned())),
                _ => return Err(TreeError::GitOutput(record.to_owned())),
            }
            validate_path(name)?;
            total += size
                .parse::<u64>()
                .map_err(|_| TreeError::GitOutput(record.to_owned()))?;
            if entries.len() >= MAX_FILES {
                return Err(TreeError::TooManyFiles);
            }
            if total > MAX_TOTAL_BYTES {
                return Err(TreeError::TooLarge);
            }
            entries.push((name.to_owned(), oid.to_owned()));
        }
        let mut files = Vec::with_capacity(entries.len());
        for (path, oid) in entries {
            let bytes = git.run(Some(repo), ["cat-file", "blob", oid.as_str()])?;
            files.push(TreeFile { path, bytes });
        }
        Tree::new(files)
    }

    /// Writes the files into `dir`, which must not exist (its parent must).
    pub fn write_to(&self, dir: &Path) -> Result<(), TreeError> {
        std::fs::create_dir(dir).map_err(io_error(dir))?;
        for file in &self.files {
            let target = file
                .path
                .split('/')
                .fold(dir.to_path_buf(), |path, part| path.join(part));
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(io_error(parent))?;
            }
            std::fs::write(&target, &file.bytes).map_err(io_error(&target))?;
        }
        Ok(())
    }
}

fn walk(dir: &Path, prefix: &str, files: &mut Vec<TreeFile>, total: &mut u64) -> Result<(), TreeError> {
    let entries = std::fs::read_dir(dir).map_err(io_error(dir))?;
    for entry in entries {
        let entry = entry.map_err(io_error(dir))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|name| TreeError::BadPath(name.to_string_lossy().into_owned()))?;
        if prefix.is_empty() && name == MARKER {
            continue;
        }
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let path = entry.path();
        let kind = entry.file_type().map_err(io_error(&path))?;
        if kind.is_symlink() {
            return Err(TreeError::Symlink(rel));
        }
        if kind.is_dir() {
            walk(&path, &rel, files, total)?;
            continue;
        }
        if files.len() >= MAX_FILES {
            return Err(TreeError::TooManyFiles);
        }
        *total += entry.metadata().map_err(io_error(&path))?.len();
        if *total > MAX_TOTAL_BYTES {
            return Err(TreeError::TooLarge);
        }
        let bytes = std::fs::read(&path).map_err(io_error(&path))?;
        files.push(TreeFile { path: rel, bytes });
    }
    Ok(())
}

/// The checksum of an installed plugin folder.
pub fn checksum_dir(dir: &Path) -> Result<String, TreeError> {
    Ok(Tree::from_dir(dir)?.checksum())
}
```

`validate_path("/abs")` and `"a/"` fail through the empty-component rule. `crates/h7-profile/src/lib.rs` gains `pub mod tree;`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p h7-profile tree::`
Expected: PASS on all three platforms (the symlink-on-disk test is Unix-only; its git twin runs everywhere).

Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
Expected: all green.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock crates/h7-profile
git commit -m "h7-profile: deterministic plugin tree checksum over git objects or a folder"
```

---

### Task 6: Registries and the index

PR 6, branch `m9-6-registries`. Versions, the index format, the list of registries, the machine-only cache (a shallow, blob-filtered, sparse clone of just the registry folder), and `h7 registry add|remove|list|update`. Also creates the default registry's folder `h7-plugins/` in this repository, empty of plugins.

**Files:**
- Create: `crates/h7-profile/src/version.rs`, `crates/h7-profile/src/index.rs`, `crates/h7-profile/src/registry.rs`, `crates/h7/src/cmd/registry.rs`, `h7-plugins/registry.toml`, `h7-plugins/README.md`
- Modify: `crates/h7-profile/src/lib.rs`, `crates/h7-profile/src/test_support.rs`, `crates/h7/src/cmd/mod.rs`, `crates/h7/src/main.rs`, `crates/h7-plugin/tests/not_shipped.rs`

**Interfaces:**
- Consumes: `Layout`, `fsutil::{write_atomic, unique_suffix, now_secs, remove_tree}`, `profile::url_ok` (Tasks 3–4); `tree::validate_path` (Task 5); `PermissionSet`, `is_plugin_name` (M4/M5).
- Produces:
  - `h7_profile::version::{Version { major, minor, patch }, h7_version() -> Version}` (`FromStr<Err = String>`, `Display`, `Ord`).
  - `h7_profile::index::{REGISTRY_FORMAT, IndexEntry { name, description, source, path, versions }, IndexVersion { version, commit, sha256, min_h7, permissions }, Index { entries, problems }, IndexError, read_index(&Path) -> Result<Index, IndexError>, validate_entry(&IndexEntry, file_stem: &str) -> Result<(), String>, validate_url(&str) -> Result<(), String>, is_hex(&str, &[usize]) -> bool, best_version(&IndexEntry, Version) -> Option<&IndexVersion>, Hit { registry, entry, latest }, search(&[(String, Index)], &str, Version) -> Vec<Hit>, Wanted { registry, name, version }, Resolved { registry, entry, version }, ResolveError, resolve(&[(String, Index)], &Wanted, Version) -> Result<Resolved, ResolveError>}`.
  - `h7_profile::registry::{DEFAULT_REGISTRY_NAME, DEFAULT_REGISTRY_URL, DEFAULT_REGISTRY_PATH, STALE_AFTER_SECS, RegistrySpec { name, url, path, branch }, RegistriesFile { registries }, Fetched { url, path, branch, commit, fetched_at }, CachedIndex { index, fetched }, RegistryError, update(&Layout, &Git, &RegistrySpec) -> Result<CachedIndex, RegistryError>, load(&Layout, &RegistrySpec) -> Result<Option<CachedIndex>, RegistryError>, add(&Layout, &Git, RegistrySpec) -> Result<CachedIndex, RegistryError>, remove(&Layout, &str) -> Result<(), RegistryError>, fetch_git(&Git) -> Git}`.
  - `test_support::{registry_repo(entries: &[IndexEntry]) -> Repo, REGISTRY_PATH}`.
  - CLI: `RegistryCommand::{Add, Remove, List, Update}`, `cmd::registry::{run, age_text}`.

- [ ] **Step 1: Write the failing tests**

`crates/h7-profile/src/version.rs` tests:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_orders_and_prints() {
        let v: Version = "1.10.2".parse().unwrap();
        assert_eq!(v, Version { major: 1, minor: 10, patch: 2 });
        assert_eq!(v.to_string(), "1.10.2");
        assert!("1.9.9".parse::<Version>().unwrap() < v);
        for bad in ["1.2", "1.2.3.4", "1.2.x", "v1.2.3", "1..3", "1.2.3-rc1", "", "+1.2.3"] {
            assert!(bad.parse::<Version>().is_err(), "{bad:?}");
        }
        assert_eq!(h7_version().to_string(), env!("CARGO_PKG_VERSION"));
    }
}
```

`crates/h7-profile/src/index.rs` tests:

```rust
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use h7_protocol::plugin::PermissionSet;

    use super::*;

    const C1: &str = "1111111111111111111111111111111111111111";
    const S1: &str = "2222222222222222222222222222222222222222222222222222222222222222";

    fn version(v: &str, min: &str) -> IndexVersion {
        IndexVersion {
            version: v.into(),
            commit: C1.into(),
            sha256: S1.into(),
            min_h7: min.into(),
            permissions: PermissionSet::default(),
        }
    }

    fn entry(name: &str, versions: Vec<IndexVersion>) -> IndexEntry {
        IndexEntry {
            name: name.into(),
            description: format!("{name} does things"),
            source: "https://example.invalid/p.git".into(),
            path: String::new(),
            versions,
        }
    }

    fn v(s: &str) -> Version {
        s.parse().unwrap()
    }

    #[test]
    fn entry_rules() {
        let good = entry("hello", vec![version("1.0.0", "0.1.0")]);
        assert_eq!(validate_entry(&good, "hello"), Ok(()));
        assert!(validate_entry(&good, "other").is_err(), "name must match the file");
        let mut e = good.clone();
        e.name = "Bad Name".into();
        assert!(validate_entry(&e, "Bad Name").is_err());
        let mut e = good.clone();
        e.source = "--upload-pack=x".into();
        assert!(validate_entry(&e, "hello").is_err());
        let mut e = good.clone();
        e.path = "../x".into();
        assert!(validate_entry(&e, "hello").is_err());
        let mut e = good.clone();
        e.versions[0].commit = "abc".into();
        assert!(validate_entry(&e, "hello").is_err(), "short commit");
        let mut e = good.clone();
        e.versions[0].sha256 = S1.to_uppercase();
        assert!(validate_entry(&e, "hello").is_err(), "uppercase hex");
        let mut e = good.clone();
        e.versions.push(version("1.0.0", "0.1.0"));
        assert!(validate_entry(&e, "hello").is_err(), "duplicate version");
        let e = entry("hello", vec![]);
        assert!(validate_entry(&e, "hello").is_err(), "no versions");
    }

    #[test]
    fn read_index_skips_a_bad_file_and_names_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("registry.toml"), "format = 1\n").unwrap();
        std::fs::create_dir(dir.path().join("plugins")).unwrap();
        let good = toml::to_string(&entry("hello", vec![version("1.0.0", "0.1.0")])).unwrap();
        std::fs::write(dir.path().join("plugins").join("hello.toml"), good).unwrap();
        std::fs::write(dir.path().join("plugins").join("broken.toml"), "name = 3\n").unwrap();
        std::fs::write(dir.path().join("plugins").join("README.md"), "ignored").unwrap();
        let index = read_index(dir.path()).unwrap();
        assert_eq!(index.entries.len(), 1);
        assert_eq!(index.entries[0].name, "hello");
        assert_eq!(index.problems.len(), 1);
        assert!(index.problems[0].contains("broken.toml"), "{:?}", index.problems);
    }

    #[test]
    fn read_index_needs_a_known_format() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(read_index(dir.path()), Err(IndexError::NotARegistry(_))));
        std::fs::write(dir.path().join("registry.toml"), "format = 2\n").unwrap();
        assert!(matches!(read_index(dir.path()), Err(IndexError::TooNew(2))));
        std::fs::write(dir.path().join("registry.toml"), "format = 1\n").unwrap();
        assert!(read_index(dir.path()).unwrap().entries.is_empty(), "no plugins/ is fine");
    }

    #[test]
    fn resolve_picks_the_newest_version_this_h7_can_run() {
        let e = entry(
            "hello",
            vec![version("1.0.0", "0.1.0"), version("1.2.0", "0.1.0"), version("2.0.0", "9.0.0")],
        );
        let indexes = vec![(
            "default".to_owned(),
            Index { entries: vec![e], problems: vec![] },
        )];
        let wanted: Wanted = "hello".parse().unwrap();
        let r = resolve(&indexes, &wanted, v("0.1.0")).unwrap();
        assert_eq!((r.registry.as_str(), r.version.version.as_str()), ("default", "1.2.0"));
        let pinned: Wanted = "default/hello@1.0.0".parse().unwrap();
        assert_eq!(resolve(&indexes, &pinned, v("0.1.0")).unwrap().version.version, "1.0.0");
        let too_new: Wanted = "hello@2.0.0".parse().unwrap();
        assert!(matches!(
            resolve(&indexes, &too_new, v("0.1.0")),
            Err(ResolveError::NeedsNewerH7 { .. })
        ));
        let none: Wanted = "hello@3.0.0".parse().unwrap();
        assert!(matches!(
            resolve(&indexes, &none, v("0.1.0")),
            Err(ResolveError::NoSuchVersion { .. })
        ));
        let missing: Wanted = "nope".parse().unwrap();
        assert!(matches!(resolve(&indexes, &missing, v("0.1.0")), Err(ResolveError::NotFound(_))));
    }

    #[test]
    fn a_name_in_two_registries_must_be_qualified() {
        let make = || Index {
            entries: vec![entry("hello", vec![version("1.0.0", "0.1.0")])],
            problems: vec![],
        };
        let indexes = vec![("a".to_owned(), make()), ("b".to_owned(), make())];
        let wanted: Wanted = "hello".parse().unwrap();
        assert!(matches!(
            resolve(&indexes, &wanted, v("0.1.0")),
            Err(ResolveError::Ambiguous { .. })
        ));
        let qualified: Wanted = "b/hello".parse().unwrap();
        assert_eq!(resolve(&indexes, &qualified, v("0.1.0")).unwrap().registry, "b");
    }

    #[test]
    fn wanted_parsing() {
        let w: Wanted = "reg/name@1.2.3".parse().unwrap();
        assert_eq!(w.registry.as_deref(), Some("reg"));
        assert_eq!(w.name, "name");
        assert_eq!(w.version, Some(v("1.2.3")));
        for bad in ["", "Name", "a/b/c", "x@1.2", "/x", "x@"] {
            assert!(bad.parse::<Wanted>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn search_matches_name_or_description_case_insensitively() {
        let mut quiet = entry("quiet", vec![version("1.0.0", "0.1.0")]);
        quiet.description = "Mutes the BELL".into();
        let indexes = vec![(
            "default".to_owned(),
            Index {
                entries: vec![entry("hello", vec![version("1.0.0", "0.1.0")]), quiet],
                problems: vec![],
            },
        )];
        let names = |q: &str| -> Vec<String> {
            search(&indexes, q, v("0.1.0")).iter().map(|h| h.entry.name.clone()).collect()
        };
        assert_eq!(names("bell"), ["quiet"]);
        assert_eq!(names("HEL"), ["hello"]);
        assert_eq!(names(""), ["hello", "quiet"]);
    }
}
```

`crates/h7-profile/src/registry.rs` tests:

```rust
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::index::{IndexEntry, IndexVersion};
    use crate::test_support::{REGISTRY_PATH, Repo, git, registry_repo};

    fn entry(name: &str) -> IndexEntry {
        IndexEntry {
            name: name.into(),
            description: "d".into(),
            source: "https://example.invalid/p.git".into(),
            path: String::new(),
            versions: vec![IndexVersion {
                version: "1.0.0".into(),
                commit: "1".repeat(40),
                sha256: "2".repeat(64),
                min_h7: "0.1.0".into(),
                permissions: Default::default(),
            }],
        }
    }

    fn spec(repo: &Repo) -> RegistrySpec {
        RegistrySpec {
            name: "local".into(),
            url: repo.url(),
            path: REGISTRY_PATH.into(),
            branch: None,
        }
    }

    fn home() -> (tempfile::TempDir, Layout) {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::at(dir.path());
        (dir, layout)
    }

    #[test]
    fn a_missing_file_means_the_default_registry_and_an_empty_list_is_kept() {
        let (_dir, layout) = home();
        let path = layout.registries_file();
        let file = RegistriesFile::load(&path).unwrap();
        assert_eq!(file.registries, vec![RegistrySpec::default_registry()]);
        assert_eq!(file.registries[0].url, "https://github.com/hkfe/h7.git");
        assert_eq!(file.registries[0].path, "h7-plugins");
        assert_eq!(file.registries[0].branch, None, "the remote's default branch");
        RegistriesFile { registries: vec![] }.save(&path).unwrap();
        assert!(RegistriesFile::load(&path).unwrap().registries.is_empty());
    }

    #[test]
    fn update_fetches_only_the_registry_folder_and_reads_offline_after() {
        crate::skip_without_git!();
        let repo = registry_repo(&[entry("hello")]);
        repo.write("src/big.rs", "fn main() {}\n");
        repo.commit("unrelated code beside the registry");
        let (_dir, layout) = home();
        let cached = update(&layout, &git(), &spec(&repo)).unwrap();
        assert_eq!(cached.index.entries.len(), 1);
        assert_eq!(cached.fetched.commit.len(), 40);
        let checkout = layout.cache_dir().join("registries").join("local").join("checkout");
        assert!(checkout.join(REGISTRY_PATH).join("registry.toml").is_file());
        assert!(!checkout.join("src").exists(), "sparse: only the registry folder");
        let other = spec_named("local", "file:///elsewhere.git");
        assert!(load(&layout, &other).unwrap().is_none(), "another URL is another registry");
    }

    fn spec_named(name: &str, url: &str) -> RegistrySpec {
        RegistrySpec {
            name: name.into(),
            url: url.into(),
            path: REGISTRY_PATH.into(),
            branch: None,
        }
    }

    #[test]
    fn load_reads_the_cache_without_the_remote() {
        crate::skip_without_git!();
        let repo = registry_repo(&[entry("hello")]);
        let (_dir, layout) = home();
        let s = spec(&repo);
        assert!(load(&layout, &s).unwrap().is_none(), "never fetched");
        update(&layout, &git(), &s).unwrap();
        drop(repo);
        let cached = load(&layout, &s).unwrap().unwrap();
        assert_eq!(cached.index.entries[0].name, "hello");
    }

    #[test]
    fn a_pinned_branch_is_fetched() {
        crate::skip_without_git!();
        let repo = registry_repo(&[entry("hello")]);
        repo.write(&format!("{REGISTRY_PATH}/plugins/extra.toml"), &toml::to_string(&entry("extra")).unwrap());
        repo.commit("extra on main");
        let (_dir, layout) = home();
        let mut s = spec(&repo);
        s.branch = Some("release".into());
        // `release` is the first commit only.
        crate::test_support::git()
            .run(Some(repo.work()), ["push", "--quiet", crate::test_support::path_str(repo.bare()), "HEAD~1:refs/heads/release"])
            .unwrap();
        assert_eq!(update(&layout, &git(), &s).unwrap().index.entries.len(), 1);
        s.branch = None;
        assert_eq!(update(&layout, &git(), &s).unwrap().index.entries.len(), 2);
    }

    #[test]
    fn a_failed_update_keeps_the_previous_cache() {
        crate::skip_without_git!();
        let repo = registry_repo(&[entry("hello")]);
        let (_dir, layout) = home();
        let s = spec(&repo);
        update(&layout, &git(), &s).unwrap();
        repo.remove(&format!("{REGISTRY_PATH}/registry.toml"));
        repo.commit("break it");
        assert!(matches!(
            update(&layout, &git(), &s),
            Err(RegistryError::Index(IndexError::NotARegistry(_)))
        ));
        assert_eq!(load(&layout, &s).unwrap().unwrap().index.entries.len(), 1);
        let dir = layout.cache_dir().join("registries").join("local");
        let names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names.len(), 2, "checkout and fetched.toml only: {names:?}");
    }

    #[test]
    fn add_fetches_first_and_records_only_on_success_remove_forgets() {
        crate::skip_without_git!();
        let repo = registry_repo(&[entry("hello")]);
        let (_dir, layout) = home();
        let bad = spec_named("broken", "file:///no/such/repo.git");
        assert!(add(&layout, &git(), bad).is_err());
        assert!(!layout.registries_file().exists(), "nothing recorded");
        add(&layout, &git(), spec(&repo)).unwrap();
        let names: Vec<_> = RegistriesFile::load(&layout.registries_file())
            .unwrap()
            .registries
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(names, ["default", "local"]);
        assert!(matches!(add(&layout, &git(), spec(&repo)), Err(RegistryError::Exists(_))));
        remove(&layout, "local").unwrap();
        assert!(!layout.cache_dir().join("registries").join("local").exists());
        assert!(matches!(remove(&layout, "local"), Err(RegistryError::NotFound(_))));
    }

    #[test]
    fn names_paths_and_urls_are_checked_before_any_fetch() {
        let (_dir, layout) = home();
        let git = Git::with_program("h7-no-such-git-program");
        let mut s = spec_named("Bad", "file:///x");
        assert!(matches!(add(&layout, &git, s.clone()), Err(RegistryError::BadName(_))));
        s.name = "ok".into();
        s.path = "../up".into();
        assert!(matches!(add(&layout, &git, s.clone()), Err(RegistryError::Invalid { .. })));
        s.path = String::new();
        s.url = "-oops".into();
        assert!(matches!(add(&layout, &git, s), Err(RegistryError::Invalid { .. })));
    }
}
```

`crates/h7/src/cmd/registry.rs` tests:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ages_read_naturally() {
        assert_eq!(age_text(30), "just now");
        assert_eq!(age_text(120), "2 minutes ago");
        assert_eq!(age_text(3 * 3600), "3 hours ago");
        assert_eq!(age_text(9 * 86400), "9 days ago");
    }
}
```

Extend `crates/h7-plugin/tests/not_shipped.rs`: add `"crates/h7-profile/src"` to the crate list, and append a second test:

```rust
/// The default registry's folder holds index files only, and no crate embeds it.
#[test]
fn the_default_registry_folder_holds_no_plugin_code() {
    let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let registry = root.join("h7-plugins");
    assert!(registry.join("registry.toml").is_file());
    let mut stack = vec![registry];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
                assert!(matches!(ext, "toml" | "md"), "{}: not an index file", path.display());
            }
        }
    }
    for crate_dir in ["crates/h7/src", "crates/h7-profile/src", "crates/h7-server/src", "crates/h7-plugin/src"] {
        for file in rust_files(&root.join(crate_dir)) {
            let text = std::fs::read_to_string(&file).unwrap();
            for line in text.lines().filter(|l| l.contains("include_str!(") || l.contains("include_bytes!(")) {
                assert!(!line.contains("h7-plugins"), "{}: embeds the registry", file.display());
            }
        }
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p h7-profile && cargo test -p h7 cmd::registry && cargo test -p h7-plugin --test not_shipped`
Expected: compile errors in `h7-profile`/`h7`; `not_shipped` fails because `h7-plugins/registry.toml` does not exist.

- [ ] **Step 3: Implement**

`h7-plugins/registry.toml`:

```toml
# The default H7 plugin registry: index files only. H7 ships no plugins and
# installs nothing from here unless a user runs `h7 plugin install`.
format = 1
```

`h7-plugins/README.md`:

````markdown
# h7-plugins: the default plugin registry

This folder is an index, not a plugin collection: each file under `plugins/`
points at a plugin that lives in its own git repository, pinned to an exact
commit and checksum. H7 never embeds this folder and installs nothing from it
unless a user runs `h7 plugin install <name>`. It holds no plugin yet.

H7 fetches only this folder (a shallow, sparse clone) when a user runs
`h7 registry update`. The repository is private: fetching needs normal git
access to it.

## Layout

```
h7-plugins/
  registry.toml          format = 1
  plugins/<name>.toml    one file per plugin; <name> is the plugin's name
```

## An entry

```toml
name = "hello"                      # ^[a-z0-9][a-z0-9_-]{0,31}$, same as the file name
description = "Says hello"
source = "https://github.com/someone/h7-hello.git"   # git URL (https, ssh, git or file)
path = ""                           # folder of the plugin inside the source repo; "" = root

[[versions]]
version = "1.0.0"                   # MAJOR.MINOR.PATCH
commit = "<full commit id>"         # exact, 40 or 64 lowercase hex characters
sha256 = "<64 lowercase hex>"       # h7 tree checksum of the plugin folder at that commit
min_h7 = "0.1.0"                    # oldest h7 that can run it
[versions.permissions]              # exactly what plugin.toml asks for at that commit
exec = ["git"]
fs_read = ["{project}"]
```

Add versions by appending `[[versions]]` tables; never edit a published one.

`h7 registry entry <name> <source> <commit> --version <v> [--path <dir>]`
fetches the commit, computes `sha256`, reads `plugin.toml` and prints a
complete entry to paste here.

## The checksum

SHA-256 over `h7-tree-v1` and a NUL byte, then for each regular file of the
plugin folder in ascending byte order of its path (UTF-8, `/`-separated,
relative to the plugin folder): the path, a NUL byte, the size as an 8-byte
big-endian number, the content. Lowercase hex. Read from git objects, so
line-ending settings cannot change it. Symlinks, submodules and a root file
named `.h7-installed` are refused.
````

`crates/h7-profile/src/version.rs` (above the tests):

```rust
//! `MAJOR.MINOR.PATCH` versions, compared numerically. No pre-releases.

use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl FromStr for Version {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let number = |part: &str| {
            (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                .then(|| part.parse::<u64>().ok())
                .flatten()
        };
        let parts: Vec<&str> = text.split('.').collect();
        if let &[major, minor, patch] = parts.as_slice()
            && let (Some(major), Some(minor), Some(patch)) = (number(major), number(minor), number(patch))
        {
            return Ok(Version { major, minor, patch });
        }
        Err(format!("{text:?} is not a MAJOR.MINOR.PATCH version"))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// This build's version (all crates share the workspace version).
pub fn h7_version() -> Version {
    env!("CARGO_PKG_VERSION").parse().unwrap_or(Version {
        major: 0,
        minor: 0,
        patch: 0,
    })
}
```

`crates/h7-profile/src/index.rs` (above the tests):

```rust
//! The index of one registry: `registry.toml` and `plugins/<name>.toml`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use h7_protocol::plugin::{PermissionSet, is_plugin_name};
use serde::{Deserialize, Serialize};

use crate::tree::validate_path;
use crate::version::Version;

pub const REGISTRY_FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexEntry {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// The plugin's git repository.
    pub source: String,
    /// Its folder inside `source`; `""` = the root.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub versions: Vec<IndexVersion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexVersion {
    pub version: String,
    pub commit: String,
    pub sha256: String,
    pub min_h7: String,
    #[serde(default)]
    pub permissions: PermissionSet,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Index {
    /// Valid entries, in file name order.
    pub entries: Vec<IndexEntry>,
    /// One line per skipped file.
    pub problems: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error("{} has no registry.toml: not an h7 registry (or the wrong --path)", .0.display())]
    NotARegistry(PathBuf),
    #[error("registry format {0} needs a newer h7 (this one reads format {REGISTRY_FORMAT})")]
    TooNew(u32),
    #[error("{}: {message}", .path.display())]
    Invalid { path: PathBuf, message: String },
    #[error("{}: {source}", .path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

#[derive(Deserialize)]
struct RegistryToml {
    format: u32,
}

pub fn is_hex(text: &str, lengths: &[usize]) -> bool {
    lengths.contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A git URL H7 will hand to git: not empty, not an option, no control characters.
pub fn validate_url(url: &str) -> Result<(), String> {
    if crate::profile::url_ok(url) {
        Ok(())
    } else {
        Err(format!("{url:?} is not a git URL H7 accepts"))
    }
}

pub fn validate_entry(entry: &IndexEntry, file_stem: &str) -> Result<(), String> {
    if !is_plugin_name(&entry.name) {
        return Err(format!("{:?} is not a valid plugin name", entry.name));
    }
    if entry.name != file_stem {
        return Err(format!("name {:?} does not match the file name", entry.name));
    }
    validate_url(&entry.source)?;
    if !entry.path.is_empty() {
        validate_path(&entry.path).map_err(|e| format!("path: {e}"))?;
    }
    if entry.versions.is_empty() {
        return Err("no versions".to_owned());
    }
    let mut seen = BTreeSet::new();
    for v in &entry.versions {
        let version: Version = v.version.parse()?;
        if !seen.insert(version) {
            return Err(format!("version {version} appears twice"));
        }
        v.min_h7.parse::<Version>().map_err(|e| format!("min_h7: {e}"))?;
        if !is_hex(&v.commit, &[40, 64]) {
            return Err(format!("{version}: commit must be a full 40 or 64 character lowercase hex id"));
        }
        if !is_hex(&v.sha256, &[64]) {
            return Err(format!("{version}: sha256 must be 64 lowercase hex characters"));
        }
    }
    Ok(())
}

fn read_entry(path: &Path) -> Result<IndexEntry, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let entry: IndexEntry = toml::from_str(&text).map_err(|e| e.to_string())?;
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
    validate_entry(&entry, stem)?;
    Ok(entry)
}

/// Reads an index folder. A bad plugin file is skipped and named in `problems`.
pub fn read_index(root: &Path) -> Result<Index, IndexError> {
    let registry = root.join("registry.toml");
    let text = match std::fs::read_to_string(&registry) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(IndexError::NotARegistry(root.to_owned()));
        }
        Err(source) => return Err(IndexError::Io { path: registry, source }),
    };
    let parsed: RegistryToml = toml::from_str(&text).map_err(|e| IndexError::Invalid {
        path: registry.clone(),
        message: e.to_string(),
    })?;
    if parsed.format > REGISTRY_FORMAT {
        return Err(IndexError::TooNew(parsed.format));
    }
    if parsed.format == 0 {
        return Err(IndexError::Invalid { path: registry, message: "format must be 1".into() });
    }
    let dir = root.join("plugins");
    let mut files: Vec<PathBuf> = match std::fs::read_dir(&dir) {
        Ok(entries) => entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "toml"))
            .collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(source) => return Err(IndexError::Io { path: dir, source }),
    };
    files.sort();
    let mut index = Index::default();
    for path in files {
        match read_entry(&path) {
            Ok(entry) => index.entries.push(entry),
            Err(message) => index
                .problems
                .push(format!("{}: {message}", path.display())),
        }
    }
    Ok(index)
}

/// The highest version whose `min_h7` this h7 meets.
pub fn best_version(entry: &IndexEntry, h7: Version) -> Option<&IndexVersion> {
    entry
        .versions
        .iter()
        .filter(|v| v.min_h7.parse::<Version>().is_ok_and(|min| min <= h7))
        .max_by_key(|v| v.version.parse::<Version>().ok())
}

pub struct Hit<'a> {
    pub registry: &'a str,
    pub entry: &'a IndexEntry,
    /// `None`: no version runs on this h7.
    pub latest: Option<&'a IndexVersion>,
}

/// Entries whose name or description contains `query`, ignoring case; by name, then registry.
pub fn search<'a>(indexes: &'a [(String, Index)], query: &str, h7: Version) -> Vec<Hit<'a>> {
    let query = query.to_lowercase();
    let mut hits: Vec<Hit<'a>> = indexes
        .iter()
        .flat_map(|(registry, index)| index.entries.iter().map(move |entry| (registry, entry)))
        .filter(|(_, entry)| {
            entry.name.to_lowercase().contains(&query)
                || entry.description.to_lowercase().contains(&query)
        })
        .map(|(registry, entry)| Hit {
            registry: registry.as_str(),
            entry,
            latest: best_version(entry, h7),
        })
        .collect();
    hits.sort_by(|a, b| (&a.entry.name, a.registry).cmp(&(&b.entry.name, b.registry)));
    hits
}

/// `[registry/]name[@version]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub registry: Option<String>,
    pub name: String,
    pub version: Option<Version>,
}

impl FromStr for Wanted {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let (rest, version) = match text.split_once('@') {
            Some((rest, version)) => (rest, Some(version.parse::<Version>()?)),
            None => (text, None),
        };
        let (registry, name) = match rest.split_once('/') {
            Some((registry, name)) => (Some(registry.to_owned()), name),
            None => (None, rest),
        };
        if registry.as_deref().is_some_and(|r| !is_plugin_name(r)) || !is_plugin_name(name) {
            return Err(format!("{text:?} is not [registry/]name[@MAJOR.MINOR.PATCH]"));
        }
        Ok(Wanted { registry, name: name.to_owned(), version })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub registry: String,
    pub entry: IndexEntry,
    pub version: IndexVersion,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ResolveError {
    #[error("no plugin named {0} in the cached registries (`h7 registry update` fetches them again)")]
    NotFound(String),
    #[error("{name} is in several registries ({}); name one: <registry>/{name}", .registries.join(", "))]
    Ambiguous { name: String, registries: Vec<String> },
    #[error("{name} has no version {version}")]
    NoSuchVersion { name: String, version: Version },
    #[error("{name} {version} needs h7 {min} or newer (this is {current})")]
    NeedsNewerH7 { name: String, version: Version, min: String, current: Version },
    #[error("no version of {name} runs on h7 {current}")]
    NoCompatible { name: String, current: Version },
}

pub fn resolve(indexes: &[(String, Index)], wanted: &Wanted, h7: Version) -> Result<Resolved, ResolveError> {
    let found: Vec<(&String, &IndexEntry)> = indexes
        .iter()
        .filter(|(registry, _)| wanted.registry.as_ref().is_none_or(|w| w == registry))
        .filter_map(|(registry, index)| {
            index.entries.iter().find(|e| e.name == wanted.name).map(|e| (registry, e))
        })
        .collect();
    let (registry, entry) = match found.as_slice() {
        [] => return Err(ResolveError::NotFound(wanted.name.clone())),
        [one] => *one,
        many => {
            return Err(ResolveError::Ambiguous {
                name: wanted.name.clone(),
                registries: many.iter().map(|(r, _)| (*r).clone()).collect(),
            });
        }
    };
    let version = match wanted.version {
        Some(want) => {
            let v = entry
                .versions
                .iter()
                .find(|v| v.version.parse::<Version>().ok() == Some(want))
                .ok_or_else(|| ResolveError::NoSuchVersion { name: entry.name.clone(), version: want })?;
            if !v.min_h7.parse::<Version>().is_ok_and(|min| min <= h7) {
                return Err(ResolveError::NeedsNewerH7 {
                    name: entry.name.clone(),
                    version: want,
                    min: v.min_h7.clone(),
                    current: h7,
                });
            }
            v
        }
        None => best_version(entry, h7)
            .ok_or_else(|| ResolveError::NoCompatible { name: entry.name.clone(), current: h7 })?,
    };
    Ok(Resolved {
        registry: registry.clone(),
        entry: entry.clone(),
        version: version.clone(),
    })
}
```

`crates/h7-profile/src/registry.rs` (above the tests):

```rust
//! Registries: which ones (`registries.toml`, shareable) and their cached
//! indexes (`<home>/cache/registries/<name>/`, machine-only).
//!
//! A registry is a git URL, an optional folder inside it and an optional
//! branch (absent: the remote's default branch). Fetching is a shallow,
//! blob-filtered clone with a sparse checkout of just that folder, so only
//! the index files are downloaded. Only `update` (and `add`) touch the network.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use h7_protocol::plugin::is_plugin_name;
use serde::{Deserialize, Serialize};

use crate::fsutil::{now_secs, remove_tree, unique_suffix, write_atomic};
use crate::git::{Git, GitError};
use crate::index::{Index, IndexError, read_index, validate_url};
use crate::layout::Layout;
use crate::tree::validate_path;

pub const DEFAULT_REGISTRY_NAME: &str = "default";
/// Private: fetching it needs the user's normal git access to `hkfe/h7`.
pub const DEFAULT_REGISTRY_URL: &str = "https://github.com/hkfe/h7.git";
pub const DEFAULT_REGISTRY_PATH: &str = "h7-plugins";
/// After this, commands that read the cache suggest `h7 registry update`.
pub const STALE_AFTER_SECS: u64 = 7 * 24 * 3600;

const REGISTRIES_HEADER: &str = "\
# Plugin registries for `h7 plugin search` and `h7 plugin install`.
# Managed by `h7 registry add|remove`; safe to edit by hand.

";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistrySpec {
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

impl RegistrySpec {
    pub fn default_registry() -> Self {
        Self {
            name: DEFAULT_REGISTRY_NAME.to_owned(),
            url: DEFAULT_REGISTRY_URL.to_owned(),
            path: DEFAULT_REGISTRY_PATH.to_owned(),
            branch: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistriesFile {
    #[serde(default, rename = "registry")]
    pub registries: Vec<RegistrySpec>,
}

#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error("{0:?} is not a valid registry name (lowercase letters, digits, - and _)")]
    BadName(String),
    #[error("a registry named {0} exists")]
    Exists(String),
    #[error("no registry named {0}")]
    NotFound(String),
    #[error("{}: {message}", .path.display())]
    Invalid { path: PathBuf, message: String },
    #[error(transparent)]
    Index(#[from] IndexError),
    #[error(transparent)]
    Git(#[from] GitError),
    #[error("{}: {source}", .path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> RegistryError + '_ {
    move |source| RegistryError::Io { path: path.to_owned(), source }
}

impl RegistriesFile {
    /// Missing: the default registry alone. Present: exactly what it lists.
    pub fn load(path: &Path) -> Result<Self, RegistryError> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|e| RegistryError::Invalid {
                path: path.to_owned(),
                message: e.to_string(),
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                registries: vec![RegistrySpec::default_registry()],
            }),
            Err(source) => Err(RegistryError::Io { path: path.to_owned(), source }),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), RegistryError> {
        let body = toml::to_string(self).map_err(|e| RegistryError::Invalid {
            path: path.to_owned(),
            message: e.to_string(),
        })?;
        write_atomic(path, format!("{REGISTRIES_HEADER}{body}").as_bytes()).map_err(io_error(path))
    }

    pub fn get(&self, name: &str) -> Option<&RegistrySpec> {
        self.registries.iter().find(|r| r.name == name)
    }
}

/// What was fetched, kept beside the checkout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fetched {
    pub url: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub branch: Option<String>,
    pub commit: String,
    /// Unix seconds.
    pub fetched_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedIndex {
    pub index: Index,
    pub fetched: Fetched,
}

impl CachedIndex {
    pub fn is_stale(&self, now: u64) -> bool {
        now.saturating_sub(self.fetched.fetched_at) > STALE_AFTER_SECS
    }
}

/// Git for registry and plugin-source fetches: only these transports.
pub fn fetch_git(git: &Git) -> Git {
    git.clone().env("GIT_ALLOW_PROTOCOL", "file:git:ssh:https")
}

fn cache_of(layout: &Layout, name: &str) -> PathBuf {
    layout.cache_dir().join("registries").join(name)
}

fn index_root(checkout: &Path, path: &str) -> PathBuf {
    path.split('/')
        .filter(|part| !part.is_empty())
        .fold(checkout.to_path_buf(), |dir, part| dir.join(part))
}

fn check(spec: &RegistrySpec, file: &Path) -> Result<(), RegistryError> {
    if !is_plugin_name(&spec.name) {
        return Err(RegistryError::BadName(spec.name.clone()));
    }
    let invalid = |message: String| RegistryError::Invalid { path: file.to_owned(), message };
    validate_url(&spec.url).map_err(invalid)?;
    if !spec.path.is_empty() {
        validate_path(&spec.path).map_err(|e| invalid(format!("path: {e}")))?;
    }
    if let Some(branch) = &spec.branch
        && (branch.is_empty() || branch.starts_with('-') || branch.chars().any(char::is_control))
    {
        return Err(invalid(format!("{branch:?} is not a branch name")));
    }
    Ok(())
}

/// Shallow, blob-filtered clone; sparse to `spec.path`; checked out without
/// line-ending conversion. Returns the commit.
fn fetch_into(git: &Git, spec: &RegistrySpec, dir: &Path) -> Result<String, RegistryError> {
    let mut args: Vec<OsString> = ["-c", "core.autocrlf=false", "clone", "--quiet", "--depth", "1", "--filter=blob:none", "--no-checkout"]
        .map(OsString::from)
        .into();
    if !spec.path.is_empty() {
        args.push("--sparse".into());
    }
    if let Some(branch) = &spec.branch {
        args.push("--branch".into());
        args.push(branch.into());
    }
    args.push("--".into());
    args.push(spec.url.clone().into());
    args.push(dir.as_os_str().to_owned());
    git.run_visible(None, &args)?;
    if !spec.path.is_empty() {
        git.run(Some(dir), ["sparse-checkout", "set", "--", spec.path.as_str()])?;
    }
    git.run(Some(dir), ["-c", "core.autocrlf=false", "checkout", "--quiet"])?;
    Ok(git.run_text(Some(dir), ["rev-parse", "HEAD"])?)
}

/// Fetches `spec` again. The new checkout is made beside the old one and
/// swapped in only once it reads as a registry; on failure the old cache stays.
pub fn update(layout: &Layout, git: &Git, spec: &RegistrySpec) -> Result<CachedIndex, RegistryError> {
    check(spec, &layout.registries_file())?;
    let git = fetch_git(git);
    let dir = cache_of(layout, &spec.name);
    std::fs::create_dir_all(&dir).map_err(io_error(&dir))?;
    let fresh = dir.join(format!("checkout.new-{}", unique_suffix()));
    let fetched = fetch_into(&git, spec, &fresh)
        .and_then(|commit| Ok((commit, read_index(&index_root(&fresh, &spec.path))?)));
    let (commit, index) = match fetched {
        Ok(done) => done,
        Err(error) => {
            let _ = remove_tree(&fresh);
            return Err(error);
        }
    };
    let checkout = dir.join("checkout");
    remove_tree(&checkout).map_err(io_error(&checkout))?;
    std::fs::rename(&fresh, &checkout).map_err(io_error(&checkout))?;
    let fetched = Fetched {
        url: spec.url.clone(),
        path: spec.path.clone(),
        branch: spec.branch.clone(),
        commit,
        fetched_at: now_secs(),
    };
    let record = dir.join("fetched.toml");
    let text = toml::to_string(&fetched).map_err(|e| RegistryError::Invalid {
        path: record.clone(),
        message: e.to_string(),
    })?;
    write_atomic(&record, text.as_bytes()).map_err(io_error(&record))?;
    Ok(CachedIndex { index, fetched })
}

/// The cached index of `spec`, or `None` if it was never fetched (or was
/// fetched for another URL, folder or branch). Never touches the network.
pub fn load(layout: &Layout, spec: &RegistrySpec) -> Result<Option<CachedIndex>, RegistryError> {
    let dir = cache_of(layout, &spec.name);
    let record = dir.join("fetched.toml");
    let fetched: Fetched = match std::fs::read_to_string(&record) {
        Ok(text) => toml::from_str(&text).map_err(|e| RegistryError::Invalid {
            path: record.clone(),
            message: e.to_string(),
        })?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(RegistryError::Io { path: record, source }),
    };
    if fetched.url != spec.url || fetched.path != spec.path || fetched.branch != spec.branch {
        return Ok(None);
    }
    let index = read_index(&index_root(&dir.join("checkout"), &spec.path))?;
    Ok(Some(CachedIndex { index, fetched }))
}

/// Fetches `spec`, then records it. Nothing is recorded if the fetch fails.
pub fn add(layout: &Layout, git: &Git, spec: RegistrySpec) -> Result<CachedIndex, RegistryError> {
    let file_path = layout.registries_file();
    check(&spec, &file_path)?;
    let mut file = RegistriesFile::load(&file_path)?;
    if file.get(&spec.name).is_some() {
        return Err(RegistryError::Exists(spec.name));
    }
    let cached = update(layout, git, &spec)?;
    file.registries.push(spec);
    file.save(&file_path)?;
    Ok(cached)
}

/// Forgets a registry and its cache. Installed plugins keep their lock entries.
pub fn remove(layout: &Layout, name: &str) -> Result<(), RegistryError> {
    let file_path = layout.registries_file();
    let mut file = RegistriesFile::load(&file_path)?;
    let Some(at) = file.registries.iter().position(|r| r.name == name) else {
        return Err(RegistryError::NotFound(name.to_owned()));
    };
    file.registries.remove(at);
    file.save(&file_path)?;
    let dir = cache_of(layout, name);
    remove_tree(&dir).map_err(io_error(&dir))
}
```

`crates/h7-profile/src/lib.rs` gains `pub mod index; pub mod registry; pub mod version;`.

Add to `crates/h7-profile/src/test_support.rs`:

```rust
/// The folder test registries keep their index in, like the default registry.
pub const REGISTRY_PATH: &str = "h7-plugins";

/// A registry repository: `h7-plugins/registry.toml` and one file per entry,
/// committed and pushed.
pub fn registry_repo(entries: &[crate::index::IndexEntry]) -> Repo {
    let repo = Repo::new();
    repo.write(&format!("{REGISTRY_PATH}/registry.toml"), "format = 1\n");
    for entry in entries {
        repo.write(
            &format!("{REGISTRY_PATH}/plugins/{}.toml", entry.name),
            &toml::to_string(entry).unwrap(),
        );
    }
    repo.commit("registry");
    repo
}
```

`crates/h7/src/cmd/registry.rs` (above the tests):

```rust
//! `h7 registry`: the git repositories of plugin index files.

use std::process::ExitCode;

use h7_profile::git::Git;
use h7_profile::layout::Layout;
use h7_profile::registry::{self, RegistriesFile, RegistrySpec};

use crate::render::printable;

#[derive(Debug, clap::Subcommand)]
pub enum RegistryCommand {
    /// Add a registry (a git URL, optionally a folder and a branch) and fetch its index.
    Add {
        name: String,
        url: String,
        /// Folder of the index inside the repository.
        #[arg(long, default_value = "")]
        path: String,
        /// Branch to fetch; the remote's default branch when omitted.
        #[arg(long)]
        branch: Option<String>,
    },
    /// Remove a registry and its cached index (installed plugins stay).
    Remove { name: String },
    /// List registries and when each index was fetched.
    List,
    /// Fetch the index of one registry, or of every registry.
    Update { name: Option<String> },
}

pub fn age_text(secs: u64) -> String {
    match secs {
        0..60 => "just now".to_owned(),
        60..3600 => format!("{} minutes ago", secs / 60),
        3600..86400 => format!("{} hours ago", secs / 3600),
        _ => format!("{} days ago", secs / 86400),
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn report(name: &str, cached: &registry::CachedIndex) {
    println!(
        "{}: {} plugins at {}",
        printable(name),
        cached.index.entries.len(),
        &cached.fetched.commit[..cached.fetched.commit.len().min(12)]
    );
    for problem in &cached.index.problems {
        eprintln!("  skipped {}", printable(problem));
    }
}

pub fn run(command: RegistryCommand) -> anyhow::Result<ExitCode> {
    let layout = Layout::current();
    let git = Git::from_env();
    match command {
        RegistryCommand::Add { name, url, path, branch } => {
            let spec = RegistrySpec { name: name.clone(), url, path, branch };
            let cached = registry::add(&layout, &git, spec)?;
            report(&name, &cached);
        }
        RegistryCommand::Remove { name } => {
            registry::remove(&layout, &name)?;
            println!("removed registry {}", printable(&name));
        }
        RegistryCommand::List => {
            let file = RegistriesFile::load(&layout.registries_file())?;
            if file.registries.is_empty() {
                println!("no registries (`h7 registry add <name> <url>` adds one)");
            }
            for spec in &file.registries {
                let mut line = format!("{}  {}", printable(&spec.name), printable(&spec.url));
                if !spec.path.is_empty() {
                    line.push_str(&format!("  path {}", printable(&spec.path)));
                }
                if let Some(branch) = &spec.branch {
                    line.push_str(&format!("  branch {}", printable(branch)));
                }
                match registry::load(&layout, spec) {
                    Ok(Some(cached)) => line.push_str(&format!(
                        "  fetched {} ({} plugins)",
                        age_text(now().saturating_sub(cached.fetched.fetched_at)),
                        cached.index.entries.len()
                    )),
                    Ok(None) => line.push_str("  never fetched"),
                    Err(error) => line.push_str(&format!("  cache unreadable: {error}")),
                }
                println!("{line}");
            }
        }
        RegistryCommand::Update { name } => {
            let file = RegistriesFile::load(&layout.registries_file())?;
            let specs: Vec<&RegistrySpec> = match &name {
                Some(name) => vec![file.get(name).ok_or_else(|| registry::RegistryError::NotFound(name.clone()))?],
                None => file.registries.iter().collect(),
            };
            let mut failed = false;
            for spec in specs {
                match registry::update(&layout, &git, spec) {
                    Ok(cached) => report(&spec.name, &cached),
                    Err(error) => {
                        failed = true;
                        eprintln!("h7: {}: {}", printable(&spec.name), printable(&error.to_string()));
                    }
                }
            }
            if failed {
                return Ok(ExitCode::FAILURE);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}
```

`crates/h7/src/cmd/mod.rs`: `pub mod registry;`. `crates/h7/src/main.rs`: `use cmd::registry::RegistryCommand;`, variant

```rust
    /// Manage plugin registries (git repositories of plugin index files).
    #[command(subcommand)]
    Registry(RegistryCommand),
```

and arm `Some(Command::Registry(command)) => cmd::registry::run(command),`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p h7-profile && cargo test -p h7 cmd::registry && cargo test -p h7 cli_definition_is_valid && cargo test -p h7-plugin --test not_shipped`
Expected: PASS. (`git` prints "filtering not recognized by server, ignoring" for `file://` remotes without `uploadpack.allowFilter`; that is git's own notice and expected.)

Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
Expected: all green.

- [ ] **Step 5: Commit**

```bash
git add h7-plugins crates/h7-profile crates/h7/src crates/h7-plugin/tests/not_shipped.rs
git commit -m "Registries: index format, sparse cached fetch, h7 registry add/remove/list/update; empty h7-plugins index"
```

---

### Task 7: The lockfile and the installer

PR 7, branch `m9-7-installer`. Library only: fetch a pinned commit into the machine-only source cache, read its tree from objects, verify the checksum and that `plugin.toml` asks exactly what the index says, place it under `plugins/` with its marker, record it in `plugins.lock`, refresh the `.gitignore` block. The CLI arrives in Task 8.

**Files:**
- Create: `crates/h7-profile/src/lock.rs`, `crates/h7-profile/src/install.rs`
- Modify: `crates/h7-profile/Cargo.toml` (`fs4.workspace = true`), `crates/h7-profile/src/lib.rs`, `crates/h7-profile/src/test_support.rs`

**Interfaces:**
- Consumes: `Layout`, `write_gitignore`, `ProfileError`, `fsutil::*` (Task 3); `Tree`, `TreeError`, `MARKER`, `hex` (Task 5); `Resolved`, `IndexEntry`, `IndexVersion`, `validate_url`, `is_hex`, `fetch_git`, `registry_repo` (Task 6); `PermissionSet::{normalized, describe}` (M5).
- Produces:
  - `h7_profile::lock::{LOCK_FORMAT, Lockfile { format, plugins }, Locked { version, registry, source, path, commit, sha256 }, LockError, LockDiff { added, changed, removed }, diff(&Lockfile, &Lockfile) -> LockDiff}`; `Lockfile::{load(&Path), save(&self, &Path)}`; `Locked::from_resolved(&Resolved) -> Locked`.
  - `h7_profile::install::{ReadPermissions, Installer, Placed { name, dir, version, permissions }, InstallError, fetch_tree(&Layout, &Git, url, path, commit) -> Result<Tree, InstallError>, source_cache(&Layout, url) -> PathBuf}`; `Installer::new(&Layout, &Git, ReadPermissions) -> Installer`, `Installer::install(&self, &Resolved) -> Result<Placed, InstallError>`; internal `place`, `save_lock`, `InstallLock`.
  - `test_support::{plugin_repo(path, init, manifest) -> (Repo, String), entry_for(name, &Repo, path, version, commit, PermissionSet) -> IndexEntry, fake_permissions(&Path) -> Result<PermissionSet, String>}`.

- [ ] **Step 1: Write the failing tests**

Add to `crates/h7-profile/src/test_support.rs`:

```rust
/// A plugin source repository with one plugin in folder `path` (`""` = the
/// root): `init.luau` and, if given, `plugin.toml`. Returns the repo and commit.
pub fn plugin_repo(path: &str, init: &str, manifest: Option<&str>) -> (Repo, String) {
    let repo = Repo::new();
    let at = |name: &str| if path.is_empty() { name.to_owned() } else { format!("{path}/{name}") };
    repo.write(&at("init.luau"), init);
    if let Some(manifest) = manifest {
        repo.write(&at("plugin.toml"), manifest);
    }
    repo.write("README.md", "not part of the plugin when path is set\n");
    let commit = repo.commit("plugin");
    (repo, commit)
}

/// An index entry for the plugin at `commit:path`, its checksum computed from git objects.
pub fn entry_for(
    name: &str,
    repo: &Repo,
    path: &str,
    version: &str,
    commit: &str,
    permissions: h7_protocol::plugin::PermissionSet,
) -> crate::index::IndexEntry {
    let tree = crate::tree::Tree::from_git(&git(), repo.bare(), commit, path).unwrap();
    crate::index::IndexEntry {
        name: name.into(),
        description: format!("{name} for tests"),
        source: repo.url(),
        path: path.into(),
        versions: vec![crate::index::IndexVersion {
            version: version.into(),
            commit: commit.into(),
            sha256: tree.checksum(),
            min_h7: "0.1.0".into(),
            permissions,
        }],
    }
}

/// Stands in for `h7_plugin::permissions::read_manifest` (which this crate
/// must not link): a `plugin.toml` containing `exec = ["git"]` asks to run
/// git; any other or none asks for nothing; one containing `broken` fails.
pub fn fake_permissions(dir: &Path) -> Result<h7_protocol::plugin::PermissionSet, String> {
    match std::fs::read_to_string(dir.join("plugin.toml")) {
        Ok(text) if text.contains("broken") => Err("plugin.toml: broken".into()),
        Ok(text) if text.contains("exec = [\"git\"]") => Ok(h7_protocol::plugin::PermissionSet {
            exec: vec!["git".into()],
            ..Default::default()
        }),
        _ => Ok(Default::default()),
    }
}
```

`crates/h7-profile/src/lock.rs` tests:

```rust
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn locked(commit: char) -> Locked {
        Locked {
            version: "1.0.0".into(),
            registry: "default".into(),
            source: "https://example.invalid/p.git".into(),
            path: String::new(),
            commit: commit.to_string().repeat(40),
            sha256: "2".repeat(64),
        }
    }

    #[test]
    fn missing_is_empty_and_save_round_trips_with_a_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plugins.lock");
        assert_eq!(Lockfile::load(&path).unwrap(), Lockfile::default());
        let mut lock = Lockfile::default();
        lock.plugins.insert("hello".into(), locked('1'));
        lock.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# Written by h7."), "{text}");
        assert!(text.contains("[plugins.hello]"), "{text}");
        assert!(!text.contains("path ="), "an empty path is omitted: {text}");
        assert_eq!(Lockfile::load(&path).unwrap(), lock);
    }

    #[test]
    fn a_newer_format_or_garbage_is_an_error_not_an_empty_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plugins.lock");
        std::fs::write(&path, "format = 2\n").unwrap();
        assert!(matches!(Lockfile::load(&path), Err(LockError::TooNew { format: 2, .. })));
        std::fs::write(&path, "not toml [").unwrap();
        assert!(matches!(Lockfile::load(&path), Err(LockError::Invalid { .. })));
    }

    #[test]
    fn diff_names_added_changed_removed() {
        let mut old = Lockfile::default();
        old.plugins.insert("a".into(), locked('1'));
        old.plugins.insert("b".into(), locked('1'));
        let mut new = Lockfile::default();
        new.plugins.insert("b".into(), locked('3'));
        new.plugins.insert("c".into(), locked('1'));
        assert_eq!(
            diff(&old, &new),
            LockDiff { added: vec!["c".into()], changed: vec!["b".into()], removed: vec!["a".into()] }
        );
        assert!(diff(&new, &new).is_empty());
    }
}
```

`crates/h7-profile/src/install.rs` tests:

```rust
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use h7_protocol::plugin::PermissionSet;

    use super::*;
    use crate::index::{IndexEntry, Resolved};
    use crate::profile::{GITIGNORE_BEGIN, init};
    use crate::test_support::{entry_for, fake_permissions, git, plugin_repo};
    use crate::tree::checksum_dir;

    fn home() -> (tempfile::TempDir, Layout) {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::at(dir.path());
        (dir, layout)
    }

    fn resolved(entry: IndexEntry) -> Resolved {
        Resolved {
            registry: "local".into(),
            version: entry.versions[0].clone(),
            entry,
        }
    }

    fn git_perms() -> PermissionSet {
        PermissionSet { exec: vec!["git".into()], ..Default::default() }
    }

    #[test]
    fn installs_a_verified_tree_records_it_and_ignores_it_in_the_profile() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        init(&layout, &git()).unwrap();
        let (repo, commit) = plugin_repo("plugins/hello", "return 1\n", Some("[permissions]\nexec = [\"git\"]\n"));
        let entry = entry_for("hello", &repo, "plugins/hello", "1.0.0", &commit, git_perms());
        let installer = Installer::new(&layout, &git(), &fake_permissions);

        let placed = installer.install(&resolved(entry.clone())).unwrap();

        assert_eq!(placed.dir, layout.plugins_dir().join("hello"));
        assert_eq!(placed.permissions, git_perms());
        assert_eq!(std::fs::read_to_string(placed.dir.join("init.luau")).unwrap(), "return 1\n");
        assert!(!placed.dir.join("README.md").exists(), "only the plugin folder");
        let marker = std::fs::read_to_string(placed.dir.join(MARKER)).unwrap();
        assert_eq!(marker.trim(), entry.versions[0].sha256);
        assert_eq!(checksum_dir(&placed.dir).unwrap(), entry.versions[0].sha256);
        let lock = Lockfile::load(&layout.lock_file()).unwrap();
        let l = &lock.plugins["hello"];
        assert_eq!((l.commit.as_str(), l.registry.as_str(), l.path.as_str()), (commit.as_str(), "local", "plugins/hello"));
        let ignore = std::fs::read_to_string(layout.profile_dir().join(".gitignore")).unwrap();
        assert!(ignore.contains(&format!("{GITIGNORE_BEGIN}\n/plugins/hello/\n")), "{ignore}");
        // Installing it again is an update's job.
        assert!(matches!(installer.install(&resolved(entry)), Err(InstallError::Exists(_))));
    }

    #[test]
    fn a_checksum_mismatch_installs_nothing() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (repo, commit) = plugin_repo("", "return 1\n", None);
        let mut entry = entry_for("hello", &repo, "", "1.0.0", &commit, PermissionSet::default());
        entry.versions[0].sha256 = "0".repeat(64);
        let error = Installer::new(&layout, &git(), &fake_permissions)
            .install(&resolved(entry))
            .unwrap_err();
        assert!(matches!(error, InstallError::Checksum { .. }), "{error:?}");
        let left: Vec<_> = std::fs::read_dir(layout.plugins_dir())
            .map(|d| d.collect::<Vec<_>>())
            .unwrap_or_default();
        assert!(left.is_empty(), "no folder, no staging left: {left:?}");
        assert!(Lockfile::load(&layout.lock_file()).unwrap().plugins.is_empty());
    }

    #[test]
    fn permissions_must_match_the_index() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (repo, commit) = plugin_repo("", "return 1\n", Some("[permissions]\nexec = [\"git\"]\n"));
        // The index hides the exec grant.
        let entry = entry_for("hello", &repo, "", "1.0.0", &commit, PermissionSet::default());
        let error = Installer::new(&layout, &git(), &fake_permissions)
            .install(&resolved(entry))
            .unwrap_err();
        let InstallError::Permissions { manifest, .. } = &error else { panic!("{error:?}") };
        assert_eq!(manifest, &["run git"]);
        assert!(!layout.plugins_dir().join("hello").exists());
    }

    #[test]
    fn a_broken_manifest_or_a_local_plugin_of_the_same_name_is_refused() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (repo, commit) = plugin_repo("", "return 1\n", Some("broken"));
        let entry = entry_for("hello", &repo, "", "1.0.0", &commit, PermissionSet::default());
        let installer = Installer::new(&layout, &git(), &fake_permissions);
        assert!(matches!(installer.install(&resolved(entry.clone())), Err(InstallError::Manifest { .. })));
        std::fs::create_dir_all(layout.plugins_dir().join("hello")).unwrap();
        assert!(matches!(installer.install(&resolved(entry)), Err(InstallError::LocalPlugin(_))));
    }

    #[test]
    fn a_commit_fetched_once_installs_again_offline() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (repo, commit) = plugin_repo("", "return 1\n", None);
        let entry = entry_for("hello", &repo, "", "1.0.0", &commit, PermissionSet::default());
        let installer = Installer::new(&layout, &git(), &fake_permissions);
        installer.install(&resolved(entry.clone())).unwrap();
        std::fs::remove_dir_all(layout.plugins_dir().join("hello")).unwrap();
        std::fs::remove_file(layout.lock_file()).unwrap();
        drop(repo); // the remote is gone
        installer.install(&resolved(entry)).unwrap();
        assert!(layout.plugins_dir().join("hello").join("init.luau").is_file());
    }

    #[test]
    fn a_missing_commit_and_a_bad_url_are_clear_errors() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (repo, _) = plugin_repo("", "return 1\n", None);
        let missing = "3".repeat(40);
        let error = fetch_tree(&layout, &git(), &repo.url(), "", &missing).unwrap_err();
        assert!(matches!(error, InstallError::NoCommit { .. }), "{error:?}");
        let error = fetch_tree(&layout, &git(), "--upload-pack=x", "", &missing).unwrap_err();
        assert!(matches!(error, InstallError::BadSource(_)), "{error:?}");
        let error = fetch_tree(&layout, &git(), &repo.url(), "", "HEAD").unwrap_err();
        assert!(matches!(error, InstallError::BadSource(_)), "{error:?}");
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p h7-profile lock:: install::`
Expected: compile errors (`lock`, `install` modules missing).

- [ ] **Step 3: Implement**

`crates/h7-profile/Cargo.toml`, `[dependencies]`: `fs4.workspace = true`.

`crates/h7-profile/src/lock.rs` (above the tests):

```rust
//! `plugins.lock`: exactly which tree of which plugin is installed, shareable.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fsutil::write_atomic;
use crate::index::Resolved;

pub const LOCK_FORMAT: u32 = 1;
const LOCK_HEADER: &str = "\
# Written by h7. `h7 plugin sync` installs exactly these trees on another
# machine; commit it with the profile. Do not edit by hand.

";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lockfile {
    pub format: u32,
    #[serde(default)]
    pub plugins: BTreeMap<String, Locked>,
}

impl Default for Lockfile {
    fn default() -> Self {
        Self { format: LOCK_FORMAT, plugins: BTreeMap::new() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Locked {
    pub version: String,
    /// The registry it was installed from (by name); updates look there.
    pub registry: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub commit: String,
    pub sha256: String,
}

impl Locked {
    pub fn from_resolved(resolved: &Resolved) -> Self {
        Self {
            version: resolved.version.version.clone(),
            registry: resolved.registry.clone(),
            source: resolved.entry.source.clone(),
            path: resolved.entry.path.clone(),
            commit: resolved.version.commit.clone(),
            sha256: resolved.version.sha256.clone(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("{}: {message}; fix it or restore it from git", .path.display())]
    Invalid { path: PathBuf, message: String },
    #[error("{} has format {format}; this h7 reads format {LOCK_FORMAT}: update h7", .path.display())]
    TooNew { path: PathBuf, format: u32 },
    #[error("{}: {source}", .path.display())]
    Io { path: PathBuf, source: std::io::Error },
}

impl Lockfile {
    /// Missing: empty. Unreadable or a newer format: an error (never silently empty).
    pub fn load(path: &Path) -> Result<Self, LockError> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => return Err(LockError::Io { path: path.to_owned(), source }),
        };
        let lock: Lockfile = toml::from_str(&text).map_err(|e| LockError::Invalid {
            path: path.to_owned(),
            message: e.to_string(),
        })?;
        if lock.format > LOCK_FORMAT {
            return Err(LockError::TooNew { path: path.to_owned(), format: lock.format });
        }
        Ok(lock)
    }

    pub fn save(&self, path: &Path) -> Result<(), LockError> {
        let body = toml::to_string(self).map_err(|e| LockError::Invalid {
            path: path.to_owned(),
            message: e.to_string(),
        })?;
        write_atomic(path, format!("{LOCK_HEADER}{body}").as_bytes())
            .map_err(|source| LockError::Io { path: path.to_owned(), source })
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LockDiff {
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
}

impl LockDiff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.changed.is_empty() && self.removed.is_empty()
    }
}

pub fn diff(old: &Lockfile, new: &Lockfile) -> LockDiff {
    let mut diff = LockDiff::default();
    for (name, locked) in &new.plugins {
        match old.plugins.get(name) {
            None => diff.added.push(name.clone()),
            Some(before) if before != locked => diff.changed.push(name.clone()),
            Some(_) => {}
        }
    }
    diff.removed = old
        .plugins
        .keys()
        .filter(|name| !new.plugins.contains_key(*name))
        .cloned()
        .collect();
    diff
}
```

`crates/h7-profile/src/install.rs` (above the tests):

```rust
//! Fetching a pinned plugin tree, verifying it, placing it under `plugins/`.
//!
//! Sources are fetched by exact commit into bare repositories under
//! `<home>/cache/sources/` (machine-only), so a commit fetched once installs
//! again offline. Trees are read from objects, verified against the expected
//! checksum, written to a dot-folder (which plugin discovery skips), checked
//! against the expected permissions, then renamed into place.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use h7_protocol::plugin::PermissionSet;
use sha2::{Digest, Sha256};

use crate::fsutil::{remove_tree, unique_suffix};
use crate::git::{Git, GitError};
use crate::index::{Resolved, is_hex, validate_url};
use crate::layout::Layout;
use crate::lock::{LockError, Locked, Lockfile};
use crate::profile::{ProfileError, write_gitignore};
use crate::registry::fetch_git;
use crate::tree::{MARKER, Tree, TreeError, hex, validate_path};

/// Reads the permissions a plugin folder asks for (`plugin.toml`); the binary
/// passes `h7_plugin::permissions::read_manifest`.
pub type ReadPermissions<'a> = &'a dyn Fn(&Path) -> Result<PermissionSet, String>;

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("{0} is already installed; `h7 plugin update {0}` changes it")]
    Exists(String),
    #[error("plugins/{0} exists and was not installed from a registry; move it away first")]
    LocalPlugin(String),
    #[error("{0} was not installed from a registry (it is not in plugins.lock)")]
    NotInstalled(String),
    #[error("plugins/{0} was changed by hand; --force replaces it")]
    Modified(String),
    #[error("{name}: checksum mismatch: expected {expected}, fetched tree is {actual}; nothing installed")]
    Checksum { name: String, expected: String, actual: String },
    #[error(
        "{name}: plugin.toml asks to [{}] but the index says [{}]; nothing installed",
        .manifest.join("; "),
        .index.join("; ")
    )]
    Permissions { name: String, index: Vec<String>, manifest: Vec<String> },
    #[error("{name}: {message}")]
    Manifest { name: String, message: String },
    #[error("{0}")]
    BadSource(String),
    #[error("commit {commit} is not in {url}")]
    NoCommit { url: String, commit: String },
    #[error(transparent)]
    Tree(#[from] TreeError),
    #[error(transparent)]
    Git(#[from] GitError),
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error(transparent)]
    Profile(#[from] ProfileError),
    #[error("{}: {source}", .path.display())]
    Io { path: PathBuf, source: std::io::Error },
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> InstallError + '_ {
    move |source| InstallError::Io { path: path.to_owned(), source }
}

/// The bare repository caching fetches from `url`.
pub fn source_cache(layout: &Layout, url: &str) -> PathBuf {
    let digest = hex(&Sha256::digest(url.as_bytes()));
    layout.cache_dir().join("sources").join(format!("{}.git", &digest[..16]))
}

/// The tree of `commit` below `path` in the repository at `url`. Fetches the
/// commit into the source cache unless it is there already.
pub fn fetch_tree(layout: &Layout, git: &Git, url: &str, path: &str, commit: &str) -> Result<Tree, InstallError> {
    validate_url(url).map_err(InstallError::BadSource)?;
    if !is_hex(commit, &[40, 64]) {
        return Err(InstallError::BadSource(format!("{commit:?} is not a full commit id")));
    }
    if !path.is_empty() {
        validate_path(path)?;
    }
    let git = fetch_git(git);
    let repo = source_cache(layout, url);
    if !repo.join("HEAD").is_file() {
        let parent = repo.parent().unwrap_or(layout.home());
        std::fs::create_dir_all(parent).map_err(io_error(parent))?;
        git.run(None, [OsStr::new("init"), OsStr::new("--quiet"), OsStr::new("--bare"), repo.as_os_str()])?;
    }
    let wanted = format!("{commit}^{{commit}}");
    let have = || git.run(Some(&repo), ["cat-file", "-e", wanted.as_str()]).is_ok();
    if !have() {
        let shallow = git.run_visible(Some(&repo), ["fetch", "--quiet", "--no-tags", "--depth=1", url, commit]);
        if shallow.is_err() || !have() {
            // A server that refuses a fetch by commit id: fetch every branch
            // and tag (the whole history), then look again.
            let mut args = vec!["fetch", "--quiet", "--no-tags"];
            if repo.join("shallow").exists() {
                args.push("--unshallow");
            }
            args.extend([url, "+refs/heads/*:refs/h7/heads/*", "+refs/tags/*:refs/h7/tags/*"]);
            git.run_visible(Some(&repo), &args)?;
        }
        if !have() {
            return Err(InstallError::NoCommit { url: url.to_owned(), commit: commit.to_owned() });
        }
        // A ref keeps the pinned commit from ever being pruned.
        let pin = format!("refs/h7/pinned/{commit}");
        git.run(Some(&repo), ["update-ref", pin.as_str(), commit])?;
    }
    Ok(Tree::from_git(&git, &repo, commit, path)?)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub name: String,
    pub dir: PathBuf,
    pub version: String,
    /// What its `plugin.toml` asks for, normalised.
    pub permissions: PermissionSet,
}

/// Held while plugins are installed, updated, removed or synced.
struct InstallLock {
    _file: std::fs::File,
}

impl InstallLock {
    fn acquire(layout: &Layout) -> Result<Self, InstallError> {
        use fs4::fs_std::FileExt;
        let path = layout.install_lock_file();
        std::fs::create_dir_all(layout.home()).map_err(io_error(layout.home()))?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(io_error(&path))?;
        file.lock_exclusive().map_err(io_error(&path))?;
        Ok(Self { _file: file })
    }
}

pub struct Installer<'a> {
    layout: &'a Layout,
    git: Git,
    read_permissions: ReadPermissions<'a>,
}

impl<'a> Installer<'a> {
    pub fn new(layout: &'a Layout, git: &Git, read_permissions: ReadPermissions<'a>) -> Self {
        Self { layout, git: git.clone(), read_permissions }
    }

    /// Installs `resolved`. The caller then asks the server to load it, which
    /// asks the user to approve its permissions (M5).
    pub fn install(&self, resolved: &Resolved) -> Result<Placed, InstallError> {
        let _lock = InstallLock::acquire(self.layout)?;
        let name = resolved.entry.name.clone();
        let mut lock = Lockfile::load(&self.layout.lock_file())?;
        if self.layout.plugins_dir().join(&name).exists() {
            return Err(if lock.plugins.contains_key(&name) {
                InstallError::Exists(name)
            } else {
                InstallError::LocalPlugin(name)
            });
        }
        let locked = Locked::from_resolved(resolved);
        let placed = self.place(&name, &locked, Some(&resolved.version.permissions), false)?;
        lock.plugins.insert(name, locked);
        self.save_lock(&lock)?;
        Ok(placed)
    }

    /// Fetches and verifies `locked`, then puts it at `plugins/<name>`
    /// (replacing what is there when `replace`). `expected` permissions, when
    /// given, must equal what the tree's `plugin.toml` asks for.
    fn place(&self, name: &str, locked: &Locked, expected: Option<&PermissionSet>, replace: bool) -> Result<Placed, InstallError> {
        let tree = fetch_tree(self.layout, &self.git, &locked.source, &locked.path, &locked.commit)?;
        let actual = tree.checksum();
        if actual != locked.sha256 {
            return Err(InstallError::Checksum {
                name: name.to_owned(),
                expected: locked.sha256.clone(),
                actual,
            });
        }
        let plugins = self.layout.plugins_dir();
        std::fs::create_dir_all(&plugins).map_err(io_error(&plugins))?;
        // A dot-folder: plugin discovery skips it while it is incomplete.
        let staging = plugins.join(format!(".{name}.staging-{}", unique_suffix()));
        let staged = (|| {
            tree.write_to(&staging)?;
            let permissions = (self.read_permissions)(&staging)
                .map_err(|message| InstallError::Manifest { name: name.to_owned(), message })?
                .normalized();
            if let Some(expected) = expected {
                let expected = expected.clone().normalized();
                if expected != permissions {
                    return Err(InstallError::Permissions {
                        name: name.to_owned(),
                        index: expected.describe(),
                        manifest: permissions.describe(),
                    });
                }
            }
            let marker = staging.join(MARKER);
            std::fs::write(&marker, format!("{actual}\n")).map_err(io_error(&marker))?;
            Ok(permissions)
        })();
        let permissions = match staged {
            Ok(permissions) => permissions,
            Err(error) => {
                let _ = remove_tree(&staging);
                return Err(error);
            }
        };
        let target = plugins.join(name);
        if replace && target.exists() {
            let old = plugins.join(format!(".{name}.old-{}", unique_suffix()));
            std::fs::rename(&target, &old).map_err(io_error(&target))?;
            if let Err(source) = std::fs::rename(&staging, &target) {
                let _ = std::fs::rename(&old, &target);
                let _ = remove_tree(&staging);
                return Err(InstallError::Io { path: target, source });
            }
            let _ = remove_tree(&old);
        } else if let Err(source) = std::fs::rename(&staging, &target) {
            let _ = remove_tree(&staging);
            return Err(InstallError::Io { path: target, source });
        }
        Ok(Placed {
            name: name.to_owned(),
            dir: target,
            version: locked.version.clone(),
            permissions,
        })
    }

    /// Saves the lock and, in a profile, the `.gitignore` block it implies.
    fn save_lock(&self, lock: &Lockfile) -> Result<(), InstallError> {
        lock.save(&self.layout.lock_file())?;
        if self.layout.profile_in_use() {
            let names: Vec<&str> = lock.plugins.keys().map(String::as_str).collect();
            write_gitignore(&self.layout.profile_dir(), &names)?;
        }
        Ok(())
    }
}
```

The lock is blocking: a second `h7` waits for the first to finish (installs take seconds).

`crates/h7-profile/src/lib.rs` gains `pub mod install; pub mod lock;`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p h7-profile lock:: install::`
Expected: PASS.

Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
Expected: all green.

- [ ] **Step 5: Commit**

```bash
git add Cargo.lock crates/h7-profile
git commit -m "Installer: fetch a pinned commit, verify checksum and permissions, place and lock"
```

---

### Task 8: `h7 plugin search`, `h7 plugin install`, `h7 registry entry`

PR 8, branch `m9-8-plugin-install`. The user-facing install: resolve in the cached index, install through the library, then ask the server to load the plugin, which leaves it `needs_approval` until the user approves on this machine (M5's prompt, or `h7 plugin approve`). Also the helper registry maintainers need to write an index entry.

**Files:**
- Create: `crates/h7/src/cmd/install.rs`
- Modify: `crates/h7/src/cmd/plugin.rs`, `crates/h7/src/cmd/registry.rs`, `crates/h7/src/cmd/mod.rs`

**Interfaces:**
- Consumes: `Installer`, `Placed`, `fetch_tree`, `Lockfile` (Task 7); `registry::{RegistriesFile, load, CachedIndex}`, `index::{search, resolve, Wanted, Hit, IndexEntry, IndexVersion, validate_entry}`, `version::h7_version` (Task 6); `h7_plugin::permissions::read_manifest` (M5); `PLUGIN_ENABLE`, `PluginNameParams`, `PluginInfo`, `PluginState` (M4/M5); `cmd::plugin::{approve, call}` made `pub(crate)`.
- Produces: `cmd::install::{read_permissions, cached_indexes, search, install, activate, Activate, search_text}`; `PluginCommand::{Search { query }, Install { plugin }}`; `RegistryCommand::Entry { .. }`.

- [ ] **Step 1: Write the failing tests**

`crates/h7/src/cmd/install.rs` tests (pure text, no server):

```rust
#[cfg(test)]
mod tests {
    use h7_profile::index::{Hit, IndexEntry, IndexVersion};
    use h7_profile::lock::{Locked, Lockfile};
    use h7_protocol::plugin::PermissionSet;

    use super::*;

    fn entry(name: &str, exec: &[&str]) -> IndexEntry {
        IndexEntry {
            name: name.into(),
            description: format!("{name} does things"),
            source: "https://example.invalid/p.git".into(),
            path: String::new(),
            versions: vec![IndexVersion {
                version: "1.2.0".into(),
                commit: "1".repeat(40),
                sha256: "2".repeat(64),
                min_h7: "0.1.0".into(),
                permissions: PermissionSet {
                    exec: exec.iter().map(|s| (*s).to_owned()).collect(),
                    ..Default::default()
                },
            }],
        }
    }

    #[test]
    fn search_text_shows_permissions_and_installed_versions() {
        let git = entry("git-status", &["git"]);
        let hello = entry("hello", &[]);
        let hits = vec![
            Hit { registry: "default", entry: &git, latest: git.versions.first() },
            Hit { registry: "default", entry: &hello, latest: None },
        ];
        let mut lock = Lockfile::default();
        lock.plugins.insert(
            "git-status".into(),
            Locked {
                version: "1.0.0".into(),
                registry: "default".into(),
                source: git.source.clone(),
                path: String::new(),
                commit: "1".repeat(40),
                sha256: "2".repeat(64),
            },
        );
        assert_eq!(
            search_text(&hits, &lock),
            "default/git-status  1.2.0  git-status does things  [installed 1.0.0]\n    \
             asks to: run git\n\
             default/hello  (needs a newer h7)  hello does things\n"
        );
    }

    #[test]
    fn search_text_for_no_hits() {
        assert_eq!(search_text(&[], &Lockfile::default()), "no plugin matches\n");
    }

    #[test]
    fn a_plugin_without_permissions_asks_for_nothing() {
        let hello = entry("hello", &[]);
        let hits = vec![Hit { registry: "r", entry: &hello, latest: hello.versions.first() }];
        assert_eq!(
            search_text(&hits, &Lockfile::default()),
            "r/hello  1.2.0  hello does things\n    asks for nothing\n"
        );
    }
}
```

The install path end to end (fetch, verify, server load, approval) is proven by Task 11's e2e test; Task 8 adds a first e2e test in `crates/h7/tests/profiles.rs` so this PR is tested on its own:

```rust
#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Profiles and registries end to end: the real `h7` binary, local bare git
//! repositories as registries, plugin sources and profile remotes. No network.

use std::path::Path;
use std::process::{Command, Output, Stdio};

use h7_profile::index::IndexEntry;
use h7_profile::test_support::{Repo, entry_for, git_envs, have_git, plugin_repo, registry_repo};
use h7_protocol::plugin::PermissionSet;

/// The binary under `home`, with isolated git and no terminal.
fn h7(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_h7"));
    command
        .env("H7_HOME", home)
        .env_remove("H7_SERVER_EXE")
        .env_remove("H7_GIT")
        .stdin(Stdio::null());
    for (key, value) in git_envs() {
        command.env(key, value);
    }
    command
}

struct ServerGuard<'a>(&'a Path);

impl Drop for ServerGuard<'_> {
    fn drop(&mut self) {
        let _ = h7(self.0).args(["server", "stop"]).output();
    }
}

fn run(home: &Path, args: &[&str]) -> Output {
    h7(home).args(args).output().unwrap()
}

fn text(output: &Output) -> String {
    format!(
        "status {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn ok(home: &Path, args: &[&str]) -> String {
    let output = run(home, args);
    assert!(output.status.success(), "h7 {args:?}\n{}", text(&output));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

const INIT: &str = "h7.command({ name = \"hello\", description = \"says hello\" }, function(_, ctx) ctx.notice(\"hello\") end)\n";
const MANIFEST: &str = "[plugin]\ndescription = \"Says hello\"\n\n[permissions]\nexec = [\"git\"]\n";

/// A plugin source and a registry listing it.
fn fixtures() -> (Repo, Repo, IndexEntry) {
    let (source, commit) = plugin_repo("", INIT, Some(MANIFEST));
    let perms = PermissionSet { exec: vec!["git".into()], ..Default::default() };
    let entry = entry_for("hello", &source, "", "1.0.0", &commit, perms);
    let registry = registry_repo(std::slice::from_ref(&entry));
    (source, registry, entry)
}

#[test]
fn install_from_a_local_registry_then_approve() {
    if !have_git() {
        eprintln!("skipped: git is not installed");
        return;
    }
    let (_source, registry, _entry) = fixtures();
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let _server = ServerGuard(home);

    ok(home, &["registry", "remove", "default"]);
    ok(home, &["registry", "add", "local", &registry.url(), "--path", "h7-plugins"]);
    let found = ok(home, &["plugin", "search", "hello"]);
    assert!(found.contains("local/hello  1.0.0"), "{found}");
    assert!(found.contains("asks to: run git"), "{found}");

    let installed = ok(home, &["plugin", "install", "hello"]);
    assert!(installed.contains("installed hello 1.0.0"), "{installed}");
    assert!(installed.contains("h7 plugin approve hello"), "{installed}");
    let list = ok(home, &["plugin", "list"]);
    assert!(list.contains("needs_approval"), "{list}");

    ok(home, &["plugin", "approve", "hello", "--yes"]);
    let list = ok(home, &["plugin", "list"]);
    assert!(list.lines().any(|l| l.starts_with("hello") && l.contains("loaded")), "{list}");
    assert!(home.join("plugins").join("hello").join(".h7-installed").is_file());
    let lock = std::fs::read_to_string(home.join("plugins.lock")).unwrap();
    assert!(lock.contains("[plugins.hello]"), "{lock}");
}

#[test]
fn a_tampered_index_installs_nothing() {
    if !have_git() {
        eprintln!("skipped: git is not installed");
        return;
    }
    let (_source, _registry, mut entry) = fixtures();
    entry.versions[0].sha256 = "0".repeat(64);
    let registry = registry_repo(&[entry]);
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    ok(home, &["registry", "remove", "default"]);
    ok(home, &["registry", "add", "local", &registry.url(), "--path", "h7-plugins"]);
    let output = run(home, &["plugin", "install", "hello"]);
    assert!(!output.status.success(), "{}", text(&output));
    assert!(text(&output).contains("checksum mismatch"), "{}", text(&output));
    assert!(!home.join("plugins").join("hello").exists());
}

#[test]
fn registry_entry_prints_a_valid_entry() {
    if !have_git() {
        eprintln!("skipped: git is not installed");
        return;
    }
    let (source, _registry, entry) = fixtures();
    let home = tempfile::tempdir().unwrap();
    let commit = entry.versions[0].commit.clone();
    let printed = ok(
        home.path(),
        &["registry", "entry", "hello", &source.url(), &commit, "--version", "1.0.0"],
    );
    let parsed: IndexEntry = toml::from_str(&printed).unwrap();
    assert_eq!(parsed.versions[0].sha256, entry.versions[0].sha256);
    assert_eq!(parsed.versions[0].permissions, entry.versions[0].permissions);
    assert_eq!(parsed.description, "Says hello", "from plugin.toml");
}
```

The tests parse TOML with `toml`, which becomes a dependency of `h7` in Step 3 (already a workspace dependency).

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p h7 cmd::install && cargo test -p h7 --test profiles`
Expected: compile errors / unknown subcommands.

- [ ] **Step 3: Implement**

In `crates/h7/src/cmd/plugin.rs`: make `call` and `approve` `pub(crate)`; add the variants

```rust
    /// Search the cached registry indexes by name and description.
    Search { query: String },
    /// Install a plugin from a registry: [registry/]name[@version].
    Install { plugin: String },
```

and, as the first statement of `run`, dispatch the commands that do not start with a server connection:

```rust
    let command = match command {
        PluginCommand::Search { query } => return super::install::search(&query),
        PluginCommand::Install { plugin } => return super::install::install(&plugin),
        other => other,
    };
```

`crates/h7/src/cmd/install.rs` (above the tests):

```rust
//! `h7 plugin search|install|update|remove|sync`: the registry side of plugins.
//! Files first (h7-profile), then the running server is asked to load them;
//! a plugin that asks for permissions waits for the user's approval on this machine.

use std::io::IsTerminal;
use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use h7_client::ClientError;
use h7_profile::git::Git;
use h7_profile::index::{Hit, Index, Wanted, resolve, search as search_index};
use h7_profile::install::{Installer, Placed};
use h7_profile::layout::Layout;
use h7_profile::lock::Lockfile;
use h7_profile::registry::{self, RegistriesFile};
use h7_profile::version::h7_version;
use h7_protocol::methods::{capability, method};
use h7_protocol::plugin::{
    PermissionSet, PluginInfo, PluginListResult, PluginNameParams, PluginReloadParams, PluginState,
};
use h7_protocol::rpc::code;

use crate::render::printable;

/// `plugin.toml`'s permissions through the plugin host's own reader.
pub fn read_permissions(dir: &Path) -> Result<PermissionSet, String> {
    h7_plugin::permissions::read_manifest(dir).map(|m| m.map(|m| m.permissions).unwrap_or_default())
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Every configured registry's cached index, by registry name. Notes on
/// stderr for one never fetched, one older than a week, and skipped entries.
/// Never fetches.
pub fn cached_indexes(layout: &Layout) -> anyhow::Result<Vec<(String, Index)>> {
    let file = RegistriesFile::load(&layout.registries_file())?;
    let mut out = Vec::new();
    for spec in &file.registries {
        match registry::load(layout, spec)? {
            None => eprintln!(
                "note: registry {} has not been fetched; `h7 registry update {}` fetches it",
                printable(&spec.name),
                printable(&spec.name)
            ),
            Some(cached) => {
                if cached.is_stale(now()) {
                    eprintln!(
                        "note: the index of {} is over a week old; `h7 registry update` fetches it again",
                        printable(&spec.name)
                    );
                }
                for problem in &cached.index.problems {
                    eprintln!("note: skipped {}", printable(problem));
                }
                out.push((spec.name.clone(), cached.index));
            }
        }
    }
    Ok(out)
}

pub fn search_text(hits: &[Hit<'_>], lock: &Lockfile) -> String {
    if hits.is_empty() {
        return "no plugin matches\n".to_owned();
    }
    let mut text = String::new();
    for hit in hits {
        let version = hit
            .latest
            .map_or("(needs a newer h7)".to_owned(), |v| v.version.clone());
        let mut line = format!(
            "{}/{}  {}  {}",
            printable(hit.registry),
            printable(&hit.entry.name),
            printable(&version),
            printable(&hit.entry.description)
        );
        if let Some(installed) = lock.plugins.get(&hit.entry.name) {
            line.push_str(&format!("  [installed {}]", printable(&installed.version)));
        }
        text.push_str(&line);
        text.push('\n');
        if let Some(latest) = hit.latest {
            let asks = latest.permissions.describe();
            if asks.is_empty() {
                text.push_str("    asks for nothing\n");
            } else {
                let asks: Vec<String> = asks.iter().map(|l| printable(l)).collect();
                text.push_str(&format!("    asks to: {}\n", asks.join("; ")));
            }
        }
    }
    text
}

pub fn search(query: &str) -> anyhow::Result<ExitCode> {
    let layout = Layout::current();
    let indexes = cached_indexes(&layout)?;
    let lock = Lockfile::load(&layout.lock_file())?;
    print!("{}", search_text(&search_index(&indexes, query, h7_version()), &lock));
    Ok(ExitCode::SUCCESS)
}

pub fn install(plugin: &str) -> anyhow::Result<ExitCode> {
    let layout = Layout::current();
    let wanted: Wanted = plugin.parse().map_err(anyhow::Error::msg)?;
    let indexes = cached_indexes(&layout)?;
    let resolved = resolve(&indexes, &wanted, h7_version())?;
    println!(
        "installing {}/{} {} from {} at {}",
        printable(&resolved.registry),
        printable(&resolved.entry.name),
        printable(&resolved.version.version),
        printable(&resolved.entry.source),
        &resolved.version.commit[..12]
    );
    let git = Git::from_env();
    let placed = Installer::new(&layout, &git, &read_permissions).install(&resolved)?;
    println!(
        "installed {} {} in {}",
        printable(&placed.name),
        printable(&placed.version),
        placed.dir.display()
    );
    activate(&[placed], Activate::Enable)?;
    Ok(ExitCode::SUCCESS)
}

/// How the server should pick up a changed plugin folder.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Activate {
    /// A new folder: `plugin.enable` (also clears an old "disabled").
    Enable,
    /// A replaced folder: `plugin.reload { name }` (keeps a plugin the user disabled off).
    Reload,
}

/// Asks the server to load each placed plugin; a plugin that asks for
/// permissions waits for approval: the M5 prompt on a terminal, otherwise a
/// hint. The files stay in place whatever the server says.
pub fn activate(placed: &[Placed], how: Activate) -> anyhow::Result<()> {
    if placed.is_empty() {
        return Ok(());
    }
    super::runtime()?.block_on(async {
        let client = super::connect(true).await.context("cannot reach the H7 server")?;
        if !client.has_capability(capability::PLUGINS) {
            eprintln!("note: the server runs without plugins; they load when plugins are on");
            return Ok(());
        }
        for plugin in placed {
            let name = plugin.name.clone();
            let info: Option<PluginInfo> = match how {
                Activate::Enable => {
                    super::plugin::call(&client, method::PLUGIN_ENABLE, PluginNameParams { name: name.clone() }, Some(&name)).await?
                }
                Activate::Reload => {
                    let list: Option<PluginListResult> = super::plugin::call(
                        &client,
                        method::PLUGIN_RELOAD,
                        PluginReloadParams { name: Some(name.clone()) },
                        Some(&name),
                    )
                    .await?;
                    list.and_then(|l| l.plugins.into_iter().find(|i| i.name == name))
                }
            };
            let Some(info) = info else { continue };
            match info.state {
                PluginState::Loaded => println!("loaded {}", printable(&name)),
                PluginState::Disabled => println!("{} is disabled (`h7 plugin enable {}`)", printable(&name), printable(&name)),
                PluginState::NeedsApproval if std::io::stdin().is_terminal() => {
                    let _ = super::plugin::approve(&client, &name, false).await?;
                }
                PluginState::NeedsApproval => println!(
                    "{} asks for permissions on this machine: `h7 plugin approve {}`",
                    printable(&name),
                    printable(&name)
                ),
                PluginState::Failed => eprintln!(
                    "h7: {}: {}",
                    printable(&name),
                    printable(info.detail.as_deref().unwrap_or("failed to load"))
                ),
                PluginState::Unknown => {}
            }
        }
        Ok(())
    })
}

/// For removals: the server drops a plugin whose folder is gone.
pub fn forget_in_server(names: &[String]) -> anyhow::Result<()> {
    if names.is_empty() {
        return Ok(());
    }
    super::runtime()?.block_on(async {
        let client = super::connect(true).await.context("cannot reach the H7 server")?;
        if !client.has_capability(capability::PLUGINS) {
            return Ok(());
        }
        for name in names {
            let params = PluginReloadParams { name: Some(name.clone()) };
            match client.request::<_, PluginListResult>(method::PLUGIN_RELOAD, params).await {
                Ok(_) => {}
                Err(ClientError::Rpc(e)) if e.code == code::PLUGIN_NOT_FOUND => {}
                Err(other) => return Err(other.into()),
            }
        }
        Ok(())
    })
}
```

`plugin.reload` answers a `PluginListResult { plugins }` (as `cmd/plugin.rs`'s `Reload` arm reads it); `plugin.enable` answers a `PluginInfo`.

`crates/h7/src/cmd/mod.rs`: `pub mod install;`.

`h7 registry entry` in `crates/h7/src/cmd/registry.rs`, a new variant:

```rust
    /// Print an index entry for a plugin at a commit (for registry maintainers).
    Entry {
        name: String,
        /// The plugin's git repository.
        source: String,
        /// Full commit id.
        commit: String,
        #[arg(long)]
        version: String,
        /// Folder of the plugin inside the repository.
        #[arg(long, default_value = "")]
        path: String,
        #[arg(long, default_value = env!("CARGO_PKG_VERSION"))]
        min_h7: String,
        /// Defaults to plugin.toml's [plugin] description.
        #[arg(long)]
        description: Option<String>,
    },
```

and its arm:

```rust
        RegistryCommand::Entry { name, source, commit, version, path, min_h7, description } => {
            let tree = h7_profile::install::fetch_tree(&layout, &git, &source, &path, &commit)?;
            let staging = tempfile_dir(&layout)?;
            let dir = staging.join(&name);
            tree.write_to(&dir)?;
            let manifest = h7_plugin::permissions::read_manifest(&dir).map_err(anyhow::Error::msg)?;
            let _ = h7_profile::fsutil::remove_tree(&staging);
            let entry = h7_profile::index::IndexEntry {
                description: description
                    .or_else(|| manifest.as_ref().and_then(|m| m.description.clone()))
                    .unwrap_or_default(),
                name: name.clone(),
                source,
                path,
                versions: vec![h7_profile::index::IndexVersion {
                    version,
                    commit,
                    sha256: tree.checksum(),
                    min_h7,
                    permissions: manifest.map(|m| m.permissions).unwrap_or_default(),
                }],
            };
            h7_profile::index::validate_entry(&entry, &name).map_err(anyhow::Error::msg)?;
            print!("{}", toml::to_string(&entry)?);
        }
```

with, in the same file:

```rust
/// A scratch folder in the machine-only cache.
fn tempfile_dir(layout: &Layout) -> anyhow::Result<std::path::PathBuf> {
    let dir = layout.cache_dir().join(format!(
        "entry-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis())
    ));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}
```

Add `toml.workspace = true` to `crates/h7/Cargo.toml` `[dependencies]` (for `toml::to_string`).

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p h7 cmd::install && cargo test -p h7 --test profiles && cargo test -p h7 cli_definition_is_valid`
Expected: PASS.

Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
Expected: all green.

- [ ] **Step 5: Commit**

```bash
git add Cargo.lock crates/h7
git commit -m "h7 plugin search and install from registries; h7 registry entry"
```

---

### Task 9: `h7 plugin update` and `h7 plugin remove`

PR 9, branch `m9-9-update-remove`.

**Files:**
- Modify: `crates/h7-profile/src/install.rs`, `crates/h7/src/cmd/install.rs`, `crates/h7/src/cmd/plugin.rs`, `crates/h7/tests/profiles.rs`

**Interfaces:**
- Consumes: `Installer::{place, save_lock}`, `InstallLock`, `Lockfile`, `Locked::from_resolved` (Task 7); `checksum_dir` (Task 5); `activate`, `Activate`, `forget_in_server`, `cached_indexes`, `read_permissions` (Task 8); `PLUGIN_APPROVE`, `PluginApproveParams`, `paths::plugin_data_dir` (M5).
- Produces: `UpdateOutcome::{UpToDate { version }, Updated { from, placed, permissions_changed }}`, `Installer::update(&self, name: &str, resolved: &Resolved, force: bool) -> Result<UpdateOutcome, InstallError>`, `Installer::remove(&self, name: &str) -> Result<Locked, InstallError>`; `cmd::install::{update, remove}`; `PluginCommand::{Update { plugin, force }, Remove { name }}`.

- [ ] **Step 1: Write the failing tests**

Append to the `tests` module of `crates/h7-profile/src/install.rs`:

```rust
    use crate::test_support::Repo;

    /// Version 1.0.0 then 1.1.0 of `hello` in one source repo; 1.1.0 asks to run git.
    fn two_versions() -> (Repo, IndexEntry) {
        let repo = Repo::new();
        repo.write("init.luau", "return 1\n");
        let c1 = repo.commit("1.0.0");
        repo.write("init.luau", "return 2\n");
        repo.write("plugin.toml", "[permissions]\nexec = [\"git\"]\n");
        let c2 = repo.commit("1.1.0");
        let mut entry = entry_for("hello", &repo, "", "1.0.0", &c1, PermissionSet::default());
        let newer = entry_for("hello", &repo, "", "1.1.0", &c2, git_perms());
        entry.versions.push(newer.versions[0].clone());
        (repo, entry)
    }

    fn at(entry: &IndexEntry, version: usize) -> Resolved {
        Resolved { registry: "local".into(), entry: entry.clone(), version: entry.versions[version].clone() }
    }

    #[test]
    fn update_replaces_the_tree_and_reports_new_permissions() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (_repo, entry) = two_versions();
        let installer = Installer::new(&layout, &git(), &fake_permissions);
        installer.install(&at(&entry, 0)).unwrap();
        assert_eq!(
            installer.update("hello", &at(&entry, 0), false).unwrap(),
            UpdateOutcome::UpToDate { version: "1.0.0".into() }
        );
        let UpdateOutcome::Updated { from, placed, permissions_changed } =
            installer.update("hello", &at(&entry, 1), false).unwrap()
        else {
            panic!("not updated");
        };
        assert_eq!((from.as_str(), placed.version.as_str()), ("1.0.0", "1.1.0"));
        assert!(permissions_changed);
        assert_eq!(std::fs::read_to_string(placed.dir.join("init.luau")).unwrap(), "return 2\n");
        assert_eq!(Lockfile::load(&layout.lock_file()).unwrap().plugins["hello"].version, "1.1.0");
        let names: Vec<String> = std::fs::read_dir(layout.plugins_dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, ["hello"], "no staging or old folder left");
        // Downgrade to a pinned version works the same way.
        assert!(matches!(installer.update("hello", &at(&entry, 0), false), Ok(UpdateOutcome::Updated { .. })));
    }

    #[test]
    fn update_refuses_a_hand_edited_plugin_without_force() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (_repo, entry) = two_versions();
        let installer = Installer::new(&layout, &git(), &fake_permissions);
        installer.install(&at(&entry, 0)).unwrap();
        std::fs::write(layout.plugins_dir().join("hello").join("init.luau"), "edited").unwrap();
        assert!(matches!(installer.update("hello", &at(&entry, 1), false), Err(InstallError::Modified(_))));
        assert!(matches!(installer.update("hello", &at(&entry, 1), true), Ok(UpdateOutcome::Updated { .. })));
    }

    #[test]
    fn remove_deletes_the_folder_and_the_lock_entry_only_for_installed_plugins() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (_repo, entry) = two_versions();
        let installer = Installer::new(&layout, &git(), &fake_permissions);
        assert!(matches!(installer.update("hello", &at(&entry, 0), false), Err(InstallError::NotInstalled(_))));
        installer.install(&at(&entry, 0)).unwrap();
        let removed = installer.remove("hello").unwrap();
        assert_eq!(removed.version, "1.0.0");
        assert!(!layout.plugins_dir().join("hello").exists());
        assert!(Lockfile::load(&layout.lock_file()).unwrap().plugins.is_empty());
        std::fs::create_dir_all(layout.plugins_dir().join("mine")).unwrap();
        assert!(matches!(installer.remove("mine"), Err(InstallError::NotInstalled(_))));
        assert!(layout.plugins_dir().join("mine").exists(), "the user's own plugin is never touched");
    }
```

Append to `crates/h7/tests/profiles.rs`:

```rust
#[test]
fn update_asks_again_for_new_permissions_and_remove_forgets_the_approval() {
    if !have_git() {
        eprintln!("skipped: git is not installed");
        return;
    }
    let source = Repo::new();
    source.write("init.luau", INIT);
    let c1 = source.commit("1.0.0");
    source.write("plugin.toml", MANIFEST);
    let c2 = source.commit("1.1.0");
    let mut entry = entry_for("hello", &source, "", "1.0.0", &c1, PermissionSet::default());
    let perms = PermissionSet { exec: vec!["git".into()], ..Default::default() };
    let newer = entry_for("hello", &source, "", "1.1.0", &c2, perms);
    let v1_only = registry_repo(std::slice::from_ref(&entry));
    entry.versions.push(newer.versions[0].clone());

    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let _server = ServerGuard(home);
    ok(home, &["registry", "remove", "default"]);
    ok(home, &["registry", "add", "local", &v1_only.url(), "--path", "h7-plugins"]);
    ok(home, &["plugin", "install", "hello"]);
    assert!(ok(home, &["plugin", "list"]).contains("loaded"), "1.0.0 asks for nothing");

    // The registry gains 1.1.0; nothing changes until the user fetches and updates.
    v1_only.write("h7-plugins/plugins/hello.toml", &toml::to_string(&entry).unwrap());
    v1_only.commit("1.1.0");
    assert!(ok(home, &["plugin", "update"]).contains("up to date"));
    ok(home, &["registry", "update"]);
    let updated = ok(home, &["plugin", "update"]);
    assert!(updated.contains("hello: 1.0.0 -> 1.1.0"), "{updated}");
    assert!(updated.contains("now asks to: run git"), "{updated}");
    assert!(ok(home, &["plugin", "list"]).contains("needs_approval"));
    ok(home, &["plugin", "approve", "hello", "--yes"]);

    let removed = ok(home, &["plugin", "remove", "hello"]);
    assert!(removed.contains("removed hello"), "{removed}");
    assert!(!home.join("plugins").join("hello").exists());
    let approvals = std::fs::read_to_string(home.join("plugins.json")).unwrap();
    assert!(!approvals.contains("\"hello\":"), "approval forgotten: {approvals}");
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p h7-profile install:: && cargo test -p h7 --test profiles update_asks_again`
Expected: compile errors (`update`, `remove`, `UpdateOutcome` missing; unknown subcommands).

- [ ] **Step 3: Implement**

In `crates/h7-profile/src/install.rs` add `checksum_dir` to the `crate::tree` import, and:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    UpToDate { version: String },
    Updated {
        from: String,
        placed: Placed,
        /// The new `plugin.toml` asks for something else: the server will ask again.
        permissions_changed: bool,
    },
}

impl Installer<'_> {
    /// Moves installed plugin `name` to `resolved` (newer or older). A folder
    /// edited by hand (checksum differs from the lock) is refused unless `force`.
    pub fn update(&self, name: &str, resolved: &Resolved, force: bool) -> Result<UpdateOutcome, InstallError> {
        let _lock = InstallLock::acquire(self.layout)?;
        let mut lock = Lockfile::load(&self.layout.lock_file())?;
        let Some(current) = lock.plugins.get(name).cloned() else {
            return Err(InstallError::NotInstalled(name.to_owned()));
        };
        let next = Locked::from_resolved(resolved);
        let dir = self.layout.plugins_dir().join(name);
        let present = dir.exists();
        let same_tree = next.commit == current.commit && next.sha256 == current.sha256;
        if same_tree && present {
            return Ok(UpdateOutcome::UpToDate { version: current.version });
        }
        if present && !force && checksum_dir(&dir).ok().as_deref() != Some(current.sha256.as_str()) {
            return Err(InstallError::Modified(name.to_owned()));
        }
        let before = present
            .then(|| (self.read_permissions)(&dir).ok().map(PermissionSet::normalized))
            .flatten();
        let placed = self.place(name, &next, Some(&resolved.version.permissions), present)?;
        let permissions_changed = before.as_ref() != Some(&placed.permissions);
        lock.plugins.insert(name.to_owned(), next);
        self.save_lock(&lock)?;
        Ok(UpdateOutcome::Updated { from: current.version, placed, permissions_changed })
    }

    /// Removes an installed plugin's folder and lock entry. A plugin that is
    /// not in the lock is the user's own and is never touched.
    pub fn remove(&self, name: &str) -> Result<Locked, InstallError> {
        let _lock = InstallLock::acquire(self.layout)?;
        let mut lock = Lockfile::load(&self.layout.lock_file())?;
        let Some(locked) = lock.plugins.remove(name) else {
            return Err(InstallError::NotInstalled(name.to_owned()));
        };
        let dir = self.layout.plugins_dir().join(name);
        remove_tree(&dir).map_err(io_error(&dir))?;
        self.save_lock(&lock)?;
        Ok(locked)
    }
}
```

`permissions_changed` for a plugin that had no `plugin.toml` and still has none: `before` is `Some(empty)`, `placed.permissions` is empty: unchanged. For a missing folder `before` is `None`: reported as changed (the user is asked anyway).

In `crates/h7/src/cmd/plugin.rs` add the variants and dispatch them like Task 8's:

```rust
    /// Update installed plugins from the cached indexes (all, or one; name@version pins a version).
    Update {
        plugin: Option<String>,
        /// Replace a plugin folder that was edited by hand.
        #[arg(long)]
        force: bool,
    },
    /// Remove a plugin installed from a registry (its data in plugin-data/ stays).
    Remove { name: String },
```

```rust
        PluginCommand::Update { plugin, force } => return super::install::update(plugin.as_deref(), force),
        PluginCommand::Remove { name } => return super::install::remove(&name),
```

In `crates/h7/src/cmd/install.rs`:

```rust
use h7_profile::install::UpdateOutcome;
use h7_protocol::plugin::PluginApproveParams;

pub fn update(plugin: Option<&str>, force: bool) -> anyhow::Result<ExitCode> {
    let layout = Layout::current();
    let lock = Lockfile::load(&layout.lock_file())?;
    let targets: Vec<Wanted> = match plugin {
        Some(text) => {
            let wanted: Wanted = text.parse().map_err(anyhow::Error::msg)?;
            if !lock.plugins.contains_key(&wanted.name) {
                anyhow::bail!("{} was not installed from a registry", wanted.name);
            }
            vec![wanted]
        }
        None => lock
            .plugins
            .keys()
            .map(|name| Wanted { registry: None, name: name.clone(), version: None })
            .collect(),
    };
    if targets.is_empty() {
        println!("no plugins installed from a registry");
        return Ok(ExitCode::SUCCESS);
    }
    let indexes = cached_indexes(&layout)?;
    let git = Git::from_env();
    let installer = Installer::new(&layout, &git, &read_permissions);
    let mut changed = Vec::new();
    let mut failed = false;
    for mut wanted in targets {
        // Updates look in the registry the plugin came from.
        wanted.registry = Some(lock.plugins[&wanted.name].registry.clone());
        let outcome = resolve(&indexes, &wanted, h7_version())
            .map_err(anyhow::Error::from)
            .and_then(|resolved| Ok(installer.update(&wanted.name, &resolved, force)?));
        match outcome {
            Ok(UpdateOutcome::UpToDate { version }) => {
                println!("{} is up to date ({})", printable(&wanted.name), printable(&version));
            }
            Ok(UpdateOutcome::Updated { from, placed, permissions_changed }) => {
                println!("{}: {} -> {}", printable(&placed.name), printable(&from), printable(&placed.version));
                if permissions_changed {
                    let asks: Vec<String> = placed.permissions.describe().iter().map(|l| printable(l)).collect();
                    let asks = if asks.is_empty() { "nothing".to_owned() } else { asks.join("; ") };
                    println!("  now asks to: {asks}");
                }
                changed.push(placed);
            }
            Err(error) => {
                failed = true;
                eprintln!("h7: {}: {}", printable(&wanted.name), printable(&format!("{error:#}")));
            }
        }
    }
    activate(&changed, Activate::Reload)?;
    Ok(if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS })
}

pub fn remove(name: &str) -> anyhow::Result<ExitCode> {
    let layout = Layout::current();
    if !Lockfile::load(&layout.lock_file())?.plugins.contains_key(name) {
        anyhow::bail!(
            "{name} was not installed from a registry; a plugin of your own is removed by deleting its folder"
        );
    }
    // Stop it and forget its approval first, so nothing of it runs once its files go.
    super::runtime()?.block_on(async {
        let client = super::connect(true).await.context("cannot reach the H7 server")?;
        if client.has_capability(capability::PLUGINS) {
            let params = PluginApproveParams {
                name: name.to_owned(),
                permissions: PermissionSet::default(),
                approved: false,
            };
            let _: Option<PluginInfo> = super::plugin::call(&client, method::PLUGIN_APPROVE, params, Some(name)).await?;
        }
        anyhow::Ok(())
    })?;
    let git = Git::from_env();
    let removed = Installer::new(&layout, &git, &read_permissions).remove(name)?;
    forget_in_server(&[name.to_owned()])?;
    println!(
        "removed {} {}; its data stays in {}",
        printable(name),
        printable(&removed.version),
        h7_protocol::paths::plugin_data_dir(name).display()
    );
    Ok(ExitCode::SUCCESS)
}
```

`plugin.approve { approved: false }` leaves the name in `plugins.json`'s `disabled` set; a later `h7 plugin install` of the same name calls `plugin.enable`, which clears it.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p h7-profile install:: && cargo test -p h7 --test profiles`
Expected: PASS.

Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
Expected: all green.

- [ ] **Step 5: Commit**

```bash
git add crates/h7-profile/src/install.rs crates/h7
git commit -m "h7 plugin update and remove: changed permissions ask again, removal forgets the approval"
```

---

### Task 10: `h7 plugin sync`, plugins in `h7 profile status`, the push guard, lock changes on pull

PR 10, branch `m9-10-sync`. The new-machine flow: after `h7 profile clone`, `h7 plugin sync` installs what the lock lists, verified; after `h7 profile pull`, it also removes what h7 installed and the lock no longer lists. `h7 profile push` refuses while such a folder would be committed.

**Files:**
- Modify: `crates/h7-profile/src/profile.rs`, `crates/h7-profile/src/install.rs`, `crates/h7/src/cmd/profile.rs`, `crates/h7/src/cmd/install.rs`, `crates/h7/src/cmd/plugin.rs`

**Interfaces:**
- Consumes: `Lockfile`, `LockDiff`, `diff`, `LockError` (Task 7); `checksum_dir`, `MARKER` (Task 5); `Installer::{place, save_lock}` (Task 7); `activate`, `forget_in_server` (Task 8); `push`, `pull`, `status`, `repo_dir` (Tasks 3–4).
- Produces: `profile::{Drift::{Ok, Missing, Modified, Unlisted, Local}, PluginStatus { name, drift, version }, plugin_status(&Layout) -> Result<Vec<PluginStatus>, ProfileError>}`; `ProfileError::{Lock(LockError), Unlisted(Vec<String>)}`; `PullReport { lock: LockDiff }` (replaces `lock_changed`); `ProfileStatus.plugins: Vec<PluginStatus>`; `install::SyncReport { installed, removed, modified, kept, failed }`, `Installer::sync(&self, force: bool) -> Result<SyncReport, InstallError>`; `cmd::install::sync`; `PluginCommand::Sync { force }`.

- [ ] **Step 1: Write the failing tests**

Append to the `tests` module of `crates/h7-profile/src/install.rs`:

```rust
    use crate::profile::{Drift, plugin_status};

    #[test]
    fn sync_installs_missing_removes_unlisted_and_leaves_edits_and_own_plugins() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (r1, c1) = plugin_repo("", "return 1\n", None);
        let (r2, c2) = plugin_repo("", "return 2\n", None);
        let (r3, c3) = plugin_repo("", "return 3\n", None);
        let installer = Installer::new(&layout, &git(), &fake_permissions);
        for (name, repo, commit) in [("a", &r1, &c1), ("b", &r2, &c2), ("c", &r3, &c3)] {
            let entry = entry_for(name, repo, "", "1.0.0", commit, PermissionSet::default());
            installer.install(&resolved(entry)).unwrap();
        }
        std::fs::create_dir_all(layout.plugins_dir().join("mine")).unwrap();
        std::fs::write(layout.plugins_dir().join("mine").join("init.luau"), "").unwrap();
        // a: deleted by hand; b: edited by hand; c: dropped from the lock (as after a pull).
        std::fs::remove_dir_all(layout.plugins_dir().join("a")).unwrap();
        std::fs::write(layout.plugins_dir().join("b").join("init.luau"), "edited").unwrap();
        let mut lock = Lockfile::load(&layout.lock_file()).unwrap();
        lock.plugins.remove("c");
        lock.save(&layout.lock_file()).unwrap();

        let drift: Vec<(String, Drift)> = plugin_status(&layout).unwrap().into_iter().map(|s| (s.name, s.drift)).collect();
        assert_eq!(
            drift,
            [
                ("a".to_owned(), Drift::Missing),
                ("b".to_owned(), Drift::Modified),
                ("c".to_owned(), Drift::Unlisted),
                ("mine".to_owned(), Drift::Local),
            ]
        );

        let report = installer.sync(false).unwrap();
        assert_eq!(report.installed.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["a"]);
        assert_eq!(report.removed, ["c"]);
        assert_eq!(report.modified, ["b"]);
        assert!(report.failed.is_empty());
        assert!(layout.plugins_dir().join("a").join(MARKER).is_file());
        assert!(!layout.plugins_dir().join("c").exists());
        assert!(layout.plugins_dir().join("mine").exists());
        assert_eq!(std::fs::read_to_string(layout.plugins_dir().join("b").join("init.luau")).unwrap(), "edited");

        let forced = installer.sync(true).unwrap();
        assert_eq!(forced.installed.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["b"]);
        assert!(plugin_status(&layout).unwrap().iter().all(|s| matches!(s.drift, Drift::Ok | Drift::Local)));
    }

    #[test]
    fn sync_keeps_an_unlisted_folder_that_was_edited() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (repo, commit) = plugin_repo("", "return 1\n", None);
        let installer = Installer::new(&layout, &git(), &fake_permissions);
        installer.install(&resolved(entry_for("c", &repo, "", "1.0.0", &commit, PermissionSet::default()))).unwrap();
        std::fs::write(layout.plugins_dir().join("c").join("init.luau"), "mine now").unwrap();
        std::fs::remove_file(layout.lock_file()).unwrap();
        let report = installer.sync(false).unwrap();
        assert_eq!(report.kept, ["c"]);
        assert!(layout.plugins_dir().join("c").exists());
    }
```

Append to the `tests` module of `crates/h7-profile/src/profile.rs`:

```rust
    #[test]
    fn push_refuses_while_an_unlisted_installed_plugin_would_be_committed() {
        crate::skip_without_git!();
        let (_a, a, _remote, _url) = home_with_remote();
        let dir = a.plugins_dir().join("gone");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("init.luau"), "").unwrap();
        std::fs::write(dir.join(crate::tree::MARKER), "x\n").unwrap();
        let error = push(&a, &git(), None).unwrap_err();
        assert!(matches!(error, ProfileError::Unlisted(ref names) if names == &["gone"]), "{error:?}");
    }

    #[test]
    fn pull_reports_lock_changes_by_name() {
        crate::skip_without_git!();
        let (_a, a, _remote, url) = home_with_remote();
        push(&a, &git(), None).unwrap();
        let (_b, b) = home();
        clone(&b, &git(), &url).unwrap();
        std::fs::write(
            a.profile_dir().join("plugins.lock"),
            format!(
                "format = 1\n[plugins.hello]\nversion = \"1.0.0\"\nregistry = \"r\"\nsource = \"file:///x\"\ncommit = \"{}\"\nsha256 = \"{}\"\n",
                "1".repeat(40),
                "2".repeat(64)
            ),
        )
        .unwrap();
        push(&a, &git(), None).unwrap();
        let report = pull(&b, &git()).unwrap();
        assert_eq!(report.lock.added, ["hello"]);
        assert!(pull(&b, &git()).unwrap().lock.is_empty());
    }
```

Change the Task 4 test `push_then_clone_on_another_home_then_pull`: replace the two `lock_changed` assertions with

```rust
        assert!(pull(&b, &git()).unwrap().lock.is_empty(), "an empty lock adds nothing");
```

(its lock file is `format = 1` with no plugin, so the diff is empty; the new test above covers a real change).

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p h7-profile`
Expected: compile errors (`Drift`, `plugin_status`, `sync`, `PullReport::lock`, `ProfileError::Unlisted` missing).

- [ ] **Step 3: Implement**

In `crates/h7-profile/src/profile.rs`:

```rust
use h7_protocol::plugin::is_plugin_name;

use crate::lock::{LockDiff, LockError, Lockfile, diff};
use crate::tree::{MARKER, checksum_dir};
```

add to `ProfileError`:

```rust
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error(
        "plugins/{} installed by h7 but no longer in plugins.lock would be committed; \
         run `h7 plugin sync` first",
        .0.join(", plugins/")
    )]
    Unlisted(Vec<String>),
```

and:

```rust
/// One plugin folder or lock entry, compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drift {
    /// Installed and identical to the lock.
    Ok,
    /// In the lock, no folder: `h7 plugin sync` installs it.
    Missing,
    /// In the lock, folder edited by hand.
    Modified,
    /// Installed by h7 (marker present) but not in the lock: `sync` removes it.
    Unlisted,
    /// The user's own plugin: no marker, not in the lock. Committed with the profile.
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginStatus {
    pub name: String,
    pub drift: Drift,
    /// From the lock.
    pub version: Option<String>,
}

/// Every lock entry and plugin folder, by name.
pub fn plugin_status(layout: &Layout) -> Result<Vec<PluginStatus>, ProfileError> {
    let lock = Lockfile::load(&layout.lock_file())?;
    let plugins = layout.plugins_dir();
    let mut names: std::collections::BTreeSet<String> = lock.plugins.keys().cloned().collect();
    if let Ok(entries) = std::fs::read_dir(&plugins) {
        for entry in entries.flatten() {
            if entry.path().is_dir()
                && let Ok(name) = entry.file_name().into_string()
                && is_plugin_name(&name)
            {
                names.insert(name);
            }
        }
    }
    Ok(names
        .into_iter()
        .map(|name| {
            let dir = plugins.join(&name);
            let locked = lock.plugins.get(&name);
            let drift = match (locked, dir.is_dir()) {
                (Some(_), false) => Drift::Missing,
                (Some(locked), true) => {
                    if checksum_dir(&dir).ok().as_deref() == Some(locked.sha256.as_str()) {
                        Drift::Ok
                    } else {
                        Drift::Modified
                    }
                }
                (None, _) if dir.join(MARKER).is_file() => Drift::Unlisted,
                (None, _) => Drift::Local,
            };
            PluginStatus { version: locked.map(|l| l.version.clone()), name, drift }
        })
        .collect())
}
```

Replace `PullReport` and `pull`:

```rust
#[derive(Debug, PartialEq, Eq)]
pub struct PullReport {
    pub lock: LockDiff,
}

/// `git pull --ff-only`. Reports what changed in `plugins.lock`; installs nothing.
pub fn pull(layout: &Layout, git: &Git) -> Result<PullReport, ProfileError> {
    let dir = repo_dir(layout)?;
    let lock = dir.join("plugins.lock");
    let before = Lockfile::load(&lock)?;
    git.run_visible(Some(&dir), ["pull", "--quiet", "--ff-only"])?;
    let after = Lockfile::load(&lock)?;
    Ok(PullReport { lock: diff(&before, &after) })
}
```

In `push`, after `repo_dir` and the remote check, before `git add -A`:

```rust
    let unlisted: Vec<String> = plugin_status(layout)?
        .into_iter()
        .filter(|s| s.drift == Drift::Unlisted)
        .map(|s| s.name)
        .collect();
    if !unlisted.is_empty() {
        return Err(ProfileError::Unlisted(unlisted));
    }
```

Add `pub plugins: Vec<PluginStatus>` to `ProfileStatus`, set to `Vec::new()` in the early return and to `plugin_status(layout)?` once `in_use` is known (before the `.git` check, so a profile without git still lists plugins).

In `crates/h7-profile/src/install.rs`:

```rust
use crate::profile::{Drift, plugin_status};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SyncReport {
    /// Fetched and placed (missing, or replaced with --force).
    pub installed: Vec<Placed>,
    /// Installed by h7, gone from the lock, untouched since: deleted.
    pub removed: Vec<String>,
    /// In the lock but edited by hand: left alone (without --force).
    pub modified: Vec<String>,
    /// Installed by h7, gone from the lock, but edited since: kept.
    pub kept: Vec<String>,
    /// Plugin name and why it could not be installed; the others still are.
    pub failed: Vec<(String, String)>,
}

impl Installer<'_> {
    /// Makes `plugins/` match `plugins.lock`. Never touches the user's own
    /// plugins. Verifies every tree it places against the lock's checksum.
    pub fn sync(&self, force: bool) -> Result<SyncReport, InstallError> {
        let _lock = InstallLock::acquire(self.layout)?;
        let lock = Lockfile::load(&self.layout.lock_file())?;
        let mut report = SyncReport::default();
        for status in plugin_status(self.layout)? {
            let name = status.name;
            let dir = self.layout.plugins_dir().join(&name);
            match status.drift {
                Drift::Ok | Drift::Local => {}
                Drift::Missing | Drift::Modified if status.drift == Drift::Missing || force => {
                    let locked = &lock.plugins[&name];
                    match self.place(&name, locked, None, dir.exists()) {
                        Ok(placed) => report.installed.push(placed),
                        Err(error) => report.failed.push((name, error.to_string())),
                    }
                }
                Drift::Modified => report.modified.push(name),
                Drift::Unlisted => {
                    let marker = std::fs::read_to_string(dir.join(MARKER)).unwrap_or_default();
                    if checksum_dir(&dir).ok().as_deref() == Some(marker.trim()) {
                        remove_tree(&dir).map_err(io_error(&dir))?;
                        report.removed.push(name);
                    } else {
                        report.kept.push(name);
                    }
                }
            }
        }
        // The .gitignore block follows the lock (it may have come from another machine).
        self.save_lock(&lock)?;
        Ok(report)
    }
}
```

`lock.plugins[&name]` cannot panic: `Missing` and `Modified` only come from names in the lock (comment it in the code).

In `crates/h7/src/cmd/plugin.rs` add

```rust
    /// Make plugins/ match plugins.lock: install what is missing, remove what h7 installed and the lock dropped.
    Sync {
        /// Also replace plugin folders that were edited by hand.
        #[arg(long)]
        force: bool,
    },
```

dispatched with `PluginCommand::Sync { force } => return super::install::sync(force),`.

In `crates/h7/src/cmd/install.rs`:

```rust
pub fn sync(force: bool) -> anyhow::Result<ExitCode> {
    let layout = Layout::current();
    let git = Git::from_env();
    let report = Installer::new(&layout, &git, &read_permissions).sync(force)?;
    for placed in &report.installed {
        println!("installed {} {}", printable(&placed.name), printable(&placed.version));
    }
    for name in &report.removed {
        println!("removed {} (no longer in plugins.lock)", printable(name));
    }
    for name in &report.modified {
        println!("{}: edited by hand, left alone (--force replaces it)", printable(name));
    }
    for name in &report.kept {
        println!("{}: no longer in plugins.lock but edited by hand, kept", printable(name));
    }
    for (name, error) in &report.failed {
        eprintln!("h7: {}: {}", printable(name), printable(error));
    }
    if report.installed.is_empty() && report.removed.is_empty() && report.failed.is_empty() {
        println!("plugins match plugins.lock");
    }
    activate(&report.installed, Activate::Enable)?;
    forget_in_server(&report.removed)?;
    Ok(if report.failed.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}
```

In `crates/h7/src/cmd/profile.rs`: the `Pull` arm prints the diff:

```rust
            let lock = &report.lock;
            if !lock.is_empty() {
                let mut parts = Vec::new();
                for (label, names) in [("added", &lock.added), ("changed", &lock.changed), ("removed", &lock.removed)] {
                    if !names.is_empty() {
                        parts.push(format!("{label} {}", names.join(", ")));
                    }
                }
                println!("plugins.lock: {}; `h7 plugin sync` installs and removes to match", parts.join("; "));
            }
```

and `status_text` appends, after the ignored lines:

```rust
    if !status.plugins.is_empty() {
        text.push_str("plugins:\n");
        for p in &status.plugins {
            let state = match p.drift {
                Drift::Ok => "installed",
                Drift::Missing => "missing (h7 plugin sync)",
                Drift::Modified => "edited by hand",
                Drift::Unlisted => "not in plugins.lock (h7 plugin sync removes it)",
                Drift::Local => "your own",
            };
            let version = p.version.as_deref().map(|v| format!(" {v}")).unwrap_or_default();
            text.push_str(&format!("  {}{version}  {state}\n", p.name));
        }
    }
```

(`use h7_profile::profile::Drift;`). Update the two `status_text` tests: add `plugins: vec![]` to `base()`, and add one case:

```rust
    #[test]
    fn status_text_lists_plugins_against_the_lock() {
        use h7_profile::profile::{Drift, PluginStatus};
        let mut s = base();
        s.changes.clear();
        s.ignored_legacy.clear();
        s.plugins = vec![
            PluginStatus { name: "a".into(), drift: Drift::Ok, version: Some("1.0.0".into()) },
            PluginStatus { name: "mine".into(), drift: Drift::Local, version: None },
        ];
        assert!(status_text(&s, std::path::Path::new("/h")).ends_with(
            "plugins:\n  a 1.0.0  installed\n  mine  your own\n"
        ));
    }
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p h7-profile && cargo test -p h7 cmd::profile && cargo test -p h7 --test profiles`
Expected: PASS.

Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
Expected: all green.

- [ ] **Step 5: Commit**

```bash
git add crates/h7-profile crates/h7
git commit -m "h7 plugin sync; plugins against the lock in profile status; push guard; lock changes on pull"
```

---

### Task 11: Two homes end to end; README

PR 11, branch `m9-11-e2e-docs`. The spec's "done when": a profile made on one home, pushed to a local bare repo, cloned on a second home; `h7 plugin sync` installs the locked plugin from a local registry, verified, and it asks for approval again on the second home. Then the user documentation.

**Files:**
- Modify: `crates/h7/tests/profiles.rs`, `README.md`

**Interfaces:**
- Consumes: everything above; the `profiles.rs` helpers `h7`, `ServerGuard`, `run`, `ok`, `text`, `fixtures`, `INIT`, `MANIFEST` (Task 8); `bare_repo`, `file_url` (Task 2).
- Produces: nothing new.

- [ ] **Step 1: Write the test**

Append to `crates/h7/tests/profiles.rs`:

```rust
/// The milestone's proof: one profile, two machines, approvals never shared.
#[test]
fn a_profile_moves_to_a_second_home_and_permissions_are_asked_again() {
    if !have_git() {
        eprintln!("skipped: git is not installed");
        return;
    }
    let (_source, registry, entry) = fixtures();
    let (_remote_dir, remote) = h7_profile::test_support::bare_repo();
    let remote_url = h7_profile::test_support::file_url(&remote);

    // Machine A: registry, profile, install, approve, push.
    let a_dir = tempfile::tempdir().unwrap();
    let a = a_dir.path();
    let _server_a = ServerGuard(a);
    ok(a, &["registry", "remove", "default"]);
    ok(a, &["registry", "add", "local", &registry.url(), "--path", "h7-plugins"]);
    ok(a, &["profile", "init"]);
    assert!(a.join("profile").join("registries.toml").is_file(), "migrated");
    ok(a, &["plugin", "install", "hello"]);
    ok(a, &["plugin", "approve", "hello", "--yes"]);
    assert!(a.join("plugins.json").is_file());
    let a_profile = a.join("profile");
    let git = h7_profile::test_support::git();
    git.run(Some(&a_profile), ["remote", "add", "origin", remote_url.as_str()]).unwrap();
    ok(a, &["profile", "push", "-m", "first"]);
    let committed = git.run_text(Some(&remote), ["ls-tree", "-r", "--name-only", "main"]).unwrap();
    assert!(committed.lines().any(|l| l == "plugins.lock"), "{committed}");
    assert!(committed.lines().any(|l| l == ".gitignore"), "{committed}");
    assert!(!committed.contains("plugins/hello/"), "installed code is fetched, not committed: {committed}");
    assert!(!committed.contains("plugins.json"), "approvals never travel: {committed}");

    // Machine B: clone, sync, approve again.
    let b_dir = tempfile::tempdir().unwrap();
    let b = b_dir.path();
    let _server_b = ServerGuard(b);
    let cloned = ok(b, &["profile", "clone", &remote_url]);
    assert!(cloned.contains("h7 plugin sync"), "{cloned}");
    let synced = ok(b, &["plugin", "sync"]);
    assert!(synced.contains("installed hello 1.0.0"), "{synced}");
    assert!(synced.contains("h7 plugin approve hello"), "{synced}");
    let installed = b.join("profile").join("plugins").join("hello");
    let marker = std::fs::read_to_string(installed.join(".h7-installed")).unwrap();
    assert_eq!(marker.trim(), entry.versions[0].sha256);
    assert!(ok(b, &["plugin", "list"]).contains("needs_approval"), "not approved on B yet");
    let b_approvals = std::fs::read_to_string(b.join("plugins.json")).unwrap_or_default();
    assert!(!b_approvals.contains("\"hello\":"), "{b_approvals}");
    ok(b, &["plugin", "approve", "hello", "--yes"]);
    let list = ok(b, &["plugin", "list"]);
    assert!(list.lines().any(|l| l.starts_with("hello") && l.contains("loaded")), "{list}");
    let status = ok(b, &["profile", "status"]);
    assert!(status.contains("hello 1.0.0  installed"), "{status}");
    assert!(status.contains("0 ahead, 0 behind"), "{status}");

    // A removes it; B pulls, syncs, and the folder goes.
    ok(a, &["plugin", "remove", "hello"]);
    ok(a, &["profile", "push"]);
    let pulled = ok(b, &["profile", "pull"]);
    assert!(pulled.contains("removed hello"), "{pulled}");
    let push = run(b, &["profile", "push"]);
    assert!(!push.status.success(), "unlisted folder would be committed: {}", text(&push));
    let synced = ok(b, &["plugin", "sync"]);
    assert!(synced.contains("removed hello"), "{synced}");
    assert!(!installed.exists());
}

#[test]
fn without_git_the_error_says_what_to_install() {
    let home = tempfile::tempdir().unwrap();
    let output = h7(home.path())
        .env("H7_GIT", "h7-no-such-git-program")
        .args(["profile", "init"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(err.contains("install git"), "{err}");
    assert!(!home.path().join("profile").exists());
}
```

- [ ] **Step 2: Run it**

Run: `cargo test -p h7 --test profiles`
Expected: PASS (all earlier tasks are in). If a step fails, the failure names the command and its output; fix the code of the task that owns it, not the test's expectations.

- [ ] **Step 3: Document**

In `README.md`:

1. Under "Commands", add `h7 profile init|clone|pull|push|status`, `h7 registry add|remove|list|update|entry`, `h7 plugin search|install|update|remove|sync`, one line each, matching the clap help.
2. A new section "Profiles" after "Plugins": what is shareable and what is machine-only (the table from spec §9.5), the precedence rule, `h7 profile init` migration, the new-machine flow (`h7 profile clone <url>`, `h7 plugin sync`, approve each plugin), that approvals never travel, that `push` commits everything (`git add -A`) and what the `.gitignore` block is, that git is the system git (`H7_GIT`), and that the server picks the location at start (`h7 server restart`).
3. A new section "Plugin registries": a registry is a git URL with an optional folder and branch; the default registry is the `h7-plugins/` folder of `hkfe/h7` (private: needs your normal git access; H7 ships no plugins and installs nothing by default); `h7 registry update` is the only command that fetches indexes; offline behaviour; what install verifies (pinned commit, checksum, `plugin.toml` against the index) and that permissions are approved after install; `h7 registry entry` for maintainers; a pointer to `h7-plugins/README.md` for the index format.
4. "Files": add `profile/`, `plugins.lock`, `registries.toml`, `cache/`, `install.lock`, and mark `plugins.json` machine-only.
5. "What changed in milestone 9": a short list mirroring the above, and "Current limits": no signatures on registry indexes (trust is the registry's git host plus the pinned commit and checksum), no pre-release versions, the server reads the profile location only at start.

- [ ] **Step 4: Full check**

Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
Expected: all green.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/tests/profiles.rs README.md
git commit -m "Profiles and registries end to end across two homes; README"
```

---

## Done when

- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` pass on ubuntu, windows and macos, with no network access during tests.
- `a_profile_moves_to_a_second_home_and_permissions_are_asked_again` passes: profile pushed from home A to a local bare repo, cloned on home B, `h7 plugin sync` installs the locked plugin from a local bare registry with its checksum verified, it is `needs_approval` on B until approved there, and `plugins.json` never enters the profile.
- `h7-plugins/` exists in this repository with `registry.toml` and `README.md` and no plugin; `not_shipped.rs` proves no crate embeds it and it holds no code.
- `PROTOCOL_VERSION` is still 1 and no protocol type changed.
- Each of the eleven tasks merged into `staging` as its own PR.

## Decisions made while planning

1. **Precedence is all-or-nothing.** If `<home>/profile` is a directory, every shareable file is read from it; the copies under `<home>` are ignored and named by `h7 profile status` and `init`/`clone`. No merging: two sources of truth for config or plugins would be impossible to explain.
2. **Migration is a move, done by `h7 profile init`.** The shareable files that exist under the home are renamed into the profile (same file system, atomic per item, rolled back on failure). Machine-only files never move. `init` stages but does not commit: commit identity and remote are the user's git business; `h7 profile push` commits.
3. **The server resolves the location once, at start** (`ManagerOptions::from_home`, `ConfigStore::new`), unchanged code. `init` and `clone` print a hint to run `h7 server restart` when a server is running. No hot switch: it would need protocol and manager changes for a once-per-machine event.
4. **`registries.toml` is shareable** (in the profile) so a cloned profile knows its registries; an absent file means the default registry, so a fresh home works with zero configuration. The cache is machine-only.
5. **Default registry branch is not pinned.** H7 fetches the remote's default branch, so the planned `main`→`master` rename of `hkfe/h7` needs no code change; a pinned `branch` is available per registry.
6. **Registry fetch = shallow, blob-filtered, sparse clone of the registry folder** (`git clone --depth 1 --filter=blob:none --sparse --no-checkout`, `sparse-checkout set <path>`, `checkout`), with `core.autocrlf=false`, built beside the old checkout and swapped in only when it reads as a registry. Servers without filter support (plain `file://` remotes in tests) ignore the filter with a notice; the result is the same.
7. **Plugin sources are fetched by exact commit** (`fetch --depth=1 <url> <commit>`) into bare repos keyed by the URL's SHA-256 under `cache/sources/`, falling back to fetching all branches and tags for servers that refuse a fetch by id; a `refs/h7/pinned/<commit>` ref keeps the commit from being pruned. A commit fetched once installs again offline.
8. **Trees are read from git objects, never a checkout,** so `.gitattributes`, `core.autocrlf` and filters cannot change the bytes or the checksum across platforms.
9. **Checksum definition** is domain-separated (`h7-tree-v1\0`), length-prefixed per file, sorted by path bytes, mode bits ignored (Windows cannot represent them; Luau does not need them). Two published test vectors pin it.
10. **Tree safety rules**: regular files only (no symlinks, no submodules), no `..`, `\`, `:`, NUL, `.git` components, no case-insensitive duplicates, at most 1000 files and 16 MiB, `init.luau` required, root `.h7-installed` reserved.
11. **Installed folders carry a `.h7-installed` marker** (the checksum) outside the tree. It distinguishes h7-installed plugins from the user's own without a second state file, lets `sync` remove only untouched folders the lock dropped, and lets `update` refuse hand edits.
12. **Installed plugin code is not committed**: a managed `.gitignore` block lists installed folders, rewritten with every lock write; the lock travels and `sync` fetches and verifies on each machine. The user's own plugins (no lock entry, no marker) are committed. `h7 profile push` refuses while an installed folder the lock dropped would be committed.
13. **Install verifies `plugin.toml` against the index's permissions** and refuses a mismatch: what `h7 plugin search` showed is what the approval prompt will ask. Approval itself stays M5's flow on the server; the CLI calls `plugin.enable` (install, sync), `plugin.reload` (update) and `plugin.approve { approved: false }` (remove, which also forgets the approval). No protocol change.
14. **Nothing fetches implicitly.** Only `h7 registry add|update` fetch indexes; `search`, `install` and `update` read the cache and say when it is missing or over 7 days old (`STALE_AFTER_SECS`). `h7 profile pull` reports lock changes and never syncs. Install sources are fetched only by `install`, `update`, `sync` and `registry entry`.
15. **Git hardening**: registry and source fetches set `GIT_ALLOW_PROTOCOL=file:git:ssh:https`; URLs starting with `-` or holding control characters are refused everywhere (index, `registry add`, `profile clone`); commit ids must be full lowercase hex; paths are validated; fetch git runs non-interactively for object reads and attached to the terminal only for network steps (so credential helpers and prompts work for the private default registry).
16. **`h7-profile` depends on `h7-protocol` only.** The binary passes the `plugin.toml` reader (`h7_plugin::permissions::read_manifest`) as a function; the spec's rule that only the server and the binary's wiring link `h7-plugin` holds. Tests in `h7-profile` use a small stand-in reader.
17. **Versions are strict `MAJOR.MINOR.PATCH`** compared numerically, no pre-releases, no semver crate. Default pick = highest version whose `min_h7` this build meets; `name@version` pins (also for downgrades through `update`).
18. **An install lock** (`<home>/install.lock`, `fs4` exclusive lock as the server's start lock) serialises install, update, remove and sync between concurrent CLI runs.
19. **Starter `config.toml`** is written by `h7 server run` on first start (create-new, never overwriting) and by `h7 profile init` when no config moved. It is comments only, so `ConfigStore` reads it as empty; it says that `h7 config set` drops comments (M5 behaviour).
20. **Tests never touch the network**: every remote is a `file://` URL of a temp bare repo; git runs with no system/global config and a fixed identity; `skip_without_git!()` keeps machines without git green while CI (which has git on all three runners) runs everything.
