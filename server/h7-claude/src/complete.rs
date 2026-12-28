//! A one-off question to a model through the user's own `claude`, for
//! plugins (`h7.complete`): headless (`-p`), with no tools, no MCP
//! servers, no hooks, only the user's own settings (a folder's `.claude`
//! settings never load), nothing saved, a cost cap and a time limit.
//! [`ask`] is API v2's `Model:Complete`: the same call with a system
//! prompt and no cost cap, telling what the answer cost.
//!
//! Hooks are off (`disableAllHooks`): a plugin may call this once per
//! thinking block, and the user's `Stop` or `SessionStart` hooks (a sound,
//! a phone push, injected context) must not fire for a call they never see.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::process::{hide_console, scrub_env, start_error};
use h7_backend::tree::{self, Tree};

pub use h7_backend::Completion;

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
/// beyond that waits for a place, at most [`MAX_WAIT`] (and never past
/// its own time limit), before any `claude` starts; then it is refused.
pub const MAX_IN_FLIGHT: usize = 4;
/// The longest a call waits for one of the [`MAX_IN_FLIGHT`] places.
pub const MAX_WAIT: Duration = Duration::from_secs(30);

static IN_FLIGHT: Mutex<usize> = Mutex::new(0);
static FREED: Condvar = Condvar::new();

/// One of the [`MAX_IN_FLIGHT`] places for a running call, given back
/// when it drops.
struct Slot;

impl Slot {
    #[cfg(test)]
    fn take() -> Option<Slot> {
        Slot::wait(Duration::ZERO)
    }

    /// A place, waiting at most `most` for one to come free.
    fn wait(most: Duration) -> Option<Slot> {
        let deadline = Instant::now() + most;
        let mut n = IN_FLIGHT.lock().unwrap_or_else(|p| p.into_inner());
        while *n >= MAX_IN_FLIGHT {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            n = FREED
                .wait_timeout(n, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        *n += 1;
        Some(Slot)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut n = IN_FLIGHT.lock().unwrap_or_else(|p| p.into_inner());
        *n -= 1;
        FREED.notify_one();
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
    let out = run(
        program,
        cwd,
        args(completion),
        &[],
        &completion.prompt,
        timeout,
    )
    .map_err(|e| e.to_string())?;
    let text = answer(&out)?;
    Ok(cut(text, completion.max_tokens))
}

/// A `Model:Complete` call of API v2 (design spec 11): like
/// [`Completion`], with a system prompt, and no cost cap (any model, no
/// cap: the install prompt is the control).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub model: String,
    pub prompt: String,
    /// Replaces Claude Code's own system prompt.
    pub system: Option<String>,
    pub max_tokens: u32,
}

/// What an [`Ask`] got back: the answer and what it cost.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub text: String,
    pub usage: Usage,
}

/// What one call used, as the CLI's result tells it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Usage {
    /// The model that answered, as the CLI reports it; `None` if it does
    /// not say.
    pub model: Option<String>,
    /// Every input token, cached ones included.
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: Option<f64>,
}

/// Why an [`Ask`] has no answer.
#[derive(Debug, Clone, PartialEq)]
pub enum AskError {
    /// [`MAX_IN_FLIGHT`] calls run already; nothing started.
    Busy,
    /// No answer within the time limit; the CLI was stopped.
    TimedOut(Duration),
    /// The CLI did not start, or gave no result.
    Failed(String),
    /// The CLI gave a result that is an error: the model may have run,
    /// and this is what the result says it used.
    Billed(String, Usage),
}

impl std::fmt::Display for AskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AskError::Busy => write!(
                f,
                "too many model calls at once (at most {MAX_IN_FLIGHT}); try again later"
            ),
            AskError::TimedOut(limit) => write!(f, "no answer in {}s", limit.as_secs()),
            AskError::Failed(why) | AskError::Billed(why, _) => f.write_str(why),
        }
    }
}

/// The variable that caps the tokens the model may write. It is a hard
/// cap: past it the call fails (and is billed), and a model that always
/// thinks spends it on thinking. So an ask sets it to at least
/// [`OUTPUT_FLOOR`], and `max_tokens` only cuts the text.
pub const MAX_OUTPUT_TOKENS: &str = "CLAUDE_CODE_MAX_OUTPUT_TOKENS";
/// The least [`MAX_OUTPUT_TOKENS`] an ask sets, whatever its `max_tokens`.
pub const OUTPUT_FLOOR: u32 = 4096;
/// The variable that caps thinking. An ask sets it to 0: the user's
/// settings may turn thinking on, and it would spend the small
/// [`MAX_OUTPUT_TOKENS`] budget and leave no text.
pub const MAX_THINKING_TOKENS: &str = "MAX_THINKING_TOKENS";

/// The arguments for `ask`: those of [`args`] without the cost cap, and
/// `--system-prompt-file` when `system` holds its system prompt.
pub fn ask_args(ask: &Ask, system: Option<&Path>) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--model",
        &ask.model,
        "--output-format",
        "json",
        "--tools",
        "",
        "--strict-mcp-config",
        "--setting-sources",
        "user",
        "--no-session-persistence",
        "--settings",
        NO_HOOKS,
    ]
    .map(String::from)
    .into();
    if let Some(system) = system {
        args.push("--system-prompt-file".to_string());
        args.push(system.display().to_string());
    }
    args
}

/// The variables an ask runs `claude` with: the output cap, never under
/// [`OUTPUT_FLOOR`], and no thinking.
fn ask_env(ask: &Ask) -> [(&'static str, String); 2] {
    [
        (
            MAX_OUTPUT_TOKENS,
            ask.max_tokens.max(OUTPUT_FLOOR).to_string(),
        ),
        (MAX_THINKING_TOKENS, "0".to_string()),
    ]
}

/// Asks `program` (the `claude` executable) in `cwd`, as [`complete`]
/// does, and tells what the answer cost. The answer is cut to about
/// `max_tokens`; the model's own cap is at least [`OUTPUT_FLOOR`] (see
/// [`MAX_OUTPUT_TOKENS`]).
///
/// The system prompt goes in a file: an npm install on Windows is a
/// `claude.cmd`, run through cmd.exe, which takes no line break in an
/// argument and at most 8191 characters in all.
pub fn ask(program: &Path, cwd: &Path, ask: &Ask, timeout: Duration) -> Result<Reply, AskError> {
    let system = match &ask.system {
        Some(text) => Some(
            system_file(text)
                .map_err(|e| AskError::Failed(format!("could not write the system prompt: {e}")))?,
        ),
        None => None,
    };
    let args = ask_args(ask, system.as_ref().map(SystemFile::path));
    let env = ask_env(ask);
    let out = run(program, cwd, args, &env, &ask.prompt, timeout)?;
    let mut reply = reply(&out)?;
    reply.text = cut(reply.text, ask.max_tokens);
    Ok(reply)
}

/// A file in the temp folder holding a system prompt, removed when it
/// drops.
struct SystemFile(PathBuf);

impl SystemFile {
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for SystemFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A new [`SystemFile`] holding `text`, readable by this user only on
/// Unix (the temp folder may be shared). A name left over from an
/// earlier process with the same id is skipped.
fn system_file(text: &str) -> std::io::Result<SystemFile> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let mut tries = 0;
    loop {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("h7-system-{}-{n}.txt", std::process::id()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut out = match options.open(&path) {
            Ok(out) => out,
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

/// About `max_tokens` of `text`, at four characters a token.
fn cut(text: String, max_tokens: u32) -> String {
    let most = (max_tokens as usize).saturating_mul(4).max(1);
    text.chars().take(most).collect()
}

/// Runs `program` with `args` and `env` in `cwd`, `prompt` on its stdin:
/// its stdout once it exits.
fn run(
    program: &Path,
    cwd: &Path,
    args: Vec<String>,
    env: &[(&str, String)],
    prompt: &str,
    timeout: Duration,
) -> Result<String, AskError> {
    let started = Instant::now();
    let _slot = Slot::wait(MAX_WAIT.min(timeout)).ok_or(AskError::Busy)?;
    let deadline = started + timeout;
    let mut command = command(program, cwd, args);
    command.envs(env.iter().map(|(key, value)| (key, value)));
    let child =
        (command.spawn()).map_err(|e| AskError::Failed(start_error(program, e).to_string()))?;
    let tree = Tree::of(&child);
    let mut child = Reaped(child, tree);
    let child = &mut child.0;
    // The prompt is written on a thread of its own: a `claude` that does
    // not read its stdin must not hold this call past its deadline.
    if let Some(mut stdin) = child.stdin.take() {
        let prompt = prompt.to_string();
        thread::spawn(move || {
            let _ = stdin.write_all(prompt.as_bytes());
        });
    }
    let mut stdout = (child.stdout.take()).ok_or_else(|| AskError::Failed("no stdout".into()))?;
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
            _ => return Err(AskError::TimedOut(timeout)),
        }
    }
    Ok(reader.join().unwrap_or_default())
}

/// The command that asks `program` in `cwd`, without the variables that
/// mark a nested Claude. An npm `claude.cmd` never runs a `node` the
/// folder holds.
pub(crate) fn command(program: &Path, cwd: &Path, args: Vec<String>) -> Command {
    let mut command = Command::new(program);
    h7_backend::proc::no_folder_programs(&mut command, program);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    scrub_env(&mut command, std::env::vars_os().map(|(key, _)| key));
    hide_console(&mut command);
    tree::own_group(&mut command);
    command
}

/// The answer in the CLI's output: the text of its `result`, or why
/// there is none. The output is one result object, or (when the user's
/// settings turn on `verbose`) an array of every message, the result
/// last. A result that is not a success, or has no text, is an error.
fn answer(out: &str) -> Result<String, String> {
    result(out).map(|(text, _)| text).map_err(|(why, _)| why)
}

/// [`answer`], with its [`Usage`]. A result that is an error still tells
/// what it used ([`AskError::Billed`]).
fn reply(out: &str) -> Result<Reply, AskError> {
    match result(out) {
        Ok((text, result)) => Ok(Reply {
            text,
            usage: usage(&result),
        }),
        Err((why, Some(result))) => Err(AskError::Billed(why, usage(&result))),
        Err((why, None)) => Err(AskError::Failed(why)),
    }
}

/// The tokens of a result's `usage`, its `total_cost_usd`, and the model
/// of `modelUsage` that wrote the most.
fn usage(result: &Value) -> Usage {
    let usage = &result["usage"];
    let count = |key: &str| usage[key].as_u64().unwrap_or(0);
    let input_tokens = count("input_tokens")
        + count("cache_creation_input_tokens")
        + count("cache_read_input_tokens");
    let model = (result["modelUsage"].as_object()).and_then(|models| {
        (models.iter())
            .max_by_key(|(_, m)| m["outputTokens"].as_u64().unwrap_or(0))
            .map(|(id, _)| id.clone())
    });
    Usage {
        model,
        input_tokens,
        output_tokens: count("output_tokens"),
        cost_usd: result["total_cost_usd"].as_f64(),
    }
}

/// The answer's text and its result object; or why there is none, with
/// the result object when there is one.
fn result(out: &str) -> Result<(String, Value), (String, Option<Value>)> {
    let no_answer = || ("the model gave no answer".to_string(), None);
    let line = out
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    let value: Value = serde_json::from_str(line).map_err(|_| no_answer())?;
    let result = match value {
        Value::Array(messages) => (messages.into_iter().rev())
            .find(|m| m["type"] == "result")
            .ok_or_else(no_answer)?,
        other => other,
    };
    if result["type"] != "result" {
        return Err(no_answer());
    }
    let text = result["result"].as_str().map(|t| t.trim().to_string());
    let subtype = result["subtype"].as_str().unwrap_or_default().to_string();
    let failed = result["is_error"].as_bool().unwrap_or(false)
        || result["type"] != "result"
        || subtype != "success";
    match text {
        Some(text) if failed && !text.is_empty() => Err((text, Some(result))),
        Some(text) if !failed => Ok((text, result)),
        _ if !subtype.is_empty() && subtype != "success" => Err((subtype, Some(result))),
        _ => Err(("the model gave no answer".to_string(), Some(result))),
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

    // One test for the places: they are process-wide, and tests run at once.
    #[test]
    fn at_most_max_in_flight_calls_run_at_once_and_the_next_waits_for_a_place() {
        let mut slots: Vec<Slot> = (0..MAX_IN_FLIGHT).map_while(|_| Slot::take()).collect();
        assert_eq!(slots.len(), MAX_IN_FLIGHT);
        assert!(Slot::take().is_none());
        // Full for longer than the wait: refused after it.
        let at = Instant::now();
        assert!(Slot::wait(Duration::from_millis(50)).is_none());
        assert!(at.elapsed() >= Duration::from_millis(50));
        // A place freed while it waits: it gets it.
        let waiter = thread::spawn(|| Slot::wait(Duration::from_secs(10)).is_some());
        thread::sleep(Duration::from_millis(50));
        slots.pop();
        assert!(waiter.join().unwrap());
        drop(slots);
        assert!(Slot::take().is_some());
    }

    #[test]
    fn an_ask_caps_the_output_no_lower_than_the_floor_and_turns_thinking_off() {
        let mut ask = Ask {
            model: "opus".into(),
            prompt: "p".into(),
            system: None,
            max_tokens: 24,
        };
        let env = ask_env(&ask);
        assert_eq!(env[0], (MAX_OUTPUT_TOKENS, OUTPUT_FLOOR.to_string()));
        assert_eq!(env[1], (MAX_THINKING_TOKENS, "0".to_string()));
        ask.max_tokens = 10_000;
        assert_eq!(ask_env(&ask)[0], (MAX_OUTPUT_TOKENS, "10000".to_string()));
        // The text is still cut to about max_tokens.
        assert_eq!(cut("a".repeat(500), 24).len(), 96);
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
        let mut command = command(&shim, &work, args(&completion));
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

    #[test]
    fn a_reply_tells_its_tokens_cost_and_the_model_that_wrote_most() {
        let out = r#"{"type":"result","subtype":"success","is_error":false,"result":" Hi ",
            "total_cost_usd":0.0123,
            "usage":{"input_tokens":10,"cache_creation_input_tokens":5,"cache_read_input_tokens":100,"output_tokens":7},
            "modelUsage":{"claude-haiku-4-5":{"outputTokens":2},"claude-opus-5-5":{"outputTokens":7}}}"#;
        let out = out.replace('\n', "");
        let spent = Usage {
            model: Some("claude-opus-5-5".into()),
            input_tokens: 115,
            output_tokens: 7,
            cost_usd: Some(0.0123),
        };
        assert_eq!(
            reply(&out),
            Ok(Reply {
                text: "Hi".into(),
                usage: spent.clone(),
            })
        );
        // A CLI that tells nothing of its usage still answers.
        let bare = r#"{"type":"result","subtype":"success","is_error":false,"result":"Hi"}"#;
        assert_eq!(reply(bare).unwrap().usage, Usage::default());
        // A result that is an error still tells what it used.
        let failed = out.replace(r#""is_error":false"#, r#""is_error":true"#);
        assert_eq!(reply(&failed), Err(AskError::Billed("Hi".into(), spent)));
        let budget = r#"{"type":"result","subtype":"error_max_budget_usd","total_cost_usd":0.5}"#;
        let Err(AskError::Billed(why, used)) = reply(budget) else {
            panic!("{:?}", reply(budget));
        };
        assert_eq!(
            (why.as_str(), used.cost_usd),
            ("error_max_budget_usd", Some(0.5))
        );
        // No result at all: nothing to tell.
        assert_eq!(
            reply("not json"),
            Err(AskError::Failed("the model gave no answer".into()))
        );
    }

    #[test]
    fn an_ask_has_no_cost_cap_and_takes_a_system_prompt() {
        let mut ask = Ask {
            model: "opus".into(),
            prompt: "p".into(),
            system: None,
            max_tokens: 10,
        };
        let args = ask_args(&ask, None);
        assert!(!args.iter().any(|a| a == "--max-budget-usd"), "{args:?}");
        assert!(
            !args.iter().any(|a| a.starts_with("--system-prompt")),
            "{args:?}"
        );
        for flag in ["--strict-mcp-config", "--no-session-persistence", NO_HOOKS] {
            assert!(args.iter().any(|a| a == flag), "{flag}: {args:?}");
        }
        ask.system = Some("Answer in one word.".into());
        let args = ask_args(&ask, Some(Path::new("sys.txt")));
        assert_eq!(args[args.len() - 2..], ["--system-prompt-file", "sys.txt"]);
        assert_eq!(cut("abcdefgh".into(), 1), "abcd");
    }
}
