//! Claude Code as an H7 [`Backend`]: [`ClaudeBackend`] starts [`Claude`]s.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use h7_backend::{
    Approval, AskKind, Backend, Caps, Catalog, Driver, Effort, Event, Gate, H7Mode, Image,
    ModeInfo, ModelInfo, Probe, Subagents, Thinking,
};
use serde_json::Value;

use crate::process::{Claude, Launch};

/// What `--effort` takes.
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// The `claude` CLI at `program`. A bare `claude` is looked up on each
/// launch's PATH (see [`program_on`]).
#[derive(Debug, Clone)]
pub struct ClaudeBackend {
    program: PathBuf,
}

/// The program `program` names for a launch in `cwd` with `env`: a bare
/// file name (`claude`, or `claude.exe` from config.toml) is the first on
/// the launch's PATH (for a bare `claude` on Windows a `claude.exe` or an
/// npm `claude.cmd`), never one only the server's PATH has; any other is
/// itself. A relative PATH folder is from `cwd`, as the system's own
/// lookup takes it (a shell's, on Windows). An error if the launch's PATH
/// has none.
pub fn program_on(
    program: &Path,
    env: &BTreeMap<String, Option<String>>,
    cwd: &Path,
) -> io::Result<PathBuf> {
    let Some(name) = (program.components().count() == 1)
        .then(|| program.to_str())
        .flatten()
    else {
        return Ok(program.to_path_buf());
    };
    let path = h7_backend::proc::path_of(env).unwrap_or_default();
    let cwd = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let path = h7_backend::proc::from_folder(&path, &cwd);
    h7_backend::proc::find(name, cfg!(windows), &path).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "{name} is not on this thread's PATH (/info shows it): close the thread \
                 and reopen its chat from a shell where it runs"
            ),
        )
    })
}

impl ClaudeBackend {
    pub fn new(program: impl Into<PathBuf>) -> ClaudeBackend {
        ClaudeBackend {
            program: program.into(),
        }
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    /// The `claude` launch for an H7 launch.
    pub fn launch(&self, launch: &h7_backend::Launch) -> io::Result<Launch> {
        Ok(Launch {
            program: match &launch.program {
                Some(program) => program.clone(),
                None => program_on(&self.program, &launch.env, &launch.cwd)?,
            },
            cwd: launch.cwd.clone(),
            resume: launch.resume.clone(),
            model: launch.model.clone(),
            permission_mode: launch.mode.clone(),
            effort: launch.effort.clone(),
            context_tokens: launch.context_tokens,
            project_settings: launch.project_settings,
            fork_session: launch.fork,
            resume_at: launch.fork_at.clone(),
            hooks: launch.hooks,
            env: launch.env.clone(),
        })
    }
}

impl Backend for ClaudeBackend {
    fn id(&self) -> &str {
        "claude"
    }

    fn name(&self) -> &str {
        "Claude Code"
    }

    fn caps(&self) -> Caps {
        Caps {
            text_deltas: true,
            thinking: Thinking::Full,
            // Claude Code runs Read, Grep and Glob without asking in its
            // `default` mode: Reads is not in the list.
            gate: Gate {
                asks: vec![
                    AskKind::Commands,
                    AskKind::Edits,
                    AskKind::Web,
                    AskKind::Mcp,
                ],
                isolation: None,
            },
            edit_input: true,
            deny_reason: true,
            questions: true,
            subagents: Subagents::Nested,
            todos: true,
            modes: catalog().modes.into_iter().map(|m| m.id).collect(),
            mode_live: true,
            model_live: true,
            effort: Effort::AtLaunch,
            images: true,
            cost: true,
            context: true,
            resume: true,
            history: true,
            compaction: true,
            slash_commands: true,
            steer: false,
            fork: true,
        }
    }

    fn probe(&self) -> Probe {
        // One `--help`: Claude Code's lists `-p, --print`.
        let here = std::env::current_dir().unwrap_or_default();
        let program = program_on(&self.program, &BTreeMap::new(), &here);
        let available = (program.as_ref()).is_ok_and(|p| crate::process::help_has(p, "--print"));
        Probe {
            available,
            version: None,
            logged_in: None,
            why: (!available).then(|| format!("{} did not answer --help", self.program.display())),
        }
    }

    fn catalog(&self) -> io::Result<Catalog> {
        Ok(catalog())
    }

    fn spawn(&self, launch: &h7_backend::Launch) -> io::Result<(Box<dyn Driver>, Receiver<Event>)> {
        let (claude, events) = Claude::spawn(&self.launch(launch)?)?;
        Ok((Box::new(claude), events))
    }

    fn program_for(&self, launch: &h7_backend::Launch) -> io::Result<Option<PathBuf>> {
        program_on(&self.program, &launch.env, &launch.cwd).map(Some)
    }

    /// `--setting-sources user --strict-mcp-config` leave the folder's own
    /// settings and MCP servers out.
    fn isolates_untrusted(&self) -> bool {
        true
    }

    /// Claude refuses `bypassPermissions` unless it was launched in it
    /// (with `--dangerously-skip-permissions`).
    fn mode_at_launch(&self, launched: Option<&str>, mode: &str) -> bool {
        let bypass = H7Mode::BypassPermissions.id();
        mode == bypass && launched != Some(bypass)
    }
}

/// Claude Code's models (its aliases), modes and efforts: the lists the
/// `models` plugin offers.
pub fn catalog() -> Catalog {
    let efforts: Vec<String> = EFFORTS.map(String::from).into();
    let model = |id: &str, description: &str| ModelInfo {
        id: id.into(),
        name: id.into(),
        description: description.into(),
        efforts: efforts.clone(),
        default_effort: None,
        images: true,
        hidden: false,
    };
    let mode = |h7: H7Mode, description: &str| ModeInfo {
        id: h7.id().into(),
        name: h7.id().into(),
        description: description.into(),
        h7: Some(h7),
        bypass: h7 == H7Mode::BypassPermissions,
    };
    Catalog {
        models: vec![
            model("opus", "The most capable, for complex work"),
            model("sonnet", "Fast and capable, for everyday tasks"),
            model("haiku", "The fastest, for quick answers"),
        ],
        modes: vec![
            mode(H7Mode::Default, "Ask before edits and commands"),
            mode(
                H7Mode::AcceptEdits,
                "Make edits without asking; ask before commands",
            ),
            mode(H7Mode::Plan, "Read and plan only; change nothing"),
            mode(
                H7Mode::Auto,
                "Claude checks each action and runs the safe ones without asking",
            ),
            mode(
                H7Mode::BypassPermissions,
                "Never ask (only where the CLI allows it)",
            ),
        ],
        default_model: None,
    }
}

impl Driver for Claude {
    fn send(&mut self, text: &str, images: &[Image]) -> io::Result<()> {
        self.send_with(text, images)
    }

    fn approve(
        &mut self,
        request_id: &str,
        input: &Value,
        approval: Approval,
        then_mode: Option<&str>,
    ) -> io::Result<()> {
        match then_mode {
            Some(mode) => Claude::approve_setting_mode(self, request_id, input, approval, mode),
            None => Claude::approve(self, request_id, input, approval),
        }
    }

    fn answer(
        &mut self,
        request_id: &str,
        input: &Value,
        answers: &BTreeMap<String, String>,
    ) -> io::Result<()> {
        Claude::answer(self, request_id, input, answers)
    }

    fn interrupt(&mut self) -> io::Result<()> {
        Claude::interrupt(self)
    }

    fn set_model(&mut self, model: &str) -> io::Result<()> {
        Claude::set_model(self, model)
    }

    fn set_mode(&mut self, mode: &str) -> io::Result<()> {
        Claude::set_mode(self, mode)
    }

    fn set_stall_timeout(&mut self, stall: Duration) {
        Claude::set_stall_timeout(self, stall);
    }

    fn stop(self: Box<Self>) {
        Claude::stop(*self);
    }

    fn stop_within(self: Box<Self>, grace: Duration) -> bool {
        Claude::stop_within(*self, grace)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_claude_is_the_first_on_the_launchs_path() {
        let dir = tempfile::tempdir().unwrap();
        let (npm, other) = (dir.path().join("npm"), dir.path().join("other"));
        std::fs::create_dir_all(&npm).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let shim = if cfg!(windows) {
            "claude.cmd"
        } else {
            "claude"
        };
        install(&npm.join(shim));
        let exe = if cfg!(windows) {
            "claude.exe"
        } else {
            "claude"
        };
        install(&other.join(exe));
        let env = |dirs: &[&PathBuf]| {
            let path = std::env::join_paths(dirs).unwrap().into_string().unwrap();
            BTreeMap::from([("PATH".to_string(), Some(path))])
        };
        // node_modules/.bin first: its shim, not a claude.exe later on.
        let first = env(&[&npm, &other]);
        assert_eq!(
            program_on(Path::new("claude"), &first, dir.path()).unwrap(),
            npm.join(shim)
        );
        let backend = ClaudeBackend::new("claude");
        let launch = backend.launch(&h7(|l| l.env = first.clone())).unwrap();
        assert_eq!(launch.program, npm.join(shim));
        assert_eq!(
            program_on(Path::new("claude"), &env(&[&other, &npm]), dir.path()).unwrap(),
            other.join(exe)
        );
        // A PATH without one: an error, never the server's claude.
        let none = env(&[&dir.path().join("empty")]);
        let err = program_on(Path::new("claude"), &none, dir.path()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        // It says how to get out of it.
        let why = err.to_string();
        assert!(
            why.contains("/info") && why.contains("reopen its chat"),
            "{why}"
        );
        assert!(backend.launch(&h7(|l| l.env = none.clone())).is_err());
        // A program config.toml names is run as it is.
        let named = Path::new("/opt/claude/bin/claude");
        assert_eq!(program_on(named, &none, dir.path()).unwrap(), named);
        // A bare file name it names is looked up on the thread's PATH too,
        // never on the server's (Windows would search that one as well).
        let bare = Path::new(exe);
        assert_eq!(
            program_on(bare, &env(&[&npm, &other]), dir.path()).unwrap(),
            if cfg!(windows) {
                other.join(exe)
            } else {
                npm.join(exe)
            }
        );
        assert!(program_on(bare, &none, dir.path()).is_err());
    }

    #[test]
    fn a_relative_path_folder_is_from_the_launch_folder() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("node_modules").join(".bin");
        let global = dir.path().join("global");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&global).unwrap();
        // Windows too: a shell there takes `node_modules\.bin` from the
        // folder it runs in, before a global install later on.
        let (shim, exe) = if cfg!(windows) {
            ("claude.cmd", "claude.exe")
        } else {
            ("claude", "claude")
        };
        install(&bin.join(shim));
        install(&global.join(exe));
        let path =
            std::env::join_paths([PathBuf::from("node_modules").join(".bin"), global.clone()])
                .unwrap()
                .into_string()
                .unwrap();
        let env = BTreeMap::from([("PATH".to_string(), Some(path))]);
        assert_eq!(
            program_on(Path::new("claude"), &env, dir.path()).unwrap(),
            bin.join(shim)
        );
        // From another folder, none there: the global one.
        let other = tempfile::tempdir().unwrap();
        assert_eq!(
            program_on(Path::new("claude"), &env, other.path()).unwrap(),
            global.join(exe)
        );
    }

    /// An empty program at `file`, executable.
    fn install(file: &Path) {
        std::fs::write(file, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn h7(f: impl FnOnce(&mut h7_backend::Launch)) -> h7_backend::Launch {
        let mut launch = h7_backend::Launch {
            cwd: "/w".into(),
            project_settings: true,
            ..h7_backend::Launch::default()
        };
        f(&mut launch);
        launch
    }

    // The trait's launch gives exactly today's arguments.
    #[test]
    fn an_h7_launch_gives_the_same_arguments() {
        let backend = ClaudeBackend::new("/bin/claude");
        let cases: Vec<(h7_backend::Launch, Launch)> = vec![
            (h7(|_| {}), Launch::new("/bin/claude", "/w")),
            (h7(|l| l.resume = Some("c1".into())), {
                let mut c = Launch::new("/bin/claude", "/w");
                c.resume = Some("c1".into());
                c
            }),
            (h7(|l| l.model = Some("opus".into())), {
                let mut c = Launch::new("/bin/claude", "/w");
                c.model = Some("opus".into());
                c
            }),
            (h7(|l| l.mode = Some("plan".into())), {
                let mut c = Launch::new("/bin/claude", "/w");
                c.permission_mode = Some("plan".into());
                c
            }),
            (h7(|l| l.mode = Some("bypassPermissions".into())), {
                let mut c = Launch::new("/bin/claude", "/w");
                c.permission_mode = Some("bypassPermissions".into());
                c
            }),
            (h7(|l| l.effort = Some("high".into())), {
                let mut c = Launch::new("/bin/claude", "/w");
                c.effort = Some("high".into());
                c
            }),
            (h7(|l| l.project_settings = false), {
                let mut c = Launch::new("/bin/claude", "/w");
                c.project_settings = false;
                c
            }),
            (
                h7(|l| {
                    l.resume = Some("c1".into());
                    l.fork = true;
                    l.fork_at = Some("m7".into());
                    l.context_tokens = 42;
                }),
                {
                    let mut c = Launch::new("/bin/claude", "/w");
                    c.resume = Some("c1".into());
                    c.fork_session = true;
                    c.resume_at = Some("m7".into());
                    c.context_tokens = 42;
                    c
                },
            ),
        ];
        for (h7, claude) in cases {
            let made = backend.launch(&h7).unwrap();
            assert_eq!(made, claude, "{h7:?}");
            assert_eq!(made.args(), claude.args());
        }
    }

    #[test]
    fn claude_caps_say_reads_are_not_asked_about() {
        let caps = ClaudeBackend::new("claude").caps();
        assert!(!caps.gate.asks.contains(&AskKind::Reads));
        assert!(caps.gate.asks.contains(&AskKind::Commands));
        assert_eq!(
            caps.modes,
            [
                "default",
                "acceptEdits",
                "plan",
                "auto",
                "bypassPermissions"
            ]
        );
        assert!(caps.resume && caps.cost && caps.edit_input);
    }

    #[test]
    fn only_bypass_permissions_bypasses() {
        let catalog = catalog();
        assert!(catalog.bypasses("bypassPermissions"));
        for mode in ["default", "acceptEdits", "plan", "auto", "nope"] {
            assert!(!catalog.bypasses(mode), "{mode}");
        }
        assert!(
            catalog
                .models
                .iter()
                .all(|m| m.efforts.len() == EFFORTS.len())
        );
    }
}
