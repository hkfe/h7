//! H7's driver for any [Agent Client Protocol](https://agentclientprotocol.com)
//! agent over stdio: the Gemini CLI, OpenCode, or one named in config.
//!
//! **Experimental.** The wire format follows ACP v1 as documented; it was
//! not recorded from a real agent, and the tests use synthetic exchanges
//! (`tests/fixtures/acp-v1/README.md`). Nothing in H7 starts an ACP agent
//! yet: [`EXPERIMENTAL`] stays true until recorded fixtures confirm it.

mod driver;
pub mod map;

use std::io::{self, BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use h7_backend::tree::{self, Tree};
use h7_backend::{
    AskKind, Backend, Caps, Catalog, Driver, Event, Gate, H7Mode, Launch, ModeInfo, Probe, Thinking,
};

pub use driver::AcpDriver;

/// ACP agents are not offered to users yet.
pub const EXPERIMENTAL: bool = true;

/// How long `--help` gets to answer.
const HELP: Duration = Duration::from_secs(10);

/// An ACP agent: the program, its arguments, and its environment.
#[derive(Debug)]
pub struct AcpBackend {
    id: String,
    name: String,
    program: PathBuf,
    args: Args,
    env: Vec<(String, String)>,
}

#[derive(Debug)]
enum Args {
    Fixed(Vec<String>),
    /// The Gemini CLI: `--acp`, or `--experimental-acp` on versions that
    /// know only that; read once from its `--help`.
    Gemini(OnceLock<Vec<String>>),
}

impl AcpBackend {
    /// Any ACP agent: `command` is the program and its arguments.
    pub fn custom(
        id: &str,
        name: &str,
        command: &[String],
        env: &[(String, String)],
    ) -> AcpBackend {
        let (program, args) = command.split_first().map_or_else(
            || (PathBuf::from(id), Vec::new()),
            |(p, a)| (PathBuf::from(p), a.to_vec()),
        );
        AcpBackend {
            id: id.into(),
            name: name.into(),
            program,
            args: Args::Fixed(args),
            env: env.to_vec(),
        }
    }

    /// The Gemini CLI (`gemini --acp`).
    pub fn gemini(program: Option<PathBuf>) -> AcpBackend {
        AcpBackend {
            id: "gemini".into(),
            name: "Gemini CLI".into(),
            program: program.unwrap_or_else(|| on_path("gemini")),
            args: Args::Gemini(OnceLock::new()),
            env: Vec::new(),
        }
    }

    /// OpenCode (`opencode acp`).
    pub fn opencode(program: Option<PathBuf>) -> AcpBackend {
        AcpBackend {
            id: "opencode".into(),
            name: "OpenCode".into(),
            program: program.unwrap_or_else(|| on_path("opencode")),
            args: Args::Fixed(vec!["acp".into()]),
            env: Vec::new(),
        }
    }

    /// The arguments that start the agent in ACP mode.
    pub fn args(&self) -> Vec<String> {
        match &self.args {
            Args::Fixed(args) => args.clone(),
            Args::Gemini(cached) => cached
                .get_or_init(|| {
                    let help = help(&self.program).unwrap_or_default();
                    vec![gemini_flag(&help).into()]
                })
                .clone(),
        }
    }

    /// The agent's command, in a thread's environment `env` (see
    /// `Launch::env`): the agent's configured variables and the no-browser
    /// guard come after it, so it never undoes them.
    fn command(&self, env: &std::collections::BTreeMap<String, Option<String>>) -> Command {
        let mut command = Command::new(&self.program);
        h7_backend::proc::set_env(&mut command, env);
        // Never a browser (a login page) and never a console window.
        command.env("BROWSER", "none");
        for (key, value) in &self.env {
            command.env(key, value);
        }
        h7_backend::proc::hide_console(&mut command);
        tree::own_group(&mut command);
        command
    }
}

fn on_path(name: &str) -> PathBuf {
    h7_backend::proc::on_path(name, cfg!(windows), std::env::var_os("PATH"))
}

/// The Gemini CLI's ACP flag, from its `--help`.
fn gemini_flag(help: &str) -> &'static str {
    let words: Vec<&str> = help
        .split(|c: char| c.is_whitespace() || c == ',')
        .collect();
    if !words.contains(&"--acp") && words.contains(&"--experimental-acp") {
        "--experimental-acp"
    } else {
        "--acp"
    }
}

/// What `program --help` prints, or `None` if it cannot be run or does
/// not answer in time.
fn help(program: &std::path::Path) -> Option<String> {
    let mut command = Command::new(program);
    command
        .arg("--help")
        .env("BROWSER", "none")
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    h7_backend::proc::hide_console(&mut command);
    tree::own_group(&mut command);
    let mut child = command.spawn().ok()?;
    let tree = Tree::of(&child);
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        let _ = tx.send(text);
    });
    let text = rx.recv_timeout(HELP).ok();
    tree.kill();
    let _ = child.kill();
    let _ = child.wait();
    text
}

impl Backend for AcpBackend {
    fn id(&self) -> &str {
        &self.id
    }

    fn name(&self) -> &str {
        &self.name
    }

    /// What every ACP agent can do; an agent's own answer to `initialize`
    /// may add to it.
    fn caps(&self) -> Caps {
        Caps {
            text_deltas: true,
            thinking: Thinking::Full,
            gate: Gate {
                asks: vec![AskKind::Commands, AskKind::Edits],
                isolation: None,
            },
            edit_input: false,
            deny_reason: false,
            questions: false,
            todos: true,
            mode_live: true,
            model_live: true,
            images: true,
            // Until `session/load` is proven per agent: a thread that
            // cannot resume never sleeps.
            resume: false,
            ..Caps::default()
        }
    }

    fn probe(&self) -> Probe {
        match help(&self.program) {
            Some(_) => Probe {
                available: true,
                version: None,
                logged_in: None,
                why: None,
            },
            None => Probe {
                available: false,
                version: None,
                logged_in: None,
                why: Some(format!("{} did not answer --help", self.program.display())),
            },
        }
    }

    /// The agent says its modes and models only once a session exists.
    fn catalog(&self) -> io::Result<Catalog> {
        let mode = |h7: H7Mode| ModeInfo {
            id: h7.id().into(),
            name: h7.id().into(),
            description: String::new(),
            h7: Some(h7),
            bypass: false,
        };
        Ok(Catalog {
            models: Vec::new(),
            modes: vec![mode(H7Mode::Default)],
            default_model: None,
        })
    }

    fn spawn(&self, launch: &Launch) -> io::Result<(Box<dyn Driver>, Receiver<Event>)> {
        // An ACP agent reads the folder's own config (its MCP servers,
        // its settings) whatever H7 asks: only a trusted folder.
        if !launch.project_settings {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} runs only in a folder you trust: trust {} first",
                    self.name,
                    launch.cwd.display()
                ),
            ));
        }
        let mut command = self.command(&launch.env);
        command
            .args(self.args())
            .current_dir(&launch.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|e| {
            io::Error::new(
                e.kind(),
                format!(
                    "could not start {} ({}): {e}",
                    self.name,
                    self.program.display()
                ),
            )
        })?;
        let tree = Tree::of(&child);
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            tree.kill();
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("no stdio"));
        };
        let tail = Arc::new(Mutex::new(String::new()));
        drain(stderr, Arc::clone(&tail));
        let (driver, events) =
            AcpDriver::over(stdout, stdin, launch, &self.name, Some((child, tree)), tail);
        Ok((Box::new(driver), events))
    }
}

/// Keeps the last lines of the agent's stderr, for the reason it ended.
fn drain(stderr: impl Read + Send + 'static, tail: Arc<Mutex<String>>) {
    thread::spawn(move || {
        let mut last: Vec<String> = Vec::new();
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            last.push(line);
            if last.len() > 5 {
                last.remove(0);
            }
            if let Ok(mut tail) = tail.lock() {
                *tail = last.join("\n");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gemini_uses_the_flag_its_help_lists() {
        assert_eq!(
            gemini_flag("  --acp  Starts the agent in ACP mode"),
            "--acp"
        );
        assert_eq!(
            gemini_flag("  --experimental-acp  Starts the agent in ACP mode"),
            "--experimental-acp"
        );
        assert_eq!(gemini_flag("--acp, --experimental-acp"), "--acp");
        // Unknown help: the current flag.
        assert_eq!(gemini_flag(""), "--acp");
    }

    #[test]
    fn a_threads_environment_never_undoes_the_agents_own() {
        let custom = AcpBackend::custom(
            "mine",
            "My agent",
            &["my-agent".into()],
            &[("JAVA_HOME".into(), "/agent/java".into())],
        );
        let env = std::collections::BTreeMap::from([
            ("BROWSER".to_string(), Some("firefox".to_string())),
            ("JAVA_HOME".to_string(), None),
            ("VIRTUAL_ENV".to_string(), Some("/v".to_string())),
        ]);
        let command = custom.command(&env);
        let got: std::collections::BTreeMap<_, _> = command
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        assert_eq!(got["BROWSER"].as_deref(), Some("none"));
        assert_eq!(got["JAVA_HOME"].as_deref(), Some("/agent/java"));
        assert_eq!(got["VIRTUAL_ENV"].as_deref(), Some("/v"));
    }

    #[test]
    fn presets_and_custom_agents() {
        let open = AcpBackend::opencode(Some("opencode".into()));
        assert_eq!(
            (open.id(), open.args()),
            ("opencode", vec!["acp".to_string()])
        );
        let custom = AcpBackend::custom(
            "mine",
            "My agent",
            &["my-agent".into(), "--acp".into()],
            &[("X".into(), "0".into())],
        );
        assert_eq!(custom.program, PathBuf::from("my-agent"));
        assert_eq!(custom.args(), ["--acp"]);
        assert_eq!(custom.name(), "My agent");
        assert!(!custom.caps().resume);
        assert!(!custom.isolates_untrusted());
    }

    #[test]
    fn a_missing_agent_is_unavailable_with_a_reason() {
        let backend = AcpBackend::custom("nope", "Nope", &["h7-no-such-agent-xyz".into()], &[]);
        let probe = backend.probe();
        assert!(!probe.available);
        assert!(probe.why.is_some());
        let error = backend
            .spawn(&Launch {
                cwd: std::env::temp_dir(),
                project_settings: true,
                ..Launch::default()
            })
            .err()
            .expect("it fails");
        assert!(
            error.to_string().contains("could not start Nope"),
            "{error}"
        );
    }

    #[test]
    fn an_untrusted_folder_is_refused_before_anything_runs() {
        let backend = AcpBackend::custom("nope", "Nope", &["h7-no-such-agent-xyz".into()], &[]);
        let error = backend
            .spawn(&Launch {
                cwd: std::env::temp_dir(),
                project_settings: false,
                ..Launch::default()
            })
            .err()
            .expect("it is refused");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("trust"), "{error}");
    }
}
