//! One Codex CLI app-server per chat.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::Receiver;
use std::thread;
use std::time::{Duration, Instant};

use h7_backend::proc::hide_console;
use h7_backend::tree::{self, Tree};
use h7_backend::{
    AskKind, Backend, Caps, Catalog, Driver, Effort, Event, Gate, H7Mode, Launch, Limits, ModeInfo,
    Probe, Thinking, live,
};

use crate::CodexDriver;

/// The backend's id, also in [`live`].
pub(crate) const ID: &str = "codex";

/// The experimental backend for the Codex CLI at `program`.
#[derive(Debug, Clone)]
pub struct CodexBackend {
    program: PathBuf,
}

impl CodexBackend {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
        }
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    /// The program a launch with `env` (`Launch::env`) runs: a bare file
    /// name (`codex`, `codex.cmd`) as found on the PATH it runs with, so
    /// on Windows the npm shim of the thread's PATH, not the server's (an
    /// error if it has none); any other as it is.
    fn program_in(
        &self,
        env: &std::collections::BTreeMap<String, Option<String>>,
    ) -> io::Result<PathBuf> {
        let bare = self.program.components().count() == 1;
        match self.program.to_str() {
            Some(name) if bare => {
                h7_backend::proc::on_path(name, cfg!(windows), h7_backend::proc::path_of(env))
            }
            _ => Ok(self.program.clone()),
        }
    }

    /// `codex app-server`, in a thread's environment `env` (see
    /// `Launch::env`), running `program` when the launch found it
    /// (`Launch::program`): the no-browser guard comes after it.
    fn command(
        &self,
        env: &std::collections::BTreeMap<String, Option<String>>,
        program: Option<&Path>,
    ) -> io::Result<Command> {
        let program = match program {
            Some(program) => program.to_path_buf(),
            None => self.program_in(env)?,
        };
        let mut command = program_command(&program);
        h7_backend::proc::no_folder_programs(&mut command, &program);
        h7_backend::proc::set_env(&mut command, env);
        command.arg("app-server").env("BROWSER", "none");
        hide_console(&mut command);
        tree::own_group(&mut command);
        Ok(command)
    }

    fn answers_help(&self) -> bool {
        let Ok(mut command) = self.command(&Default::default(), None) else {
            return false;
        };
        let Ok(mut child) = command
            .arg("--help")
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        let tree = Tree::of(&child);
        let start = Instant::now();
        let success = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.success(),
                Ok(None) if start.elapsed() < Duration::from_secs(10) => {
                    thread::sleep(Duration::from_millis(10));
                }
                _ => {
                    let _ = child.kill();
                    break false;
                }
            }
        };
        tree.kill();
        let _ = child.wait();
        success
    }
}

fn program_command(program: &Path) -> Command {
    // Rust runs a `.cmd` or `.bat` shim through cmd.exe itself, with its
    // arguments escaped.
    Command::new(program)
}

impl Backend for CodexBackend {
    fn id(&self) -> &str {
        ID
    }

    fn name(&self) -> &str {
        "Codex CLI"
    }

    fn caps(&self) -> Caps {
        Caps {
            text_deltas: true,
            thinking: Thinking::Summary,
            gate: Gate {
                asks: vec![AskKind::Commands, AskKind::Edits, AskKind::Permissions],
                // Only a running thread can report its actual sandbox.
                isolation: None,
            },
            questions: true,
            modes: catalog().modes.into_iter().map(|m| m.id).collect(),
            mode_live: true,
            model_live: true,
            effort: Effort::PerTurn,
            images: true,
            usage_limits: true,
            context: true,
            resume: true,
            compaction: true,
            steer: true,
            ..Caps::default()
        }
    }

    /// Off the session's lock: a bare name is looked up on the launch's
    /// PATH, its relative folders from the launch's folder.
    fn program_for(&self, launch: &Launch) -> io::Result<Option<PathBuf>> {
        h7_backend::proc::program_on(&self.program, &launch.env, &launch.cwd).map(Some)
    }

    fn probe(&self) -> Probe {
        let available = self.answers_help();
        Probe {
            available,
            why: (!available).then(|| {
                format!(
                    "{} did not answer app-server --help",
                    self.program.display()
                )
            }),
            ..Probe::default()
        }
    }

    fn catalog(&self) -> io::Result<Catalog> {
        // Codex lists its models only once a chat has started.
        Ok(live::apply(ID, &self.program, catalog()))
    }

    fn spawn(&self, launch: &Launch) -> io::Result<(Box<dyn Driver>, Receiver<Event>)> {
        if launch.fork {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Codex threads cannot be forked yet",
            ));
        }
        if !launch.project_settings {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "To start Codex, trust the folder first.",
            ));
        }
        let mut child = self
            .command(&launch.env, launch.program.as_deref())?
            .current_dir(&launch.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn().map_err(|error| {
                io::Error::new(error.kind(), format!(
                    "Could not start Codex ({}): {error}. Check the Codex CLI installation and backends.codex.program in config.toml.",
                    self.program.display(),
                ))
            })?;
        let tree = Tree::of(&child);
        let (Some(stdout), Some(stdin)) = (child.stdout.take(), child.stdin.take()) else {
            tree.kill();
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("missing Codex app-server pipes"));
        };
        let (driver, events) = CodexDriver::over(
            stdout,
            stdin,
            launch,
            Some((child, tree)),
            Some(self.program.clone()),
        )?;
        Ok((Box::new(driver), events))
    }

    fn check_usage(&self, timeout: Duration) -> io::Result<Option<Limits>> {
        let command = self.command(&Default::default(), None)?;
        crate::usage::check(command, timeout).map(Some)
    }
}

/// The reasoning efforts Codex takes (`model_reasoning_effort`), whatever
/// the model; the app-server refuses one a model does not support at the
/// turn that asks for it.
pub const EFFORTS: [&str; 6] = ["none", "minimal", "low", "medium", "high", "xhigh"];

/// What H7 knows of Codex with no chat started: no models.
fn catalog() -> Catalog {
    let mode = |h7: H7Mode, description: &str| ModeInfo {
        id: h7.id().into(),
        name: h7.id().into(),
        description: description.into(),
        h7: Some(h7),
        bypass: h7 == H7Mode::BypassPermissions,
    };
    Catalog {
        modes: vec![
            // No Auto: Codex has nothing that classifies each action.
            mode(
                H7Mode::Default,
                "Read-only sandbox: ask before edits and commands that write",
            ),
            mode(
                H7Mode::AcceptEdits,
                "Edit in the workspace without asking; ask before anything beyond it",
            ),
            mode(H7Mode::Plan, "Read and plan in a read-only sandbox"),
            mode(H7Mode::BypassPermissions, "Full access without approvals"),
        ],
        efforts: EFFORTS.map(String::from).into(),
        ..Catalog::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_threads_environment_never_lets_a_browser_open() {
        let env = std::collections::BTreeMap::from([(
            "BROWSER".to_string(),
            Some("firefox".to_string()),
        )]);
        // A codex the config names: the server may have none on PATH.
        let command = CodexBackend::new("/opt/codex").command(&env, None).unwrap();
        let browser = (command.get_envs())
            .find(|(k, _)| *k == "BROWSER")
            .and_then(|(_, v)| v);
        assert_eq!(browser, Some(std::ffi::OsStr::new("none")));
    }

    #[test]
    fn each_thread_runs_the_codex_on_its_own_path() {
        let dir = std::env::temp_dir().join(format!("h7-codex-path-{}", std::process::id()));
        let (one, two) = (dir.join("one"), dir.join("two"));
        for d in [&one, &two] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("codex.cmd"), "").unwrap();
        }
        let env = |d: &Path| {
            std::collections::BTreeMap::from([(
                "PATH".to_string(),
                Some(d.to_string_lossy().into_owned()),
            )])
        };
        let backend = CodexBackend::new("codex");
        let (a, b) = (
            backend.command(&env(&one), None).unwrap(),
            backend.command(&env(&two), None).unwrap(),
        );
        if cfg!(windows) {
            assert_eq!(a.get_program(), one.join("codex.cmd").as_os_str());
            assert_eq!(b.get_program(), two.join("codex.cmd").as_os_str());
        } else {
            // The system looks `codex` up on the PATH each one runs with.
            assert_eq!(a.get_program(), "codex");
        }
        // Not on the thread's PATH: on Windows an error, never a codex
        // only the server's folders have.
        let none = env(&dir.join("none"));
        assert_eq!(backend.command(&none, None).is_err(), cfg!(windows));
        // A bare file name config names: on the thread's PATH too.
        let bare = CodexBackend::new("codex.cmd");
        if cfg!(windows) {
            let got = bare.command(&env(&two), None).unwrap();
            assert_eq!(got.get_program(), two.join("codex.cmd").as_os_str());
        }
        assert_eq!(bare.command(&none, None).is_err(), cfg!(windows));
        // A program config names is run as it is.
        let named = CodexBackend::new(one.join("codex.cmd"));
        assert_eq!(
            named.command(&env(&two), None).unwrap().get_program(),
            one.join("codex.cmd").as_os_str()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_launch_finds_codex_in_a_relative_path_folder_and_runs_it() {
        let dir = std::env::temp_dir().join(format!("h7-codex-rel-{}", std::process::id()));
        let bin = dir.join("node_modules").join(".bin");
        std::fs::create_dir_all(&bin).unwrap();
        let file = bin.join(if cfg!(windows) { "codex.cmd" } else { "codex" });
        std::fs::write(&file, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let rel = std::path::Path::new("node_modules").join(".bin");
        let launch = Launch {
            cwd: dir.clone(),
            env: std::collections::BTreeMap::from([(
                "PATH".to_string(),
                Some(rel.to_string_lossy().into_owned()),
            )]),
            ..Launch::default()
        };
        let backend = CodexBackend::new("codex");
        let found = backend.program_for(&launch).unwrap();
        assert_eq!(found.as_deref(), Some(file.as_path()));
        // The spawn runs what the launch found, without a lookup of its own.
        let command = backend.command(&launch.env, found.as_deref()).unwrap();
        assert_eq!(command.get_program(), file.as_os_str());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn capabilities_before_a_thread_starts() {
        let backend = CodexBackend::new("codex");
        let caps = backend.caps();
        assert_eq!(
            caps.gate.asks,
            [AskKind::Commands, AskKind::Edits, AskKind::Permissions]
        );
        assert_eq!(caps.gate.isolation, None);
        assert_eq!(caps.thinking, Thinking::Summary);
        assert_eq!(caps.effort, Effort::PerTurn);
        assert!(caps.questions && caps.images && caps.context && caps.resume);
        assert!(!caps.cost && !caps.edit_input && !caps.deny_reason);
        assert!(!backend.isolates_untrusted());
    }

    #[test]
    fn only_bypass_permissions_runs_without_asking() {
        let backend = CodexBackend::new("codex");
        let catalog = backend.catalog().unwrap();
        // Until a chat has started.
        assert!(catalog.models.is_empty());
        // Codex's efforts, not Claude's: `minimal` is one, `max` is not.
        assert_eq!(catalog.all_efforts(), EFFORTS);
        assert!(!catalog.all_efforts().contains(&"max"));
        let modes = backend.caps().modes;
        assert_eq!(
            modes,
            ["default", "acceptEdits", "plan", "bypassPermissions"]
        );
        for id in modes {
            assert_eq!(catalog.bypasses(&id), id == "bypassPermissions");
        }
        assert!(!catalog.modes.iter().any(|m| m.h7 == Some(H7Mode::Auto)));
    }
}
