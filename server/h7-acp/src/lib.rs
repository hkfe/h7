//! H7's driver for any [Agent Client Protocol](https://agentclientprotocol.com)
//! agent over stdio: the Gemini CLI, OpenCode, or one named in config.
//!
//! **Experimental.** The wire format follows ACP v1 as documented; it was
//! not recorded from a real agent, and the tests use synthetic exchanges
//! (`tests/fixtures/acp-v1/README.md`). Nothing in H7 starts an ACP agent
//! yet: [`EXPERIMENTAL`] stays true until recorded fixtures confirm it.

mod driver;
pub mod map;

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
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
    /// know only that; read once from each install's `--help` in each
    /// environment (threads from different shells may run different ones,
    /// and a shim may pick a version by its environment).
    Gemini(Mutex<BTreeMap<(PathBuf, Env), Vec<String>>>),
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
            program: program.unwrap_or_else(|| PathBuf::from("gemini")),
            args: Args::Gemini(Mutex::default()),
            env: Vec::new(),
        }
    }

    /// OpenCode (`opencode acp`).
    pub fn opencode(program: Option<PathBuf>) -> AcpBackend {
        AcpBackend {
            id: "opencode".into(),
            name: "OpenCode".into(),
            program: program.unwrap_or_else(|| PathBuf::from("opencode")),
            args: Args::Fixed(vec!["acp".into()]),
            env: Vec::new(),
        }
    }

    /// The arguments that start the agent in ACP mode, in the server's
    /// environment.
    pub fn args(&self) -> Vec<String> {
        self.args_in(&Env::new())
    }

    /// The arguments that start the agent in ACP mode for a launch with
    /// `env` (`Launch::env`).
    fn args_in(&self, env: &Env) -> Vec<String> {
        let cached = match &self.args {
            Args::Fixed(args) => return args.clone(),
            Args::Gemini(cached) => cached,
        };
        let Ok(program) = self.program_in(env) else {
            // Not found: the launch fails before it needs any.
            return vec![gemini_flag("").to_string()];
        };
        let own = self.with_own(env);
        let key = (self.file_in(env), own.clone());
        if let Some(args) = cached.lock().ok().and_then(|c| c.get(&key).cloned()) {
            return args;
        }
        let help = help(&program, &own).unwrap_or_default();
        let args = vec![gemini_flag(&help).to_string()];
        if let Ok(mut cached) = cached.lock() {
            cached.insert(key, args.clone());
        }
        args
    }

    /// The file a launch with `env` runs, links resolved: what tells two
    /// installs apart (elsewhere than Windows a bare name stays bare in
    /// [`AcpBackend::program_in`], for the system to look up).
    fn file_in(&self, env: &Env) -> PathBuf {
        let program = self
            .program_in(env)
            .unwrap_or_else(|_| self.program.clone());
        let found = (program.components().count() == 1)
            .then(|| program.to_str())
            .flatten()
            .and_then(|name| {
                let path = h7_backend::proc::path_of(&self.with_own(env)).unwrap_or_default();
                h7_backend::proc::find(name, cfg!(windows), &path)
            });
        let file = found.unwrap_or(program);
        std::fs::canonicalize(&file).unwrap_or(file)
    }

    /// The agent's command, in a thread's environment `env` (see
    /// `Launch::env`): the agent's configured variables and the no-browser
    /// guard come after it, so it never undoes them.
    fn command(&self, env: &Env) -> io::Result<Command> {
        let mut command = Command::new(self.program_in(env)?);
        h7_backend::proc::set_env(&mut command, env);
        // Never a browser (a login page) and never a console window.
        command.env("BROWSER", "none");
        for (key, value) in &self.env {
            command.env(key, value);
        }
        h7_backend::proc::hide_console(&mut command);
        tree::own_group(&mut command);
        Ok(command)
    }
}

impl AcpBackend {
    /// The program a launch with `env` (`Launch::env`) runs: a bare file
    /// name (`gemini`, `gemini.cmd`) as found on the PATH it runs with (the agent's own, else
    /// the launch's), so on Windows the npm shim of a thread's PATH, not
    /// the server's (an error if it has none); any other as it is.
    fn program_in(&self, env: &Env) -> io::Result<PathBuf> {
        let bare = self.program.components().count() == 1;
        let env = self.with_own(env);
        match self.program.to_str() {
            Some(name) if bare => {
                h7_backend::proc::on_path(name, cfg!(windows), h7_backend::proc::path_of(&env))
            }
            _ => Ok(self.program.clone()),
        }
    }
}

impl AcpBackend {
    /// `env` with the agent's own variables on top.
    fn with_own(&self, env: &Env) -> Env {
        let mut env = env.clone();
        for (key, value) in &self.env {
            env.retain(|k, _| !(cfg!(windows) && k.eq_ignore_ascii_case(key)));
            env.insert(key.clone(), Some(value.clone()));
        }
        env
    }
}

/// A launch's changes to the server's environment (`Launch::env`).
type Env = BTreeMap<String, Option<String>>;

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

/// What `program --help` prints in a launch's environment `env`, or
/// `None` if it cannot be run or does not answer in time.
fn help(program: &std::path::Path, env: &Env) -> Option<String> {
    let mut command = Command::new(program);
    h7_backend::proc::set_env(&mut command, env);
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
        let program = self.program_in(&Env::new());
        match program.ok().and_then(|p| help(&p, &Env::new())) {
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
        let could_not_start = |e: io::Error| {
            io::Error::new(
                e.kind(),
                format!(
                    "could not start {} ({}): {e}",
                    self.name,
                    self.program.display()
                ),
            )
        };
        let mut command = self.command(&launch.env).map_err(could_not_start)?;
        command
            .args(self.args_in(&launch.env))
            .current_dir(&launch.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(could_not_start)?;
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
            // A path: the server may have no `my-agent` on PATH.
            &["/opt/my-agent".into()],
            &[("JAVA_HOME".into(), "/agent/java".into())],
        );
        let env = std::collections::BTreeMap::from([
            ("BROWSER".to_string(), Some("firefox".to_string())),
            ("JAVA_HOME".to_string(), None),
            ("VIRTUAL_ENV".to_string(), Some("/v".to_string())),
        ]);
        let command = custom.command(&env).unwrap();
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
    fn an_agent_is_found_on_the_threads_path_not_the_servers() {
        let dir = std::env::temp_dir().join(format!("h7-acp-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("gemini.cmd"), "").unwrap();
        let path = dir.to_string_lossy().into_owned();
        let env = Env::from([("PATH".to_string(), Some(path))]);
        let gemini = AcpBackend::gemini(None);
        let want = if cfg!(windows) {
            dir.join("gemini.cmd")
        } else {
            PathBuf::from("gemini")
        };
        assert_eq!(gemini.program_in(&env).unwrap(), want);
        assert_eq!(
            gemini.command(&env).unwrap().get_program(),
            want.as_os_str()
        );
        // Not on the thread's PATH: on Windows an error, never a gemini
        // only the server's folders have.
        let none = Env::from([(
            "PATH".to_string(),
            Some(dir.join("none").to_string_lossy().into_owned()),
        )]);
        assert_eq!(gemini.command(&none).is_err(), cfg!(windows));
        // A bare file name config names: on the thread's PATH too.
        let bare = AcpBackend::gemini(Some(PathBuf::from("gemini.cmd")));
        assert_eq!(bare.program_in(&none).is_err(), cfg!(windows));
        if cfg!(windows) {
            assert_eq!(bare.program_in(&env).unwrap(), dir.join("gemini.cmd"));
        }
        // A program config names is run as it is.
        let named = AcpBackend::gemini(Some(dir.join("gemini.cmd")));
        assert_eq!(
            named.program_in(&Env::new()).unwrap(),
            dir.join("gemini.cmd")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_gemini_install_gets_the_flag_its_own_help_lists() {
        let dir = std::env::temp_dir().join(format!("h7-acp-installs-{}", std::process::id()));
        let (old, new) = (dir.join("old"), dir.join("new"));
        for (d, flag) in [(&old, "--experimental-acp"), (&new, "--acp")] {
            std::fs::create_dir_all(d).unwrap();
            if cfg!(windows) {
                std::fs::write(d.join("gemini.cmd"), format!("@echo {flag}\r\n")).unwrap();
            } else {
                let file = d.join("gemini");
                std::fs::write(&file, format!("#!/bin/sh\necho {flag}\n")).unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = std::fs::Permissions::from_mode(0o755);
                    std::fs::set_permissions(&file, mode).unwrap();
                }
            }
        }
        let env = |d: &std::path::Path| {
            Env::from([("PATH".to_string(), Some(d.to_string_lossy().into_owned()))])
        };
        let gemini = AcpBackend::gemini(None);
        assert_eq!(gemini.args_in(&env(&old)), ["--experimental-acp"]);
        assert_eq!(gemini.args_in(&env(&new)), ["--acp"]);
        // Each answer is kept for its own install.
        assert_eq!(gemini.args_in(&env(&old)), ["--experimental-acp"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_gemini_install_is_asked_again_in_another_environment() {
        // A shim that picks a version by its environment.
        let dir = std::env::temp_dir().join(format!("h7-acp-shim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        if cfg!(windows) {
            std::fs::write(dir.join("gemini.cmd"), "@echo %H7_TEST_FLAG%\r\n").unwrap();
        } else {
            let file = dir.join("gemini");
            std::fs::write(&file, "#!/bin/sh\necho $H7_TEST_FLAG\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let env = |flag: &str| {
            Env::from([
                ("PATH".to_string(), Some(dir.to_string_lossy().into_owned())),
                ("H7_TEST_FLAG".to_string(), Some(flag.to_string())),
            ])
        };
        let gemini = AcpBackend::gemini(None);
        assert_eq!(
            gemini.args_in(&env("--experimental-acp")),
            ["--experimental-acp"]
        );
        assert_eq!(gemini.args_in(&env("--acp")), ["--acp"]);
        let _ = std::fs::remove_dir_all(&dir);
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
