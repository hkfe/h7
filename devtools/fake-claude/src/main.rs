//! A stand-in for `claude` in tests. Everything is in its working folder
//! (the chat's folder): it replays the stdout lines of `fake-claude.jsonl`,
//! appends its arguments and every stdin line to `fake-claude.log`, and
//! exits with the code in `fake-claude.exit` (default 0). Its `init` line
//! reports the `--permission-mode` it was launched with, as `claude` does.
//!
//! With `fake-claude.exit` present it exits as soon as the script is done
//! (like a crash); otherwise it waits for stdin to close.
//!
//! When its input ends it logs `"exit"`; with `fake-claude.linger` present
//! (milliseconds) it waits that long first, like a CLI that takes a moment
//! to finish writing its chat.
//!
//! With `fake-claude.stall` present it never reads stdin (like a hung
//! `claude`), and exits after 30 seconds.
//!
//! It waits for input where the real CLI does: before the first line and
//! after each `result` line it reads one user message, and after each
//! `control_request` it reads until a `control_response`. Control requests
//! in a row (parallel tool calls) are all sent first, then one
//! `control_response` is read for each. Control requests
//! H7 sends (interrupt, set_model, ...) are answered with success.
//!
//! With `--fork-session` its `init` line reports the `--resume` id plus
//! `-fork` as the chat's id. `--resume-session-at` is refused as an unknown
//! option unless `FAKE_CLAUDE_FORK_AT=1`.
//!
//! With `--output-format json` (a one-off headless call, as `h7.complete`
//! makes) it reads the prompt from stdin, logs it as
//! `{"prompt": ...}`, and prints one result: `fake-claude.control.json`'s
//! `complete` text (default `Fake answer`), its `complete_error` as an
//! error, or nothing for `complete_hang` seconds first. Without
//! `--settings {"disableAllHooks":true}` it answers with an error instead:
//! the user's hooks would run for a call they never see.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Lines, StdinLock, Write};

use serde_json::{Value, json};

struct Fake {
    stdin: Lines<StdinLock<'static>>,
    log: Option<File>,
}

impl Fake {
    /// Reads one stdin line, logging it. `None` at end of input.
    fn read(&mut self) -> Option<Value> {
        let line = self.stdin.next()?.ok()?;
        if let Some(log) = &mut self.log {
            let _ = writeln!(log, "{line}");
        }
        Some(serde_json::from_str(&line).unwrap_or(Value::Null))
    }

    /// Reads until a line of type `wanted` arrives, answering H7's control
    /// requests on the way. `false` at end of input.
    fn wait_for(&mut self, wanted: &str) -> bool {
        while let Some(value) = self.read() {
            let kind = value["type"].as_str().unwrap_or_default();
            if kind == "control_request" {
                answer_control(&value);
            }
            if kind == wanted {
                return true;
            }
        }
        false
    }
}

/// Answers a control request with success, and the model or mode, as the
/// real CLI does. `fake-claude.control.json` in the folder can change that:
/// `{"models": {"haiku": "claude-haiku-full-id"}}` resolves a name, and
/// `{"refuse": "why"}` answers with an error.
fn answer_control(request: &Value) {
    let setup: Value = std::fs::read_to_string("fake-claude.control.json")
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let id = &request["request_id"];
    if let Some(why) = setup["refuse"].as_str() {
        let line = json!({
            "type": "control_response",
            "response": {"subtype": "error", "request_id": id, "error": why}
        });
        return emit(&line.to_string());
    }
    let mut response = json!({});
    if let Some(model) = request["request"]["model"].as_str() {
        let resolved = setup["models"][model].as_str().unwrap_or(model);
        response["model"] = json!(resolved);
    }
    if let Some(mode) = request["request"]["mode"].as_str() {
        response["mode"] = json!(mode);
    }
    let line = json!({
        "type": "control_response",
        "response": {"subtype": "success", "request_id": id, "response": response}
    });
    emit(&line.to_string());
}

/// A one-off `-p --output-format json` call.
fn headless(fake: &mut Fake, args: &[String]) {
    let prompt: Vec<String> = fake.stdin.by_ref().map_while(Result::ok).collect();
    let prompt = prompt.join("\n");
    if let Some(log) = &mut fake.log {
        let _ = writeln!(log, "{}", json!({"prompt": prompt}));
    }
    let setup: Value = std::fs::read_to_string("fake-claude.control.json")
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);
    if let Some(secs) = setup["complete_hang"].as_u64() {
        std::thread::sleep(std::time::Duration::from_secs(secs));
    }
    let hooks_off = args
        .windows(2)
        .any(|w| w[0] == "--settings" && w[1] == r#"{"disableAllHooks":true}"#);
    let error = if hooks_off {
        setup["complete_error"].as_str()
    } else {
        Some("hooks are not disabled")
    };
    let result = match error {
        Some(error) => json!({"type": "result", "subtype": "error_during_execution",
                              "is_error": true, "result": error, "total_cost_usd": 0.0}),
        None => json!({"type": "result", "subtype": "success", "is_error": false,
                       "result": setup["complete"].as_str().unwrap_or("Fake answer"),
                       "total_cost_usd": 0.0001}),
    };
    emit(&result.to_string());
}

/// Logs `"exit"` (after `fake-claude.linger` milliseconds, if present) and
/// exits with `code`.
fn finish(fake: &mut Fake, code: i32) -> ! {
    let linger = std::fs::read_to_string("fake-claude.linger")
        .ok()
        .and_then(|l| l.trim().parse().ok())
        .unwrap_or(0);
    std::thread::sleep(std::time::Duration::from_millis(linger));
    if let Some(log) = &mut fake.log {
        let _ = writeln!(log, "\"exit\"");
    }
    std::process::exit(code);
}

/// `line`, but an `init` line reports the `--permission-mode` it was
/// launched with, as the real CLI's does; the recorded one otherwise.
fn launched_as(line: &str, args: &[String]) -> String {
    let flag = |name: &str| args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone());
    let mode = flag("--permission-mode");
    // A fork is the resumed chat under a new id.
    let fork = args
        .iter()
        .any(|a| a == "--fork-session")
        .then(|| flag("--resume").map(|id| format!("{id}-fork")))
        .flatten();
    if mode.is_none() && fork.is_none() {
        return line.to_string();
    }
    match serde_json::from_str::<Value>(line) {
        Ok(mut value) if value["type"] == "system" && value["subtype"] == "init" => {
            if let Some(mode) = mode {
                value["permissionMode"] = json!(mode);
            }
            if let Some(fork) = fork {
                value["session_id"] = json!(fork);
            }
            value.to_string()
        }
        _ => line.to_string(),
    }
}

/// The `type` of a script line; empty if it has none.
fn line_type(line: &str) -> String {
    serde_json::from_str::<Value>(line)
        .ok()
        .and_then(|v| v["type"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn emit(line: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Asked what it can do: it answers, and writes nothing.
    if args == ["--help"] {
        let at = std::env::var_os("FAKE_CLAUDE_FORK_AT").is_some_and(|v| v == "1");
        println!("Usage: claude [options]\n  --resume <id>\n  --fork-session");
        if at {
            println!("  --resume-session-at <message id>");
        }
        return;
    }
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open("fake-claude.log")
        .ok();
    let mut fake = Fake {
        stdin: io::stdin().lock().lines(),
        log,
    };
    if let Some(log) = &mut fake.log {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let _ = writeln!(log, "{}", json!(args));
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args
        .windows(2)
        .any(|w| w[0] == "--output-format" && w[1] == "json")
    {
        return headless(&mut fake, &args);
    }
    // Only a CLI that knows it takes `--resume-session-at`.
    if args.iter().any(|a| a == "--resume-session-at")
        && std::env::var_os("FAKE_CLAUDE_FORK_AT").is_none_or(|v| v != "1")
    {
        eprintln!("error: unknown option '--resume-session-at'");
        std::process::exit(1);
    }
    if std::path::Path::new("fake-claude.stall").exists() {
        std::thread::sleep(std::time::Duration::from_secs(30));
        std::process::exit(0);
    }
    let code = std::fs::read_to_string("fake-claude.exit")
        .ok()
        .and_then(|c| c.trim().parse().ok())
        .unwrap_or(0);

    let lines: Vec<String> = File::open("fake-claude.jsonl")
        .map(|f| BufReader::new(f).lines().map_while(Result::ok).collect())
        .unwrap_or_default();
    let lines: Vec<&String> = lines.iter().filter(|l| !l.trim().is_empty()).collect();
    let mut need_message = true;
    let mut asked = 0;
    for (at, line) in lines.iter().enumerate() {
        if need_message && !fake.wait_for("user") {
            finish(&mut fake, code);
        }
        need_message = false;
        emit(&launched_as(line, &args));
        let kind = line_type(line);
        if kind == "result" {
            need_message = true;
        } else if kind == "control_request" {
            // Requests in a row are asked together, as for parallel tool
            // calls: all of them are answered after the last.
            asked += 1;
            if lines
                .get(at + 1)
                .is_some_and(|l| line_type(l) == "control_request")
            {
                continue;
            }
            for _ in 0..asked {
                if !fake.wait_for("control_response") {
                    finish(&mut fake, code);
                }
            }
            asked = 0;
        }
    }
    if std::path::Path::new("fake-claude.exit").exists() {
        finish(&mut fake, code);
    }
    while fake.read().is_some_and(|v| {
        if v["type"] == "control_request" {
            answer_control(&v);
        }
        true
    }) {}
    finish(&mut fake, code);
}
