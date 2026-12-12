//! Plugin, command, status and tool types, and the name rules for them.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginState {
    Loaded,
    Disabled,
    Failed,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginInfo {
    pub name: String,
    pub state: PluginState,
    /// Why it failed (load error, "disabled after 5 faults: ...", "panicked: ...", "unresponsive").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default)]
    pub commands: Vec<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub status: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginListResult {
    pub plugins: Vec<PluginInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginNameParams {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginReloadParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandInfo {
    pub name: String,
    pub description: String,
    pub plugin: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandListResult {
    pub commands: Vec<CommandInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandRunParams {
    pub session_id: String,
    pub name: String,
    #[serde(default)]
    pub args: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusSegment {
    pub plugin: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusUpdatedParams {
    pub session_id: String,
    pub segments: Vec<StatusSegment>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolInfo {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolListResult {
    pub tools: Vec<ToolInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallParams {
    pub name: String,
    #[serde(default)]
    pub input: Value,
    /// The session whose agent made the call (the bridge reads it from
    /// `H7_SESSION`). The server refuses a call without one. For a backend
    /// whose agent may run a plugin tool without asking first, the server
    /// asks for approval in this session before it runs the tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallResult {
    pub text: String,
    pub is_error: bool,
}

fn chars_match(
    name: &str,
    max: usize,
    first: impl Fn(char) -> bool,
    rest: impl Fn(char) -> bool,
) -> bool {
    let mut chars = name.chars();
    let Some(head) = chars.next() else {
        return false;
    };
    name.len() <= max && first(head) && chars.all(rest)
}

fn lower_rest(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-'
}

/// `^[a-z0-9][a-z0-9_-]{0,31}$`: plugin directory names.
pub fn is_plugin_name(name: &str) -> bool {
    chars_match(
        name,
        32,
        |c| c.is_ascii_lowercase() || c.is_ascii_digit(),
        lower_rest,
    )
}

/// `^[a-z][a-z0-9_-]{0,31}$`: slash-command names.
pub fn is_command_name(name: &str) -> bool {
    chars_match(name, 32, |c| c.is_ascii_lowercase(), lower_rest)
}

/// `^[a-zA-Z0-9_-]{1,64}$`: tool names (the agent sees `mcp__h7__<name>`).
pub fn is_tool_name(name: &str) -> bool {
    let ok = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    chars_match(name, 64, ok, ok)
}

/// Commands built into H7's core (handled by clients, listed in their help). A plugin
/// can never register one of these names, so a built-in command is never shadowed.
/// M5 adds `model` and `mode` here (spec section 9.1).
pub const BUILTIN_COMMANDS: [&str; 1] = ["help"];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plugin_info_defaults_and_unknown_state() {
        let info: PluginInfo =
            serde_json::from_value(json!({"name":"a","state":"loaded"})).unwrap();
        assert_eq!(
            info,
            PluginInfo {
                name: "a".into(),
                state: PluginState::Loaded,
                detail: None,
                commands: vec![],
                tools: vec![],
                status: false
            }
        );
        let info: PluginInfo =
            serde_json::from_value(json!({"name":"a","state":"quarantined"})).unwrap();
        assert_eq!(info.state, PluginState::Unknown);
        assert_eq!(
            serde_json::to_value(PluginState::Failed).unwrap(),
            json!("failed")
        );
    }

    #[test]
    fn optional_fields_are_left_out() {
        assert_eq!(
            serde_json::to_value(PluginReloadParams { name: None }).unwrap(),
            json!({})
        );
        let run: CommandRunParams =
            serde_json::from_value(json!({"session_id":"s","name":"n"})).unwrap();
        assert_eq!(run.args, "");
        let call: ToolCallParams = serde_json::from_value(json!({"name":"t"})).unwrap();
        assert_eq!(call.input, serde_json::Value::Null);
        assert_eq!(call.session_id, None);
        assert_eq!(
            serde_json::to_value(&call).unwrap(),
            json!({"name":"t","input":null})
        );
        let call: ToolCallParams =
            serde_json::from_value(json!({"name":"t","session_id":"s1"})).unwrap();
        assert_eq!(call.session_id.as_deref(), Some("s1"));
    }

    #[test]
    fn name_rules() {
        assert!(is_plugin_name("auto-read") && is_plugin_name("a") && is_plugin_name("0x"));
        assert!(
            !is_plugin_name("Auto")
                && !is_plugin_name("-a")
                && !is_plugin_name(".tmp")
                && !is_plugin_name(&"a".repeat(33))
                && !is_plugin_name("")
        );
        assert!(is_command_name("notes") && is_command_name("a_b-c"));
        assert!(
            !is_command_name("1x")
                && !is_command_name("a b")
                && !is_command_name("Notes")
                && !is_command_name(&"a".repeat(33))
        );
        assert!(is_tool_name("note_add") && is_tool_name("A-1") && is_tool_name(&"a".repeat(64)));
        assert!(!is_tool_name("") && !is_tool_name("a.b") && !is_tool_name(&"a".repeat(65)));
        assert!(BUILTIN_COMMANDS.iter().all(|c| is_command_name(c)));
    }
}
