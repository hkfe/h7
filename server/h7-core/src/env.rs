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
/// and what picks a toolchain.
pub const ALLOW: &[&str] = &[
    "PATH",
    // Python
    "VIRTUAL_ENV",
    "CONDA_PREFIX",
    "CONDA_DEFAULT_ENV",
    "PYENV_VERSION",
    // Node
    "NVM_BIN",
    "NVM_DIR",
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
}

impl ThreadEnv {
    /// What a thread keeps of a shell's variables: those on [`ALLOW`] and
    /// those named in its `H7_ENV_ALLOW`, never [`SERVER_ONLY`] ones.
    /// Names are matched as [`same_name`]; an empty or odd name is dropped.
    pub fn capture(shell: impl IntoIterator<Item = (String, String)>) -> ThreadEnv {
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
        let mut env = ThreadEnv { vars };
        env.pin_fnm();
        env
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
        self.vars.remove(&name);
        let Ok(target) = std::fs::canonicalize(&link) else {
            return;
        };
        let target = plain(target);
        let Some((_, path)) = (self.vars.iter_mut()).find(|(k, _)| same_name(k, "PATH")) else {
            return;
        };
        let dirs = std::env::split_paths(path.as_str()).map(|d| {
            let pinned = d.strip_prefix(&link).ok().map(|rest| target.join(rest));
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
    }
    if let Folder::Loaded(env) = folder {
        for (k, v) in &env.vars {
            set(&mut out, k, Some(v.clone()));
        }
        if !env.path.is_empty() {
            let (key, base) = match lookup(&out, "PATH") {
                Some((k, v)) => (k.to_string(), v.clone()),
                None => ("PATH".to_string(), server("PATH")),
            };
            let first = folder_path(env, cwd);
            let rest = base.iter().flat_map(std::env::split_paths);
            // A folder with the PATH separator in it cannot go on PATH:
            // none do then, and `/info` says why (see `describe`).
            let joined = std::env::join_paths(first.into_iter().chain(rest))
                .ok()
                .and_then(|p| p.into_string().ok());
            if let Some(joined) = joined {
                out.insert(key, Some(joined));
            }
        }
    }
    out
}

/// The folders a folder file puts first on PATH, for a thread in `cwd`:
/// relative ones from `cwd`, made absolute (a CLI runs in `cwd`, and
/// would take a relative folder from there again).
fn folder_path(env: &FolderEnv, cwd: &Path) -> Vec<PathBuf> {
    let cwd = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    env.path.iter().map(|p| cwd.join(p)).collect()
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
            let mut dirs = std::env::split_paths(path).filter(|d| !d.as_os_str().is_empty());
            match dirs.next() {
                Some(first) => lines.push(format!(
                    "PATH: {} folders, first {}",
                    1 + dirs.count(),
                    first.display()
                )),
                None => lines.push("PATH: empty".to_string()),
            }
        }
        _ => lines.push("PATH: the server's".to_string()),
    }
    lines.push(format!("Python: {}", python(&get)));
    lines.push(format!("Node: {}", node(&get)));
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
    lines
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

/// The Node an environment picks: nvm's version, from `NVM_BIN`
/// (`.../versions/node/v20.11.0/bin`), else the manager it uses.
fn node(get: &dyn Fn(&str) -> Option<String>) -> String {
    if let Some(bin) = get("NVM_BIN") {
        let version = Path::new(&bin)
            .components()
            .filter_map(|c| c.as_os_str().to_str())
            .find(|c| is_version(c))
            .map(str::to_string);
        return match version {
            Some(v) => format!("{v} (nvm)"),
            None => format!("nvm {bin}"),
        };
    }
    if get("VOLTA_HOME").is_some() {
        return "volta".to_string();
    }
    // fnm's, pinned when the thread was opened (see `ThreadEnv::pin_fnm`):
    // `.../node-versions/v20.11.0/installation/bin`.
    let fnm = (get("PATH").iter())
        .flat_map(std::env::split_paths)
        .find_map(|dir| {
            let parts: Vec<String> = (dir.components())
                .filter_map(|c| c.as_os_str().to_str().map(str::to_string))
                .collect();
            (parts.windows(2))
                .find(|w| w[0] == "node-versions" && is_version(&w[1]))
                .map(|w| w[1].clone())
        });
    if let Some(version) = fnm {
        return format!("{version} (fnm)");
    }
    "from PATH".to_string()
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
        let one = ThreadEnv::capture(shell(&[
            ("PATH", "/one/bin"),
            ("VIRTUAL_ENV", "/one/.venv"),
        ]));
        let two = ThreadEnv::capture(shell(&[
            ("PATH", "/two/bin"),
            ("NVM_BIN", "/n/versions/node/v20.11.0/bin"),
        ]));
        let a = launch(Some(&one), &Folder::None, Path::new("/one"), &bare);
        let b = launch(Some(&two), &Folder::None, Path::new("/two"), &bare);
        assert_eq!(a["PATH"].as_deref(), Some("/one/bin"));
        assert_eq!(b["PATH"].as_deref(), Some("/two/bin"));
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
        std::fs::create_dir_all(version.join("bin")).unwrap();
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
        let bin = Path::new("/f/node-versions/v18.2.0/installation/bin");
        let kept = ThreadEnv::capture(shell(&[("PATH", bin.to_str().unwrap())]));
        let out = launch(Some(&kept), &Folder::None, Path::new("/w"), &bare);
        let lines = describe(Some(&kept), &out, &Folder::None, Path::new("/w"), &bare);
        assert!(lines.contains(&"Node: v18.2.0 (fnm)".into()), "{lines:?}");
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
}
