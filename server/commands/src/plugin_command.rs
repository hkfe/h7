//! A plugin's own command (spec 9.5): a name that is not built in, but
//! that the catalog lists with the source `plugin:<name>`, runs as
//! `plugin.command` at `plugin/<name>` with the caller's grant. A lazy
//! plugin wakes for it.

use h7_services_api::errors::CommandsError;
use h7_services_api::pb::commands::RunReply;
use h7_services_api::pb::plugin::{CommandReply, CommandRequest};
use h7_services_api::rt::BoxFuture;
use prost::Message;

use crate::service::Caller;

/// Which plugin offers a command, from the catalog's merged commands list.
pub trait PluginCommands: Send + Sync {
    /// The plugin that offers `name` (no slash, lowercase), or `None` when
    /// the catalog lists no plugin for it.
    fn owner<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Option<String>>;
}

/// A line split into its command name (no slash, lowercase) and the rest
/// of the line as typed, trimmed. `None` for a line with no name.
pub fn split(line: &str) -> Option<(String, &str)> {
    let line = line.trim();
    let line = line.strip_prefix('/').unwrap_or(line);
    let (name, args) = match line.split_once(char::is_whitespace) {
        Some((name, args)) => (name, args.trim()),
        None => (line, ""),
    };
    if name.is_empty() {
        return None;
    }
    Some((name.to_ascii_lowercase(), args))
}

/// Runs `name` in `plugin` and maps its answer: a handler that ran shows
/// nothing (the plugin shows its own output), and a plugin that has no
/// handler for it is `h7/command_failed`. The plugin's own errors (stopped,
/// denied, a failing handler) come back as they are.
pub async fn run<C: Caller + ?Sized>(
    caller: &C,
    plugin: &str,
    name: &str,
    args: &str,
    thread: Option<String>,
) -> Result<RunReply, CommandsError> {
    let req = CommandRequest {
        name: name.to_string(),
        args: args.to_string(),
        thread,
        caller: None,
        request: None,
    };
    let bytes = caller
        .call_plugin(plugin, "command", req.encode_to_vec())
        .await
        .map_err(CommandsError::Other)?;
    let failed = || CommandsError::CommandFailed {
        what: format!("/{name} of plugin {plugin}"),
    };
    let reply = CommandReply::decode(bytes.as_slice()).map_err(|_| failed())?;
    if reply.ran {
        Ok(crate::builtin::show(String::new()))
    } else {
        Err(failed())
    }
}
