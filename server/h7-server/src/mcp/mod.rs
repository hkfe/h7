//! H7 tools over MCP (spec §10).
//!
//! `h7-server mcp --thread <id>` is a stdio MCP server for one thread,
//! started by the backend from a generated `--mcp-config`. The shim
//! ([`shim`]) speaks the protocol; its tools are the hub's, reached over
//! the server's local pipe ([`bridge`]) with the launch's token.
//!
//! On the hub's side: [`Launcher`] decides, for each launch of a thread,
//! whether its CLI gets H7's server (a plugin enabled in its folder serves
//! tools) and [`config`] writes that launch's config file and token;
//! [`auth`] binds a connection to the thread of its token; [`registry`]
//! holds every plugin's declared tools.

use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Weak;

use h7_core::{McpHold, McpServer, McpTools};
use serde_json::Value;

use self::auth::Tokens;
use self::config::{McpLaunch, SOCKET_ENV, TOKEN_ENV, Where};
use self::shim::{CallError, CallOutput, Tool, ToolHost};
use crate::hub::Hub;
use crate::log;

pub mod auth;
pub mod bridge;
pub mod config;
// Parts of the registry are for the tools service's own checks and tests.
#[allow(dead_code)]
pub mod registry;
// Parts of the shim are for its tests (the protocol state machine).
#[allow(dead_code)]
pub mod shim;

/// `h7-server mcp --thread <id>`.
pub fn command(args: &[String]) -> ExitCode {
    let Some(thread) = thread_arg(args) else {
        eprintln!("usage: h7-server mcp --thread <id>");
        return ExitCode::from(2);
    };
    // Not `stdout().lock()`: answers are written from the call threads.
    let served = match hub_tools(thread) {
        Ok(hub) => shim::serve(io::stdin().lock(), io::stdout(), hub),
        Err(why) => {
            // The agent still starts: it sees no H7 tools, and the CLI's
            // MCP log has why.
            eprintln!("h7-server mcp: {why}; serving no tools");
            shim::serve(io::stdin().lock(), io::stdout(), NoTools)
        }
    };
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("h7-server mcp: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The hub's tools for `thread`, from this launch's environment.
fn hub_tools(thread: &str) -> Result<bridge::HubTools, String> {
    let socket = std::env::var(SOCKET_ENV).map_err(|_| format!("no {SOCKET_ENV}"))?;
    let token = std::env::var(TOKEN_ENV).map_err(|_| format!("no {TOKEN_ENV}"))?;
    bridge::HubTools::connect(&socket, thread, &token)
        .map_err(|e| format!("cannot reach H7's server: {e}"))
}

/// The thread id from `--thread <id>`, or `None` for any other arguments.
fn thread_arg(args: &[String]) -> Option<&str> {
    match args {
        [flag, thread] if flag == "--thread" && !thread.is_empty() => Some(thread),
        _ => None,
    }
}

/// The host when the hub cannot be reached: no tools at all.
struct NoTools;

impl ToolHost for NoTools {
    fn list(&self) -> Result<Vec<Tool>, String> {
        Ok(Vec::new())
    }

    fn call(&self, _name: &str, _arguments: Value) -> Result<CallOutput, CallError> {
        Err(CallError::UnknownTool)
    }
}

/// Whether a plugin is enabled in `cwd`: a folder's `.h7/config.toml`
/// may turn plugins off there (`[plugins] disabled = ["name"]`, design
/// spec 9.3), never on. Read at each ask, so a change applies to the next
/// list or call. A file that does not parse turns nothing off.
pub fn folder_enabled(cwd: &Path) -> impl Fn(&str) -> bool + Send + Sync + use<> {
    let file = cwd.join(".h7").join("config.toml");
    move |plugin: &str| !folder_disabled(&file).iter().any(|name| name == plugin)
}

fn folder_disabled(file: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    let Ok(table) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    (table.get("plugins").and_then(|p| p.get("disabled")))
        .and_then(toml::Value::as_array)
        .map(|names| {
            (names.iter())
                .filter_map(|n| n.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Gives each launch H7's MCP server when a plugin serves tools in its
/// folder (design spec 10.1), and keeps the tokens of the launches.
pub struct Launcher {
    hub: Weak<Hub>,
    tokens: Tokens,
    /// `<home>/run/mcp`.
    dir: PathBuf,
    /// The server's local address, for `h7-server mcp` to reach it.
    socket: String,
}

impl Launcher {
    pub fn new(hub: Weak<Hub>, home: &Path) -> Launcher {
        Launcher {
            hub,
            tokens: Tokens::new(),
            dir: config::dir(home),
            socket: h7_protocol::transport::endpoint(home)
                .to_string_lossy()
                .into_owned(),
        }
    }

    /// The tokens of the running launches.
    pub fn tokens(&self) -> &Tokens {
        &self.tokens
    }
}

impl McpTools for Launcher {
    fn prepare(
        &self,
        thread: &str,
        cwd: &Path,
        backend: &str,
        program: Option<&Path>,
    ) -> Option<(McpServer, McpHold)> {
        // Only Claude Code gets them: Codex and ACP drop the server until
        // their tool calls are shown to reach the gate (`MCP_GATED` in
        // h7-codex and h7-acp), so no token is made for them.
        if backend != h7_core::backends::DEFAULT {
            return None;
        }
        let hub = self.hub.upgrade()?;
        if !hub.plugins_v2.has_tools_for(cwd) {
            return None;
        }
        // A `claude` that does not list `--mcp-config` would refuse to
        // start with it. Asked here, off the session's lock, so even the
        // first launch after a start gets the tools; the answer is kept.
        if let Some(program) = program
            && !h7_claude::launch::takes_mcp_config(program)
        {
            return None;
        }
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(e) => {
                log::write(format!("mcp: cannot find this h7-server to start: {e}"));
                return None;
            }
        };
        let at = Where {
            dir: &self.dir,
            exe: &exe,
            socket: &self.socket,
        };
        match McpLaunch::prepare(&at, &self.tokens, thread) {
            Ok(launch) => Some((launch.server().clone(), Box::new(launch))),
            Err(e) => {
                log::write(format!(
                    "mcp: thread {thread} starts without H7's tools: {e}"
                ));
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{folder_enabled, thread_arg};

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

    #[test]
    fn a_folder_can_turn_a_plugin_off_and_a_bad_file_turns_none_off() {
        let dir = tempfile::tempdir().unwrap();
        let enabled = folder_enabled(dir.path());
        assert!(enabled("git"));
        std::fs::create_dir_all(dir.path().join(".h7")).unwrap();
        let file = dir.path().join(".h7").join("config.toml");
        std::fs::write(&file, "[plugins]\ndisabled = [\"git\"]\n").unwrap();
        // Read at each ask: the same closure sees the change.
        assert!(!enabled("git"));
        assert!(enabled("usage"));
        std::fs::write(&file, "[plugins\ndisabled = [\"git\"]\n").unwrap();
        assert!(enabled("git"));
    }
}
