//! A one-off question to a model through the user's own `claude`, for
//! plugins (`h7.complete`): headless (`-p`), with no tools, no MCP
//! servers, no hooks, nothing saved, a cost cap and a time limit.
//!
//! Hooks are off (`disableAllHooks`): a plugin may call this once per
//! thinking block, and the user's `Stop` or `SessionStart` hooks (a sound,
//! a phone push, injected context) must not fire for a call they never see.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::process::hide_console;

/// What a plugin asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    /// A model name or alias: `haiku`, `sonnet`, ...
    pub model: String,
    pub prompt: String,
    /// About how long the answer may be; the CLI has no such limit, so a
    /// longer answer is cut (at about four characters a token).
    pub max_tokens: u32,
}

/// The most one call may spend, in US dollars (`--max-budget-usd`).
pub const BUDGET_USD: &str = "0.05";
/// Settings layered on top for every call: no hooks run.
pub const NO_HOOKS: &str = r#"{"disableAllHooks":true}"#;
/// How long one call may take.
pub const TIMEOUT: Duration = Duration::from_secs(60);

/// The arguments for `completion`.
pub fn args(completion: &Completion) -> Vec<String> {
    [
        "-p",
        "--model",
        &completion.model,
        "--output-format",
        "json",
        "--tools",
        "",
        "--strict-mcp-config",
        "--no-session-persistence",
        "--max-budget-usd",
        BUDGET_USD,
        "--settings",
        NO_HOOKS,
    ]
    .map(String::from)
    .into()
}

/// Asks `program` (the `claude` executable) in `cwd`; the answer's text,
/// or why there is none.
pub fn complete(
    program: &Path,
    cwd: &Path,
    completion: &Completion,
    timeout: Duration,
) -> Result<String, String> {
    let mut command = Command::new(program);
    command
        .args(args(completion))
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    hide_console(&mut command);
    let mut child = Reaped(
        command
            .spawn()
            .map_err(|e| format!("could not start {}: {e}", program.display()))?,
    );
    let child = &mut child.0;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(completion.prompt.as_bytes());
    }
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let reader = thread::spawn(move || {
        let mut out = String::new();
        let _ = stdout.read_to_string(&mut out);
        out
    });
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            // Stopped and reaped as `Reaped` drops.
            _ => return Err(format!("no answer in {}s", timeout.as_secs())),
        }
    }
    let out = reader.join().unwrap_or_default();
    let line = out
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    let result: Value =
        serde_json::from_str(line).map_err(|_| "the model gave no answer".to_string())?;
    let text = result["result"].as_str().unwrap_or("").trim().to_string();
    if result["is_error"].as_bool().unwrap_or(false) {
        let why = if text.is_empty() {
            result["subtype"].as_str().unwrap_or("error").to_string()
        } else {
            text
        };
        return Err(why);
    }
    let most = (completion.max_tokens as usize).saturating_mul(4).max(1);
    Ok(text.chars().take(most).collect())
}

/// A child that is stopped and reaped however the call ends: an answer,
/// a time-out, an error or a panic.
struct Reaped(Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        if let Ok(None) = self.0.try_wait() {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_has_no_tools_no_mcp_no_hooks_saves_nothing_and_has_a_cost_cap() {
        let args = args(&Completion {
            model: "haiku".into(),
            prompt: "p".into(),
            max_tokens: 10,
        });
        assert_eq!(
            args,
            [
                "-p",
                "--model",
                "haiku",
                "--output-format",
                "json",
                "--tools",
                "",
                "--strict-mcp-config",
                "--no-session-persistence",
                "--max-budget-usd",
                "0.05",
                "--settings",
                r#"{"disableAllHooks":true}"#
            ]
        );
    }
}
