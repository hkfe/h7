//! Exec: run a program the plugin declares
//! (`exec = { version = "^2.0", programs = [...] }`), never through a
//! shell. h7-core's `run` does the running: no window, no prompt, capped
//! output, and the whole process tree stopped at the time limit.
//!
//! New in v2: a run for a thread (`RunSpec.Session`, else the invoking
//! thread) gets that thread's environment, the PATH and toolchain of the
//! shell that opened it, and finds its program on that PATH. The thread
//! is chosen by its session id, never by the folder: two threads in one
//! folder can differ, and a run with no thread gets the server's
//! environment wherever its Cwd is.
//!
//! A declared program is trusted with what it can do. Exec refuses PATH,
//! PATHEXT and the loader's variables (`LD_PRELOAD`,
//! `DYLD_INSERT_LIBRARIES`, ...), so that the programs the declared one
//! starts are the user's, but a program's own arguments and variables can
//! still make it run other code, for example git's
//! `-c core.sshCommand=...` or `GIT_CONFIG_*`.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_core::run::{self, Failure};
use h7_lua::error::H7Error;

use super::{Caller, TOO_MANY, Thread, Threads, bad_argument, error, time_limit};

pub const DENIED: &str = "h7/exec_denied";
pub const NOT_FOUND: &str = "h7/exec_not_found";
pub const TIMEOUT: &str = "h7/exec_timeout";

/// The most runs one plugin may have going at once (v1's `h7.run` too).
pub const MAX_RUNS: usize = 8;

/// A run's limit when it gives none, and the most it may give.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
pub const MAX_TIMEOUT: Duration = Duration::from_secs(600);

/// The `programs` parameter.
#[derive(Debug, Clone, PartialEq)]
pub struct ExecParams {
    programs: Vec<String>,
}

impl ExecParams {
    /// The manifest's `programs`: at least one, each a bare name.
    pub fn new(programs: &[String]) -> Result<ExecParams, String> {
        if programs.is_empty() {
            return Err("exec needs programs = [...]".into());
        }
        if let Some(bad) = programs.iter().find(|p| !run::bare(p)) {
            return Err(format!("{bad:?} is not a bare program name"));
        }
        Ok(ExecParams {
            programs: programs.to_vec(),
        })
    }

    fn allows(&self, program: &str) -> bool {
        run::bare(program) && self.programs.iter().any(|p| p == program)
    }
}

/// `Exec:Run{...}`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunSpec {
    pub program: String,
    pub args: Vec<String>,
    /// The session id of the thread whose environment it runs in, and
    /// whose folder is the default Cwd. None: the server's environment.
    pub session: Option<String>,
    /// Default: the thread's folder, else the H7 home. A relative one is
    /// from there. It never chooses the environment.
    pub cwd: Option<String>,
    pub input: Option<String>,
    pub timeout_ms: Option<f64>,
    /// Extra variables, over the thread's.
    pub env: Vec<(String, String)>,
}

/// How a run ended. A non-zero exit is a result, not an error.
#[derive(Debug, Clone, PartialEq)]
pub struct RunResult {
    /// -1 when it has none (killed by a signal).
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
    pub duration_ms: u64,
}

/// The Exec host.
#[derive(Clone)]
pub struct ExecHost {
    /// The H7 home: where a run with no thread runs.
    home: PathBuf,
    threads: Threads,
    /// The server's PATH, for a run with no thread.
    path: Option<OsString>,
    /// Runs going, by plugin.
    runs: Arc<Mutex<HashMap<String, usize>>>,
}

/// One run of a plugin's [`MAX_RUNS`], held until it is dropped.
pub struct Slot {
    runs: Arc<Mutex<HashMap<String, usize>>>,
    plugin: String,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = runs.get_mut(&self.plugin) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                runs.remove(&self.plugin);
            }
        }
    }
}

impl ExecHost {
    pub fn new(home: impl Into<PathBuf>, threads: Threads) -> ExecHost {
        ExecHost {
            home: home.into(),
            threads,
            path: std::env::var_os("PATH"),
            runs: Arc::default(),
        }
    }

    /// Takes one of the plugin's [`MAX_RUNS`] for a run about to start:
    /// `h7/too_many` when all are taken. The run holds it until it ends.
    pub fn begin(&self, caller: &Caller) -> Result<Slot, H7Error> {
        let mut runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        let n = runs.entry(caller.plugin.clone()).or_insert(0);
        if *n >= MAX_RUNS {
            return Err(error(
                TOO_MANY,
                format!(
                    "{} has {MAX_RUNS} runs going, the most at once: wait for one to end",
                    caller.plugin
                ),
            ));
        }
        *n += 1;
        Ok(Slot {
            runs: Arc::clone(&self.runs),
            plugin: caller.plugin.clone(),
        })
    }

    /// `Exec:Has(program, session)`: whether the plugin may run it and it
    /// is on the PATH of thread `session` (a session id), or with none the
    /// server's. An undeclared program is never there, nor any program
    /// of a thread that is not open.
    pub fn has(&self, params: &ExecParams, program: &str, session: Option<&str>) -> bool {
        if !params.allows(program) {
            return false;
        }
        let Ok(thread) = self.thread(session) else {
            return false;
        };
        run::find(program, self.path_for(thread.as_ref())).is_some()
    }

    /// `Exec:Run(spec)`: runs it to the end, on the calling thread (the
    /// host's worker, not a plugin's).
    pub fn run(
        &self,
        caller: &Caller,
        params: &ExecParams,
        spec: RunSpec,
    ) -> Result<RunResult, H7Error> {
        if !params.allows(&spec.program) {
            return Err(error(
                DENIED,
                format!(
                    "{} may run only {}, not {:?}: add it to [services] exec programs in plugin.toml",
                    caller.plugin,
                    params.programs.join(", "),
                    spec.program
                ),
            ));
        }
        for (name, value) in &spec.env {
            if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
                return Err(bad_argument(format!("Env {name:?} is not a variable")));
            }
            if loader(name) || is_path(name) || is_pathext(name) {
                return Err(error(
                    DENIED,
                    format!(
                        "Env {name}: a plugin may not set PATH, PATHEXT or the loader's variables"
                    ),
                ));
            }
        }
        let timeout = time_limit(spec.timeout_ms, DEFAULT_TIMEOUT, MAX_TIMEOUT)?;
        let thread = self.thread(spec.session.as_deref())?;
        let base = (thread.as_ref()).map_or_else(|| self.home.clone(), |t| t.folder.clone());
        let cwd = match &spec.cwd {
            Some(dir) => base.join(dir),
            None => base,
        };
        if !cwd.is_dir() {
            return Err(bad_argument(format!("Cwd {} is no folder", cwd.display())));
        }
        let Some(program) = run::find(&spec.program, self.path_for(thread.as_ref())) else {
            return Err(error(
                NOT_FOUND,
                format!("{} is not on the PATH", spec.program),
            ));
        };
        let mut env = thread.map(|t| t.env).unwrap_or_default();
        env.extend(spec.env);
        let job = run::Run {
            cmd: spec.program,
            args: spec.args,
            cwd,
            timeout,
            input: spec.input,
        };
        match run::run_with(&program, &job, &env) {
            Ok(ran) => Ok(RunResult {
                code: ran.output.code.unwrap_or(-1),
                stdout: ran.output.stdout,
                stderr: ran.output.stderr,
                truncated: ran.truncated,
                duration_ms: u64::try_from(ran.duration.as_millis()).unwrap_or(u64::MAX),
            }),
            Err(failed) => Err(failure(failed)),
        }
    }

    /// Thread `session` (a session id), if one is given: a closed one is a
    /// wrong argument.
    fn thread(&self, session: Option<&str>) -> Result<Option<Thread>, H7Error> {
        let Some(id) = session else { return Ok(None) };
        let found = (self.threads)().into_iter().find(|t| t.session == id);
        match found {
            Some(thread) => Ok(Some(thread)),
            None => Err(bad_argument(format!("Session {id} is not an open thread"))),
        }
    }

    /// Where a run looks for its program: its thread's PATH, else the
    /// server's.
    fn path_for(&self, thread: Option<&Thread>) -> Option<OsString> {
        let own = thread.and_then(|t| {
            (t.env.iter())
                .find(|(k, _)| is_path(k))
                .map(|(_, v)| OsString::from(v))
        });
        own.or_else(|| self.path.clone())
    }
}

/// `PATH`, and on Windows any case of it (`Path`).
fn is_path(name: &str) -> bool {
    if cfg!(windows) {
        name.eq_ignore_ascii_case("PATH")
    } else {
        name == "PATH"
    }
}

/// `PATHEXT`, and on Windows any case of it.
fn is_pathext(name: &str) -> bool {
    if cfg!(windows) {
        name.eq_ignore_ascii_case("PATHEXT")
    } else {
        name == "PATHEXT"
    }
}

/// A variable that makes the loader put other code into a program:
/// `LD_PRELOAD`, `LD_LIBRARY_PATH`, `DYLD_INSERT_LIBRARIES` and the rest.
fn loader(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.starts_with("LD_") || upper.starts_with("DYLD_")
}

fn failure(failed: Failure) -> H7Error {
    match failed {
        Failure::TimedOut(text) => error(TIMEOUT, text),
        Failure::Start(text) | Failure::Wait(text) => error(NOT_FOUND, text),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::path::Path;

    use super::*;
    use crate::services::BAD_ARGUMENT;

    /// git is on every machine that builds H7 (CI checks it out).
    fn git_dir() -> PathBuf {
        let git = run::find("git", std::env::var_os("PATH")).expect("git on PATH");
        git.parent().unwrap().to_path_buf()
    }

    fn host(home: &Path, threads: Vec<Thread>) -> ExecHost {
        let threads = Arc::new(Mutex::new(threads));
        ExecHost::new(home, Arc::new(move || threads.lock().unwrap().clone()))
    }

    fn git() -> ExecParams {
        ExecParams::new(&["git".to_string()]).unwrap()
    }

    /// `git config --get h7.probe`, set through variables.
    fn probe() -> RunSpec {
        RunSpec {
            program: "git".into(),
            args: vec!["config".into(), "--get".into(), "h7.probe".into()],
            ..RunSpec::default()
        }
    }

    fn config_env(value: &str) -> Vec<(String, String)> {
        vec![
            ("GIT_CONFIG_COUNT".into(), "1".into()),
            ("GIT_CONFIG_KEY_0".into(), "h7.probe".into()),
            ("GIT_CONFIG_VALUE_0".into(), value.into()),
        ]
    }

    #[test]
    fn programs_are_required_and_bare() {
        assert!(ExecParams::new(&[]).is_err());
        assert!(ExecParams::new(&["/bin/sh".to_string()]).is_err());
        assert!(ExecParams::new(&["gh".to_string(), "git".to_string()]).is_ok());
    }

    #[test]
    fn only_declared_programs_run() {
        let home = tempfile::tempdir().unwrap();
        let host = host(home.path(), Vec::new());
        for program in ["gh", "../git", "git;rm"] {
            let spec = RunSpec {
                program: program.into(),
                ..RunSpec::default()
            };
            let err = host.run(&Caller::new("w"), &git(), spec).unwrap_err();
            assert_eq!(err.code, DENIED, "{program}");
        }
        assert!(!host.has(&git(), "gh", None));
    }

    #[test]
    fn a_declared_program_runs_with_its_args_and_extra_variables() {
        let home = tempfile::tempdir().unwrap();
        let host = host(home.path(), Vec::new());
        assert!(host.has(&git(), "git", None));
        let spec = RunSpec {
            env: config_env("plain"),
            ..probe()
        };
        let result = host.run(&Caller::new("w"), &git(), spec).unwrap();
        assert_eq!(result.code, 0, "{result:?}");
        assert_eq!(result.stdout.trim(), "plain");
        assert!(!result.truncated);
        // A non-zero exit is a result.
        let missing = host.run(&Caller::new("w"), &git(), probe()).unwrap();
        assert_ne!(missing.code, 0);
    }

    fn thread(session: &str, folder: &Path, env: Vec<(String, String)>) -> Thread {
        Thread {
            session: session.into(),
            folder: folder.to_path_buf(),
            env,
        }
    }

    fn for_thread(session: &str, spec: RunSpec) -> RunSpec {
        RunSpec {
            session: Some(session.into()),
            ..spec
        }
    }

    #[test]
    fn a_run_for_a_thread_gets_its_environment() {
        let home = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join("sub")).unwrap();
        let mut env = config_env("from-thread");
        env.push(("PATH".into(), git_dir().display().to_string()));
        let host = host(home.path(), vec![thread("a", folder.path(), env)]);
        let caller = Caller::new("w");
        let result = host.run(&caller, &git(), for_thread("a", probe())).unwrap();
        assert_eq!(result.stdout.trim(), "from-thread");
        // Below its folder too, and the plugin's own variables win.
        let spec = RunSpec {
            cwd: Some("sub".into()),
            env: vec![("GIT_CONFIG_VALUE_0".into(), "own".into())],
            ..for_thread("a", probe())
        };
        let result = host.run(&caller, &git(), spec).unwrap();
        assert_eq!(result.stdout.trim(), "own");
        // A Cwd outside its folder keeps the thread's environment.
        let spec = RunSpec {
            cwd: Some(home.path().display().to_string()),
            ..for_thread("a", probe())
        };
        let result = host.run(&caller, &git(), spec).unwrap();
        assert_eq!(result.stdout.trim(), "from-thread");
    }

    #[test]
    fn two_threads_in_one_folder_each_get_their_own() {
        let home = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let host = host(
            home.path(),
            vec![
                thread("a", folder.path(), config_env("thread-a")),
                thread("b", folder.path(), config_env("thread-b")),
            ],
        );
        let caller = Caller::new("w");
        for id in ["a", "b"] {
            let result = host.run(&caller, &git(), for_thread(id, probe())).unwrap();
            assert_eq!(result.stdout.trim(), format!("thread-{id}"));
        }
        // A closed thread is a wrong argument, and has nothing.
        let err = host
            .run(&caller, &git(), for_thread("c", probe()))
            .unwrap_err();
        assert_eq!(err.code, BAD_ARGUMENT);
        assert!(!host.has(&git(), "git", Some("c")));
    }

    #[test]
    fn with_no_thread_cwd_never_picks_one() {
        let home = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let host = host(
            home.path(),
            vec![thread("a", folder.path(), config_env("guessed"))],
        );
        let spec = RunSpec {
            cwd: Some(folder.path().display().to_string()),
            ..probe()
        };
        let result = host.run(&Caller::new("w"), &git(), spec).unwrap();
        assert_eq!(result.stdout.trim(), "", "{result:?}");
    }

    #[test]
    fn the_program_is_looked_for_on_the_threads_path() {
        let home = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let empty = tempfile::tempdir().unwrap();
        let env = vec![("PATH".into(), empty.path().display().to_string())];
        let host = host(home.path(), vec![thread("a", folder.path(), env)]);
        let err = (host.run(&Caller::new("w"), &git(), for_thread("a", probe()))).unwrap_err();
        assert_eq!(err.code, NOT_FOUND);
        assert!(!host.has(&git(), "git", Some("a")));
        // With no thread, the server's PATH.
        assert!(host.has(&git(), "git", None));
    }

    #[test]
    fn wrong_variables_and_limits_are_wrong_arguments() {
        let home = tempfile::tempdir().unwrap();
        let host = host(home.path(), Vec::new());
        for env in [
            ("".to_string(), "x".to_string()),
            ("A=B".into(), "x".into()),
        ] {
            let spec = RunSpec {
                env: vec![env],
                ..probe()
            };
            let err = host.run(&Caller::new("w"), &git(), spec).unwrap_err();
            assert_eq!(err.code, BAD_ARGUMENT);
        }
        let spec = RunSpec {
            timeout_ms: Some(0.0),
            ..probe()
        };
        let err = host.run(&Caller::new("w"), &git(), spec).unwrap_err();
        assert_eq!(err.code, BAD_ARGUMENT);
    }

    #[test]
    fn path_pathext_and_the_loaders_variables_are_denied() {
        let home = tempfile::tempdir().unwrap();
        let host = host(home.path(), Vec::new());
        let mut names = vec![
            "PATH",
            "PATHEXT",
            "LD_PRELOAD",
            "LD_LIBRARY_PATH",
            "ld_preload",
            "DYLD_INSERT_LIBRARIES",
        ];
        if cfg!(windows) {
            names.extend(["Path", "pathext"]);
        }
        for name in names {
            let spec = RunSpec {
                env: vec![(name.into(), "/tmp".into())],
                ..probe()
            };
            let err = host.run(&Caller::new("w"), &git(), spec).unwrap_err();
            assert_eq!(err.code, DENIED, "{name}");
        }
    }

    #[test]
    fn a_missing_folder_is_a_wrong_argument_and_a_timeout_has_its_code() {
        let home = tempfile::tempdir().unwrap();
        let host = host(home.path(), Vec::new());
        std::fs::write(home.path().join("file"), "").unwrap();
        for cwd in ["nowhere", "file"] {
            let spec = RunSpec {
                cwd: Some(cwd.into()),
                ..probe()
            };
            let err = host.run(&Caller::new("w"), &git(), spec).unwrap_err();
            assert_eq!(err.code, BAD_ARGUMENT, "{cwd}");
        }
        let err = failure(Failure::TimedOut("git took longer".into()));
        assert_eq!(err.code, TIMEOUT);
    }

    /// A real run past its limit: git starts a shell that sleeps.
    #[cfg(unix)]
    #[test]
    fn a_run_past_its_limit_times_out() {
        let home = tempfile::tempdir().unwrap();
        let host = host(home.path(), Vec::new());
        let spec = RunSpec {
            program: "git".into(),
            args: vec!["-c".into(), "alias.wait=!sleep 20".into(), "wait".into()],
            timeout_ms: Some(300.0),
            ..RunSpec::default()
        };
        let started = std::time::Instant::now();
        let err = host.run(&Caller::new("w"), &git(), spec).unwrap_err();
        assert_eq!(err.code, TIMEOUT, "{err:?}");
        assert!(started.elapsed() < Duration::from_secs(15));
    }

    #[test]
    fn input_goes_to_stdin_and_long_output_is_cut() {
        let home = tempfile::tempdir().unwrap();
        let host = host(home.path(), Vec::new());
        let spec = RunSpec {
            program: "git".into(),
            args: vec!["hash-object".into(), "--stdin".into()],
            input: Some("hello\n".into()),
            ..RunSpec::default()
        };
        let result = host.run(&Caller::new("w"), &git(), spec).unwrap();
        assert_eq!(
            result.stdout.trim(),
            "ce013625030ba8dba906f756967f9e9ca394464a"
        );
        assert!(!result.truncated);
        let spec = RunSpec {
            program: "git".into(),
            args: vec!["stripspace".into()],
            input: Some("x\n".repeat(run::MAX_OUTPUT)),
            ..RunSpec::default()
        };
        let result = host.run(&Caller::new("w"), &git(), spec).unwrap();
        assert!(result.truncated, "{}", result.stdout.len());
        assert_eq!(result.stdout.len(), run::MAX_OUTPUT);
    }

    #[test]
    fn a_plugin_has_at_most_max_runs_going() {
        let home = tempfile::tempdir().unwrap();
        let host = host(home.path(), Vec::new());
        let slots: Vec<Slot> = (0..MAX_RUNS)
            .map(|_| host.begin(&Caller::new("w")).unwrap())
            .collect();
        let err = host.begin(&Caller::new("w")).err().unwrap();
        assert_eq!(err.code, TOO_MANY);
        // Another plugin has its own.
        assert!(host.begin(&Caller::new("other")).is_ok());
        // One ends: one more may start.
        drop(slots);
        assert!(host.begin(&Caller::new("w")).is_ok());
    }
}
