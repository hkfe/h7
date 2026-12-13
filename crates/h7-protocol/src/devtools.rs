//! Plugin author tooling on the wire: plugin logs and dev mode (Tasks 4 and 5).

use serde::{Deserialize, Serialize};

/// `plugin.logs`: a plugin's recent log lines, and optionally its new ones as they come.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginLogsParams {
    pub name: String,
    /// The most recent lines to return; all kept lines when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<usize>,
    /// Keep sending this plugin's new lines as `plugin.log` notifications until the client
    /// disconnects or asks `plugin.logs` again.
    #[serde(default)]
    pub follow: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginLogsResult {
    pub lines: Vec<PluginLogLine>,
}

/// One line a plugin logged; also the params of a `plugin.log` notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginLogLine {
    pub plugin: String,
    /// Increases across all plugins of this server.
    pub seq: u64,
    pub at_ms: u64,
    /// `debug`, `info`, `warn` or `error`.
    pub level: String,
    pub text: String,
}

/// `plugin.dev`: loads the plugin in `dir` for as long as the asking client stays connected, and
/// reloads it whenever a file in the folder changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginDevParams {
    /// The plugin folder; its name is the plugin's name.
    pub dir: std::path::PathBuf,
}
