//! A backend's own sign-in, sign-out and status commands (`[accounts]` in
//! its manifest). The environment is the caller's:
//! `BackendManifest::account_env` for an added account,
//! `BackendManifest::without_nested` for the main login.

use std::fmt;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use h7_backend_contract::{Accounts, EnvChanges, Install};
use serde_json::Value;
use tokio::io::AsyncReadExt;

use crate::codes;
use crate::launch::{self, SpawnError};
use crate::tree::ProcessTree;

/// The most of a status command's output that is read.
const ANSWER_MAX: u64 = 64 * 1024;

/// What a status command says about the login in its folder. `Yes` is only
/// that a login is saved: one that was revoked elsewhere still looks saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignedIn {
    Yes,
    No,
    /// It could not tell, or said something H7 cannot read. Never the same
    /// as `No`.
    Unknown,
}

/// Who pays for the login's requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Billing {
    Plan,
    PerToken,
    Unknown,
}

/// The answer of a status command.
#[derive(Clone, PartialEq, Eq)]
pub struct Status {
    pub signed_in: SignedIn,
    pub billing: Billing,
    /// Its own words, which can name a person: for the local terminal only,
    /// never for a log or a client.
    pub text: String,
}

impl Status {
    /// Who is signed in, if the program names them: the email, and the
    /// organization, as one email can be in several. For the local terminal
    /// only, like [`Status::text`].
    pub fn person(&self) -> Option<String> {
        if self.signed_in != SignedIn::Yes {
            return None;
        }
        let said = json_in(&self.text)?;
        let word = |key: &str| {
            let word = said.get(key)?.as_str()?;
            let word: String = word.chars().filter(|c| !c.is_control()).collect();
            Some(word.trim().to_owned()).filter(|word| !word.is_empty())
        };
        let email = word("email")?;
        Some(match word("orgName") {
            Some(org) => format!("{email} ({org})"),
            None => email,
        })
    }
}

impl fmt::Debug for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Status")
            .field("signed_in", &self.signed_in)
            .field("billing", &self.billing)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StatusError {
    #[error(transparent)]
    Spawn(#[from] SpawnError),
    #[error("{program} did not say within {after:?} who is signed in")]
    TimedOut { program: String, after: Duration },
}

impl StatusError {
    pub fn code(&self) -> &'static str {
        match self {
            StatusError::Spawn(e) => e.code(),
            StatusError::TimedOut { .. } => codes::STALLED,
        }
    }
}

/// Reads what a status command printed and whether it succeeded. Two forms
/// are known: a JSON object with `loggedIn` and `authMethod`, and a line
/// that starts with "Logged in using" or is "Not logged in". A failed command
/// means "signed out" only when it says so: it also fails when it cannot
/// read the login.
pub fn read_status(stdout: &str, stderr: &str, success: bool) -> (SignedIn, Billing) {
    if let Some(said) = json_in(stdout) {
        let billing = match said.get("authMethod").and_then(Value::as_str) {
            Some("claude.ai" | "oauth_token") => Billing::Plan,
            Some("api_key" | "api_key_helper" | "third_party") => Billing::PerToken,
            _ => Billing::Unknown,
        };
        return match said.get("loggedIn").and_then(Value::as_bool) {
            Some(true) if success => (SignedIn::Yes, billing),
            Some(false) => (SignedIn::No, Billing::Unknown),
            _ => (SignedIn::Unknown, Billing::Unknown),
        };
    }
    let mut lines = stdout.lines().chain(stderr.lines()).map(str::trim);
    // Nothing after it: "Not logged in to the disk" would be another matter.
    if lines.clone().any(|l| l == "Not logged in") {
        return (SignedIn::No, Billing::Unknown);
    }
    let how = lines.find_map(|l| l.strip_prefix("Logged in using "));
    match how.filter(|_| success) {
        Some(how) if how.starts_with("ChatGPT") => (SignedIn::Yes, Billing::Plan),
        Some(how) if how.contains("API key") => (SignedIn::Yes, Billing::PerToken),
        Some(_) => (SignedIn::Yes, Billing::Unknown),
        None => (SignedIn::Unknown, Billing::Unknown),
    }
}

/// The JSON object in `text`; a warning may stand around it.
fn json_in(text: &str) -> Option<Value> {
    let object = text.get(text.find('{')?..=text.rfind('}')?)?;
    serde_json::from_str(object).ok()
}

/// Kills a process tree that is dropped before its process ended.
struct Leash(Option<ProcessTree>);

impl Drop for Leash {
    fn drop(&mut self) {
        if let Some(tree) = &self.0 {
            tree.kill();
        }
    }
}

/// The first [`ANSWER_MAX`] bytes of `pipe`, as text.
async fn some_of(pipe: Option<impl tokio::io::AsyncRead + Unpin>) -> std::io::Result<String> {
    let mut said = Vec::new();
    if let Some(mut pipe) = pipe {
        (&mut pipe).take(ANSWER_MAX).read_to_end(&mut said).await?;
        // The rest too: a program that cannot write on would never end.
        tokio::io::copy(&mut pipe, &mut tokio::io::sink()).await?;
    }
    Ok(String::from_utf8_lossy(&said).into_owned())
}

/// Asks the backend's program who is signed in, for at most `limit`. Its
/// whole tree is killed after that, or when this is dropped.
pub async fn ask_status(
    install: &Install,
    accounts: &Accounts,
    env: &EnvChanges,
    cwd: &Path,
    limit: Duration,
) -> Result<Status, StatusError> {
    let program = find(install, env)?;
    let mut cmd = launch::base(&program, &accounts.status, env);
    cmd.current_dir(cwd).stdin(Stdio::null());
    let io = |source| SpawnError::Io {
        program: install.program.clone(),
        source,
    };
    let mut child = cmd.spawn().map_err(io)?;
    let mut leash = Leash(Some(ProcessTree::of(&child)));
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let answer = async {
        let (stdout, stderr) = tokio::try_join!(some_of(out), some_of(err))?;
        Ok((stdout, stderr, child.wait().await?))
    };
    let (stdout, stderr, ended) = match tokio::time::timeout(limit, answer).await {
        Ok(answer) => answer.map_err(io)?,
        Err(_) => {
            return Err(StatusError::TimedOut {
                program: install.program.clone(),
                after: limit,
            });
        }
    };
    leash.0 = None;
    let (signed_in, billing) = read_status(&stdout, &stderr, ended.success());
    let text = [stdout.trim(), stderr.trim()].join("\n");
    Ok(Status {
        signed_in,
        billing,
        text: text.trim().to_owned(),
    })
}

/// Runs the backend's program with the terminal passed straight through and
/// in this process's own group, so that Ctrl-C and the keyboard reach it.
/// The caller must outlive a Ctrl-C itself.
pub async fn run_attached(
    install: &Install,
    args: &[String],
    env: &EnvChanges,
    cwd: &Path,
) -> Result<ExitStatus, SpawnError> {
    let program = find(install, env)?;
    let mut cmd = launch::plain(&program, args, env);
    cmd.current_dir(cwd).kill_on_drop(true);
    cmd.status().await.map_err(|source| SpawnError::Io {
        program: install.program.clone(),
        source,
    })
}

fn find(install: &Install, env: &EnvChanges) -> Result<std::path::PathBuf, SpawnError> {
    let path = launch::effective_path(env);
    launch::resolve_program(Path::new(&install.program), path.as_deref(), cfg!(windows))
        .map_err(|e| e.with_hint(Some(&install.hint)))
}
