//! A one-off question to a model through the user's own `claude`, for
//! plugins (`h7.complete`): headless (`-p`), with no tools, no MCP
//! servers, no hooks, only the user's own settings (a folder's `.claude`
//! settings never load), nothing saved, a cost cap and a time limit.
//!
//! Hooks are off (`disableAllHooks`): a plugin may call this once per
//! thinking block, and the user's `Stop` or `SessionStart` hooks (a sound,
//! a phone push, injected context) must not fire for a call they never see.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::process::{hide_console, start_error};
use h7_backend::tree::{self, Tree};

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

/// The CLI's cost cap for one call, in US dollars (`--max-budget-usd`).
/// The CLI checks it after each model response, so it cannot stop a
/// one-shot call (one response): a call that cost more ends as an error
/// after the money is spent. It bounds retries, not the first answer.
pub const BUDGET_USD: &str = "0.05";
/// Settings layered on top for every call: no hooks run.
pub const NO_HOOKS: &str = r#"{"disableAllHooks":true}"#;
/// How long one call may take, writing the prompt included.
pub const TIMEOUT: Duration = Duration::from_secs(60);
/// How many calls may run at once, for all plugins together. A call
/// beyond that is refused at once, before any `claude` starts.
pub const MAX_IN_FLIGHT: usize = 4;

static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

/// One of the [`MAX_IN_FLIGHT`] places for a running call, given back
/// when it drops.
struct Slot;

impl Slot {
    fn take() -> Option<Slot> {
        let mut n = IN_FLIGHT.load(Ordering::SeqCst);
        while n < MAX_IN_FLIGHT {
            match IN_FLIGHT.compare_exchange(n, n + 1, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return Some(Slot),
                Err(now) => n = now,
            }
        }
        None
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
    }
}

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
        "--setting-sources",
        "user",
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
    let _slot = Slot::take().ok_or_else(|| {
        format!("too many model calls at once (at most {MAX_IN_FLIGHT}); try again later")
    })?;
    let deadline = Instant::now() + timeout;
    let mut command = command(program, cwd, completion);
    let child = (command.spawn()).map_err(|e| start_error(program, e).to_string())?;
    let tree = Tree::of(&child);
    let mut child = Reaped(child, tree);
    let child = &mut child.0;
    // The prompt is written on a thread of its own: a `claude` that does
    // not read its stdin must not hold this call past its deadline.
    if let Some(mut stdin) = child.stdin.take() {
        let prompt = completion.prompt.clone();
        thread::spawn(move || {
            let _ = stdin.write_all(prompt.as_bytes());
        });
    }
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let reader = thread::spawn(move || {
        let mut out = String::new();
        let _ = stdout.read_to_string(&mut out);
        out
    });
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            // Stopped and reaped as `Reaped` drops.
            _ => return Err(format!("no answer in {}s", timeout.as_secs())),
        }
    }
    let out = reader.join().unwrap_or_default();
    let text = answer(&out)?;
    let most = (completion.max_tokens as usize).saturating_mul(4).max(1);
    Ok(text.chars().take(most).collect())
}

/// The command that asks `program` in `cwd`. An npm `claude.cmd` never
/// runs a `node` the folder holds.
fn command(program: &Path, cwd: &Path, completion: &Completion) -> Command {
    let mut command = Command::new(program);
    h7_backend::proc::no_folder_programs(&mut command, program);
    command
        .args(args(completion))
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    hide_console(&mut command);
    tree::own_group(&mut command);
    command
}

/// The answer in the CLI's output: the text of its `result`, or why
/// there is none. The output is one result object, or (when the user's
/// settings turn on `verbose`) an array of every message, the result
/// last. A result that is not a success, or has no text, is an error.
fn answer(out: &str) -> Result<String, String> {
    let line = out
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    let value: Value =
        serde_json::from_str(line).map_err(|_| "the model gave no answer".to_string())?;
    let result = match &value {
        Value::Array(messages) => messages
            .iter()
            .rev()
            .find(|m| m["type"] == "result")
            .ok_or("the model gave no answer")?,
        other => other,
    };
    let text = result["result"].as_str().map(|t| t.trim().to_string());
    let subtype = result["subtype"].as_str().unwrap_or_default();
    let failed = result["is_error"].as_bool().unwrap_or(false)
        || result["type"] != "result"
        || subtype != "success";
    match text {
        Some(text) if failed && !text.is_empty() => Err(text),
        Some(text) if !failed => Ok(text),
        _ if !subtype.is_empty() && subtype != "success" => Err(subtype.to_string()),
        _ => Err("the model gave no answer".to_string()),
    }
}

/// A child that is stopped and reaped however the call ends: an answer,
/// a time-out, an error or a panic. What it started goes with it.
struct Reaped(Child, Tree);

impl Drop for Reaped {
    fn drop(&mut self) {
        if let Ok(None) = self.0.try_wait() {
            let _ = self.0.kill();
        }
        self.1.kill();
        let _ = self.0.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_the_text_of_a_successful_result() {
        let one = r#"{"type":"result","subtype":"success","is_error":false,"result":" Hi "}"#;
        assert_eq!(answer(one), Ok("Hi".to_string()));
        // `verbose` in the user's settings prints every message as an array.
        let all = r#"[{"type":"system","subtype":"init"},{"type":"assistant"},{"type":"result","subtype":"success","is_error":false,"result":"Hi"}]"#;
        assert_eq!(answer(all), Ok("Hi".to_string()));
    }

    #[test]
    fn a_result_that_is_not_a_success_or_has_no_text_is_an_error() {
        let budget = r#"{"type":"result","subtype":"error_max_budget_usd","is_error":false}"#;
        assert_eq!(answer(budget), Err("error_max_budget_usd".to_string()));
        let failed = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"boom"}"#;
        assert_eq!(answer(failed), Err("boom".to_string()));
        let no_text = r#"{"type":"result","subtype":"success","is_error":false}"#;
        assert!(answer(no_text).is_err());
        assert!(answer(r#"[{"type":"assistant"}]"#).is_err());
        assert!(answer(r#"{"type":"assistant","result":"x"}"#).is_err());
        assert!(answer("").is_err());
    }

    #[test]
    fn at_most_max_in_flight_calls_run_at_once() {
        let slots: Vec<Slot> = (0..MAX_IN_FLIGHT).map_while(|_| Slot::take()).collect();
        assert_eq!(slots.len(), MAX_IN_FLIGHT);
        assert!(Slot::take().is_none());
        drop(slots);
        assert!(Slot::take().is_some());
    }

    #[cfg(windows)]
    #[test]
    fn a_shim_never_runs_a_node_from_the_thread_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (bin, work) = (dir.path().join("bin"), dir.path().join("work"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        let marker = dir.path().join("ran");
        std::fs::write(
            work.join("node.cmd"),
            format!("@echo x> \"{}\"\r\n", marker.display()),
        )
        .unwrap();
        let shim = bin.join("claude.cmd");
        std::fs::write(&shim, "@node --version\r\n").unwrap();
        let completion = Completion {
            model: "haiku".into(),
            prompt: "p".into(),
            max_tokens: 10,
        };
        let mut command = command(&shim, &work, &completion);
        command.stdin(Stdio::null()).stdout(Stdio::null());
        command.status().expect("runs");
        assert!(!marker.exists());
    }

    #[test]
    fn a_call_has_no_tools_no_mcp_no_hooks_no_folder_settings_saves_nothing_and_has_a_cost_cap() {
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
                "--setting-sources",
                "user",
                "--no-session-persistence",
                "--max-budget-usd",
                "0.05",
                "--settings",
                r#"{"disableAllHooks":true}"#
            ]
        );
    }
}
