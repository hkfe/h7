//! How a CLI backend process is launched. Task 6 adds the spawning.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::session::{SecretEnv, SessionStart};

/// The process to start. `env` holds plain values only; `secrets` names
/// vault entries injected at spawn (spec 8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, Option<String>>,
    pub secrets: Vec<SecretEnv>,
    /// What to do when the program is missing (the manifest's install hint).
    pub hint: Option<String>,
}

impl LaunchSpec {
    pub fn new(program: impl Into<PathBuf>, cwd: impl Into<PathBuf>) -> LaunchSpec {
        LaunchSpec {
            program: program.into(),
            args: Vec::new(),
            cwd: cwd.into(),
            env: BTreeMap::new(),
            secrets: Vec::new(),
            hint: None,
        }
    }

    /// The same launch, naming what to install when the program is missing.
    pub fn with_hint(mut self, hint: Option<String>) -> LaunchSpec {
        self.hint = hint;
        self
    }

    /// `program` with `args`, in the start's folder, environment and secrets.
    pub fn from_start(program: PathBuf, args: Vec<String>, start: &SessionStart) -> LaunchSpec {
        LaunchSpec {
            program,
            args,
            cwd: start.cwd.clone(),
            env: start.env.clone(),
            secrets: start.secrets.clone(),
            hint: None,
        }
    }
}
