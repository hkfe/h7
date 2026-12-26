//! Asks Claude Code how much of the plan is used: a `claude` started for
//! one question, with no turn, so nothing is billed and no chat is saved.
//!
//! A chat's own `rate_limit_event`s are not enough: they need a turn, and
//! may leave out how much is used while no limit is near.

use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, Command};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use h7_backend::Limits;
use h7_backend::tree::Tree;
use serde_json::{Value, json};

use crate::complete::NO_HOOKS;
use crate::wire;

const ID: &str = "h7-usage";
/// How long it may take to exit by itself once it has answered.
const GRACE: Duration = Duration::from_secs(2);

/// Stream-json both ways, with no tools, no MCP servers, no hooks, only the
/// user's own settings, and nothing saved.
pub(crate) fn args() -> Vec<String> {
    [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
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
    .into()
}

/// The process while it is asked. Dropping it closes its input and stops it
/// on a thread of its own.
struct Running {
    child: Option<(Child, Tree)>,
    grace: Duration,
}

impl Drop for Running {
    fn drop(&mut self) {
        let Some((mut child, tree)) = self.child.take() else {
            return;
        };
        drop(child.stdin.take());
        let until = Instant::now() + self.grace;
        thread::spawn(move || {
            while matches!(child.try_wait(), Ok(None)) && Instant::now() < until {
                thread::sleep(Duration::from_millis(20));
            }
            let _ = child.kill();
            tree.kill();
            let _ = child.wait();
        });
    }
}

/// Runs `command` (a `claude` with [`args`], in a group of its own, its
/// stdin and stdout piped) and asks it once. `None` if it does not know the
/// question (an older version), or the account has no plan limits (an API
/// key, say).
pub(crate) fn check(mut command: Command, timeout: Duration) -> io::Result<Option<Limits>> {
    let deadline = Instant::now() + timeout;
    let mut child = command.spawn()?;
    let tree = Tree::of(&child);
    let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
    let mut running = Running {
        child: Some((child, tree)),
        grace: Duration::ZERO,
    };
    let (Some(mut stdin), Some(stdout)) = (stdin, stdout) else {
        return Err(io::Error::other("missing claude pipes"));
    };
    let (tx, answer) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).split(b'\n').map_while(Result::ok) {
            let line: Value = serde_json::from_slice(&line).unwrap_or_default();
            if line["type"] == "control_response" && line["response"]["request_id"] == ID {
                let _ = tx.send(line["response"].clone());
            }
        }
    });
    // Without the scan of the user's chats, which is slow and not read here.
    let ask = json!({"subtype": "get_usage", "skip_behaviors": true});
    for line in [wire::initialize(&[]), wire::control_request(ID, ask)] {
        writeln!(stdin, "{line}")?;
    }
    stdin.flush()?;
    let left = deadline.saturating_duration_since(Instant::now());
    let answer = answer.recv_timeout(left).map_err(|e| match e {
        RecvTimeoutError::Timeout => io::Error::new(
            io::ErrorKind::TimedOut,
            format!("no answer in {}s", timeout.as_secs()),
        ),
        RecvTimeoutError::Disconnected => io::Error::other("claude gave no answer"),
    })?;
    // It works: let it exit by itself.
    running.grace = GRACE;
    drop(stdin);
    Ok((answer["subtype"] == "success")
        .then(|| read(&answer["response"]))
        .flatten())
}

/// The answer's `rate_limits`, as H7 has them. Its percentages are 0 to
/// 100; a window that is full stops turns unless extra usage is on.
fn read(answer: &Value) -> Option<Limits> {
    let limits = &answer["rate_limits"];
    let used = |window: &str| {
        (limits[window]["utilization"].as_f64())
            .filter(|used| used.is_finite())
            .map(|used| (used / 100.0).clamp(0.0, 1.0))
    };
    let (session, weekly) = (used("five_hour"), used("seven_day"));
    if session.is_none() && weekly.is_none() {
        return None;
    }
    let full: Vec<&str> = [("five_hour", session), ("seven_day", weekly)]
        .into_iter()
        .filter(|(_, used)| used.is_some_and(|used| used >= 1.0))
        .map(|(window, _)| window)
        .collect();
    let limited = !full.is_empty() && limits["extra_usage"]["is_enabled"] != true;
    // Turns go on once all have reset: unknown if one is.
    let resets = (full.iter())
        .map(|&window| (limits[window]["resets_at"].as_str()).and_then(h7_history::rfc3339_ms))
        .collect::<Option<Vec<_>>>()
        .and_then(|resets| resets.into_iter().max());
    Some(Limits {
        session,
        weekly,
        resets_at_ms: resets.filter(|_| limited),
        limited,
    })
}

#[cfg(test)]
mod tests;
