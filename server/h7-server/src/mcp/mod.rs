//! H7 tools over MCP (spec §10).
//!
//! `h7-server mcp --thread <id>` is a stdio MCP server for one thread,
//! started by the backend from a generated `--mcp-config`. The shim
//! ([`shim`]) speaks the protocol. Until the hub serves tools over the
//! local socket, it serves none.

use std::io;
use std::process::ExitCode;

use serde_json::Value;

use self::shim::{CallError, CallOutput, Tool, ToolHost};

// Parts of the shim are used only once the hub's host exists.
#[allow(dead_code)]
pub mod shim;

/// `h7-server mcp --thread <id>`.
pub fn command(args: &[String]) -> ExitCode {
    // The thread is checked by the hub, with the launch's token (M7.3).
    let [flag, thread] = args else {
        eprintln!("usage: h7-server mcp --thread <id>");
        return ExitCode::from(2);
    };
    if flag != "--thread" || thread.is_empty() {
        eprintln!("usage: h7-server mcp --thread <id>");
        return ExitCode::from(2);
    }
    match shim::serve(io::stdin().lock(), io::stdout().lock(), NoTools) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("h7-server mcp: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The host until the hub serves tools: no tools at all.
struct NoTools;

impl ToolHost for NoTools {
    fn list(&mut self) -> Result<Vec<Tool>, String> {
        Ok(Vec::new())
    }

    fn call(&mut self, _name: &str, _arguments: Value) -> Result<CallOutput, CallError> {
        Err(CallError::UnknownTool)
    }
}
