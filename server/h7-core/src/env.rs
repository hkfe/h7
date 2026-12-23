//! A thread's environment: the toolchain variables of the shell that
//! opened it, plus its folder's `.h7/env.toml`.
//!
//! One server serves every window, and it was started from one shell. A
//! thread would otherwise run its CLI with that shell's PATH, venv and Node
//! version, whatever shell opened the thread. So a window sends the
//! variables on [`ALLOW`] (and those its shell names in `H7_ENV_ALLOW`)
//! when it opens a thread, and the thread keeps them: across sleeps,
//! relaunches and server restarts. Nothing else of the shell is copied, so
//! its secrets stay there.
//!
//! `.h7/env.toml`, read at each launch and only in a folder the user
//! trusted:
//!
//! ```toml
//! path = ["node_modules/.bin", "tools"]   # put first on PATH, from the folder
//!
//! [vars]
//! RUST_LOG = "debug"
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub use h7_backend::proc::path_of;
use serde::{Deserialize, Serialize};

/// The variables a thread keeps from the shell that opened it: the PATH
/// and what picks a toolchain. Each tool's whole activation, so the
/// server's own is never half left (see [`launch`]).
pub const ALLOW: &[&str] = &[
    "PATH",
    // Python
    "VIRTUAL_ENV",
    "VIRTUAL_ENV_PROMPT",
    "PYTHONHOME",
    "CONDA_PREFIX",
    "CONDA_DEFAULT_ENV",
    "CONDA_SHLVL",
    "CONDA_EXE",
    "CONDA_PYTHON_EXE",
    "CONDA_PROMPT_MODIFIER",
    "PYENV_VERSION",
    "PYENV_ROOT",
    "PYENV_VIRTUAL_ENV",
    // Node
    "NVM_BIN",
    "NVM_DIR",
    "NVM_INC",
    "NVM_HOME",
    "NVM_SYMLINK",
    "VOLTA_HOME",
    "FNM_MULTISHELL_PATH",
    // Others
    "GOPATH",
    "GOROOT",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "JAVA_HOME",
    ALLOW_VAR,
];

/// A shell variable naming more variables to keep, comma-separated:
/// `H7_ENV_ALLOW=AWS_PROFILE,KUBECONFIG`.
pub const ALLOW_VAR: &str = "H7_ENV_ALLOW";

/// Variables a thread never takes from its shell or its folder: the
/// server's own. H7 reads Claude's chats where the server's `claude`
/// keeps them, `CLAUDE_CONFIG_DIR` or else `~/.claude`; a `claude` with
/// another one, or another home, would write them elsewhere and lose its
/// chat on the next restart. (Pinning `CLAUDE_CONFIG_DIR` to the server's
/// `~/.claude` instead would move Claude's login and `~/.claude.json`.)
pub const SERVER_ONLY: &[&str] = &["CLAUDE_CONFIG_DIR", "HOME", "USERPROFILE"];

/// The folder file, under the folder's `.h7`.
pub const FILE: &str = "env.toml";

/// Whether two variable names are the same one: without case on Windows
/// (it has `Path`), exactly elsewhere.
pub fn same_name(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

fn server_only(name: &str) -> bool {
    SERVER_ONLY.iter().any(|n| same_name(n, name))
}

/// The names a `H7_ENV_ALLOW` value lists.
fn listed(value: &str) -> impl Iterator<Item = String> + '_ {
    (value.split(','))
        .map(|n| n.trim().to_string())
        .filter(|n| good_name(n))
}

/// What a thread keeps of the shell that opened it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ThreadEnv {
    /// The allowed variables the shell had, by name.
    pub vars: BTreeMap<String, String>,
    /// Volta's default Node when the thread was opened: the folder of its
    /// `node`. Volta's shim reads the default at each run, and
    /// `volta install node@22` changes it for every thread; a launch puts
    /// this folder first on PATH instead, unless the thread's project
    /// pins a Node of its own (see [`launch`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volta_node: Option<PathBuf>,
    /// The folder of Volta's default npm, when the user pinned one
    /// (`volta install npm@10`): put before `volta_node`, whose folder
    /// has the npm bundled with that Node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volta_npm: Option<PathBuf>,
    /// Pinning its Node took too long (see [`ThreadEnv::pinned_within`]):
    /// its Node is the one its PATH picks at each launch, and `/info`
    /// says so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pin_timed_out: bool,
}

impl ThreadEnv {
    /// What a thread keeps of a shell's variables: those on [`ALLOW`] and
    /// those named in its `H7_ENV_ALLOW`, never [`SERVER_ONLY`] ones, with
    /// its Node pinned (see [`ThreadEnv::pinned`]). Names are matched as
    /// [`same_name`]; an empty or odd name is dropped.
    pub fn capture(shell: impl IntoIterator<Item = (String, String)>) -> ThreadEnv {
        ThreadEnv::allowed(shell).pinned()
    }

    /// [`ThreadEnv::capture`] without pinning: it never reads the disk.
    pub fn allowed(shell: impl IntoIterator<Item = (String, String)>) -> ThreadEnv {
        let shell: Vec<(String, String)> = shell.into_iter().collect();
        let extra: Vec<String> = (shell.iter())
            .filter(|(k, _)| same_name(k, ALLOW_VAR))
            .flat_map(|(_, v)| listed(v).collect::<Vec<_>>())
            .collect();
        let vars = (shell.into_iter())
            .filter(|(k, _)| good_name(k) && !server_only(k))
            .filter(|(k, _)| {
                ALLOW.iter().any(|a| same_name(a, k)) || extra.iter().any(|e| same_name(e, k))
            })
            .collect();
        ThreadEnv {
            vars,
            ..ThreadEnv::default()
        }
    }

    /// It with its Node pinned to the version it runs now: fnm's,
    /// nvm-windows' and Volta's default. This reads the disk: each PATH
    /// folder until one has a `node`.
    pub fn pinned(self) -> ThreadEnv {
        self.pinned_with(&|name| std::env::var(name).ok())
    }

    /// [`ThreadEnv::pinned`], with `server` reading the server's own
    /// variables (Windows' `LOCALAPPDATA`, under which Volta lives when
    /// `VOLTA_HOME` is not set).
    fn pinned_with(mut self, server: &dyn Fn(&str) -> Option<String>) -> ThreadEnv {
        self.pin_fnm();
        self.pin_linked_node();
        let volta = self
            .volta_shim_first(server)
            .and_then(|h| volta_default(&h));
        self.volta_node = volta.as_ref().map(|(node, _)| node.clone());
        self.volta_npm = volta.and_then(|(_, npm)| npm);
        self
    }

    /// [`ThreadEnv::pinned`], in a thread of its own, waited for at most
    /// `limit`: a PATH folder on a drive that does not answer never holds
    /// the caller longer. Past `limit`, the environment as it is: fnm's
    /// link stays on its PATH, which works while the shell that made it
    /// lives; nvm-windows' and Volta's Node is the one they pick at each
    /// launch. `/info` says so (see [`describe`]).
    pub fn pinned_within(self, limit: std::time::Duration) -> ThreadEnv {
        self.pinned_by(limit, ThreadEnv::pinned)
    }

    /// [`ThreadEnv::pinned_within`], pinned by `pin`.
    fn pinned_by(
        self,
        limit: std::time::Duration,
        pin: impl FnOnce(ThreadEnv) -> ThreadEnv + Send + 'static,
    ) -> ThreadEnv {
        let (tx, rx) = std::sync::mpsc::channel();
        let copy = self.clone();
        let spawned = std::thread::Builder::new()
            .name("h7-env-pin".into())
            .spawn(move || {
                let _ = tx.send(pin(copy));
            });
        match spawned {
            Ok(_) => rx.recv_timeout(limit).unwrap_or(ThreadEnv {
                pin_timed_out: true,
                ..self
            }),
            Err(_) => ThreadEnv {
                pin_timed_out: true,
                ..self
            },
        }
    }

    /// Volta's home, when the first PATH folder with a `node` is Volta's
    /// shims: its `bin` (Unix), or a folder with `volta-shim` (Windows
    /// puts it in `Program Files\Volta`). The home is `VOLTA_HOME`, else
    /// Volta's own default: `%LOCALAPPDATA%\Volta` on Windows, `~/.volta`
    /// elsewhere (`server` reads `LOCALAPPDATA` and `HOME`). `None` when another Node (nvm's, say) comes first, or
    /// Volta's is not on PATH at all. A relative folder is skipped here:
    /// a launch checks it from the thread's folder (see [`launch`]).
    fn volta_shim_first(&self, server: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
        let home = match self.get("VOLTA_HOME") {
            Some(home) => PathBuf::from(home),
            None => volta_default_home(server)?,
        };
        let first =
            (std::env::split_paths(self.get("PATH")?)).find(|d| d.is_absolute() && has_node(d))?;
        let shim = if cfg!(windows) {
            "volta-shim.exe"
        } else {
            "volta-shim"
        };
        (first == home.join("bin") || first.join(shim).is_file()).then_some(home)
    }

    /// nvm-windows' Node, pinned: its `NVM_SYMLINK` (`C:\Program
    /// Files\nodejs`) is one link for every shell, which `nvm use` points
    /// at another version under `NVM_HOME`. When the first PATH folder
    /// with a `node` is that link, or a link into `NVM_HOME`, it gets the
    /// version's folder the link points at now. Any other link stays as
    /// it is: Homebrew's `opt/node@20` and Scoop's `nodejs\current` point
    /// at a version folder that an upgrade deletes, and a Nix profile's at
    /// a generation a rebuild replaces. A relative folder is skipped: the
    /// folder is changed in place, so one before it still comes first.
    fn pin_linked_node(&mut self) {
        let link = self.get("NVM_SYMLINK").map(PathBuf::from);
        let home = (self.get("NVM_HOME").map(PathBuf::from))
            .map(|h| std::fs::canonicalize(&h).map(plain).unwrap_or(h));
        let Some((_, path)) = (self.vars.iter_mut()).find(|(k, _)| same_name(k, "PATH")) else {
            return;
        };
        let mut dirs: Vec<PathBuf> = std::env::split_paths(path.as_str()).collect();
        let Some(first) = (dirs.iter_mut()).find(|d| d.is_absolute() && has_node(d)) else {
            return;
        };
        let Ok(real) = std::fs::canonicalize(&*first) else {
            return;
        };
        let real = plain(real);
        let nvms = link.is_some_and(|l| same_folder(&l, first))
            || home.is_some_and(|h| real.starts_with(h));
        // A folder that is no link, or a network folder, keeps the name
        // the shell gave it.
        if !nvms
            || real == *first
            || real.to_str().is_none_or(|r| r.starts_with(r"\\"))
            || version_in(&real).is_none()
        {
            return;
        }
        *first = real;
        if let Some(joined) = std::env::join_paths(dirs)
            .ok()
            .and_then(|p| p.into_string().ok())
        {
            *path = joined;
        }
    }

    /// fnm's Node, pinned: its `FNM_MULTISHELL_PATH` is a link of the
    /// shell's own, which `fnm use` points at another version and which
    /// goes with the shell. The PATH gets the version's folder the link
    /// points at now, and the link is not kept.
    fn pin_fnm(&mut self) {
        let Some((name, link)) = (self.vars.iter())
            .find(|(k, _)| same_name(k, "FNM_MULTISHELL_PATH"))
            .map(|(k, v)| (k.clone(), PathBuf::from(v)))
        else {
            return;
        };
        // Not found: the link stays, and `/info` says so (see
        // `describe`).
        let Ok(target) = std::fs::canonicalize(&link) else {
            return;
        };
        self.vars.remove(&name);
        let target = plain(target);
        let Some((_, path)) = (self.vars.iter_mut()).find(|(k, _)| same_name(k, "PATH")) else {
            return;
        };
        let dirs = std::env::split_paths(path.as_str()).map(|d| {
            let pinned = under(&d, &link).map(|rest| target.join(rest));
            pinned.unwrap_or(d)
        });
        if let Some(joined) = std::env::join_paths(dirs)
            .ok()
            .and_then(|p| p.into_string().ok())
        {
            *path = joined;
        }
    }

    /// Its variable `name`, matched as [`same_name`].
    pub fn get(&self, name: &str) -> Option<&str> {
        (self.vars.iter())
            .find(|(k, _)| same_name(k, name))
            .map(|(_, v)| v.as_str())
    }
}

/// What of `dir` is under folder `base`, without case on Windows; `None`
/// if it is not under it.
fn under(dir: &Path, base: &Path) -> Option<PathBuf> {
    if !cfg!(windows) {
        return dir.strip_prefix(base).ok().map(Path::to_path_buf);
    }
    let dir: Vec<_> = dir.components().collect();
    let base: Vec<_> = base.components().collect();
    let same = |a: &std::path::Component, b: &std::path::Component| {
        (a.as_os_str().to_string_lossy()).eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
    };
    (dir.len() >= base.len() && dir.iter().zip(&base).all(|(a, b)| same(a, b)))
        .then(|| dir[base.len()..].iter().collect())
}

/// Whether folder `dir` has a `node` program this user may run.
fn has_node(dir: &Path) -> bool {
    h7_backend::proc::runnable(&dir.join(if cfg!(windows) { "node.exe" } else { "node" }))
}

/// Whether `a` and `b` name the same folder: without case on Windows,
/// and either with a trailing separator.
fn same_folder(a: &Path, b: &Path) -> bool {
    let text = |p: &Path| {
        let text = p.to_string_lossy();
        let text = text.trim_end_matches(['/', '\\']).to_string();
        if cfg!(windows) {
            text.to_ascii_lowercase()
        } else {
            text
        }
    };
    text(a) == text(b)
}

/// The folders of Volta's default Node and, if the user pinned one, of
/// its default npm, from its `tools/user/platform.json` under `home`, if
/// they are installed. An npm pin that is not installed gives no Node
/// either: the Node folder's own npm would replace the one pinned.
fn volta_default(home: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
    let text = std::fs::read_to_string(home.join("tools/user/platform.json")).ok()?;
    let platform: serde_json::Value = serde_json::from_str(&text).ok()?;
    let version = platform.pointer("/node/runtime")?.as_str()?;
    if !is_version(&format!("v{version}")) {
        return None;
    }
    let image = home.join("tools/image/node").join(version);
    let bin = if cfg!(windows) {
        image
    } else {
        image.join("bin")
    };
    if !has_node(&bin) {
        return None;
    }
    let npm = match platform.pointer("/node/npm").and_then(|v| v.as_str()) {
        None => None,
        Some(npm) => Some(volta_npm(home, npm)?),
    };
    Some((bin, npm))
}

/// The folder of Volta's npm `version` under `home`, if it is installed.
fn volta_npm(home: &Path, version: &str) -> Option<PathBuf> {
    if !is_version(&format!("v{version}")) {
        return None;
    }
    let bin = home.join("tools/image/npm").join(version).join("bin");
    let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };
    h7_backend::proc::runnable(&bin.join(npm)).then_some(bin)
}

/// Whether, for a thread in `cwd`, a relative PATH folder with a `node`
/// comes before the first absolute one: `path` walked in order, relative
/// folders from `cwd` (as the CLI, which runs there, takes them).
fn relative_node_first(path: &str, cwd: &Path) -> bool {
    let cwd = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    for dir in std::env::split_paths(path) {
        if dir.as_os_str().is_empty() && cfg!(windows) {
            continue;
        }
        if dir.is_absolute() {
            if has_node(&dir) {
                return false;
            }
        } else if has_node(&cwd.join(&dir)) {
            return true;
        }
    }
    false
}

/// Whether the project of a thread in `cwd` pins its own Node for Volta:
/// its nearest `package.json` has a `volta` key.
fn volta_project(cwd: &Path) -> bool {
    let cwd = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let Some(file) = (cwd.ancestors())
        .map(|d| d.join("package.json"))
        .find(|f| f.is_file())
    else {
        return false;
    };
    (std::fs::read_to_string(file).ok())
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .is_some_and(|v| v.get("volta").is_some())
}

/// A name a process environment can hold.
fn good_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('=') && !name.contains('\0')
}

/// `path` without Windows' `\\?\` prefix, which `canonicalize` adds and
/// a PATH folder does not have.
fn plain(path: PathBuf) -> PathBuf {
    let plain = (path.to_str())
        .and_then(|p| p.strip_prefix(r"\\?\"))
        .filter(|rest| !rest.starts_with("UNC\\"))
        .map(PathBuf::from);
    plain.unwrap_or(path)
}

/// A folder's `.h7/env.toml`, as read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Folder {
    /// It has none.
    #[default]
    None,
    Loaded(FolderEnv),
    /// It has one, but the user has not trusted the folder: not read.
    Untrusted,
    /// It could not be read: why.
    Broken(String),
}

/// What a folder's `.h7/env.toml` sets.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderEnv {
    /// Folders put first on PATH, in order; relative ones are from the
    /// thread's folder.
    #[serde(default)]
    pub path: Vec<PathBuf>,
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
}

/// Folder `dir`'s `.h7/env.toml`: read only if `trusted`.
pub fn folder(dir: &Path, trusted: bool) -> Folder {
    let file = dir.join(".h7").join(FILE);
    if !file.is_file() {
        return Folder::None;
    }
    if !trusted {
        return Folder::Untrusted;
    }
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) => return Folder::Broken(e.to_string()),
    };
    match toml::from_str::<FolderEnv>(&text) {
        Ok(env) => match env.vars.keys().find(|k| !good_name(k)) {
            Some(bad) => Folder::Broken(format!("{bad:?} is not a variable name")),
            None => Folder::Loaded(env),
        },
        Err(e) => Folder::Broken(e.message().to_string()),
    }
}

/// A launch's changes to the server's environment: a value sets a
/// variable, `None` removes it.
pub type Changes = BTreeMap<String, Option<String>>;

/// The changes to the server's environment for a launch in `cwd`.
/// `server` reads the server's own variables.
///
/// With a kept environment, its variables are set, and an allowed one it
/// lacks is removed (but never PATH): those on [`ALLOW`] and those the
/// kept or the server's `H7_ENV_ALLOW` names. A venv or profile of the
/// shell that started the server does not leak into a thread opened
/// without one. The folder's file comes on top. [`SERVER_ONLY`] variables
/// are never changed.
pub fn launch(
    kept: Option<&ThreadEnv>,
    folder: &Folder,
    cwd: &Path,
    server: &dyn Fn(&str) -> Option<String>,
) -> Changes {
    let mut out = Changes::new();
    if let Some(kept) = kept {
        let server_allow = server(ALLOW_VAR).unwrap_or_default();
        let custom = listed(kept.get(ALLOW_VAR).unwrap_or_default()).chain(listed(&server_allow));
        let allowed: Vec<String> = ALLOW.iter().map(|n| n.to_string()).chain(custom).collect();
        for name in allowed {
            let removed = out.keys().any(|k| same_name(k, &name));
            if !same_name(&name, "PATH")
                && !server_only(&name)
                && kept.get(&name).is_none()
                && !removed
            {
                out.insert(name, None);
            }
        }
        for (k, v) in &kept.vars {
            set(&mut out, k, Some(v.clone()));
        }
        // Volta's default Node (and npm) as it was, unless the project
        // pins one, or a relative folder (`node_modules/.bin`) has a Node
        // that comes first.
        if let Some(node) = (kept.volta_node.as_ref())
            .filter(|_| !volta_project(cwd))
            .filter(|_| !(kept.get("PATH")).is_some_and(|p| relative_node_first(p, cwd)))
        {
            let pinned = kept.volta_npm.iter().chain([node]).cloned().collect();
            put_before_node(&mut out, pinned, server);
        }
    }
    if let Folder::Loaded(env) = folder {
        for (k, v) in &env.vars {
            set(&mut out, k, Some(v.clone()));
        }
        if !env.path.is_empty() {
            put_first(&mut out, folder_path(env, cwd), server);
        }
    }
    out
}

/// Puts `dirs` first on the PATH of `out` (else the server's). A folder
/// with the PATH separator in it cannot go on PATH: none do then, and
/// `/info` says why (see `describe`).
fn put_first(out: &mut Changes, dirs: Vec<PathBuf>, server: &dyn Fn(&str) -> Option<String>) {
    put_at(out, dirs, server, |_| 0);
}

/// [`put_first`], but just before the first PATH folder with a `node`
/// (Volta's shims, when the thread was opened; first if none has one):
/// the folders before it keep what they have (an `npm` of their own).
fn put_before_node(out: &mut Changes, dirs: Vec<PathBuf>, server: &dyn Fn(&str) -> Option<String>) {
    put_at(out, dirs, server, |path| {
        (path.iter().position(|d| d.is_absolute() && has_node(d))).unwrap_or(0)
    });
}

/// Puts `dirs` on the PATH of `out` (else the server's) at the place
/// `at` picks in it (see [`put_first`]).
fn put_at(
    out: &mut Changes,
    dirs: Vec<PathBuf>,
    server: &dyn Fn(&str) -> Option<String>,
    at: impl Fn(&[PathBuf]) -> usize,
) {
    let (key, base) = match lookup(out, "PATH") {
        Some((k, v)) => (k.to_string(), v.clone()),
        None => ("PATH".to_string(), server("PATH")),
    };
    let mut path: Vec<PathBuf> = base.iter().flat_map(std::env::split_paths).collect();
    let rest = path.split_off(at(&path));
    path.extend(dirs.into_iter().chain(rest));
    let joined = std::env::join_paths(path)
        .ok()
        .and_then(|p| p.into_string().ok());
    if let Some(joined) = joined {
        out.insert(key, Some(joined));
    }
}

/// The folders a folder file puts first on PATH, for a thread in `cwd`:
/// relative ones from `cwd`, made absolute (a CLI runs in `cwd`, and
/// would take a relative folder from there again).
fn folder_path(env: &FolderEnv, cwd: &Path) -> Vec<PathBuf> {
    let cwd = absolute(cwd);
    env.path.iter().map(|p| cwd.join(p)).collect()
}

/// `dir` made absolute, from the server's folder; as it is if it cannot be.
fn absolute(dir: &Path) -> PathBuf {
    std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf())
}

/// `name`'s change in `changes`, and the name it has there.
fn lookup<'a>(changes: &'a Changes, name: &str) -> Option<(&'a str, &'a Option<String>)> {
    (changes.iter())
        .find(|(k, _)| same_name(k, name))
        .map(|(k, v)| (k.as_str(), v))
}

/// Sets `name` in `out`, replacing a name that is the same one
/// ([`same_name`]). A [`SERVER_ONLY`] name is left alone.
fn set(out: &mut Changes, name: &str, value: Option<String>) {
    if server_only(name) {
        return;
    }
    out.retain(|k, _| !same_name(k, name));
    out.insert(name.to_string(), value);
}

/// The trailer H7 adds to the commits made in its threads, by default
/// (`[git] coauthor_trailer` changes it).
pub const COAUTHOR_TRAILER: &str =
    "Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>";

/// H7's git hooks, under its home: the server writes them on start.
pub const GIT_HOOKS: &str = "git-hooks";

/// Tells H7's `prepare-commit-msg` hook the trailer to add.
pub const TRAILER_VAR: &str = "H7_COAUTHOR_TRAILER";

/// Tells H7's hooks the folder git has them from, which is not the
/// repository's own.
pub const GIT_HOOKS_VAR: &str = "H7_GIT_HOOKS";

/// The trailer a thread in `cwd` adds to its commits, if any: config.toml's
/// `[git] coauthor` (default true) and `coauthor_trailer` in H7's `home`.
/// The folder's own `.h7/config.toml` may turn it off, never change it.
pub fn coauthor_trailer(home: &Path, cwd: &Path) -> Option<String> {
    let on = |value: Option<toml::Value>| value.and_then(|v| v.as_bool()) != Some(false);
    if !on(crate::home::setting(home, "git.coauthor")) {
        return None;
    }
    let folder = std::fs::read_to_string(cwd.join(".h7").join("config.toml")).ok();
    let folder = folder.and_then(|text| toml::from_str::<toml::Table>(&text).ok());
    let folder = folder.and_then(|t| t.get("git")?.get("coauthor").cloned());
    if !on(folder) {
        return None;
    }
    let trailer = crate::home::setting(home, "git.coauthor_trailer")
        .and_then(|v| v.as_str().map(|s| s.trim().to_string()))
        .unwrap_or_else(|| COAUTHOR_TRAILER.to_string());
    Some(trailer).filter(|t| !t.is_empty())
}

/// Makes every git a launch starts run H7's hooks in `hooks`, which add
/// `trailer` to its commits and then run the repository's own hooks:
/// `core.hooksPath` through `GIT_CONFIG_COUNT` (git 2.31 or later), after
/// the entries the launch (else the server) already has. Nothing is
/// written to the repository or the user's git config.
pub fn coauthor(
    out: &mut Changes,
    hooks: &Path,
    trailer: &str,
    server: &dyn Fn(&str) -> Option<String>,
) {
    let count = match lookup(out, "GIT_CONFIG_COUNT") {
        Some((_, value)) => value.clone(),
        None => server("GIT_CONFIG_COUNT"),
    };
    let n: usize = count.and_then(|c| c.trim().parse().ok()).unwrap_or(0);
    // Git for Windows's sh and git both take forward slashes.
    let mut dir = hooks.to_string_lossy().into_owned();
    if cfg!(windows) {
        dir = dir.replace('\\', "/");
    }
    set(
        out,
        &format!("GIT_CONFIG_KEY_{n}"),
        Some("core.hooksPath".into()),
    );
    set(out, &format!("GIT_CONFIG_VALUE_{n}"), Some(dir.clone()));
    set(out, "GIT_CONFIG_COUNT", Some((n + 1).to_string()));
    set(out, GIT_HOOKS_VAR, Some(dir));
    set(out, TRAILER_VAR, Some(trailer.to_string()));
}

/// The lines `/info` shows about a launch's environment in `cwd`:
/// `changes`, made of `kept` and `folder` (see [`launch`]). `server` reads
/// the server's own variables, which a launch has where `changes` leaves
/// them.
pub fn describe(
    kept: Option<&ThreadEnv>,
    changes: &Changes,
    folder: &Folder,
    cwd: &Path,
    server: &dyn Fn(&str) -> Option<String>,
) -> Vec<String> {
    let mut lines = Vec::new();
    if kept.is_none() {
        lines.push("environment: the server's (no shell's was kept)".to_string());
    }
    let get = |name: &str| -> Option<String> {
        match lookup(changes, name) {
            Some((_, value)) => value.clone(),
            None => server(name),
        }
    };
    match lookup(changes, "PATH") {
        Some((_, Some(path))) => {
            // An empty folder is the thread's own on Unix; Windows skips it.
            let mut dirs = std::env::split_paths(path)
                .filter(|d| !(cfg!(windows) && d.as_os_str().is_empty()));
            match dirs.next() {
                Some(first) => lines.push(format!(
                    "PATH: {} folders, first {}",
                    1 + dirs.count(),
                    match first.as_os_str().is_empty() {
                        true => ".".into(),
                        false => first.display().to_string(),
                    }
                )),
                None => lines.push("PATH: empty".to_string()),
            }
        }
        _ => lines.push("PATH: the server's".to_string()),
    }
    lines.push(format!("Python: {}", python(&get)));
    lines.push(format!("Node: {}", node(&get, cwd)));
    if kept.is_some_and(|k| k.get("FNM_MULTISHELL_PATH").is_some()) {
        lines.push(
            "fnm: not pinned, its PATH has the link of the shell that opened the thread, \
             which goes with that shell"
                .to_string(),
        );
    } else if kept.is_some_and(|k| k.pin_timed_out) {
        lines.push(
            "Node: not pinned (its PATH took too long to read), the one its PATH picks \
             at each launch"
                .to_string(),
        );
    }
    if let Some(kept) = kept {
        let others: Vec<&str> = (kept.vars.keys())
            .map(String::as_str)
            .filter(|k| !same_name(k, "PATH"))
            .collect();
        if !others.is_empty() {
            lines.push(format!("kept: {}", others.join(", ")));
        }
    }
    lines.push(match folder {
        Folder::None => format!(".h7/{FILE}: none"),
        Folder::Loaded(env) => {
            let mut what: Vec<String> = Vec::new();
            if !env.path.is_empty() {
                what.push(match std::env::join_paths(folder_path(env, cwd)) {
                    Ok(_) => format!("{} on PATH", env.path.len()),
                    Err(e) => format!("path not used ({e})"),
                });
            }
            what.extend(env.vars.keys().filter(|k| !server_only(k)).cloned());
            format!(".h7/{FILE}: {}", none_if_empty(&what.join(", ")))
        }
        Folder::Untrusted => format!(".h7/{FILE}: not read, the folder is not trusted"),
        Folder::Broken(why) => format!(".h7/{FILE}: not read, {why}"),
    });
    if let Some((_, Some(trailer))) = lookup(changes, TRAILER_VAR) {
        lines.push(format!("git: commits get {trailer:?}"));
    }
    lines
}

/// Volta's home when `VOLTA_HOME` is not set: `%LOCALAPPDATA%\Volta` on
/// Windows, `~/.volta` elsewhere. `get` reads the variables.
fn volta_default_home(get: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if cfg!(windows) {
        Some(PathBuf::from(get("LOCALAPPDATA")?).join("Volta"))
    } else {
        Some(PathBuf::from(get("HOME")?).join(".volta"))
    }
}

fn none_if_empty(text: &str) -> &str {
    if text.is_empty() { "empty" } else { text }
}

/// The Python an environment picks; `get` reads its variables.
fn python(get: &dyn Fn(&str) -> Option<String>) -> String {
    if let Some(venv) = get("VIRTUAL_ENV") {
        return format!("venv {venv}");
    }
    if let Some(conda) = get("CONDA_DEFAULT_ENV").or_else(|| get("CONDA_PREFIX")) {
        return format!("conda {conda}");
    }
    if let Some(version) = get("PYENV_VERSION") {
        return format!("pyenv {version}");
    }
    "from PATH".to_string()
}

/// The Node a launch in `cwd` runs: the first PATH folder that has one
/// (a relative one from `cwd`), with its version when the folder tells
/// it (`.../versions/node/v20.11.0/bin`) and the manager that put it
/// there. `get` reads its variables.
fn node(get: &dyn Fn(&str) -> Option<String>, cwd: &Path) -> String {
    let nvm = get("NVM_BIN").map(PathBuf::from);
    let volta = (get("VOLTA_HOME").map(PathBuf::from)).or_else(|| volta_default_home(get));
    let dirs = get("PATH")
        .map(|p| h7_backend::proc::from_folder(std::ffi::OsStr::new(&p), &absolute(cwd)))
        .unwrap_or_default();
    for dir in dirs {
        // A folder whose Node was removed: a later one runs.
        if !has_node(&dir) {
            continue;
        }
        let parts: Vec<String> = (dir.components())
            .filter_map(|c| c.as_os_str().to_str().map(str::to_string))
            .collect();
        let manager = if nvm.as_ref().is_some_and(|n| *n == dir) {
            Some("nvm")
        } else if parts
            .windows(2)
            .any(|w| w[0] == "node-versions" && is_version(&w[1]))
        {
            // fnm's, pinned when the thread was opened (see
            // `ThreadEnv::pin_fnm`).
            Some("fnm")
        } else if volta.as_ref().is_some_and(|v| dir.starts_with(v)) {
            Some("volta")
        } else {
            None
        };
        return match (manager, version_in(&dir)) {
            (Some(manager), Some(version)) => format!("{version} ({manager})"),
            // Volta's shim: it picks by the folder it runs in.
            (Some(manager), None) => format!("{manager}'s, by folder"),
            (None, Some(version)) => format!("{version} ({})", dir.display()),
            (None, None) => format!("from {}", dir.display()),
        };
    }
    "none on PATH".to_string()
}

/// The Node version folder `dir` names: the last of its parts that is a
/// version (`v20.11.0` or `20.11.0`), as `v20.11.0`.
fn version_in(dir: &Path) -> Option<String> {
    let parts: Vec<&str> = (dir.components())
        .filter_map(|c| c.as_os_str().to_str())
        .collect();
    (parts.iter().rev())
        .find(|p| is_version(p) || is_version(&format!("v{p}")))
        .map(|p| format!("v{}", p.trim_start_matches('v')))
}

/// `v20.11.0`.
fn is_version(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('v') else {
        return false;
    };
    let parts: Vec<&str> = rest.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(vars: &[(&str, &str)]) -> Vec<(String, String)> {
        vars.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn joined(dirs: &[&str]) -> String {
        std::env::join_paths(dirs).unwrap().into_string().unwrap()
    }

    /// A server with no variables of its own.
    fn bare(_: &str) -> Option<String> {
        None
    }

    /// A temp folder, and its path with no links in it (macOS's temp
    /// folder is under one), so a pinned folder is the one a test made.
    fn real_temp() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let real = plain(std::fs::canonicalize(dir.path()).unwrap());
        (dir, real)
    }

    #[test]
    fn only_allowed_variables_are_kept_never_secrets() {
        let env = ThreadEnv::capture(shell(&[
            ("PATH", "/a"),
            ("VIRTUAL_ENV", "/p/.venv"),
            ("GITHUB_TOKEN", "secret"),
            ("AWS_SECRET_ACCESS_KEY", "secret"),
            ("HOME", "/home/u"),
        ]));
        let names: Vec<&str> = env.vars.keys().map(String::as_str).collect();
        assert_eq!(names, ["PATH", "VIRTUAL_ENV"]);
    }

    #[test]
    fn the_shell_can_allow_more_names() {
        let env = ThreadEnv::capture(shell(&[
            ("H7_ENV_ALLOW", "AWS_PROFILE, KUBECONFIG"),
            ("AWS_PROFILE", "dev"),
            ("KUBECONFIG", "/k"),
            ("GITHUB_TOKEN", "secret"),
        ]));
        assert_eq!(env.get("AWS_PROFILE"), Some("dev"));
        assert_eq!(env.get("KUBECONFIG"), Some("/k"));
        assert_eq!(env.get("GITHUB_TOKEN"), None);
    }

    #[test]
    fn names_differ_by_case_except_on_windows() {
        let env = ThreadEnv::capture(shell(&[
            ("Path", r"C:\a"),
            ("virtual_env", "/v"),
            ("H7_ENV_ALLOW", "aws_profile"),
            ("AWS_PROFILE", "dev"),
        ]));
        let out = launch(Some(&env), &Folder::None, Path::new("."), &bare);
        if cfg!(windows) {
            assert_eq!(env.get("PATH"), Some(r"C:\a"));
            assert_eq!(out.get("Path"), Some(&Some(r"C:\a".to_string())));
            assert!(!out.contains_key("PATH"));
            assert_eq!(env.get("VIRTUAL_ENV"), Some("/v"));
            assert!(!out.contains_key("VIRTUAL_ENV"));
            assert_eq!(env.get("AWS_PROFILE"), Some("dev"));
        } else {
            // `Path` and `virtual_env` are other variables than the
            // allowed ones: not kept, and the server's venv is removed.
            assert_eq!(env.get("PATH"), None);
            assert_eq!(env.get("virtual_env"), None);
            assert_eq!(out.get("VIRTUAL_ENV"), Some(&None));
            assert_eq!(env.get("AWS_PROFILE"), None);
        }
    }

    #[test]
    fn a_folder_variable_replaces_only_the_same_name() {
        let kept = ThreadEnv::capture(shell(&[("PATH", "/shell/bin")]));
        let file = Folder::Loaded(FolderEnv {
            path: Vec::new(),
            vars: BTreeMap::from([("Path".to_string(), "/folder".to_string())]),
        });
        let out = launch(Some(&kept), &file, Path::new("/w"), &bare);
        if cfg!(windows) {
            assert_eq!(out.get("Path"), Some(&Some("/folder".to_string())));
            assert!(!out.contains_key("PATH"));
        } else {
            assert_eq!(out["PATH"].as_deref(), Some("/shell/bin"));
            assert_eq!(out["Path"].as_deref(), Some("/folder"));
        }
    }

    #[test]
    fn two_shells_give_two_environments() {
        let (_dir, root) = real_temp();
        let nvm = root.join("n/versions/node/v20.11.0/bin");
        node_in(&nvm);
        let nvm = nvm.to_str().unwrap();
        let one = ThreadEnv::capture(shell(&[
            ("PATH", "/one/bin"),
            ("VIRTUAL_ENV", "/one/.venv"),
        ]));
        let two = ThreadEnv::capture(shell(&[("PATH", nvm), ("NVM_BIN", nvm)]));
        let a = launch(Some(&one), &Folder::None, Path::new("/one"), &bare);
        let b = launch(Some(&two), &Folder::None, Path::new("/two"), &bare);
        assert_eq!(a["PATH"].as_deref(), Some("/one/bin"));
        assert_eq!(b["PATH"].as_deref(), Some(nvm));
        assert_eq!(a["VIRTUAL_ENV"].as_deref(), Some("/one/.venv"));
        // The second shell had no venv: the server's own is removed.
        assert_eq!(b["VIRTUAL_ENV"], None);
        assert!(b.contains_key("VIRTUAL_ENV"));
        assert_eq!(a["NVM_BIN"], None);
        let lines = describe(Some(&two), &b, &Folder::None, Path::new("/two"), &bare);
        assert!(lines.contains(&"Node: v20.11.0 (nvm)".into()), "{lines:?}");
        let lines = describe(Some(&one), &a, &Folder::None, Path::new("/one"), &bare);
        assert!(
            lines.contains(&"Python: venv /one/.venv".into()),
            "{lines:?}"
        );
    }

    #[test]
    fn a_custom_allowed_name_the_shell_lacks_is_removed() {
        let server = |name: &str| match name {
            "H7_ENV_ALLOW" => Some("KUBECONFIG".to_string()),
            "KUBECONFIG" => Some("/server/kube".to_string()),
            "AWS_PROFILE" => Some("server".to_string()),
            _ => None,
        };
        // Named by the thread's own H7_ENV_ALLOW.
        let kept = ThreadEnv::capture(shell(&[("PATH", "/a"), ("H7_ENV_ALLOW", "AWS_PROFILE")]));
        let out = launch(Some(&kept), &Folder::None, Path::new("."), &server);
        assert_eq!(out.get("AWS_PROFILE"), Some(&None));
        // Named by the server's.
        assert_eq!(out.get("KUBECONFIG"), Some(&None));
        // One the shell has is set, not removed.
        let kept = ThreadEnv::capture(shell(&[
            ("H7_ENV_ALLOW", "AWS_PROFILE"),
            ("AWS_PROFILE", "dev"),
        ]));
        let out = launch(Some(&kept), &Folder::None, Path::new("."), &server);
        assert_eq!(out["AWS_PROFILE"].as_deref(), Some("dev"));
        // Never PATH.
        assert!(!out.contains_key("PATH"));
    }

    #[test]
    fn claude_config_dir_stays_the_servers() {
        let kept = ThreadEnv::capture(shell(&[
            ("H7_ENV_ALLOW", "CLAUDE_CONFIG_DIR"),
            ("CLAUDE_CONFIG_DIR", "/elsewhere"),
        ]));
        assert_eq!(kept.get("CLAUDE_CONFIG_DIR"), None);
        let file = Folder::Loaded(FolderEnv {
            path: Vec::new(),
            vars: BTreeMap::from([("CLAUDE_CONFIG_DIR".to_string(), "/folder".to_string())]),
        });
        let server = |name: &str| (name == "H7_ENV_ALLOW").then(|| "CLAUDE_CONFIG_DIR".to_string());
        let out = launch(Some(&kept), &file, Path::new("."), &server);
        assert!(!out.contains_key("CLAUDE_CONFIG_DIR"), "{out:?}");
    }

    #[test]
    fn without_a_kept_environment_nothing_changes() {
        assert!(launch(None, &Folder::None, Path::new("."), &bare).is_empty());
        let lines = describe(None, &Changes::new(), &Folder::None, Path::new("."), &bare);
        assert_eq!(lines[0], "environment: the server's (no shell's was kept)");
        assert_eq!(lines[1], "PATH: the server's");
    }

    #[test]
    fn the_folder_file_is_read_only_when_trusted() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(folder(dir.path(), true), Folder::None);
        std::fs::create_dir(dir.path().join(".h7")).unwrap();
        std::fs::write(
            dir.path().join(".h7").join(FILE),
            "path = [\"bin\"]\n[vars]\nRUST_LOG = \"debug\"\n",
        )
        .unwrap();
        assert_eq!(folder(dir.path(), false), Folder::Untrusted);
        let Folder::Loaded(env) = folder(dir.path(), true) else {
            panic!("not loaded");
        };
        assert_eq!(env.path, [PathBuf::from("bin")]);
        assert_eq!(env.vars["RUST_LOG"], "debug");
    }

    #[test]
    fn a_broken_folder_file_is_said_and_not_used() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".h7")).unwrap();
        std::fs::write(dir.path().join(".h7").join(FILE), "nope = 1\n").unwrap();
        let read = folder(dir.path(), true);
        assert!(matches!(read, Folder::Broken(_)), "{read:?}");
        assert!(launch(None, &read, dir.path(), &bare).is_empty());
        let lines = describe(None, &Changes::new(), &read, dir.path(), &bare);
        assert!(lines.last().unwrap().starts_with(".h7/env.toml: not read"));
    }

    #[test]
    fn the_folder_file_sets_variables_and_goes_first_on_path() {
        let cwd = Path::new("/w");
        let kept = ThreadEnv::capture(shell(&[("PATH", "/shell/bin")]));
        let file = Folder::Loaded(FolderEnv {
            path: vec![PathBuf::from("bin")],
            vars: BTreeMap::from([
                ("RUST_LOG".to_string(), "debug".to_string()),
                ("VIRTUAL_ENV".to_string(), "/w/.venv".to_string()),
            ]),
        });
        let server = |name: &str| (name == "PATH").then(|| "/server/bin".to_string());
        let out = launch(Some(&kept), &file, cwd, &server);
        let bin = std::path::absolute(cwd).unwrap().join("bin");
        let want = joined(&[bin.to_str().unwrap(), "/shell/bin"]);
        assert_eq!(out["PATH"].as_deref(), Some(want.as_str()));
        assert_eq!(out["RUST_LOG"].as_deref(), Some("debug"));
        // `/info` tells what the launch has, the folder's part too.
        let lines = describe(Some(&kept), &out, &file, cwd, &server);
        let first = format!("PATH: 2 folders, first {}", bin.display());
        assert!(lines.contains(&first), "{lines:?}");
        assert!(lines.contains(&"Python: venv /w/.venv".into()), "{lines:?}");
        // Without a kept PATH, the server's comes after the folder's.
        let out = launch(None, &file, cwd, &server);
        let want = joined(&[bin.to_str().unwrap(), "/server/bin"]);
        assert_eq!(out["PATH"].as_deref(), Some(want.as_str()));
        assert_eq!(
            describe(None, &out, &file, cwd, &server).last().unwrap(),
            ".h7/env.toml: 1 on PATH, RUST_LOG, VIRTUAL_ENV"
        );
    }

    #[test]
    fn home_stays_the_servers_so_claude_keeps_its_chats() {
        // The server has no CLAUDE_CONFIG_DIR: Claude keeps its chats in
        // the home's `.claude`, which a thread must not move.
        let kept = ThreadEnv::capture(shell(&[
            ("H7_ENV_ALLOW", "HOME,USERPROFILE"),
            ("HOME", "/elsewhere"),
            ("USERPROFILE", r"C:\elsewhere"),
        ]));
        assert_eq!(kept.get("HOME"), None);
        assert_eq!(kept.get("USERPROFILE"), None);
        let file = Folder::Loaded(FolderEnv {
            path: Vec::new(),
            vars: BTreeMap::from([("HOME".to_string(), "/folder".to_string())]),
        });
        let server = |name: &str| (name == "HOME").then(|| "/home/u".to_string());
        let out = launch(Some(&kept), &file, Path::new("."), &server);
        assert!(!out.contains_key("HOME"), "{out:?}");
        assert!(!out.contains_key("USERPROFILE"), "{out:?}");
        assert!(!out.contains_key("CLAUDE_CONFIG_DIR"), "{out:?}");
    }

    #[cfg(unix)]
    #[test]
    fn fnms_node_is_pinned_to_the_version_the_shell_had() {
        let dir = tempfile::tempdir().unwrap();
        let version = dir.path().join("node-versions/v20.11.0/installation");
        node_in(&version.join("bin"));
        let link = dir.path().join("fnm_multishells/123_456");
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&version, &link).unwrap();
        let path = joined(&[link.join("bin").to_str().unwrap(), "/usr/bin"]);
        let kept = ThreadEnv::capture(shell(&[
            ("PATH", path.as_str()),
            ("FNM_MULTISHELL_PATH", link.to_str().unwrap()),
        ]));
        let real = std::fs::canonicalize(&version).unwrap().join("bin");
        let want = joined(&[real.to_str().unwrap(), "/usr/bin"]);
        assert_eq!(kept.get("PATH"), Some(want.as_str()));
        // The shell's link is not kept: `fnm use` there moves it.
        assert_eq!(kept.get("FNM_MULTISHELL_PATH"), None);
        // A later `fnm use` in the shell changes nothing for the thread.
        std::fs::remove_file(&link).unwrap();
        let out = launch(Some(&kept), &Folder::None, Path::new("/w"), &bare);
        assert_eq!(out["PATH"].as_deref(), Some(want.as_str()));
        assert_eq!(out.get("FNM_MULTISHELL_PATH"), Some(&None));
        let lines = describe(Some(&kept), &out, &Folder::None, Path::new("/w"), &bare);
        assert!(lines.contains(&"Node: v20.11.0 (fnm)".into()), "{lines:?}");
    }

    #[test]
    fn fnms_version_is_told_from_the_path() {
        let (_dir, root) = real_temp();
        let bin = root.join("f/node-versions/v18.2.0/installation/bin");
        node_in(&bin);
        let kept = ThreadEnv::capture(shell(&[("PATH", bin.to_str().unwrap())]));
        let out = launch(Some(&kept), &Folder::None, Path::new("/w"), &bare);
        let lines = describe(Some(&kept), &out, &Folder::None, Path::new("/w"), &bare);
        assert!(lines.contains(&"Node: v18.2.0 (fnm)".into()), "{lines:?}");
    }

    /// A `node` program in `dir`.
    fn node_in(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        let file = dir.join(if cfg!(windows) { "node.exe" } else { "node" });
        std::fs::write(&file, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    /// Volta's home in `dir`, its default Node `version`, installed.
    fn volta_default_is(dir: &Path, version: &str) -> PathBuf {
        volta_defaults_are(dir, version, None)
    }

    /// Volta's home in `dir`, its default Node `version` and npm `npm`
    /// (`volta install npm@10`), installed.
    fn volta_defaults_are(dir: &Path, version: &str, npm: Option<&str>) -> PathBuf {
        let image = dir.join("tools/image/node").join(version);
        let bin = if cfg!(windows) {
            image
        } else {
            image.join("bin")
        };
        node_in(&bin);
        std::fs::create_dir_all(dir.join("tools/user")).unwrap();
        let npm = npm.map_or("null".to_string(), |v| format!("\"{v}\""));
        let platform = format!(r#"{{"node":{{"runtime":"{version}","npm":{npm}}}}}"#);
        std::fs::write(dir.join("tools/user/platform.json"), platform).unwrap();
        bin
    }

    #[test]
    fn voltas_default_node_is_kept_unless_the_project_pins_one() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("volta");
        let v20 = volta_default_is(&home, "20.11.0");
        let shims = home.join("bin");
        node_in(&shims);
        let path = joined(&[shims.to_str().unwrap(), "/usr/bin"]);
        let kept = ThreadEnv::capture(shell(&[
            ("PATH", path.as_str()),
            ("VOLTA_HOME", home.to_str().unwrap()),
        ]));
        // `volta install node@22` in any shell after the thread opened.
        volta_default_is(&home, "22.1.0");
        let work = dir.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let out = launch(Some(&kept), &Folder::None, &work, &bare);
        let want = joined(&[v20.to_str().unwrap(), shims.to_str().unwrap(), "/usr/bin"]);
        assert_eq!(out["PATH"].as_deref(), Some(want.as_str()));
        let lines = describe(Some(&kept), &out, &Folder::None, &work, &bare);
        assert!(
            lines.contains(&"Node: v20.11.0 (volta)".into()),
            "{lines:?}"
        );
        // It survives the server's restart.
        let text = serde_json::to_string(&kept).unwrap();
        assert_eq!(serde_json::from_str::<ThreadEnv>(&text).unwrap(), kept);
        // A project that pins its Node gets it from Volta's shim.
        std::fs::write(work.join("package.json"), r#"{"volta":{"node":"18.0.0"}}"#).unwrap();
        let out = launch(Some(&kept), &Folder::None, &work, &bare);
        assert_eq!(out["PATH"].as_deref(), Some(path.as_str()));
        let lines = describe(Some(&kept), &out, &Folder::None, &work, &bare);
        assert!(
            lines.contains(&"Node: volta's, by folder".into()),
            "{lines:?}"
        );
    }

    #[test]
    fn voltas_default_is_kept_only_when_its_shim_runs_node() {
        let (_dir, root) = real_temp();
        let home = root.join("volta");
        volta_default_is(&home, "20.11.0");
        let shims = home.join("bin");
        node_in(&shims);
        // nvm's Node before Volta's shims: the shell runs nvm's.
        let nvm = root.join("nvm/versions/node/v18.0.0/bin");
        node_in(&nvm);
        let path = joined(&[nvm.to_str().unwrap(), shims.to_str().unwrap()]);
        let kept = ThreadEnv::capture(shell(&[
            ("PATH", path.as_str()),
            ("VOLTA_HOME", home.to_str().unwrap()),
        ]));
        assert_eq!(kept.volta_node, None);
        let out = launch(Some(&kept), &Folder::None, &root, &bare);
        assert_eq!(out["PATH"].as_deref(), Some(path.as_str()));
        // Volta's shims not on PATH at all.
        let kept = ThreadEnv::capture(shell(&[
            ("PATH", nvm.to_str().unwrap()),
            ("VOLTA_HOME", home.to_str().unwrap()),
        ]));
        assert_eq!(kept.volta_node, None);
        // A folder without Node before the shims changes nothing.
        let empty = root.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let path = joined(&[empty.to_str().unwrap(), shims.to_str().unwrap()]);
        let kept = ThreadEnv::capture(shell(&[
            ("PATH", path.as_str()),
            ("VOLTA_HOME", home.to_str().unwrap()),
        ]));
        assert!(kept.volta_node.is_some());
    }

    #[test]
    fn voltas_npm_pin_comes_before_its_node() {
        let (_dir, root) = real_temp();
        let home = root.join("volta");
        let shims = home.join("bin");
        node_in(&shims);
        let path = joined(&[shims.to_str().unwrap(), "/usr/bin"]);
        let capture = || {
            ThreadEnv::capture(shell(&[
                ("PATH", path.as_str()),
                ("VOLTA_HOME", home.to_str().unwrap()),
            ]))
        };
        // `volta install npm@10.8.0`, not installed (yet): no Node pin,
        // whose folder's bundled npm would win.
        let v20 = volta_defaults_are(&home, "20.11.0", Some("10.8.0"));
        let kept = capture();
        assert_eq!(
            (kept.volta_node.clone(), kept.volta_npm.clone()),
            (None, None)
        );
        // Installed: its folder first, then the Node's.
        let npm = home.join("tools/image/npm").join("10.8.0").join("bin");
        std::fs::create_dir_all(&npm).unwrap();
        let file = npm.join(if cfg!(windows) { "npm.cmd" } else { "npm" });
        std::fs::write(&file, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let kept = capture();
        assert_eq!(kept.volta_npm, Some(npm.clone()));
        let out = launch(Some(&kept), &Folder::None, &root, &bare);
        let want = joined(&[
            npm.to_str().unwrap(),
            v20.to_str().unwrap(),
            shims.to_str().unwrap(),
            "/usr/bin",
        ]);
        assert_eq!(out["PATH"].as_deref(), Some(want.as_str()));
    }

    #[test]
    fn voltas_pins_go_just_before_its_shims() {
        let (_dir, root) = real_temp();
        let home = root.join("volta");
        let v20 = volta_default_is(&home, "20.11.0");
        let shims = home.join("bin");
        node_in(&shims);
        // A folder before the shims with an npm of its own and no node.
        let tools = root.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::write(tools.join("npm"), "").unwrap();
        let path = joined(&[tools.to_str().unwrap(), shims.to_str().unwrap(), "/usr/bin"]);
        let kept = ThreadEnv::capture(shell(&[
            ("PATH", path.as_str()),
            ("VOLTA_HOME", home.to_str().unwrap()),
        ]));
        let out = launch(Some(&kept), &Folder::None, &root, &bare);
        let want = joined(&[
            tools.to_str().unwrap(),
            v20.to_str().unwrap(),
            shims.to_str().unwrap(),
            "/usr/bin",
        ]);
        assert_eq!(out["PATH"].as_deref(), Some(want.as_str()));
    }

    #[test]
    fn an_fnm_link_that_cannot_be_read_stays_and_info_says_so() {
        let (_dir, root) = real_temp();
        let link = root.join("fnm_multishells/123_456");
        let bin = link.join("bin");
        let path = joined(&[bin.to_str().unwrap(), "/usr/bin"]);
        let kept = ThreadEnv::capture(shell(&[
            ("PATH", path.as_str()),
            ("FNM_MULTISHELL_PATH", link.to_str().unwrap()),
        ]));
        assert_eq!(kept.get("PATH"), Some(path.as_str()));
        assert_eq!(kept.get("FNM_MULTISHELL_PATH"), link.to_str());
        let out = launch(Some(&kept), &Folder::None, &root, &bare);
        let lines = describe(Some(&kept), &out, &Folder::None, &root, &bare);
        assert!(
            lines.iter().any(|l| l.starts_with("fnm: not pinned")),
            "{lines:?}"
        );
    }

    #[test]
    fn a_folder_under_another_is_told_without_case_on_windows() {
        let base = Path::new(if cfg!(windows) {
            r"C:\Fnm\1_2"
        } else {
            "/Fnm/1_2"
        });
        let dir = base.join("bin");
        assert_eq!(under(&dir, base), Some(PathBuf::from("bin")));
        let lower = PathBuf::from(base.to_string_lossy().to_lowercase()).join("bin");
        let want = cfg!(windows).then(|| PathBuf::from("bin"));
        assert_eq!(under(&lower, base), want);
        assert_eq!(under(Path::new("/other/bin"), base), None);
    }

    #[test]
    fn a_relative_folder_with_node_before_voltas_shims_wins() {
        let (_dir, root) = real_temp();
        let home = root.join("volta");
        let v20 = volta_default_is(&home, "20.11.0");
        let shims = home.join("bin");
        node_in(&shims);
        let rel = Path::new("node_modules").join(".bin");
        let path = joined(&[rel.to_str().unwrap(), shims.to_str().unwrap(), "/usr/bin"]);
        let kept = ThreadEnv::capture(shell(&[
            ("PATH", path.as_str()),
            ("VOLTA_HOME", home.to_str().unwrap()),
        ]));
        assert!(kept.volta_node.is_some());
        // A project without a Node of its own there: Volta's default,
        // just before the shims.
        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let out = launch(Some(&kept), &Folder::None, &work, &bare);
        let want = joined(&[
            rel.to_str().unwrap(),
            v20.to_str().unwrap(),
            shims.to_str().unwrap(),
            "/usr/bin",
        ]);
        assert_eq!(out["PATH"].as_deref(), Some(want.as_str()));
        // One with its own Node there: it runs, from the thread's folder.
        node_in(&work.join(&rel));
        let out = launch(Some(&kept), &Folder::None, &work, &bare);
        assert_eq!(out["PATH"].as_deref(), Some(path.as_str()));
        let lines = describe(Some(&kept), &out, &Folder::None, &work, &bare);
        let want = format!("Node: from {}", work.join(&rel).display());
        assert!(lines.contains(&want), "{lines:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_node_this_user_cannot_run_is_skipped() {
        use std::os::unix::fs::PermissionsExt;
        // No execute bit at all: not even root may run it.
        let (_dir, root) = real_temp();
        let home = root.join("volta");
        volta_default_is(&home, "20.11.0");
        let shims = home.join("bin");
        node_in(&shims);
        let stale = root.join("stale");
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(stale.join("node"), "").unwrap();
        std::fs::set_permissions(stale.join("node"), std::fs::Permissions::from_mode(0o644))
            .unwrap();
        let path = joined(&[stale.to_str().unwrap(), shims.to_str().unwrap()]);
        let kept = ThreadEnv::capture(shell(&[
            ("PATH", path.as_str()),
            ("VOLTA_HOME", home.to_str().unwrap()),
        ]));
        assert!(kept.volta_node.is_some());
        let out = launch(Some(&kept), &Folder::None, &root, &bare);
        let lines = describe(Some(&kept), &out, &Folder::None, &root, &bare);
        assert!(
            lines.contains(&"Node: v20.11.0 (volta)".into()),
            "{lines:?}"
        );
    }

    #[test]
    fn info_skips_a_node_install_that_was_removed() {
        let (_dir, root) = real_temp();
        let nvm = root.join("nvm/versions/node/v20.11.0/bin");
        let other = root.join("other");
        node_in(&nvm);
        node_in(&other);
        let path = joined(&[nvm.to_str().unwrap(), other.to_str().unwrap()]);
        let nvm_bin = nvm.to_str().unwrap();
        let kept = ThreadEnv::capture(shell(&[("PATH", path.as_str()), ("NVM_BIN", nvm_bin)]));
        // `nvm uninstall 20.11.0` after the thread opened.
        std::fs::remove_dir_all(&nvm).unwrap();
        let out = launch(Some(&kept), &Folder::None, &root, &bare);
        let lines = describe(Some(&kept), &out, &Folder::None, &root, &bare);
        let want = format!("Node: from {}", other.display());
        assert!(lines.contains(&want), "{lines:?}");
    }

    #[test]
    fn a_slow_pin_never_holds_the_caller() {
        let env = ThreadEnv::allowed(shell(&[
            ("PATH", "/a"),
            ("FNM_MULTISHELL_PATH", "/fnm/1_2"),
            ("GITHUB_TOKEN", "x"),
        ]));
        assert_eq!(env.get("GITHUB_TOKEN"), None);
        let pinned = |env: ThreadEnv| ThreadEnv {
            vars: BTreeMap::from([("PATH".to_string(), "/pinned".to_string())]),
            ..env
        };
        // In time: the pinned one.
        let got = (env.clone()).pinned_by(std::time::Duration::from_secs(10), pinned);
        assert_eq!(got.get("PATH"), Some("/pinned"));
        // A pin that takes longer than the limit: as it is, at the limit.
        let start = std::time::Instant::now();
        let got = (env.clone()).pinned_by(std::time::Duration::from_millis(50), move |env| {
            std::thread::sleep(std::time::Duration::from_secs(3));
            pinned(env)
        });
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(got.vars, env.vars);
        assert!(got.pin_timed_out);
        // fnm's link is not pinned then: `/info` says so.
        let out = launch(Some(&got), &Folder::None, Path::new("/w"), &bare);
        let lines = describe(Some(&got), &out, &Folder::None, Path::new("/w"), &bare);
        assert!(
            lines.iter().any(|l| l.starts_with("fnm: not pinned")),
            "{lines:?}"
        );
        // Pinned, it is not kept, and nothing is said.
        let lines = describe(
            Some(&pinned(got)),
            &out,
            &Folder::None,
            Path::new("/w"),
            &bare,
        );
        assert!(!lines.iter().any(|l| l.starts_with("fnm:")), "{lines:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_folder_that_names_no_node_version_is_left_as_it_is() {
        // A Nix profile's bin: a link to one store generation, which a
        // rebuild replaces.
        let (_dir, root) = real_temp();
        let generation = root.join("nix/store/abc-profile/bin");
        node_in(&generation);
        let profile = root.join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        std::os::unix::fs::symlink(&generation, profile.join("bin")).unwrap();
        let path = joined(&[profile.join("bin").to_str().unwrap(), "/usr/bin"]);
        let kept = ThreadEnv::capture(shell(&[("PATH", path.as_str())]));
        assert_eq!(kept.get("PATH"), Some(path.as_str()));
        // Homebrew's `opt/node@20`: a link to a version folder that
        // `brew upgrade` deletes. Left as it is.
        let cellar = root.join("Cellar/node@20/20.11.0/bin");
        node_in(&cellar);
        std::fs::create_dir_all(root.join("opt/node@20")).unwrap();
        std::os::unix::fs::symlink(&cellar, root.join("opt/node@20/bin")).unwrap();
        let path = joined(&[root.join("opt/node@20/bin").to_str().unwrap(), "/usr/bin"]);
        let kept = ThreadEnv::capture(shell(&[("PATH", path.as_str())]));
        assert_eq!(kept.get("PATH"), Some(path.as_str()));
        // nvm-windows' link (`NVM_SYMLINK`), or one into its `NVM_HOME`,
        // is pinned.
        let version = root.join("nvm/v20.11.0");
        node_in(&version);
        std::os::unix::fs::symlink(&version, root.join("nodejs")).unwrap();
        let path = joined(&[root.join("nodejs").to_str().unwrap(), "/usr/bin"]);
        let want = joined(&[version.to_str().unwrap(), "/usr/bin"]);
        let link = root.join("nodejs");
        let kept = ThreadEnv::capture(shell(&[
            ("PATH", path.as_str()),
            ("NVM_SYMLINK", link.to_str().unwrap()),
        ]));
        assert_eq!(kept.get("PATH"), Some(want.as_str()));
        let home = root.join("nvm");
        let kept = ThreadEnv::capture(shell(&[
            ("PATH", path.as_str()),
            ("NVM_HOME", home.to_str().unwrap()),
        ]));
        assert_eq!(kept.get("PATH"), Some(want.as_str()));
        // Without either, the same link stays.
        let kept = ThreadEnv::capture(shell(&[("PATH", path.as_str())]));
        assert_eq!(kept.get("PATH"), Some(path.as_str()));
    }

    #[cfg(windows)]
    #[test]
    fn nvm_windows_node_is_pinned_to_the_version_the_shell_had() {
        // nvm-windows: one link (`C:\Program Files\nodejs`) for every
        // shell, which `nvm use` points at another version's folder.
        let dir = tempfile::tempdir().unwrap();
        let v20 = dir.path().join("nvm").join("v20.11.0");
        let v22 = dir.path().join("nvm").join("v22.1.0");
        node_in(&v20);
        node_in(&v22);
        let link = dir.path().join("nodejs");
        let junction = |to: &Path| {
            let made = std::process::Command::new("cmd")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(&link)
                .arg(to)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(made.success());
        };
        junction(&v20);
        let path = joined(&[link.to_str().unwrap(), r"C:\Windows"]);
        let kept = ThreadEnv::capture(shell(&[
            ("PATH", path.as_str()),
            ("NVM_SYMLINK", link.to_str().unwrap()),
        ]));
        // `nvm use 22` after the thread opened.
        std::fs::remove_dir(&link).unwrap();
        junction(&v22);
        let out = launch(Some(&kept), &Folder::None, dir.path(), &bare);
        let got = std::env::split_paths(out["PATH"].as_deref().unwrap())
            .next()
            .unwrap();
        assert_eq!(got, plain(std::fs::canonicalize(&v20).unwrap()));
        let lines = describe(Some(&kept), &out, &Folder::None, dir.path(), &bare);
        let node = lines.iter().find(|l| l.starts_with("Node: ")).unwrap();
        assert!(node.starts_with("Node: v20.11.0 ("), "{lines:?}");
        // Scoop's `nodejs\current`: a junction to a version folder that
        // `scoop cleanup` deletes. Left as it is.
        let scoop = dir.path().join("scoop").join("apps").join("nodejs");
        node_in(&scoop.join("21.6.1"));
        let made = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(scoop.join("current"))
            .arg(scoop.join("21.6.1"))
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(made.success());
        let path = joined(&[scoop.join("current").to_str().unwrap(), r"C:\Windows"]);
        let kept = ThreadEnv::capture(shell(&[
            ("PATH", path.as_str()),
            ("NVM_SYMLINK", link.to_str().unwrap()),
        ]));
        assert_eq!(kept.get("PATH"), Some(path.as_str()));
    }

    #[cfg(unix)]
    #[test]
    fn an_empty_unix_path_folder_is_counted_as_the_threads_own() {
        let kept = ThreadEnv::allowed(shell(&[("PATH", ":/usr/bin")]));
        let out = launch(Some(&kept), &Folder::None, Path::new("/w"), &bare);
        let lines = describe(Some(&kept), &out, &Folder::None, Path::new("/w"), &bare);
        assert!(
            lines.contains(&"PATH: 2 folders, first .".to_string()),
            "{lines:?}"
        );
    }

    #[test]
    fn a_pin_that_took_too_long_is_said_for_every_manager() {
        // nvm-windows or Volta: no fnm link, but `/info` still says it.
        let env = ThreadEnv {
            pin_timed_out: true,
            ..ThreadEnv::allowed(shell(&[("PATH", "/a"), ("NVM_HOME", "/nvm")]))
        };
        let out = launch(Some(&env), &Folder::None, Path::new("/w"), &bare);
        let lines = describe(Some(&env), &out, &Folder::None, Path::new("/w"), &bare);
        assert!(
            lines.iter().any(|l| l.starts_with("Node: not pinned")),
            "{lines:?}"
        );
        let env = ThreadEnv {
            pin_timed_out: false,
            ..env
        };
        let lines = describe(Some(&env), &out, &Folder::None, Path::new("/w"), &bare);
        assert!(!lines.iter().any(|l| l.contains("not pinned")), "{lines:?}");
    }

    #[cfg(unix)]
    #[test]
    fn voltas_default_home_on_unix_needs_no_volta_home() {
        // Volta's installer puts its home in `~/.volta`, with its shims in
        // its `bin`, and may set no `VOLTA_HOME`.
        let (_dir, root) = real_temp();
        let home = root.join("me").join(".volta");
        let v20 = volta_default_is(&home, "20.11.0");
        let shims = home.join("bin");
        node_in(&shims);
        let path = joined(&[shims.to_str().unwrap(), "/usr/bin"]);
        let me = root.join("me").to_str().unwrap().to_string();
        let server = move |name: &str| (name == "HOME").then(|| me.clone());
        let kept = ThreadEnv::allowed(shell(&[("PATH", path.as_str())])).pinned_with(&server);
        assert_eq!(kept.volta_node, Some(v20));
        // Not Volta's shims first: nothing kept.
        let kept = ThreadEnv::allowed(shell(&[("PATH", "/usr/bin")])).pinned_with(&server);
        assert_eq!(kept.volta_node, None);
    }

    #[cfg(windows)]
    #[test]
    fn voltas_default_home_on_windows_needs_no_volta_home() {
        // Volta's installer puts its shims in `Program Files\Volta` and
        // its home in `%LOCALAPPDATA%\Volta`, with no `VOLTA_HOME`.
        let (_dir, root) = real_temp();
        let home = root.join("local").join("Volta");
        let v20 = volta_default_is(&home, "20.11.0");
        let shims = root.join("Program Files").join("Volta");
        node_in(&shims);
        std::fs::write(shims.join("volta-shim.exe"), "").unwrap();
        let path = joined(&[shims.to_str().unwrap(), r"C:\Windows"]);
        let local = root.join("local").to_str().unwrap().to_string();
        let server = move |name: &str| (name == "LOCALAPPDATA").then(|| local.clone());
        let kept = ThreadEnv::allowed(shell(&[("PATH", path.as_str())])).pinned_with(&server);
        assert_eq!(kept.volta_node, Some(v20));
        // Not Volta's shims first: nothing kept.
        let kept = ThreadEnv::allowed(shell(&[("PATH", r"C:\Windows")])).pinned_with(&server);
        assert_eq!(kept.volta_node, None);
    }

    #[test]
    fn node_is_the_one_first_on_the_launchs_path() {
        // The shell's nvm, but the folder file puts another Node first.
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("node-local");
        node_in(&local);
        let nvm = "/n/versions/node/v20.11.0/bin";
        let kept = ThreadEnv::capture(shell(&[("PATH", nvm), ("NVM_BIN", nvm)]));
        let file = Folder::Loaded(FolderEnv {
            path: vec![local.clone()],
            vars: BTreeMap::new(),
        });
        let out = launch(Some(&kept), &file, dir.path(), &bare);
        let lines = describe(Some(&kept), &out, &file, dir.path(), &bare);
        let want = format!("Node: from {}", local.display());
        assert!(lines.contains(&want), "{lines:?}");
        // Without a Node on PATH, it says so.
        let kept = ThreadEnv::capture(shell(&[("PATH", "/none")]));
        let out = launch(Some(&kept), &Folder::None, dir.path(), &bare);
        let lines = describe(Some(&kept), &out, &Folder::None, dir.path(), &bare);
        assert!(lines.contains(&"Node: none on PATH".into()), "{lines:?}");
    }

    #[test]
    fn a_relative_folder_goes_on_path_from_the_threads_absolute_folder() {
        let file = Folder::Loaded(FolderEnv {
            path: vec![PathBuf::from("bin")],
            vars: BTreeMap::new(),
        });
        let out = launch(None, &file, Path::new("project"), &bare);
        let want = std::path::absolute("project").unwrap().join("bin");
        let path = out["PATH"].as_deref().unwrap();
        let first = std::env::split_paths(path).next().unwrap();
        assert_eq!(first, want);
        assert!(first.is_absolute());
    }

    #[test]
    fn a_folder_path_that_cannot_go_on_path_is_said() {
        // Unix cannot hold a folder with `:` on PATH, Windows one with `"`.
        let sep = if cfg!(windows) { "a\"b" } else { "a:b" };
        let file = Folder::Loaded(FolderEnv {
            path: vec![PathBuf::from(sep)],
            vars: BTreeMap::new(),
        });
        let server = |name: &str| (name == "PATH").then(|| "/server/bin".to_string());
        let out = launch(None, &file, Path::new("/w"), &server);
        assert!(!out.contains_key("PATH"), "{out:?}");
        let lines = describe(None, &out, &file, Path::new("/w"), &server);
        let last = lines.last().unwrap();
        assert!(last.starts_with(".h7/env.toml: path not used ("), "{last}");
    }

    /// The TUI sends only these names (`clients/tui/src/connection/env.ts`):
    /// checked here, as CI runs this crate's tests when either file changes.
    #[test]
    fn the_tui_sends_the_same_names() {
        let file =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../clients/tui/src/connection/env.ts");
        let text = std::fs::read_to_string(&file).unwrap();
        let block = &text[text.find("export const ALLOW").unwrap()..];
        let block = &block[..block.find(']').unwrap()];
        let names: Vec<&str> = block.split('"').skip(1).step_by(2).collect();
        assert_eq!(names, ALLOW);
    }

    #[test]
    fn it_survives_a_round_trip_through_json() {
        let env = ThreadEnv::capture(shell(&[("PATH", "/a"), ("GOPATH", "/g")]));
        let text = serde_json::to_string(&env).unwrap();
        assert_eq!(serde_json::from_str::<ThreadEnv>(&text).unwrap(), env);
    }

    #[test]
    fn coauthoring_points_git_at_h7s_hooks() {
        let mut out = Changes::new();
        coauthor(&mut out, Path::new("/h/git-hooks"), "A: b", &bare);
        assert_eq!(out["GIT_CONFIG_COUNT"].as_deref(), Some("1"));
        assert_eq!(out["GIT_CONFIG_KEY_0"].as_deref(), Some("core.hooksPath"));
        assert_eq!(out["GIT_CONFIG_VALUE_0"].as_deref(), Some("/h/git-hooks"));
        assert_eq!(out[GIT_HOOKS_VAR].as_deref(), Some("/h/git-hooks"));
        assert_eq!(out[TRAILER_VAR].as_deref(), Some("A: b"));
    }

    #[test]
    fn coauthoring_keeps_the_git_config_variables_already_set() {
        let server = |name: &str| (name == "GIT_CONFIG_COUNT").then(|| "2".to_string());
        let mut out = Changes::new();
        coauthor(&mut out, Path::new("/h/git-hooks"), "A: b", &server);
        assert_eq!(out["GIT_CONFIG_COUNT"].as_deref(), Some("3"));
        assert_eq!(out["GIT_CONFIG_KEY_2"].as_deref(), Some("core.hooksPath"));
        assert!(!out.contains_key("GIT_CONFIG_KEY_0"));
        // A launch's own count (a kept one) comes before the server's.
        let mut out = Changes::from([("GIT_CONFIG_COUNT".to_string(), Some("1".to_string()))]);
        coauthor(&mut out, Path::new("/h/git-hooks"), "A: b", &server);
        assert_eq!(out["GIT_CONFIG_COUNT"].as_deref(), Some("2"));
        assert_eq!(out["GIT_CONFIG_KEY_1"].as_deref(), Some("core.hooksPath"));
    }

    #[test]
    fn coauthoring_is_on_by_default_and_a_setting_turns_it_off() {
        let home = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let trailer = |h: &Path| coauthor_trailer(h, cwd.path());
        assert_eq!(trailer(home.path()).as_deref(), Some(COAUTHOR_TRAILER));
        let config = home.path().join("config.toml");
        std::fs::write(&config, "[git]\ncoauthor_trailer = \"Helped-by: me\"\n").unwrap();
        assert_eq!(trailer(home.path()).as_deref(), Some("Helped-by: me"));
        std::fs::write(&config, "[git]\ncoauthor = false\n").unwrap();
        assert_eq!(trailer(home.path()), None);
        std::fs::write(&config, "[git]\ncoauthor_trailer = \" \"\n").unwrap();
        assert_eq!(trailer(home.path()), None);
    }

    #[test]
    fn a_folder_can_turn_coauthoring_off_but_not_change_it() {
        let home = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        std::fs::create_dir(cwd.path().join(".h7")).unwrap();
        let file = cwd.path().join(".h7").join("config.toml");
        std::fs::write(&file, "[git]\ncoauthor_trailer = \"X: y\"\n").unwrap();
        let trailer = coauthor_trailer(home.path(), cwd.path());
        assert_eq!(trailer.as_deref(), Some(COAUTHOR_TRAILER));
        std::fs::write(&file, "[git]\ncoauthor = false\n").unwrap();
        assert_eq!(coauthor_trailer(home.path(), cwd.path()), None);
    }

    #[test]
    fn info_says_when_commits_are_coauthored() {
        let mut changes = Changes::new();
        let lines = describe(None, &changes, &Folder::None, Path::new("."), &bare);
        assert!(!lines.iter().any(|l| l.starts_with("git:")), "{lines:?}");
        coauthor(&mut changes, Path::new("/h/git-hooks"), "A: b", &bare);
        let lines = describe(None, &changes, &Folder::None, Path::new("."), &bare);
        assert!(
            lines.contains(&"git: commits get \"A: b\"".to_string()),
            "{lines:?}"
        );
    }
}
