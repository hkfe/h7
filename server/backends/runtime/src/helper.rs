//! Helper calls (spec 10.1, Plan 9 Decision 12): one short model call for
//! the server or a plugin (a title, a summary), outside any thread. It runs
//! the user's own CLI once, headless, with no tools and nothing saved: 0.5's
//! `Model:Complete`. Agent-neutral: a backend crate says how its CLI is
//! asked ([`HelperCli`]); [`ask`] runs it.
//!
//! The caller queues and times the call (`h7_threads::limits::HelperQueue`
//! bounds how many run at once); [`ask`] bounds one run by its timeout and
//! stops the CLI's whole process tree however the call ends.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use h7_warden::Vault;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::BoxFuture;
use crate::codes;
use crate::io_tap::{self, IoStream};
use crate::launch::{self, LaunchSpec, SpawnError};

/// One helper question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelperAsk {
    pub model: String,
    pub prompt: String,
    /// Replaces the CLI's own system prompt.
    pub system: Option<String>,
    /// The answer is cut to about this many tokens (four characters each).
    pub max_tokens: u32,
}

/// What one call used, as the CLI tells it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HelperUsage {
    /// The model that answered, when the CLI says.
    pub model: Option<String>,
    /// Every input token, cached ones included.
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: Option<f64>,
}

/// An answer and what it used.
#[derive(Clone, Debug, PartialEq)]
pub struct HelperAnswer {
    pub text: String,
    pub usage: HelperUsage,
}

/// Why a helper call has no answer.
#[derive(Debug, thiserror::Error)]
pub enum HelperError {
    #[error(transparent)]
    Spawn(#[from] SpawnError),
    #[error("could not write the system prompt to a file")]
    SystemFile(#[source] std::io::Error),
    #[error("could not talk to the helper CLI")]
    Io(#[source] std::io::Error),
    #[error("the helper CLI gave no answer in {} ms; it was stopped", .0.as_millis())]
    TimedOut(Duration),
    /// The CLI gave no result H7 can read.
    #[error("the helper CLI gave no answer: {0}")]
    NoAnswer(String),
    /// The CLI's result is an error; the model may have run, and this is
    /// what the result says it used.
    #[error("the helper call failed: {why}")]
    Failed { why: String, usage: HelperUsage },
}

impl HelperError {
    pub fn code(&self) -> &'static str {
        match self {
            HelperError::Spawn(e) => e.code(),
            _ => codes::HELPER_FAILED,
        }
    }

    /// What the call used, when the CLI told it.
    pub fn usage(&self) -> Option<&HelperUsage> {
        match self {
            HelperError::Failed { usage, .. } => Some(usage),
            _ => None,
        }
    }
}

/// How one backend's CLI answers a helper call.
pub trait HelperCli: Send + Sync + 'static {
    /// The model a call that names none uses (the backend's small one).
    fn small_model(&self) -> &str;

    /// The headless launch for `ask` in `cwd`. When `ask.system` is set,
    /// `system` is a file holding it (an npm `.cmd` shim on Windows takes
    /// no line break in an argument).
    fn launch(&self, ask: &HelperAsk, cwd: &Path, system: Option<&Path>) -> LaunchSpec;

    /// The answer in the CLI's whole stdout.
    fn answer(&self, stdout: &str) -> Result<HelperAnswer, HelperError>;
}

/// A helper launch that has not started: the caller may still change
/// `spec` (the program, the login it runs on).
pub struct HelperLaunch {
    pub spec: LaunchSpec,
    /// Removed when the call is over.
    _system: Option<SystemFile>,
}

/// The launch of `ask` in `cwd`, on the server's own environment.
pub fn prepare(
    cli: &dyn HelperCli,
    ask: &HelperAsk,
    cwd: &Path,
) -> Result<HelperLaunch, HelperError> {
    let system = match &ask.system {
        Some(text) => Some(SystemFile::write(text).map_err(HelperError::SystemFile)?),
        None => None,
    };
    let spec = cli.launch(ask, cwd, system.as_ref().map(SystemFile::path));
    Ok(HelperLaunch {
        spec,
        _system: system,
    })
}

/// Asks `cli` once in `cwd` with the launch as [`prepare`] makes it.
pub async fn ask(
    cli: &dyn HelperCli,
    ask: &HelperAsk,
    cwd: &Path,
    vault: &Vault,
    timeout: Duration,
) -> Result<HelperAnswer, HelperError> {
    run(cli, ask, prepare(cli, ask, cwd)?, vault, timeout).await
}

/// Runs `prepared` once, the prompt on its stdin: the answer, cut to about
/// `ask.max_tokens`. Past `timeout` the CLI's process tree is stopped and
/// the call is [`HelperError::TimedOut`].
pub async fn run(
    cli: &dyn HelperCli,
    ask: &HelperAsk,
    prepared: HelperLaunch,
    vault: &Vault,
    timeout: Duration,
) -> Result<HelperAnswer, HelperError> {
    let spec = &prepared.spec;
    let launch::Spawned {
        mut child,
        tree,
        mut stdin,
        mut stdout,
        mut stderr,
        pid,
    } = launch::spawn(spec, vault)?;
    let program = spec.program.display().to_string();
    io_tap::emit_text(pid, &program, IoStream::In, &ask.prompt);
    let prompt = ask.prompt.clone().into_bytes();
    let run = async {
        let write = async move {
            // A CLI that never reads its stdin must not hold the call: the
            // timeout around the whole run bounds this write too.
            let _ = stdin.write_all(&prompt).await;
            let _ = stdin.shutdown().await;
        };
        let mut out = Vec::new();
        let mut err = Vec::new();
        let (_, read, _) = tokio::join!(
            write,
            stdout.read_to_end(&mut out),
            stderr.read_to_end(&mut err),
        );
        read.map_err(HelperError::Io)?;
        io_tap::emit_text(pid, &program, IoStream::Out, &String::from_utf8_lossy(&out));
        io_tap::emit_text(pid, &program, IoStream::Err, &String::from_utf8_lossy(&err));
        child.wait().await.map_err(HelperError::Io)?;
        Ok::<_, HelperError>(String::from_utf8_lossy(&out).into_owned())
    };
    let out = tokio::time::timeout(timeout, run).await;
    // Whatever the outcome, nothing the CLI started outlives the call (the
    // child itself is killed when it drops).
    tree.kill();
    let stdout = out.map_err(|_| HelperError::TimedOut(timeout))??;
    let mut answer = cli.answer(&stdout)?;
    answer.text = cut(&answer.text, ask.max_tokens);
    Ok(answer)
}

/// The helper CLIs a server runs, by backend id. A thread asks the one
/// of the backend it moves away from for a summary when that backend's
/// session cannot write one (routes spec 8.3, `outgoing_helper`).
pub trait Helpers: Send + Sync + 'static {
    /// Whether `backend` answers helper calls (it has a [`HelperCli`]).
    fn has(&self, backend: &str) -> bool;

    /// Asks `backend`'s CLI once. An empty `ask.model` is its small one.
    fn ask<'a>(
        &'a self,
        backend: &'a str,
        ask: &'a HelperAsk,
    ) -> BoxFuture<'a, Result<HelperAnswer, HelperError>>;
}

/// No backend answers helper calls.
pub struct NoHelpers;

impl Helpers for NoHelpers {
    fn has(&self, _backend: &str) -> bool {
        false
    }

    fn ask<'a>(
        &'a self,
        _backend: &'a str,
        _ask: &'a HelperAsk,
    ) -> BoxFuture<'a, Result<HelperAnswer, HelperError>> {
        Box::pin(async { Err(HelperError::NoAnswer("no helper CLI".into())) })
    }
}

/// Each backend's CLI, run once per call in `cwd` with the vault's
/// secrets and stopped after `timeout`.
pub struct CliHelpers {
    clis: BTreeMap<String, Arc<dyn HelperCli>>,
    vault: Arc<Vault>,
    cwd: PathBuf,
    timeout: Duration,
}

impl CliHelpers {
    pub fn new(vault: Arc<Vault>, cwd: PathBuf, timeout: Duration) -> CliHelpers {
        CliHelpers {
            clis: BTreeMap::new(),
            vault,
            cwd,
            timeout,
        }
    }

    pub fn with(mut self, backend: impl Into<String>, cli: Arc<dyn HelperCli>) -> CliHelpers {
        self.clis.insert(backend.into(), cli);
        self
    }
}

impl Helpers for CliHelpers {
    fn has(&self, backend: &str) -> bool {
        self.clis.contains_key(backend)
    }

    fn ask<'a>(
        &'a self,
        backend: &'a str,
        ask: &'a HelperAsk,
    ) -> BoxFuture<'a, Result<HelperAnswer, HelperError>> {
        Box::pin(async move {
            let Some(cli) = self.clis.get(backend) else {
                return Err(HelperError::NoAnswer(format!(
                    "{backend} has no helper CLI"
                )));
            };
            let mut ask = ask.clone();
            if ask.model.is_empty() {
                ask.model = cli.small_model().to_owned();
            }
            crate::helper::ask(cli.as_ref(), &ask, &self.cwd, &self.vault, self.timeout).await
        })
    }
}

/// About `max_tokens` of `text`, at four characters a token.
pub fn cut(text: &str, max_tokens: u32) -> String {
    let most = usize::try_from(max_tokens)
        .unwrap_or(usize::MAX)
        .saturating_mul(4)
        .max(1);
    text.chars().take(most).collect()
}

/// A file in the temp folder holding a system prompt, removed when it
/// drops. Readable by this user only on Unix (the temp folder may be
/// shared).
struct SystemFile(PathBuf);

impl SystemFile {
    fn path(&self) -> &Path {
        &self.0
    }

    fn write(text: &str) -> std::io::Result<SystemFile> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let mut tries = 0;
        loop {
            let n = NEXT.fetch_add(1, Ordering::SeqCst);
            let path =
                std::env::temp_dir().join(format!("h7-helper-{}-{n}.txt", std::process::id()));
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut out = match options.open(&path) {
                Ok(out) => out,
                // A name left over from an earlier process with the same id.
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 100 => {
                    tries += 1;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let file = SystemFile(path);
            out.write_all(text.as_bytes())?;
            return Ok(file);
        }
    }
}

impl Drop for SystemFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
