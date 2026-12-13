//! Plugin, command, status and tool types, and the name rules for them.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The plugin API this H7 provides. A plugin whose `plugin.toml` asks for more is not loaded.
/// M4 to M9: 1. M10: 2.
pub const PLUGIN_API_VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginState {
    Loaded,
    Disabled,
    Failed,
    /// Its `plugin.toml` asks for permissions nobody approved yet; not loaded.
    NeedsApproval,
    /// A dependency is missing, has the wrong version, or is in a cycle; not loaded. `detail` says which.
    Blocked,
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
    /// What the plugin asks for, if it declares any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<PermissionSet>,
    /// Its running tasks (`h7.task.spawn`), oldest first. A reload waits for them (from the
    /// file watcher) or refuses (`plugin.reload` without `force`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<PluginTask>,
    /// Commands and tool calls of the plugin running now; they hold a reload like tasks.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub in_flight: u32,
    /// A file change asked for a reload that waits for the tasks to end (at most 10 minutes).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reload_pending: bool,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// A running plugin task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginTask {
    pub id: u64,
    /// `opts.name` of `h7.task.spawn`, or `task <id>`.
    pub name: String,
    /// Unix time in milliseconds.
    pub started_at_ms: u64,
}

/// Where a durable job (`h7.job`) is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Running,
    Done,
    Failed,
    Cancelled,
    #[serde(other)]
    Unknown,
}

impl JobStatus {
    /// True once the job has ended (it never runs again).
    pub fn is_final(self) -> bool {
        matches!(
            self,
            JobStatus::Done | JobStatus::Failed | JobStatus::Cancelled
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            JobStatus::Running => "running",
            JobStatus::Done => "done",
            JobStatus::Failed => "failed",
            JobStatus::Cancelled => "cancelled",
            JobStatus::Unknown => "unknown",
        }
    }
}

/// A plugin's durable job, as `h7 plugin jobs` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobInfo {
    pub plugin: String,
    pub id: String,
    /// The `h7.job.define` name.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub status: JobStatus,
    /// The last `job:progress` text.
    #[serde(default)]
    pub progress: String,
    /// Unix time in milliseconds.
    pub started_at_ms: u64,
    /// How many times it was resumed after a reload or a server start.
    #[serde(default)]
    pub resumes: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginJobsParams {
    /// Only this plugin's jobs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginJobsResult {
    pub jobs: Vec<JobInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginJobCancelParams {
    pub id: String,
}

/// How far a plugin may reach into other sessions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionAccess {
    #[default]
    None,
    Read,
    Drive,
}

/// A memory scope a plugin may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScope {
    Global,
    Project,
    Session,
}

impl MemoryScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
            Self::Session => "session",
        }
    }
}

/// What a plugin may do beyond pure computation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionSet {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fs_read: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fs_write: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exec: Vec<String>,
    #[serde(default)]
    pub sessions: SessionAccess,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub memory: Vec<MemoryScope>,
    /// Hosts `h7.http` may reach (Task 10 checks the syntax).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub net: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notify: bool,
    #[serde(default, skip_serializing_if = "ClipboardAccess::is_none")]
    pub clipboard: ClipboardAccess,
    /// Previews and sets the terminal UI's theme (`h7.ui.theme`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub themes: bool,
    /// Plugins this one may call (`h7.plugins.call`) and hear (`h7.on("<plugin>:<event>")`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<String>,
    /// `[dependencies]`: library plugin name to version requirement, as written (trimmed).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependencies: BTreeMap<String, String>,
}

/// What a plugin may do with the clipboard.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClipboardAccess {
    #[default]
    None,
    Read,
    Write,
    ReadWrite,
}

impl ClipboardAccess {
    pub fn can_read(self) -> bool {
        matches!(self, Self::Read | Self::ReadWrite)
    }
    pub fn can_write(self) -> bool {
        matches!(self, Self::Write | Self::ReadWrite)
    }
    pub fn is_none(&self) -> bool {
        *self == Self::None
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Read => "read",
            Self::Write => "write",
            Self::ReadWrite => "read-write",
        }
    }
}

/// `localhost`, `127.0.0.1` or `[::1]`, with or without `:port`, in any spelling the `net` parser
/// accepts: the `net` entries for which plain `http` is allowed (the traffic never leaves the
/// machine). The same answer as `net::HostRule::is_loopback`, so the approval text and the check agree.
pub fn is_loopback_host_entry(entry: &str) -> bool {
    crate::net::HostRule::parse(entry).is_ok_and(|rule| rule.is_loopback())
}

impl PermissionSet {
    pub fn is_empty(&self) -> bool {
        self.fs_read.is_empty()
            && self.fs_write.is_empty()
            && self.exec.is_empty()
            && self.sessions == SessionAccess::None
            && self.memory.is_empty()
            && self.net.is_empty()
            && !self.notify
            && self.clipboard.is_none()
            && !self.themes
            && self.plugins.is_empty()
            && self.dependencies.is_empty()
    }

    /// Sorted and deduplicated: two sets asking for the same are equal.
    pub fn normalized(mut self) -> Self {
        for list in [
            &mut self.fs_read,
            &mut self.fs_write,
            &mut self.exec,
            &mut self.net,
            &mut self.plugins,
        ] {
            list.sort();
            list.dedup();
        }
        self.memory.sort();
        self.memory.dedup();
        self
    }

    /// One line per grant, for prompts: "read files in {project}", "run git", ...
    pub fn describe(&self) -> Vec<String> {
        let mut lines = Vec::new();
        lines.extend(self.fs_read.iter().map(|p| format!("read files in {p}")));
        lines.extend(
            self.fs_write
                .iter()
                .map(|p| format!("read and write files in {p}")),
        );
        lines.extend(self.exec.iter().map(|p| format!("run {p}")));
        match self.sessions {
            SessionAccess::None => {}
            SessionAccess::Read => lines.push("read sessions and their history".into()),
            SessionAccess::Drive => lines.push("create, drive and read sessions in any folder, steering their agents with its own messages (plugins are trusted code)".into()),
        }
        lines.extend(
            self.memory
                .iter()
                .map(|s| format!("use {} memory", s.as_str())),
        );
        lines.extend(self.net.iter().map(|host| {
            if is_loopback_host_entry(host) {
                format!("connect to http(s)://{host} on this machine")
            } else {
                format!("connect to https://{host}")
            }
        }));
        if self.notify {
            lines.push("show desktop notifications".into());
        }
        if self.themes {
            lines.push("change the terminal UI's theme".into());
        }
        match self.clipboard {
            ClipboardAccess::None => {}
            ClipboardAccess::Read => lines.push("read the clipboard".into()),
            ClipboardAccess::Write => lines.push("write the clipboard".into()),
            ClipboardAccess::ReadWrite => lines.push("read and write the clipboard".into()),
        }
        lines.extend(
            self.plugins
                .iter()
                .map(|p| format!("call and hear plugin {p}")),
        );
        lines.extend(
            self.dependencies
                .iter()
                .map(|(name, req)| format!("load code from library plugin {name} ({req})")),
        );
        lines
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginApproveParams {
    pub name: String,
    pub permissions: PermissionSet,
    pub approved: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginApprovalNeededParams {
    pub plugin: PluginInfo,
}

/// What a command argument holds, for completion. A kind this build does not know reads as `String`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArgKind {
    Enum,
    Session,
    Path,
    Rest,
    #[serde(other)]
    String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArgSpec {
    pub name: String,
    pub kind: ArgKind,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
    #[serde(default)]
    pub optional: bool,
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
    /// Reload even while the plugin has running tasks, cancelling them. Without it a busy
    /// plugin's reload is refused with `PLUGIN_BUSY`, naming the tasks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandInfo {
    pub name: String,
    pub description: String,
    pub plugin: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<ArgSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyBinding {
    pub key: String,
    pub command: String,
    #[serde(default)]
    pub args: String,
    pub plugin: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandListResult {
    pub commands: Vec<CommandInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<KeyBinding>,
    /// The `@` providers of the plugins (`input_hooks`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<crate::input::MentionInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandCompleteParams {
    pub session_id: String,
    pub name: String,
    #[serde(default)]
    pub args: String,
}

/// Each candidate replaces the last word of `args`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandCompleteResult {
    pub candidates: Vec<String>,
    /// The same candidates with labels and details, when the plugin gave some (`input_hooks`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<crate::input::CompletionItem>,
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
    /// A session the caller claims. Never trusted: the server takes the
    /// session from `bridge_token` and refuses a call that names a session
    /// without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// The secret the server gave the bridge of one session (the bridge reads
    /// it from `H7_BRIDGE_TOKEN`; capability `bridge_token`). The server runs
    /// the call for that session, and refuses a call without a live token.
    /// For a backend whose agent may run a plugin tool without asking first,
    /// the server asks for approval in the session before it runs the tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bridge_token: Option<String>,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingKind {
    Boolean,
    Number,
    Enum,
    #[serde(other)]
    String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingInfo {
    pub plugin: String,
    pub key: String,
    pub kind: SettingKind,
    pub default: Value,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub values: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigEntry {
    /// `plugins.<plugin>.<key>`.
    pub key: String,
    pub value: Value,
    pub is_set: bool,
    pub setting: SettingInfo,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigListResult {
    pub entries: Vec<ConfigEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigGetParams {
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigSetParams {
    pub key: String,
    /// `None`: back to the default.
    #[serde(default)]
    pub value: Option<String>,
}

/// `CommandInfo.plugin` of the built-in commands.
pub const BUILTIN_PLUGIN: &str = "h7";

/// Commands built into H7: `help` is each client's own, `model`, `permissions` and `retry`
/// run in the server (`command.run`). A plugin can never register one of these names, so a
/// built-in command is never shadowed.
pub const BUILTIN_COMMANDS: [&str; 4] = ["help", "model", "permissions", "retry"];

/// The key of a plugin's `config.toml` table that lists the permission
/// modes that never ask which the user lets the plugin use. Only the user
/// writes it, by hand: no plugin can declare it as a setting, and
/// `config.set` refuses it.
pub const ALLOW_MODES: &str = "allow_modes";

/// The built-ins a client handles itself; the rest go to `command.run`.
pub const CLIENT_COMMANDS: [&str; 1] = ["help"];

/// `ctrl+r`, `alt+shift+x`, `f5`... normalised (lower case, modifiers in the order ctrl,
/// alt, shift); `None` if invalid.
pub fn normalize_key(key: &str) -> Option<String> {
    let lower = key.to_ascii_lowercase();
    let mut parts: Vec<&str> = lower.split('+').collect();
    let last = parts.pop()?;
    let (mut ctrl, mut alt, mut shift) = (false, false, false);
    for part in parts {
        let flag = match part {
            "ctrl" => &mut ctrl,
            "alt" => &mut alt,
            "shift" => &mut shift,
            _ => return None,
        };
        if *flag {
            return None;
        }
        *flag = true;
    }
    let function_key = last
        .strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=12).contains(&n));
    let plain = last.len() == 1
        && last
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    if !(function_key || (plain && (ctrl || alt))) {
        return None;
    }
    let mut out = String::new();
    for (on, name) in [(ctrl, "ctrl+"), (alt, "alt+"), (shift, "shift+")] {
        if on {
            out.push_str(name);
        }
    }
    out.push_str(last);
    Some(out)
}

/// `^[a-z][a-z0-9_]{0,31}$`: setting keys.
pub fn is_setting_key(key: &str) -> bool {
    if key == ALLOW_MODES {
        return false;
    }
    let mut chars = key.chars();
    matches!(chars.next(), Some('a'..='z'))
        && key.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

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
                status: false,
                permissions: None,
                tasks: Vec::new(),
                in_flight: 0,
                reload_pending: false,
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
            serde_json::to_value(PluginReloadParams {
                name: None,
                force: false
            })
            .unwrap(),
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
        assert_eq!(call.bridge_token, None);
        let call: ToolCallParams =
            serde_json::from_value(json!({"name":"t","session_id":"s1","bridge_token":"k"}))
                .unwrap();
        assert_eq!(call.session_id.as_deref(), Some("s1"));
        assert_eq!(call.bridge_token.as_deref(), Some("k"));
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

    #[test]
    fn a_permission_set_is_normalized_and_described() {
        let set = PermissionSet {
            fs_read: vec!["~/b".into(), "{project}".into(), "~/b".into()],
            fs_write: vec!["{data}".into()],
            exec: vec!["git".into()],
            sessions: SessionAccess::Drive,
            memory: vec![MemoryScope::Session, MemoryScope::Project],
            ..Default::default()
        }
        .normalized();
        assert_eq!(set.fs_read, ["{project}", "~/b"]);
        assert_eq!(set.memory, [MemoryScope::Project, MemoryScope::Session]);
        assert_eq!(
            set.describe(),
            [
                "read files in {project}",
                "read files in ~/b",
                "read and write files in {data}",
                "run git",
                "create, drive and read sessions in any folder, steering their agents with its own messages (plugins are trusted code)",
                "use project memory",
                "use session memory",
            ]
        );
        // Hooks (`ctx.approve`) and the user's own allow rules can answer for
        // the user: the approval text must not promise a prompt.
        assert!(!set.describe().iter().any(|l| l.contains("ask")));
        assert!(PermissionSet::default().is_empty());
        assert!(!set.is_empty());
        assert_eq!(
            serde_json::to_value(PermissionSet {
                exec: vec!["git".into()],
                ..Default::default()
            })
            .unwrap(),
            json!({"exec": ["git"], "sessions": "none"})
        );
    }

    #[test]
    fn api_2_permissions_are_normalized_described_and_optional_on_the_wire() {
        let set = PermissionSet {
            net: vec![
                "b.example.com".into(),
                "127.0.0.1:11434".into(),
                "b.example.com".into(),
            ],
            notify: true,
            clipboard: ClipboardAccess::ReadWrite,
            plugins: vec!["zeta".into(), "alpha".into()],
            dependencies: [("mylib".to_string(), "^1.2".to_string())].into(),
            ..Default::default()
        }
        .normalized();
        assert_eq!(set.net, ["127.0.0.1:11434", "b.example.com"]);
        assert_eq!(set.plugins, ["alpha", "zeta"]);
        assert_eq!(
            set.describe(),
            [
                "connect to http(s)://127.0.0.1:11434 on this machine",
                "connect to https://b.example.com",
                "show desktop notifications",
                "read and write the clipboard",
                "call and hear plugin alpha",
                "call and hear plugin zeta",
                "load code from library plugin mylib (^1.2)",
            ]
        );
        assert!(!set.is_empty());
        // An M5 set serialises exactly as before: no new keys.
        assert_eq!(
            serde_json::to_value(PermissionSet {
                exec: vec!["git".into()],
                ..Default::default()
            })
            .unwrap(),
            json!({"exec": ["git"], "sessions": "none"})
        );
        let back: PermissionSet = serde_json::from_value(json!({
            "net": ["a.example.com"], "notify": true, "clipboard": "read-write",
            "plugins": ["p"], "dependencies": {"l": "1"}
        }))
        .unwrap();
        assert_eq!(back.clipboard, ClipboardAccess::ReadWrite);
        assert_eq!(
            serde_json::to_value(ClipboardAccess::Read).unwrap(),
            json!("read")
        );
        assert!(ClipboardAccess::ReadWrite.can_read() && ClipboardAccess::ReadWrite.can_write());
        assert!(!ClipboardAccess::Read.can_write() && !ClipboardAccess::Write.can_read());
    }

    #[test]
    fn blocked_is_a_state_older_clients_read_as_unknown() {
        assert_eq!(
            serde_json::to_value(PluginState::Blocked).unwrap(),
            json!("blocked")
        );
        assert_eq!(PLUGIN_API_VERSION, 2);
        assert!(is_loopback_host_entry("localhost") && is_loopback_host_entry("127.0.0.1:8080"));
        assert!(is_loopback_host_entry("[::1]:9") && is_loopback_host_entry("[::1]"));
        assert!(is_loopback_host_entry("LOCALHOST:8080") && is_loopback_host_entry("[0::1]"));
        assert!(!is_loopback_host_entry("::1") && !is_loopback_host_entry("localhost:0"));
        assert!(
            !is_loopback_host_entry("localhost.example.com") && !is_loopback_host_entry("10.0.0.1")
        );
    }
    #[test]
    fn needs_approval_is_a_state_older_clients_read_as_unknown() {
        assert_eq!(
            serde_json::to_value(PluginState::NeedsApproval).unwrap(),
            json!("needs_approval")
        );
        let newer: PluginState = serde_json::from_value(json!("quarantined")).unwrap();
        assert_eq!(newer, PluginState::Unknown);
    }

    #[test]
    fn m4_shapes_still_read() {
        let info: CommandInfo =
            serde_json::from_value(json!({"name": "notes", "description": "", "plugin": "p"}))
                .unwrap();
        assert!(info.args.is_empty());
        let list: CommandListResult = serde_json::from_value(json!({"commands": []})).unwrap();
        assert!(list.keys.is_empty());
        assert!(list.mentions.is_empty());
        let done: CommandCompleteResult =
            serde_json::from_value(json!({"candidates": ["a"]})).unwrap();
        assert!(done.items.is_empty());
        assert_eq!(
            serde_json::to_value(CommandCompleteResult {
                candidates: vec!["a".into()],
                items: vec![]
            })
            .unwrap(),
            json!({"candidates": ["a"]})
        );
        let call: ToolCallParams = serde_json::from_value(json!({"name": "t"})).unwrap();
        assert_eq!(call.session_id, None);
        let plugin: PluginInfo =
            serde_json::from_value(json!({"name": "p", "state": "loaded"})).unwrap();
        assert_eq!(plugin.permissions, None);
    }

    #[test]
    fn an_unknown_arg_kind_reads_as_string() {
        let spec: ArgSpec = serde_json::from_value(json!({"name": "x", "kind": "color"})).unwrap();
        assert_eq!(spec.kind, ArgKind::String);
        let spec: ArgSpec = serde_json::from_value(
            json!({"name": "m", "kind": "enum", "values": ["a"], "optional": true}),
        )
        .unwrap();
        assert_eq!(
            (spec.kind, spec.optional, spec.values.len()),
            (ArgKind::Enum, true, 1)
        );
    }

    #[test]
    fn keys_are_normalized() {
        assert_eq!(normalize_key("Ctrl+R").as_deref(), Some("ctrl+r"));
        assert_eq!(normalize_key("shift+alt+x").as_deref(), Some("alt+shift+x"));
        assert_eq!(
            normalize_key("ctrl+alt+shift+9").as_deref(),
            Some("ctrl+alt+shift+9")
        );
        assert_eq!(normalize_key("f5").as_deref(), Some("f5"));
        assert_eq!(normalize_key("ctrl+f12").as_deref(), Some("ctrl+f12"));
        for bad in [
            "r",
            "ctrl+",
            "ctrl+ctrl+r",
            "meta+r",
            "ctrl+rr",
            "f13",
            "f0",
            "ctrl+\u{e9}",
            "",
        ] {
            assert_eq!(normalize_key(bad), None, "{bad}");
        }
    }

    #[test]
    fn builtin_names_are_reserved() {
        assert_eq!(BUILTIN_COMMANDS, ["help", "model", "permissions", "retry"]);
        assert!(!BUILTIN_COMMANDS.contains(&"mode"), "no /mode, no alias");
        assert_eq!(CLIENT_COMMANDS, ["help"]);
        assert!(CLIENT_COMMANDS.iter().all(|c| BUILTIN_COMMANDS.contains(c)));
        assert!(is_setting_key("interval_ms"));
        assert!(!is_setting_key("Interval") && !is_setting_key("1x") && !is_setting_key(""));
        assert!(
            !is_setting_key(ALLOW_MODES),
            "the user's grant is no setting"
        );
    }
}
