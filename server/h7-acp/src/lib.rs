//! H7's driver for any [Agent Client Protocol](https://agentclientprotocol.com)
//! agent over stdio: the Gemini CLI, OpenCode, or one named in config.
//!
//! **Experimental.** The wire format follows ACP v1 as documented; it was
//! not recorded from a real agent, and the tests use synthetic exchanges
//! (`tests/fixtures/acp-v1/README.md`). Nothing in H7 starts an ACP agent
//! yet: [`EXPERIMENTAL`] stays true until recorded fixtures confirm it.

mod driver;
pub mod map;
mod session;

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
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
pub use session::MCP_GATED;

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
    /// know only that.
    Gemini(Flags),
}

/// The Gemini CLI's flag, read once from each install's `--help` in each
/// environment and folder (threads from different shells may run
/// different ones, and a shim may pick a version by its environment or
/// its folder).
#[derive(Debug, Default)]
struct Flags {
    /// By install (its file, links resolved), environment and the folder
    /// `--help` ran in.
    probed: Mutex<BTreeMap<(PathBuf, Env, PathBuf), Vec<String>>>,
    /// By the program a launch found ([`Backend::program_for`]), its
    /// environment and its folder: what the spawn reads, with no disk
    /// access or probe under the session's lock.
    found: Mutex<BTreeMap<(PathBuf, Env, PathBuf), Vec<String>>>,
}

impl Flags {
    /// The flag install `file` (`program`) answers with in `env`, run in
    /// folder `dir`: asked once.
    fn of(&self, file: PathBuf, program: &std::path::Path, env: &Env, dir: &Path) -> Vec<String> {
        let key = (file, env.clone(), dir.to_path_buf());
        if let Some(args) = self.probed.lock().ok().and_then(|c| c.get(&key).cloned()) {
            return args;
        }
        let help = help(program, env, dir).unwrap_or_default();
        let args = vec![gemini_flag(&help).to_string()];
        if let Ok(mut probed) = self.probed.lock() {
            probed.insert(key, args.clone());
        }
        args
    }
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
            args: Args::Gemini(Flags::default()),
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
        let flags = match &self.args {
            Args::Fixed(args) => return args.clone(),
            Args::Gemini(flags) => flags,
        };
        let Ok(program) = self.program_in(env) else {
            // Not found: the launch fails before it needs any.
            return vec![gemini_flag("").to_string()];
        };
        let dir = std::env::temp_dir();
        flags.of(self.file_in(env), &program, &self.with_own(env), &dir)
    }

    /// The arguments for `launch`: those [`Backend::program_for`] read for
    /// the program it found, else (no lookup ran) read now.
    fn launch_args(&self, launch: &Launch) -> Vec<String> {
        if let (Args::Gemini(flags), Some(program)) = (&self.args, &launch.program) {
            let key = (
                program.clone(),
                self.with_own(&launch.env),
                help_folder(launch),
            );
            if let Some(args) = flags.found.lock().ok().and_then(|f| f.get(&key).cloned()) {
                return args;
            }
        }
        self.args_in(&launch.env)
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

    /// The variables set for the agent, on top of H7's own environment.
    pub fn env(&self) -> &[(String, String)] {
        &self.env
    }

    /// The agent's command, in a thread's environment `env` (see
    /// `Launch::env`), running `program` when the launch found it
    /// (`Launch::program`): the agent's configured variables and the
    /// no-browser guard come after it, so it never undoes them.
    fn command(&self, env: &Env, program: Option<&std::path::Path>) -> io::Result<Command> {
        let program = match program {
            Some(program) => program.to_path_buf(),
            None => self.program_in(env)?,
        };
        let mut command = Command::new(&program);
        h7_backend::proc::no_folder_programs(&mut command, &program);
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

/// Where a launch asks `--help`: its folder, where a shim (asdf, mise)
/// picks a version by it, only when the agent may run there at all (see
/// [`Backend::spawn`]); else the temp folder, so an untrusted folder's
/// files never run.
fn help_folder(launch: &Launch) -> PathBuf {
    match launch.project_settings {
        true => launch.cwd.clone(),
        false => std::env::temp_dir(),
    }
}

/// What `program --help` prints in a launch's environment `env`, run in
/// folder `dir`, or `None` if it cannot be run or does not answer in
/// time.
fn help(program: &std::path::Path, env: &Env, dir: &Path) -> Option<String> {
    let mut command = Command::new(program);
    h7_backend::proc::no_folder_programs(&mut command, program);
    h7_backend::proc::set_env(&mut command, env);
    command
        .arg("--help")
        .env("BROWSER", "none")
        .current_dir(dir)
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
        match program
            .ok()
            .and_then(|p| help(&p, &Env::new(), &std::env::temp_dir()))
        {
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

    /// Off the session's lock: the program on the launch's PATH (the
    /// agent's own, else the launch's; relative folders from the launch's
    /// folder) and, for the Gemini CLI, the flag its `--help` lists.
    fn program_for(&self, launch: &Launch) -> io::Result<Option<PathBuf>> {
        let env = self.with_own(&launch.env);
        let program = h7_backend::proc::program_on(&self.program, &env, &launch.cwd)?;
        if let Args::Gemini(flags) = &self.args {
            let file = std::fs::canonicalize(&program).unwrap_or_else(|_| program.clone());
            let dir = help_folder(launch);
            let args = flags.of(file, &program, &env, &dir);
            if let Ok(mut found) = flags.found.lock() {
                found.insert((program.clone(), env, dir), args);
            }
        }
        Ok(Some(program))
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
            efforts: Vec::new(),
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
        let program = launch.program.as_deref();
        let mut command = (self.command(&launch.env, program)).map_err(could_not_start)?;
        command
            .args(self.launch_args(launch))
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

    /// Writes the test agent `dir/gemini` (`dir/gemini.cmd` on Windows,
    /// with `cmd`) running `sh`, and returns its path.
    ///
    /// Elsewhere than Windows a child shell writes the file, never this
    /// process: while a test thread holds a script open for writing,
    /// another thread's spawn copies that handle into its child until the
    /// child's exec, and running the script in that window fails with
    /// "Text file busy" (`ETXTBSY`), which `cargo test` hit at random.
    fn gemini_script(dir: &Path, sh: &str, cmd: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        if cfg!(windows) {
            let file = dir.join("gemini.cmd");
            std::fs::write(&file, cmd).unwrap();
            return file;
        }
        let file = dir.join("gemini");
        let status = Command::new("/bin/sh")
            .args(["-c", "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\""])
            .arg("sh")
            .arg(format!("#!/bin/sh\n{sh}\n"))
            .arg(&file)
            .stdin(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "writing {}: {status}", file.display());
        file
    }

    /// The scripts [`gemini_script`] writes run at once, however many
    /// spawns other threads make meanwhile.
    #[cfg(unix)]
    #[test]
    fn a_test_agent_runs_while_other_threads_spawn() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = std::env::temp_dir().join(format!("h7-acp-busy-{}", std::process::id()));
        let stop = Arc::new(AtomicBool::new(false));
        let spawners: Vec<_> = (0..4)
            .map(|_| {
                let stop = Arc::clone(&stop);
                thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        let _ = Command::new("/bin/sh").args(["-c", ":"]).status();
                    }
                })
            })
            .collect();
        let failed: Vec<String> = (0..40)
            .filter_map(|i| {
                let file = gemini_script(&dir.join(i.to_string()), "echo --acp", "");
                match Command::new(&file).arg("--help").output() {
                    Ok(out) if out.stdout == b"--acp\n" => None,
                    other => Some(format!("{}: {other:?}", file.display())),
                }
            })
            .collect();
        stop.store(true, Ordering::Relaxed);
        for spawner in spawners {
            spawner.join().unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(failed.is_empty(), "{failed:#?}");
    }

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
        let command = custom.command(&env, None).unwrap();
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
            gemini.command(&env, None).unwrap().get_program(),
            want.as_os_str()
        );
        // Not on the thread's PATH: on Windows an error, never a gemini
        // only the server's folders have.
        let none = Env::from([(
            "PATH".to_string(),
            Some(dir.join("none").to_string_lossy().into_owned()),
        )]);
        assert_eq!(gemini.command(&none, None).is_err(), cfg!(windows));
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
            gemini_script(d, &format!("echo {flag}"), &format!("@echo {flag}\r\n"));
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
        gemini_script(&dir, "echo $H7_TEST_FLAG", "@echo %H7_TEST_FLAG%\r\n");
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
    fn a_launch_reads_the_gemini_flag_before_the_spawn() {
        let dir = std::env::temp_dir().join(format!("h7-acp-before-{}", std::process::id()));
        let bin = dir.join("node_modules").join(".bin");
        let file = gemini_script(
            &bin,
            "echo --experimental-acp",
            "@echo --experimental-acp\r\n",
        );
        // A relative PATH folder is from the launch's folder.
        let rel = std::path::Path::new("node_modules").join(".bin");
        let mut launch = Launch {
            cwd: dir.clone(),
            env: Env::from([("PATH".to_string(), Some(rel.to_string_lossy().into_owned()))]),
            ..Launch::default()
        };
        let gemini = AcpBackend::gemini(None);
        launch.program = gemini.program_for(&launch).unwrap();
        assert_eq!(launch.program.as_deref(), Some(file.as_path()));
        // The spawn reads neither the disk nor `--help` again: with the
        // install gone, it still has the flag.
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(gemini.launch_args(&launch), ["--experimental-acp"]);
        let command = gemini.command(&launch.env, launch.program.as_deref());
        assert_eq!(command.unwrap().get_program(), file.as_os_str());
    }

    #[test]
    fn one_gemini_shim_is_asked_again_in_another_trusted_folder() {
        // A shim that picks a version by its folder (asdf, mise).
        let dir = std::env::temp_dir().join(format!("h7-acp-folders-{}", std::process::id()));
        let bin = dir.join("bin");
        // Builtins only: the PATH has only `bin`.
        gemini_script(&bin, "read f < flag.txt\necho \"$f\"", "@type flag.txt\r\n");
        let (old, new) = (dir.join("old"), dir.join("new"));
        for (d, flag) in [(&old, "--experimental-acp"), (&new, "--acp")] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("flag.txt"), flag).unwrap();
        }
        let gemini = AcpBackend::gemini(None);
        let launch_in = |cwd: &Path, trusted: bool| {
            let mut launch = Launch {
                cwd: cwd.to_path_buf(),
                project_settings: trusted,
                env: Env::from([("PATH".to_string(), Some(bin.to_string_lossy().into_owned()))]),
                ..Launch::default()
            };
            launch.program = gemini.program_for(&launch).unwrap();
            gemini.launch_args(&launch)
        };
        assert_eq!(launch_in(&old, true), ["--experimental-acp"]);
        assert_eq!(launch_in(&new, true), ["--acp"]);
        // An untrusted folder: `--help` runs elsewhere, never in it.
        assert_eq!(launch_in(&old, false), ["--acp"]);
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
