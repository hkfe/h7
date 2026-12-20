//! What a `claude` launch adds for H7's own MCP server (spec §10.1).
//!
//! The server writes the config file (see `h7-server`'s `mcp::config`);
//! this module says what goes in it, and how `claude` is told about it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use h7_backend::McpServer;
use serde_json::{Value, json};

/// The name of H7's server in the config: tools show as `mcp__h7__<name>`.
pub const SERVER_NAME: &str = "h7";

/// Set to `false` when H7's tools are present, so their schemas are in
/// front of the model instead of behind Claude's tool search.
pub const TOOL_SEARCH_ENV: &str = "ENABLE_TOOL_SEARCH";

/// The `--mcp-config` file's content for `server`. The server makes sure
/// its paths are UTF-8, so the lossy forms here never change one.
pub fn mcp_config(server: &McpServer) -> Value {
    let h7 = json!({
        "type": "stdio",
        "command": server.command.to_string_lossy(),
        "args": server.args,
        "env": server.env,
    });
    json!({ "mcpServers": { SERVER_NAME.to_owned(): h7 } })
}

/// `--help` answers kept by [`takes_mcp_config`], by program.
static ASKED: Mutex<BTreeMap<PathBuf, bool>> = Mutex::new(BTreeMap::new());

/// What [`takes_mcp_config`] has learned about `program`, without waiting:
/// `None` until a probe got an answer. Then a probe starts in the
/// background, and a later launch uses its answer. A launch must never
/// wait on `--help` (up to 10 seconds): it runs under the session's lock.
pub fn takes_mcp_config_now(program: &Path) -> Option<bool> {
    let known = ASKED
        .lock()
        .ok()
        .and_then(|asked| asked.get(program).copied());
    if known.is_none() {
        probe_in_background(program);
    }
    known
}

/// Runs [`takes_mcp_config`] on its own thread, once at a time per program.
fn probe_in_background(program: &Path) {
    static PROBING: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
    let done = |program: &Path| {
        if let Ok(mut probing) = PROBING.lock() {
            probing.remove(program);
        }
    };
    if !PROBING
        .lock()
        .is_ok_and(|mut probing| probing.insert(program.to_path_buf()))
    {
        return;
    }
    let owned = program.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("h7-claude-probe".into())
        .spawn(move || {
            takes_mcp_config(&owned);
            done(&owned);
        });
    if spawned.is_err() {
        done(program);
    }
}

/// Whether the `claude` at `program` takes `--mcp-config`, from its
/// `--help`. The flag is not watched by the drift job yet: M7.1 records a
/// real MCP fixture. Only an answer is kept for the server's life; a
/// `claude` that could not be run, did not answer, or failed is asked
/// again. This waits for `--help`: a launch uses [`takes_mcp_config_now`].
pub fn takes_mcp_config(program: &Path) -> bool {
    static TOLD: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
    let known = ASKED
        .lock()
        .ok()
        .and_then(|asked| asked.get(program).copied());
    if let Some(known) = known {
        return known;
    }
    // Not under the lock: `--help` can take seconds.
    let probed = crate::process::help_answer(program, "--mcp-config");
    // A concurrent probe may have answered while this one ran: the first
    // answer kept is the one every launch uses, even if this probe got none.
    let answer = match ASKED.lock() {
        Ok(mut asked) => match probed {
            Some(takes) => Some(*asked.entry(program.to_path_buf()).or_insert(takes)),
            None => asked.get(program).copied(),
        },
        Err(_) => probed,
    };
    let takes = answer.unwrap_or(false);
    // Said once per program, not on every launch.
    if !takes
        && TOLD
            .lock()
            .is_ok_and(|mut told| told.insert(program.to_path_buf()))
    {
        let why = match answer {
            Some(_) => "its --help does not list --mcp-config",
            None => "its --help did not answer",
        };
        crate::log(&format!(
            "h7-claude: H7's tools are off for {}: {why}",
            program.display()
        ));
    }
    takes
}

/// The arguments that point `claude` at the config file, if there is one.
pub(crate) fn mcp_args(mcp: Option<&McpServer>) -> Vec<String> {
    match mcp.and_then(|mcp| mcp.config_file.as_ref()) {
        Some(file) => vec!["--mcp-config".into(), file.display().to_string()],
        None => Vec::new(),
    }
}

/// The environment `claude` gets with H7's server.
pub(crate) fn mcp_env(mcp: Option<&McpServer>) -> Vec<(&'static str, &'static str)> {
    match mcp.and_then(|mcp| mcp.config_file.as_ref()) {
        Some(_) => vec![(TOOL_SEARCH_ENV, "false")],
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::Launch;

    fn server() -> McpServer {
        McpServer {
            command: "/opt/h7/h7-server".into(),
            args: vec!["mcp".into(), "--thread".into(), "t1".into()],
            env: BTreeMap::from([
                ("H7_MCP_TOKEN".to_owned(), "secret".to_owned()),
                ("H7_SOCKET".to_owned(), "/home/u/.h7/h7.sock".to_owned()),
            ]),
            config_file: Some("/home/u/.h7/run/mcp/t1-ab.json".into()),
        }
    }

    #[test]
    fn the_config_names_one_stdio_server_h7() {
        let config = mcp_config(&server());
        assert_eq!(
            config,
            json!({"mcpServers": {"h7": {
                "type": "stdio",
                "command": "/opt/h7/h7-server",
                "args": ["mcp", "--thread", "t1"],
                "env": {"H7_MCP_TOKEN": "secret", "H7_SOCKET": "/home/u/.h7/h7.sock"},
            }}})
        );
    }

    #[test]
    fn a_launch_with_the_server_passes_the_file_and_turns_tool_search_off() {
        let mut launch = Launch::new("claude", "/work");
        launch.mcp = Some(server());
        let args = launch.args();
        let at = args.iter().position(|a| a == "--mcp-config").unwrap();
        assert_eq!(
            std::path::Path::new(&args[at + 1]),
            std::path::Path::new("/home/u/.h7/run/mcp/t1-ab.json")
        );
        assert_eq!(mcp_env(launch.mcp.as_ref()), [(TOOL_SEARCH_ENV, "false")]);
        // The token is in the file, never on the command line.
        assert!(!args.iter().any(|a| a.contains("secret")));
        // Nor in a log of the launch.
        assert!(!format!("{launch:?}").contains("secret"));
    }

    #[test]
    fn an_untrusted_folder_still_gets_only_h7s_server() {
        let mut launch = Launch::new("claude", "/work");
        launch.project_settings = false;
        launch.mcp = Some(server());
        let args = launch.args();
        assert!(args.contains(&"--strict-mcp-config".to_owned()));
        assert!(args.contains(&"--mcp-config".to_owned()));
    }

    #[test]
    fn without_the_server_nothing_changes() {
        let launch = Launch::new("claude", "/work");
        assert!(!launch.args().contains(&"--mcp-config".to_owned()));
        assert!(mcp_env(None).is_empty());
        // A server with no file (one for another backend) adds nothing.
        let mut other = server();
        other.config_file = None;
        assert!(mcp_args(Some(&other)).is_empty());
        assert!(mcp_env(Some(&other)).is_empty());
    }
}
