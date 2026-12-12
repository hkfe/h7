//! The system `git`, run as a program. H7 links no git library.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

/// Names the git program to run instead of `git` on `PATH`.
pub const GIT_ENV: &str = "H7_GIT";

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error(
        "git was not found (looked for {program:?}). H7 uses the system git for profiles, \
         registries and plugin installs: install git, or set H7_GIT to its path"
    )]
    Missing { program: String },
    #[error("`git {args}` failed ({status}){}", stderr_suffix(.stderr))]
    Failed {
        args: String,
        status: String,
        stderr: String,
    },
    #[error("cannot run git: {0}")]
    Spawn(std::io::Error),
}

fn stderr_suffix(stderr: &str) -> String {
    let stderr = stderr.trim();
    if stderr.is_empty() {
        String::new()
    } else {
        format!(": {stderr}")
    }
}

fn status_text(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("exit {code}"),
        None => "stopped by a signal".to_owned(),
    }
}

/// How to run git: which program, and extra environment for every call.
#[derive(Debug, Clone)]
pub struct Git {
    program: OsString,
    envs: Vec<(OsString, OsString)>,
}

impl Git {
    /// `$H7_GIT` if set and not empty, otherwise `git` on `PATH`.
    pub fn from_env() -> Self {
        Self::from_var(std::env::var_os(GIT_ENV))
    }

    /// [`Git::from_env`] given the value of `$H7_GIT`.
    fn from_var(value: Option<OsString>) -> Self {
        let program = value
            .filter(|program| !program.is_empty())
            .unwrap_or_else(|| OsString::from("git"));
        Self::with_program(program)
    }

    pub fn with_program(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
            envs: Vec::new(),
        }
    }

    /// Adds `key=value` to the environment of every git this runs.
    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.envs.push((key.into(), value.into()));
        self
    }

    fn command<I, S>(&self, dir: Option<&Path>, args: I) -> (Command, String)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut command = Command::new(&self.program);
        if let Some(dir) = dir {
            command.arg("-C").arg(dir);
        }
        let mut shown = Vec::new();
        for arg in args {
            shown.push(arg.as_ref().to_string_lossy().into_owned());
            command.arg(arg.as_ref());
        }
        command.envs(self.envs.iter().map(|(k, v)| (k, v)));
        (command, shown.join(" "))
    }

    fn spawn_error(&self, error: std::io::Error) -> GitError {
        if error.kind() == std::io::ErrorKind::NotFound {
            GitError::Missing {
                program: self.program.to_string_lossy().into_owned(),
            }
        } else {
            GitError::Spawn(error)
        }
    }

    /// Runs git without a terminal: no input, no prompts, output captured.
    /// Returns stdout.
    pub fn run<I, S>(&self, dir: Option<&Path>, args: I) -> Result<Vec<u8>, GitError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let (mut command, shown) = self.command(dir, args);
        command.stdin(Stdio::null()).env("GIT_TERMINAL_PROMPT", "0");
        let output = command.output().map_err(|e| self.spawn_error(e))?;
        if output.status.success() {
            return Ok(output.stdout);
        }
        Err(GitError::Failed {
            args: shown,
            status: status_text(output.status),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    /// [`Git::run`], stdout as text without its trailing whitespace.
    pub fn run_text<I, S>(&self, dir: Option<&Path>, args: I) -> Result<String, GitError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let stdout = self.run(dir, args)?;
        Ok(String::from_utf8_lossy(&stdout).trim_end().to_owned())
    }

    /// Runs git attached to the user's terminal, for commands that may need
    /// credentials (clone, fetch, pull, push). Git prints its own errors.
    pub fn run_visible<I, S>(&self, dir: Option<&Path>, args: I) -> Result<(), GitError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let (mut command, shown) = self.command(dir, args);
        let status = command.status().map_err(|e| self.spawn_error(e))?;
        if status.success() {
            return Ok(());
        }
        Err(GitError::Failed {
            args: shown,
            status: status_text(status),
            stderr: String::new(),
        })
    }

    /// `git --version`: also the check that git runs at all.
    pub fn version(&self) -> Result<String, GitError> {
        self.run_text(None, ["--version"])
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::test_support::{git, path_str};

    #[test]
    fn a_missing_git_says_what_to_install() {
        let error = Git::with_program("h7-no-such-git-program")
            .version()
            .unwrap_err();
        assert!(matches!(error, GitError::Missing { .. }), "{error:?}");
        let text = error.to_string();
        assert!(text.contains("install git"), "{text}");
        assert!(text.contains("H7_GIT"), "{text}");
    }

    #[test]
    fn a_failing_command_reports_its_arguments_and_stderr() {
        crate::skip_without_git!();
        let dir = tempfile::tempdir().unwrap();
        let error = git()
            .run(Some(dir.path()), ["rev-parse", "--verify", "no-such-ref"])
            .unwrap_err();
        let GitError::Failed { args, stderr, .. } = &error else {
            panic!("{error:?}");
        };
        assert_eq!(args, "rev-parse --verify no-such-ref");
        assert!(!stderr.is_empty());
        assert!(
            error
                .to_string()
                .starts_with("`git rev-parse --verify no-such-ref` failed")
        );
    }

    #[test]
    fn run_text_trims_the_trailing_newline() {
        crate::skip_without_git!();
        let dir = tempfile::tempdir().unwrap();
        git()
            .run(None, ["init", "--quiet", path_str(dir.path())])
            .unwrap();
        let inside = git()
            .run_text(Some(dir.path()), ["rev-parse", "--is-inside-work-tree"])
            .unwrap();
        assert_eq!(inside, "true");
    }

    /// Tests never set `H7_GIT` in the process environment: every other
    /// test's git would pick it up while it is set.
    #[test]
    fn h7_git_names_the_program() {
        let error = Git::from_var(Some("h7-no-such-git-program".into()))
            .version()
            .unwrap_err();
        let GitError::Missing { program } = error else {
            panic!("{error:?}");
        };
        assert_eq!(program, "h7-no-such-git-program");
        assert_eq!(Git::from_var(Some("".into())).program, "git");
        assert_eq!(Git::from_var(None).program, "git");
    }
}
