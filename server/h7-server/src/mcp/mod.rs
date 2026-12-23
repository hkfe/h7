//! H7 tools over MCP (spec §10).
//!
//! `h7-server mcp --thread <id>` is a stdio MCP server for one thread,
//! started by the backend from a generated `--mcp-config`. The shim
//! ([`shim`]) speaks the protocol. Until the hub serves tools over the
//! local socket, it serves none.
//!
//! On the hub's side: [`config`] writes each launch's config file and
//! token, [`auth`] binds a connection to the thread of its token, and
//! [`registry`] holds every plugin's declared tools.

use std::io;
use std::process::ExitCode;

use serde_json::Value;

use self::shim::{CallError, CallOutput, Tool, ToolHost};

// The hub's side is used once the Tools service serves tools (M7.4).
#[allow(dead_code)]
pub mod auth;
#[allow(dead_code)]
pub mod config;
#[allow(dead_code)]
pub mod registry;
// Parts of the shim are used only once the hub's host exists.
#[allow(dead_code)]
pub mod shim;

/// `h7-server mcp --thread <id>`.
pub fn command(args: &[String]) -> ExitCode {
    // The thread is checked by the hub, with the launch's token (M7.3).
    let Some(_thread) = thread_arg(args) else {
        eprintln!("usage: h7-server mcp --thread <id>");
        return ExitCode::from(2);
    };
    // Not `stdout().lock()`: answers are written from the call threads.
    match shim::serve(io::stdin().lock(), io::stdout(), NoTools) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("h7-server mcp: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The thread id from `--thread <id>`, or `None` for any other arguments.
fn thread_arg(args: &[String]) -> Option<&str> {
    match args {
        [flag, thread] if flag == "--thread" && !thread.is_empty() => Some(thread),
        _ => None,
    }
}

/// The host until the hub serves tools: no tools at all.
struct NoTools;

impl ToolHost for NoTools {
    fn list(&self) -> Result<Vec<Tool>, String> {
        Ok(Vec::new())
    }

    fn call(&self, _name: &str, _arguments: Value) -> Result<CallOutput, CallError> {
        Err(CallError::UnknownTool)
    }
}

#[cfg(test)]
mod tests {
    use super::thread_arg;

    fn args(args: &[&str]) -> Vec<String> {
        args.iter().map(|&a| a.to_owned()).collect()
    }

    #[test]
    fn thread_arg_takes_only_thread_and_an_id() {
        assert_eq!(thread_arg(&args(&["--thread", "t1"])), Some("t1"));
        for bad in [
            &[][..],
            &["--thread"],
            &["--thred", "t1"],
            &["--thread", ""],
            &["--thread", "t1", "extra"],
        ] {
            assert_eq!(thread_arg(&args(bad)), None, "{bad:?}");
        }
    }
}
