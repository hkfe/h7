//! How a CLI backend process is launched: program lookup, secrets from the
//! vault, its process tree, and the CLI version check (spec 8, 11).

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use h7_backend_contract::Install;
use h7_warden::{SecretName, Vault, VaultError};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout};

use crate::codes;
use crate::session::{DriverError, MCP_TOKEN_ENV, SecretEnv, SessionStart};
use crate::tree::{self, ProcessTree};

/// The process to start. `env` holds plain values only, and the MCP
/// session token (which lives only as long as the session); `secrets`
/// names vault entries injected at spawn (spec 8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, Option<String>>,
    pub secrets: Vec<SecretEnv>,
    /// What to do when the program is missing (the manifest's install hint).
    pub hint: Option<String>,
}

impl LaunchSpec {
    pub fn new(program: impl Into<PathBuf>, cwd: impl Into<PathBuf>) -> LaunchSpec {
        LaunchSpec {
            program: program.into(),
            args: Vec::new(),
            cwd: cwd.into(),
            env: BTreeMap::new(),
            secrets: Vec::new(),
            hint: None,
        }
    }

    /// The same launch, naming what to install when the program is missing.
    pub fn with_hint(mut self, hint: Option<String>) -> LaunchSpec {
        self.hint = hint;
        self
    }

    /// `program` with `args`, in the start's folder, environment and secrets.
    /// With H7's MCP endpoint, its session token is in [`MCP_TOKEN_ENV`].
    pub fn from_start(program: PathBuf, args: Vec<String>, start: &SessionStart) -> LaunchSpec {
        let mut env = start.env.clone();
        if let Some(mcp) = &start.mcp {
            env.insert(MCP_TOKEN_ENV.to_owned(), Some(mcp.token.clone()));
        }
        LaunchSpec {
            program,
            args,
            cwd: start.cwd.clone(),
            env,
            secrets: start.secrets.clone(),
            hint: None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SpawnError {
    #[error("{program} is not on the PATH this thread runs with")]
    NotFound {
        program: String,
        /// The manifest's install hint: the next step.
        hint: Option<String>,
    },
    #[error("secret {secret} for {env} could not be given to the backend")]
    Secret {
        env: String,
        secret: String,
        #[source]
        source: VaultError,
    },
    #[error("could not start {program}")]
    Io {
        program: String,
        #[source]
        source: std::io::Error,
    },
    #[error("{program} started without its {pipe} pipe")]
    NoPipe { program: String, pipe: &'static str },
    #[error(transparent)]
    Driver(#[from] DriverError),
}

impl SpawnError {
    pub fn code(&self) -> &'static str {
        codes::SPAWN_FAILED
    }

    /// `NotFound` with `hint` as its next step; any other error as it is.
    pub(crate) fn with_hint(self, hint: Option<&String>) -> SpawnError {
        match self {
            SpawnError::NotFound { program, .. } => SpawnError::NotFound {
                program,
                hint: hint.cloned(),
            },
            other => other,
        }
    }
}

fn is_path_key(key: &str) -> bool {
    if cfg!(windows) {
        key.eq_ignore_ascii_case("PATH")
    } else {
        key == "PATH"
    }
}

/// The PATH a launch with `env` runs with: the one it sets (or removes),
/// else the server's.
pub fn effective_path(env: &BTreeMap<String, Option<String>>) -> Option<OsString> {
    match env.iter().find(|(key, _)| is_path_key(key)) {
        Some((_, value)) => value.as_ref().map(OsString::from),
        None => std::env::var_os("PATH"),
    }
}

/// The file `program` runs: a path as it is; a bare name, the first match
/// in `path`'s absolute folders (`windows`: `name.exe` or `name.cmd`, or the
/// name itself when it has an extension; elsewhere an executable `name`).
pub fn resolve_program(
    program: &Path,
    path: Option<&OsStr>,
    windows: bool,
) -> Result<PathBuf, SpawnError> {
    let not_found = || SpawnError::NotFound {
        program: program.display().to_string(),
        hint: None,
    };
    let bare = program.components().count() == 1;
    let Some(name) = program.to_str().filter(|_| bare) else {
        return Ok(program.to_path_buf());
    };
    let names: Vec<String> = if windows && Path::new(name).extension().is_none() {
        vec![format!("{name}.exe"), format!("{name}.cmd")]
    } else {
        vec![name.to_owned()]
    };
    let path = path.ok_or_else(not_found)?;
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| names.iter().map(|n| dir.join(n)).collect::<Vec<_>>())
        .find(|file| file.is_file() && (windows || executable(file)))
        .ok_or_else(not_found)
}

#[cfg(unix)]
fn executable(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(file).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn executable(_file: &Path) -> bool {
    true
}

fn is_shim(program: &Path) -> bool {
    program
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

/// `program` with the `.cmd` shim guard and the env changes.
pub(crate) fn plain(
    program: &Path,
    args: &[String],
    env: &BTreeMap<String, Option<String>>,
) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args);
    if cfg!(windows) && is_shim(program) {
        // A `.cmd` shim must not run a `node` from the current folder; set
        // before the launch env, which may still override it.
        cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
    }
    for (key, value) in env {
        match value {
            Some(value) => cmd.env(key, value),
            None => cmd.env_remove(key),
        };
    }
    cmd
}

/// The common part of every backend command: [`plain`], piped output, killed
/// on drop, and its own process tree.
pub(crate) fn base(
    program: &Path,
    args: &[String],
    env: &BTreeMap<String, Option<String>>,
) -> tokio::process::Command {
    let mut cmd = plain(program, args, env);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    tree::prepare(&mut cmd);
    cmd
}

/// The command for `spec`, with its secrets from `vault` in its environment.
/// Never format it: its `Debug` prints the environment, secrets included.
pub fn command(spec: &LaunchSpec, vault: &Vault) -> Result<tokio::process::Command, SpawnError> {
    let path = effective_path(&spec.env);
    let program = resolve_program(&spec.program, path.as_deref(), cfg!(windows))
        .map_err(|e| e.with_hint(spec.hint.as_ref()))?;
    let mut cmd = base(&program, &spec.args, &spec.env);
    cmd.current_dir(&spec.cwd);
    for secret in &spec.secrets {
        let fail = |source| SpawnError::Secret {
            env: secret.env.clone(),
            secret: secret.secret.clone(),
            source,
        };
        let name = SecretName::new(&secret.secret).map_err(fail)?;
        vault
            .inject(&[(secret.env.as_str(), &name)], &mut cmd)
            .map_err(fail)?;
    }
    Ok(cmd)
}

/// What `program --help` prints (stdout, then stderr), run in `cwd` with
/// `env`; `None` when it cannot start, fails to finish, or takes longer
/// than `timeout` (then its whole process tree is stopped).
pub async fn help_text(
    program: &Path,
    env: &BTreeMap<String, Option<String>>,
    cwd: &Path,
    timeout: Duration,
) -> Option<String> {
    let path = effective_path(env);
    let resolved = resolve_program(program, path.as_deref(), cfg!(windows)).ok()?;
    // A path is resolved as it is: a missing file stops here, unstarted.
    if !resolved.is_file() {
        return None;
    }
    let mut cmd = base(&resolved, &["--help".to_owned()], env);
    cmd.current_dir(cwd).stdin(Stdio::null());
    let child = cmd.spawn().ok()?;
    let tree = ProcessTree::of(&child);
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(out)) => Some(format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )),
        Ok(Err(_)) => None,
        Err(_) => {
            tree.kill();
            None
        }
    }
}

/// A started backend process and its pipes. Never formatted (no `Debug`).
pub struct Spawned {
    pub child: Child,
    pub tree: ProcessTree,
    pub stdin: ChildStdin,
    pub stdout: ChildStdout,
    pub stderr: ChildStderr,
    pub pid: Option<u32>,
}

/// Starts `spec`. Needs a tokio runtime.
pub fn spawn(spec: &LaunchSpec, vault: &Vault) -> Result<Spawned, SpawnError> {
    let program = spec.program.display().to_string();
    spawn_command(command(spec, vault)?, &program)
}

/// Starts a command [`command`] built, for `program`. Needs a tokio runtime.
pub fn spawn_command(
    mut cmd: tokio::process::Command,
    program: &str,
) -> Result<Spawned, SpawnError> {
    let program = program.to_owned();
    let io = |source| SpawnError::Io {
        program: program.clone(),
        source,
    };
    let mut child = cmd.spawn().map_err(io)?;
    // The tree first: the Job Object must hold the CLI before it starts children.
    let tree = ProcessTree::of(&child);
    let missing = |pipe: &'static str| SpawnError::NoPipe {
        program: program.clone(),
        pipe,
    };
    let stdin = child.stdin.take().ok_or_else(|| missing("stdin"))?;
    let stdout = child.stdout.take().ok_or_else(|| missing("stdout"))?;
    let stderr = child.stderr.take().ok_or_else(|| missing("stderr"))?;
    let pid = child.id();
    Ok(Spawned {
        child,
        tree,
        stdin,
        stdout,
        stderr,
        pid,
    })
}

/// An installed CLI and its version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detected {
    pub program: PathBuf,
    pub version: String,
    /// Newer than the version H7 was last checked against.
    pub drifted: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum DetectError {
    #[error(transparent)]
    Spawn(#[from] SpawnError),
    #[error("{program} did not print its version within {after:?}")]
    TimedOut { program: String, after: Duration },
    #[error("{program} printed no version H7 can read")]
    NoVersion { program: String },
    #[error("{program} {found} is older than {min}, the oldest H7 supports")]
    TooOld {
        program: String,
        found: String,
        min: String,
        hint: String,
    },
}

impl DetectError {
    pub fn code(&self) -> &'static str {
        match self {
            DetectError::Spawn(e) => e.code(),
            _ => codes::VERSION,
        }
    }
}

/// The first dotted number in `text` (`1.2`, `0.178.0`, `v1.2`).
pub fn parse_version(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let starts = i == 0 || !bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'v';
        if bytes[i].is_ascii_digit() && starts {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let candidate = text[start..i].trim_end_matches('.');
            if candidate.contains('.') {
                return Some(candidate.to_owned());
            }
        } else {
            i += 1;
        }
    }
    None
}

/// Compares two dotted versions number by number; a missing part is 0.
pub fn version_cmp(a: &str, b: &str) -> Ordering {
    let parts = |v: &str| {
        v.split('.')
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect::<Vec<u64>>()
    };
    let (a, b) = (parts(a), parts(b));
    for i in 0..a.len().max(b.len()) {
        let order = a
            .get(i)
            .copied()
            .unwrap_or(0)
            .cmp(&b.get(i).copied().unwrap_or(0));
        if order != Ordering::Equal {
            return order;
        }
    }
    Ordering::Equal
}

/// Runs `program` with the manifest's version arguments (stdin closed, no
/// window, its whole tree killed after `timeout`) and checks the version it
/// prints against `install`. Needs a tokio runtime.
pub async fn detect(
    program: &Path,
    install: &Install,
    env: &BTreeMap<String, Option<String>>,
    timeout: Duration,
) -> Result<Detected, DetectError> {
    let path = effective_path(env);
    let resolved = resolve_program(program, path.as_deref(), cfg!(windows))
        .map_err(|e| e.with_hint(Some(&install.hint)))?;
    let name = program.display().to_string();
    let mut cmd = base(&resolved, &install.version_args, env);
    cmd.stdin(Stdio::null());
    let child = cmd.spawn().map_err(|source| SpawnError::Io {
        program: name.clone(),
        source,
    })?;
    let tree = ProcessTree::of(&child);
    let output = match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Err(_) => {
            // The whole group: a stuck script's own children too.
            tree.kill();
            return Err(DetectError::TimedOut {
                program: name,
                after: timeout,
            });
        }
        Ok(Err(source)) => {
            return Err(SpawnError::Io {
                program: name,
                source,
            }
            .into());
        }
        Ok(Ok(output)) => output,
    };
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let version = parse_version(&text).ok_or_else(|| DetectError::NoVersion {
        program: name.clone(),
    })?;
    if let Some(min) = &install.min_version
        && version_cmp(&version, min) == Ordering::Less
    {
        return Err(DetectError::TooOld {
            program: name,
            found: version,
            min: min.clone(),
            hint: install.hint.clone(),
        });
    }
    let drifted = install
        .checked_version
        .as_ref()
        .is_some_and(|checked| version_cmp(&version, checked) == Ordering::Greater);
    Ok(Detected {
        program: resolved,
        version,
        drifted,
    })
}
