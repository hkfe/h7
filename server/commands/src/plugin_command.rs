//! A plugin's own command (spec 9.5): a name that is not built in, but
//! that the catalog lists with the source `plugin:<name>`, runs as
//! `plugin.command` at `plugin/<name>` with the caller's grant. A lazy
//! plugin wakes for it. It gets the window that ran it (`caller`) and the
//! request id, and its `CommandReply` is the line's reply.

use h7_services_api::errors::{CommandsError, PluginError};
use h7_services_api::pb::commands::RunReply;
use h7_services_api::pb::intents::{Caller as Window, Outcome};
use h7_services_api::pb::plugin::{CommandReply, CommandRequest};
use h7_services_api::rt::BoxFuture;
use prost::Message;

use crate::service::Caller;

/// Which plugin offers a command, and which names are agent skills, from
/// the catalog.
pub trait PluginCommands: Send + Sync {
    /// The plugin that offers `name` (no slash, lowercase), or `None` when
    /// the catalog lists no plugin for it.
    fn owner<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Option<String>>;

    /// Whether `name` is an agent skill of the provider `thread` runs on,
    /// so the line goes to the agent. None by default.
    fn is_skill<'a>(&'a self, _thread: Option<&'a str>, _name: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async { false })
    }

    /// The name the owner of `name` knows it by. A command another source
    /// shadows is listed as `<plugin>:<name>` or `<provider>:<name>`
    /// (contract spec 6.5); its plugin or agent knows it as `<name>`.
    /// `name` itself by default.
    fn own_name<'a>(&'a self, name: &'a str) -> BoxFuture<'a, String> {
        Box::pin(async move { name.to_owned() })
    }
}

/// What a plugin command is run with besides its words.
#[derive(Clone, Debug, Default)]
pub struct Run {
    pub thread: Option<String>,
    /// The window that ran it; none when no window did.
    pub caller: Option<Window>,
    /// The `commands.run` request a pending reply answers.
    pub request: String,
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

/// Runs `name` in `plugin` and returns its reply. A handler that ran but
/// gave no reply is handled with no text; a plugin with no handler for it
/// is `h7/plugin_command_unhandled`. The plugin's own errors (stopped,
/// denied, a failing handler) come back as they are.
pub async fn run<C: Caller + ?Sized>(
    caller: &C,
    plugin: &str,
    name: &str,
    args: &str,
    run: Run,
) -> Result<RunReply, CommandsError> {
    let req = CommandRequest {
        name: name.to_string(),
        args: args.to_string(),
        thread: run.thread,
        caller: run.caller,
        request: Some(run.request.clone()),
    };
    let bytes = caller
        .call_plugin(plugin, "command", req.encode_to_vec())
        .await
        .map_err(CommandsError::Other)?;
    let reply =
        CommandReply::decode(bytes.as_slice()).map_err(|_| CommandsError::CommandFailed {
            what: format!("/{name} of plugin {plugin}"),
        })?;
    match (reply.ran, reply.reply) {
        (true, Some(mut r)) => {
            if r.request.is_empty() {
                r.request = run.request;
            }
            if r.outcome == Outcome::Unspecified as i32 {
                r.outcome = Outcome::Handled as i32;
            }
            Ok(crate::builtin::from_plugin(r))
        }
        (true, None) => Ok(crate::builtin::show(String::new())),
        // Declared with no handler (contract spec 8.6): the code says so,
        // and the plugin's log and notice name it.
        (false, _) => Err(CommandsError::Other(
            PluginError::PluginCommandUnhandled {
                name: plugin.to_string(),
                what: format!("/{name}: it has no handler for it"),
            }
            .into(),
        )),
    }
}
