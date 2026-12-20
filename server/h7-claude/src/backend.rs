//! Claude Code as an H7 [`Backend`]: [`ClaudeBackend`] starts [`Claude`]s.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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

/// The `claude` CLI at `program`.
#[derive(Debug, Clone)]
pub struct ClaudeBackend {
    program: PathBuf,
    /// Whether it takes a user line mid-turn: asked of the CLI at each
    /// launch, so no request waits on it and an updated CLI is asked
    /// again. False until the first launch.
    steers: Arc<AtomicBool>,
    /// How it is asked: [`crate::steer::probe`].
    steer_probe: fn(&Path) -> bool,
}

impl ClaudeBackend {
    pub fn new(program: impl Into<PathBuf>) -> ClaudeBackend {
        ClaudeBackend {
            program: program.into(),
            steers: Arc::default(),
            steer_probe: crate::steer::probe,
        }
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    /// The `claude` launch for an H7 launch.
    pub fn launch(&self, launch: &h7_backend::Launch) -> Launch {
        Launch {
            program: self.program.clone(),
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
            // Off until a recorded fixture proves it (see `steer.rs`).
            steer: self.steers.load(Ordering::Relaxed),
            fork: true,
        }
    }

    fn probe(&self) -> Probe {
        // One `--help`: Claude Code's lists `-p, --print`.
        let available = crate::process::help_has(&self.program, "--print");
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
        self.steers
            .store((self.steer_probe)(&self.program), Ordering::Relaxed);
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
        let backend = ClaudeBackend::new("claude");
        let cases: Vec<(h7_backend::Launch, Launch)> = vec![
            (h7(|_| {}), Launch::new("claude", "/w")),
            (h7(|l| l.resume = Some("c1".into())), {
                let mut c = Launch::new("claude", "/w");
                c.resume = Some("c1".into());
                c
            }),
            (h7(|l| l.model = Some("opus".into())), {
                let mut c = Launch::new("claude", "/w");
                c.model = Some("opus".into());
                c
            }),
            (h7(|l| l.mode = Some("plan".into())), {
                let mut c = Launch::new("claude", "/w");
                c.permission_mode = Some("plan".into());
                c
            }),
            (h7(|l| l.mode = Some("bypassPermissions".into())), {
                let mut c = Launch::new("claude", "/w");
                c.permission_mode = Some("bypassPermissions".into());
                c
            }),
            (h7(|l| l.effort = Some("high".into())), {
                let mut c = Launch::new("claude", "/w");
                c.effort = Some("high".into());
                c
            }),
            (h7(|l| l.project_settings = false), {
                let mut c = Launch::new("claude", "/w");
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
                    let mut c = Launch::new("claude", "/w");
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
        // A program that is not there: the steer probe runs nothing.
        let caps = ClaudeBackend::new("no-such-claude-anywhere").caps();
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

    static ASKED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static ANSWER: AtomicBool = AtomicBool::new(true);

    fn counted(_: &Path) -> bool {
        ASKED.fetch_add(1, Ordering::Relaxed);
        ANSWER.load(Ordering::Relaxed)
    }

    // Reading the caps never asks the CLI; each launch asks it again.
    #[test]
    fn steering_is_asked_at_each_launch_not_in_a_request() {
        let backend = ClaudeBackend {
            steer_probe: counted,
            ..ClaudeBackend::new("no-such-claude-anywhere")
        };
        assert!(!backend.caps().steer);
        assert!(!backend.caps().steer);
        assert_eq!(ASKED.load(Ordering::Relaxed), 0);
        assert!(backend.spawn(&h7(|_| {})).is_err());
        assert_eq!(ASKED.load(Ordering::Relaxed), 1);
        assert!(backend.caps().steer);
        // The CLI changed under the server: the next launch sees it.
        ANSWER.store(false, Ordering::Relaxed);
        assert!(backend.spawn(&h7(|_| {})).is_err());
        assert_eq!(ASKED.load(Ordering::Relaxed), 2);
        assert!(!backend.caps().steer);
    }
}
