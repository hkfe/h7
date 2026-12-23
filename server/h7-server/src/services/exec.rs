//! Exec: run a program the plugin declares
//! (`exec = { version = "^2.0", programs = [...] }`), never through a
//! shell. h7-core's `run` does the running: no window, no prompt, capped
//! output, and the whole process tree stopped at the time limit.
//!
//! New in v2: a run in a thread's folder (or below it) gets that thread's
//! environment, the PATH and toolchain of the shell that opened it, and
//! finds its program on that PATH.
//!
//! A declared program is trusted with what it can do. Exec refuses the
//! loader's variables (`LD_PRELOAD`, `DYLD_INSERT_LIBRARIES`, ...), but a
//! program's own arguments and variables can still make it run other code,
//! for example git's `-c core.sshCommand=...` or `GIT_CONFIG_*`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use h7_core::run::{self, Failure};
use h7_lua::error::H7Error;

use super::{Caller, Thread, Threads, bad_argument, error, time_limit};

pub const DENIED: &str = "h7/exec_denied";
pub const NOT_FOUND: &str = "h7/exec_not_found";
pub const TIMEOUT: &str = "h7/exec_timeout";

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
    /// Default: the calling thread's folder, else the H7 home. A relative
    /// one is from there.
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
    /// The server's PATH, for a run outside every thread.
    path: Option<OsString>,
}

impl ExecHost {
    pub fn new(home: impl Into<PathBuf>, threads: Threads) -> ExecHost {
        ExecHost {
            home: home.into(),
            threads,
            path: std::env::var_os("PATH"),
        }
    }

    /// `Exec:Has(program)`: whether the plugin may run it and it is on the
    /// PATH the caller's runs use. An undeclared program is never there.
    pub fn has(&self, caller: &Caller, params: &ExecParams, program: &str) -> bool {
        if !params.allows(program) {
            return false;
        }
        let cwd = self.default_cwd(caller);
        let thread = self.thread_of(&cwd);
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
            if loader(name) {
                return Err(bad_argument(format!(
                    "Env {name}: a plugin may not set the loader's variables"
                )));
            }
        }
        let timeout = time_limit(spec.timeout_ms, DEFAULT_TIMEOUT, MAX_TIMEOUT)?;
        let base = self.default_cwd(caller);
        let cwd = match &spec.cwd {
            Some(dir) => base.join(dir),
            None => base,
        };
        if !cwd.is_dir() {
            return Err(bad_argument(format!("Cwd {} is no folder", cwd.display())));
        }
        let thread = self.thread_of(&cwd);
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

    fn default_cwd(&self, caller: &Caller) -> PathBuf {
        caller.thread.clone().unwrap_or_else(|| self.home.clone())
    }

    /// The thread whose folder holds `dir`, the deepest if several do.
    fn thread_of(&self, dir: &Path) -> Option<Thread> {
        let dir = real(dir);
        (self.threads)()
            .into_iter()
            .filter(|t| dir.starts_with(real(&t.folder)))
            .max_by_key(|t| real(&t.folder).components().count())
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

/// A variable that makes the loader put other code into a program:
/// `LD_PRELOAD`, `LD_LIBRARY_PATH`, `DYLD_INSERT_LIBRARIES` and the rest.
fn loader(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.starts_with("LD_") || upper.starts_with("DYLD_")
}

/// A folder with its links resolved, or as given if it does not exist.
fn real(dir: &Path) -> PathBuf {
    std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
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

    use std::sync::{Arc, Mutex};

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
        assert!(!host.has(&Caller::new("w"), &git(), "gh"));
    }

    #[test]
    fn a_declared_program_runs_with_its_args_and_extra_variables() {
        let home = tempfile::tempdir().unwrap();
        let host = host(home.path(), Vec::new());
        assert!(host.has(&Caller::new("w"), &git(), "git"));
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

    #[test]
    fn a_run_in_a_threads_folder_gets_its_environment() {
        let home = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join("sub")).unwrap();
        let mut env = config_env("from-thread");
        env.push(("PATH".into(), git_dir().display().to_string()));
        let thread = Thread {
            folder: folder.path().to_path_buf(),
            env,
        };
        let host = host(home.path(), vec![thread]);
        let caller = Caller {
            thread: Some(folder.path().to_path_buf()),
            ..Caller::new("w")
        };
        let result = host.run(&caller, &git(), probe()).unwrap();
        assert_eq!(result.stdout.trim(), "from-thread");
        // Below its folder too, and the plugin's own variables win.
        let spec = RunSpec {
            cwd: Some("sub".into()),
            env: vec![("GIT_CONFIG_VALUE_0".into(), "own".into())],
            ..probe()
        };
        let result = host.run(&caller, &git(), spec).unwrap();
        assert_eq!(result.stdout.trim(), "own");
        // Outside every thread: the server's environment.
        let spec = RunSpec {
            cwd: Some(home.path().display().to_string()),
            ..probe()
        };
        let result = host.run(&caller, &git(), spec).unwrap();
        assert_eq!(result.stdout.trim(), "");
    }

    #[test]
    fn the_program_is_looked_for_on_the_threads_path() {
        let home = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let empty = tempfile::tempdir().unwrap();
        let thread = Thread {
            folder: folder.path().to_path_buf(),
            env: vec![("PATH".into(), empty.path().display().to_string())],
        };
        let host = host(home.path(), vec![thread]);
        let caller = Caller {
            thread: Some(folder.path().to_path_buf()),
            ..Caller::new("w")
        };
        let err = host.run(&caller, &git(), probe()).unwrap_err();
        assert_eq!(err.code, NOT_FOUND);
        assert!(!host.has(&caller, &git(), "git"));
    }

    #[test]
    fn wrong_variables_and_limits_are_wrong_arguments() {
        let home = tempfile::tempdir().unwrap();
        let host = host(home.path(), Vec::new());
        for env in [
            ("".to_string(), "x".to_string()),
            ("A=B".into(), "x".into()),
            ("LD_PRELOAD".into(), "/tmp/x.so".into()),
            ("LD_LIBRARY_PATH".into(), "/tmp".into()),
            ("DYLD_INSERT_LIBRARIES".into(), "/tmp/x.dylib".into()),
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
}
