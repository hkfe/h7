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

/// The program `program` names for a launch with `env`: a bare `claude`
/// is found on the launch's PATH (on Windows an npm `claude.cmd` there,
/// not the server's); any other is itself.
pub fn program_on(program: &Path, env: &BTreeMap<String, Option<String>>) -> PathBuf {
    if program != Path::new("claude") {
        return program.to_path_buf();
    }
    h7_backend::proc::on_path("claude", cfg!(windows), h7_backend::proc::path_of(env))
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
    pub fn launch(&self, launch: &h7_backend::Launch) -> Launch {
        Launch {
            program: program_on(&self.program, &launch.env),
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
        }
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
        let program = program_on(&self.program, &BTreeMap::new());
        let available = crate::process::help_has(&program, "--print");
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
        let (claude, events) = Claude::spawn(&self.launch(launch))?;
        Ok((Box::new(claude), events))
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
    fn a_bare_claude_is_found_on_the_launchs_path() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("claude.cmd"), "").unwrap();
        let path = dir.path().to_string_lossy().into_owned();
        let env = BTreeMap::from([("PATH".to_string(), Some(path))]);
        let want = if cfg!(windows) {
            dir.path().join("claude.cmd")
        } else {
            PathBuf::from("claude")
        };
        assert_eq!(program_on(Path::new("claude"), &env), want);
        let backend = ClaudeBackend::new("claude");
        assert_eq!(backend.launch(&h7(|l| l.env = env.clone())).program, want);
        // A program config.toml names is run as it is.
        let named = Path::new("/opt/claude/bin/claude");
        assert_eq!(program_on(named, &env), named);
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
            let made = backend.launch(&h7);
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
