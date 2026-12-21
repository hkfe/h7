//! Asks Codex how much of the plan is left: an app-server started for one
//! question, with no thread and no chat.

use std::io;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use h7_backend::UsageCheck;
use h7_backend::rpc::{Options, Peer};
use h7_backend::tree::Tree;
use serde_json::{Value, json};

use crate::driver::{GRACE, initialize_params, reap};
use crate::limits;

/// The app-server while it is asked. Dropping it, on whatever path, closes
/// its input and stops it on a thread of its own.
struct Running {
    peer: Peer,
    child: Option<(Child, Tree)>,
    /// How long it may take to exit by itself.
    grace: Duration,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.peer.close();
        if let Some((child, tree)) = self.child.take() {
            let grace = self.grace;
            thread::spawn(move || reap(child, tree, grace));
        }
    }
}

/// Runs `command` (an app-server, in a group of its own) and asks it once.
pub(crate) fn check(mut command: Command, timeout: Duration) -> UsageCheck {
    let deadline = Instant::now() + timeout;
    let answer = start(&mut command).and_then(|mut running| {
        let result = ask(&running.peer, deadline)?;
        // It works: let it exit by itself.
        running.grace = GRACE;
        Ok(result)
    });
    match answer {
        Ok(result) => limits::read(&result),
        Err(error) => UsageCheck::Unknown {
            why: format!("codex: {error}"),
        },
    }
}

fn start(command: &mut Command) -> io::Result<Running> {
    let mut child = command
        // Not a project's folder: the account is the same everywhere.
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let tree = Tree::of(&child);
    let (Some(stdout), Some(stdin)) = (child.stdout.take(), child.stdin.take()) else {
        reap(child, tree, Duration::ZERO);
        return Err(io::Error::other("missing app-server pipes"));
    };
    let options = Options {
        omit_version: true,
        ..Options::default()
    };
    // Nobody takes its requests: the peer refuses each of them.
    let (peer, _) = Peer::start(stdout, stdin, options);
    Ok(Running {
        peer,
        child: Some((child, tree)),
        grace: Duration::ZERO,
    })
}

/// The result of `account/rateLimits/read`, by `deadline` or not at all.
fn ask(peer: &Peer, deadline: Instant) -> io::Result<Value> {
    let request = |method: &str, params| {
        let left = deadline.saturating_duration_since(Instant::now());
        peer.request(method, params)?
            .recv_timeout(left)
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{method}: no answer")))?
            .map_err(|error| io::Error::other(format!("{method}: {}", error.message)))
    };
    request("initialize", initialize_params())?;
    peer.notify("initialized", json!({}))?;
    // Older versions take no parameters here.
    request("account/rateLimits/read", Value::Null)
}

#[cfg(test)]
mod tests;
