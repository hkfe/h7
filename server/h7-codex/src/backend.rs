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
    AskKind, Backend, Caps, Catalog, Driver, Effort, Event, Gate, H7Mode, Launch, ModeInfo, Probe,
    Thinking, live,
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

    fn command(&self) -> Command {
        let mut command = program_command(&self.program);
        command.arg("app-server").env("BROWSER", "none");
        hide_console(&mut command);
        tree::own_group(&mut command);
        command
    }

    fn answers_help(&self) -> bool {
        let Ok(mut child) = self
            .command()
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
            context: true,
            resume: true,
            compaction: true,
            ..Caps::default()
        }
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
            .command()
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
