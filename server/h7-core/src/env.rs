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

/// The folder file, under the folder's `.h7`.
pub const FILE: &str = "env.toml";

/// What a thread keeps of the shell that opened it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ThreadEnv {
    /// The allowed variables the shell had, by name.
    pub vars: BTreeMap<String, String>,
}

impl ThreadEnv {
    /// What a thread keeps of a shell's variables: those on [`ALLOW`] and
    /// those named in its `H7_ENV_ALLOW`. Names are matched without case
    /// (Windows has `Path`); an empty or odd name is dropped.
    pub fn capture(shell: impl IntoIterator<Item = (String, String)>) -> ThreadEnv {
        let shell: Vec<(String, String)> = shell.into_iter().collect();
        let extra: Vec<String> = shell
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(ALLOW_VAR))
            .flat_map(|(_, v)| v.split(',').map(|n| n.trim().to_ascii_uppercase()))
            .filter(|n| !n.is_empty())
            .collect();
        let vars = shell
            .into_iter()
            .filter(|(k, _)| good_name(k))
            .filter(|(k, _)| {
                let upper = k.to_ascii_uppercase();
                ALLOW.contains(&upper.as_str()) || extra.contains(&upper)
            })
            .collect();
        ThreadEnv { vars }
    }

    /// Its variable `name`, matched without case.
    pub fn get(&self, name: &str) -> Option<&str> {
        (self.vars.iter())
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// A name a process environment can hold.
fn good_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('=') && !name.contains('\0')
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

/// The changes to the server's environment for a launch in `cwd`: a value
/// sets a variable, `None` removes it.
///
/// With a kept environment, its variables are set, and an [`ALLOW`]ed
/// one it lacks is removed (but never PATH): a venv of the shell that
/// started the server does not leak into a thread opened without one. The
/// folder's file comes on top. `server_path` is the PATH a launch has
/// without a kept one.
pub fn launch(
    kept: Option<&ThreadEnv>,
    folder: &Folder,
    cwd: &Path,
    server_path: Option<String>,
) -> BTreeMap<String, Option<String>> {
    let mut out: BTreeMap<String, Option<String>> = BTreeMap::new();
    if let Some(kept) = kept {
        for name in ALLOW {
            if *name != "PATH" && kept.get(name).is_none() {
                out.insert((*name).to_string(), None);
            }
        }
        for (k, v) in &kept.vars {
            out.insert(k.clone(), Some(v.clone()));
        }
    }
    if let Folder::Loaded(env) = folder {
        for (k, v) in &env.vars {
            set(&mut out, k, v.clone());
        }
        if !env.path.is_empty() {
            let (key, base) = match out.iter().find(|(k, _)| k.eq_ignore_ascii_case("PATH")) {
                Some((k, v)) => (k.clone(), v.clone()),
                None => ("PATH".to_string(), server_path),
            };
            let first = env.path.iter().map(|p| cwd.join(p));
            let rest = base.iter().flat_map(std::env::split_paths);
            let joined = std::env::join_paths(first.chain(rest))
                .ok()
                .and_then(|p| p.into_string().ok());
            if let Some(joined) = joined {
                out.insert(key, Some(joined));
            }
        }
    }
    out
}

/// Sets `name` in `out`, replacing a name that differs only in case.
fn set(out: &mut BTreeMap<String, Option<String>>, name: &str, value: String) {
    out.retain(|k, _| !k.eq_ignore_ascii_case(name) || k == name);
    out.insert(name.to_string(), Some(value));
}

/// The lines `/info` shows about a thread's environment.
pub fn describe(kept: Option<&ThreadEnv>, folder: &Folder) -> Vec<String> {
    let mut lines = Vec::new();
    match kept {
        None => lines.push("environment: the server's (no shell's was kept)".to_string()),
        Some(kept) => {
            let path = kept.get("PATH").unwrap_or_default();
            let mut dirs = std::env::split_paths(path).filter(|d| !d.as_os_str().is_empty());
            match dirs.next() {
                Some(first) => lines.push(format!(
                    "PATH: {} folders, first {}",
                    1 + dirs.count(),
                    first.display()
                )),
                None => lines.push("PATH: the server's".to_string()),
            }
            lines.push(format!("Python: {}", python(kept)));
            lines.push(format!("Node: {}", node(kept)));
            let others: Vec<&str> = (kept.vars.keys())
                .map(String::as_str)
                .filter(|k| !k.eq_ignore_ascii_case("PATH"))
                .collect();
            if !others.is_empty() {
                lines.push(format!("kept: {}", others.join(", ")));
            }
        }
    }
    lines.push(match folder {
        Folder::None => format!(".h7/{FILE}: none"),
        Folder::Loaded(env) => {
            let mut what: Vec<String> = Vec::new();
            if !env.path.is_empty() {
                what.push(format!("{} on PATH", env.path.len()));
            }
            what.extend(env.vars.keys().cloned());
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

/// The Python a kept environment picks.
fn python(kept: &ThreadEnv) -> String {
    if let Some(venv) = kept.get("VIRTUAL_ENV") {
        return format!("venv {venv}");
    }
    if let Some(conda) = kept.get("CONDA_DEFAULT_ENV").or(kept.get("CONDA_PREFIX")) {
        return format!("conda {conda}");
    }
    if let Some(version) = kept.get("PYENV_VERSION") {
        return format!("pyenv {version}");
    }
    "from PATH".to_string()
}

/// The Node a kept environment picks: nvm's version, from `NVM_BIN`
/// (`.../versions/node/v20.11.0/bin`), else the manager it uses.
fn node(kept: &ThreadEnv) -> String {
    if let Some(bin) = kept.get("NVM_BIN") {
        let version = Path::new(bin)
            .components()
            .filter_map(|c| c.as_os_str().to_str())
            .find(|c| is_version(c));
        return match version {
            Some(v) => format!("{v} (nvm)"),
            None => format!("nvm {bin}"),
        };
    }
    if kept.get("VOLTA_HOME").is_some() {
        return "volta".to_string();
    }
    if kept.get("FNM_MULTISHELL_PATH").is_some() {
        return "fnm".to_string();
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
            ("H7_ENV_ALLOW", "aws_profile, KUBECONFIG"),
            ("AWS_PROFILE", "dev"),
            ("KUBECONFIG", "/k"),
            ("GITHUB_TOKEN", "secret"),
        ]));
        assert_eq!(env.get("AWS_PROFILE"), Some("dev"));
        assert_eq!(env.get("KUBECONFIG"), Some("/k"));
        assert_eq!(env.get("GITHUB_TOKEN"), None);
    }

    #[test]
    fn windows_path_is_matched_without_case() {
        let env = ThreadEnv::capture(shell(&[("Path", r"C:\a")]));
        assert_eq!(env.get("PATH"), Some(r"C:\a"));
        let out = launch(Some(&env), &Folder::None, Path::new("."), None);
        assert_eq!(out.get("Path"), Some(&Some(r"C:\a".to_string())));
        assert!(!out.contains_key("PATH"));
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
        let a = launch(Some(&one), &Folder::None, Path::new("/one"), None);
        let b = launch(Some(&two), &Folder::None, Path::new("/two"), None);
        assert_eq!(a["PATH"].as_deref(), Some("/one/bin"));
        assert_eq!(b["PATH"].as_deref(), Some("/two/bin"));
        assert_eq!(a["VIRTUAL_ENV"].as_deref(), Some("/one/.venv"));
        // The second shell had no venv: the server's own is removed.
        assert_eq!(b["VIRTUAL_ENV"], None);
        assert!(b.contains_key("VIRTUAL_ENV"));
        assert_eq!(a["NVM_BIN"], None);
        assert!(describe(Some(&two), &Folder::None).contains(&"Node: v20.11.0 (nvm)".into()));
        assert!(describe(Some(&one), &Folder::None).contains(&"Python: venv /one/.venv".into()));
    }

    #[test]
    fn without_a_kept_environment_nothing_changes() {
        assert!(launch(None, &Folder::None, Path::new("."), None).is_empty());
        assert_eq!(
            describe(None, &Folder::None)[0],
            "environment: the server's (no shell's was kept)"
        );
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
        assert!(launch(None, &read, dir.path(), None).is_empty());
        assert!(describe(None, &read)[1].starts_with(".h7/env.toml: not read"));
    }

    #[test]
    fn the_folder_file_sets_variables_and_goes_first_on_path() {
        let cwd = Path::new("/w");
        let kept = ThreadEnv::capture(shell(&[("PATH", "/shell/bin")]));
        let file = Folder::Loaded(FolderEnv {
            path: vec![PathBuf::from("bin")],
            vars: BTreeMap::from([("RUST_LOG".to_string(), "debug".to_string())]),
        });
        let out = launch(Some(&kept), &file, cwd, Some("/server/bin".into()));
        let bin = cwd.join("bin");
        let want = joined(&[bin.to_str().unwrap(), "/shell/bin"]);
        assert_eq!(out["PATH"].as_deref(), Some(want.as_str()));
        assert_eq!(out["RUST_LOG"].as_deref(), Some("debug"));
        // Without a kept PATH, the server's comes after the folder's.
        let out = launch(None, &file, cwd, Some("/server/bin".into()));
        let want = joined(&[bin.to_str().unwrap(), "/server/bin"]);
        assert_eq!(out["PATH"].as_deref(), Some(want.as_str()));
        assert_eq!(
            describe(None, &file)[1],
            ".h7/env.toml: 1 on PATH, RUST_LOG"
        );
    }

    #[test]
    fn it_survives_a_round_trip_through_json() {
        let env = ThreadEnv::capture(shell(&[("PATH", "/a"), ("GOPATH", "/g")]));
        let text = serde_json::to_string(&env).unwrap();
        assert_eq!(serde_json::from_str::<ThreadEnv>(&text).unwrap(), env);
    }
}
