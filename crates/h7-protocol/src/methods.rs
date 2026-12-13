//! Method names, params and result types.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::event::{AgentEvent, SessionState};

pub mod method {
    pub const HELLO: &str = "hello";
    pub const SERVER_STATUS: &str = "server.status";
    pub const SERVER_SHUTDOWN: &str = "server.shutdown";
    pub const SESSION_CREATE: &str = "session.create";
    pub const SESSION_LIST: &str = "session.list";
    pub const SESSION_SUBSCRIBE: &str = "session.subscribe";
    pub const SESSION_SEND: &str = "session.send";
    pub const SESSION_INTERRUPT: &str = "session.interrupt";
    pub const SESSION_CLOSE: &str = "session.close";
    /// Stops this client's stream for a session. Params `SessionIdParams`,
    /// result `Empty`, whether or not the client was subscribed.
    pub const SESSION_UNSUBSCRIBE: &str = "session.unsubscribe";
    /// Answers a pending approval. Params `SessionApproveParams`, result
    /// `Empty`; the first answer wins, later ones get `APPROVAL_NOT_PENDING`.
    pub const SESSION_APPROVE: &str = "session.approve";
    /// Allows a pending question (Claude's `AskUserQuestion`) with the user's
    /// answers. Params `SessionAnswerParams`, result `Empty`; pending and
    /// first-answer rules as `session.approve`. Capability `questions`.
    pub const SESSION_ANSWER: &str = "session.answer";
    // server -> client notifications
    pub const SESSION_EVENT: &str = "session.event";
    pub const SESSION_STATE: &str = "session.state";

    /// `Empty` -> `CommandListResult`.
    pub const COMMAND_LIST: &str = "command.list";
    /// `CommandRunParams` -> `Empty` (long-running).
    pub const COMMAND_RUN: &str = "command.run";
    /// Server -> client notification, `StatusUpdatedParams`.
    pub const STATUS_UPDATED: &str = "status.updated";
    /// `Empty` -> `PluginListResult`.
    pub const PLUGIN_LIST: &str = "plugin.list";
    /// `PluginReloadParams` -> `PluginListResult` (long-running).
    pub const PLUGIN_RELOAD: &str = "plugin.reload";
    /// `PluginNameParams` -> `PluginInfo` (long-running).
    pub const PLUGIN_ENABLE: &str = "plugin.enable";
    /// `PluginJobsParams` -> `PluginJobsResult`: the durable jobs (`h7.job`).
    pub const PLUGIN_JOBS: &str = "plugin.jobs";
    /// `PluginJobCancelParams` -> `JobInfo`: asks a job to end cancelled.
    pub const PLUGIN_JOB_CANCEL: &str = "plugin.job_cancel";
    /// `PluginNameParams` -> `PluginInfo` (long-running).
    pub const PLUGIN_DISABLE: &str = "plugin.disable";
    /// `Empty` -> `ToolListResult`.
    pub const TOOL_LIST: &str = "tool.list";
    /// `ToolCallParams` -> `ToolCallResult` (long-running).
    pub const TOOL_CALL: &str = "tool.call";
    /// `CommandCompleteParams` -> `CommandCompleteResult`.
    pub const COMMAND_COMPLETE: &str = "command.complete";
    /// Notification, no params: the command or key list changed; ask `command.list` again.
    pub const COMMAND_CHANGED: &str = "command.changed";
    /// `PluginApproveParams` -> `Empty`.
    pub const PLUGIN_APPROVE: &str = "plugin.approve";
    /// Notification, `PluginApprovalNeededParams`: a plugin waits for approval of its permissions.
    pub const PLUGIN_APPROVAL_NEEDED: &str = "plugin.approval_needed";
    /// `Empty` -> `ConfigListResult`.
    pub const CONFIG_LIST: &str = "config.list";
    /// `ConfigGetParams` -> `ConfigEntry`.
    pub const CONFIG_GET: &str = "config.get";
    /// `ConfigSetParams` -> `ConfigEntry`.
    pub const CONFIG_SET: &str = "config.set";
    /// Client -> server: `Empty` -> `UiSnapshot`; then `ui.patch` notifications.
    pub const UI_ATTACH: &str = "ui.attach";
    /// Client -> server: `UiEventParams` -> `Empty` (long-running).
    pub const UI_EVENT: &str = "ui.event";
    /// Server -> client notification: `UiPatchParams`.
    pub const UI_PATCH: &str = "ui.patch";
    /// Client -> server: `UiFocusParams` -> `Empty`: whether the window has the user's focus,
    /// and the session it shows. Capability `ui_focus`.
    pub const UI_FOCUS: &str = "ui.focus";
    /// `MentionCompleteParams` -> `MentionCompleteResult` (Task 13).
    pub const MENTION_COMPLETE: &str = "mention.complete";
    /// Server -> client notification, `OsRequestParams`: do an OS action for a plugin (Task 22).
    pub const OS_REQUEST: &str = "os.request";
    /// `OsRespondParams` -> `Empty`: the answer to an `os.request` (Task 22).
    pub const OS_RESPOND: &str = "os.respond";
    /// `PluginLogsParams` -> `PluginLogsResult` (Task 4).
    pub const PLUGIN_LOGS: &str = "plugin.logs";
    /// Server -> client notification, `PluginLogLine`, after `plugin.logs { follow: true }` (Task 4).
    pub const PLUGIN_LOG: &str = "plugin.log";
    /// `PluginDevParams` -> `PluginInfo`: load a plugin from a folder while this client stays connected (Task 5).
    pub const PLUGIN_DEV: &str = "plugin.dev";
    /// `SessionIdParams` -> `SessionResumeResult`: respawn a suspended session's
    /// backend now. Capability `resume`.
    pub const SESSION_RESUME: &str = "session.resume";
    /// Server -> client notification, `SessionLiveParams`: a live (unrecorded)
    /// event. Only to clients listing `live_events` in their hello.
    pub const SESSION_LIVE: &str = "session.live";
    /// AgentTunnel: send a message as the user. Capability `tunnel`.
    pub const TUNNEL_SEND: &str = "tunnel.send";
    /// AgentTunnel: read an address's inbox. Capability `tunnel`.
    pub const TUNNEL_INBOX: &str = "tunnel.inbox";
    /// AgentTunnel: the messages of one correlation. Capability `tunnel`.
    pub const TUNNEL_THREAD: &str = "tunnel.thread";
    /// AgentTunnel: the latest envelopes across sessions. Capability `tunnel`.
    pub const TUNNEL_RECENT: &str = "tunnel.recent";
    /// AgentTunnel: read or set a session's accept policy. Capability `tunnel`.
    pub const TUNNEL_POLICY: &str = "tunnel.policy";
    /// Server -> client notification: a tunnel message moved. Capability `tunnel`.
    pub const TUNNEL_ACTIVITY: &str = "tunnel.activity";
}

/// Optional features a server advertises in `HelloResult.capabilities`.
pub mod capability {
    /// Turn ids on `UserMessage`/`TurnCompleted` and a server-side send queue.
    pub const TURNS: &str = "turns";
    /// `session.approve`, and `SessionInfo.pending_approvals`.
    pub const APPROVALS: &str = "approvals";
    /// `session.unsubscribe`, and `session.subscribe` replacing rather than
    /// duplicating an existing subscription.
    pub const UNSUBSCRIBE: &str = "unsubscribe";
    /// `command.list`, `command.run`; a client that lists it in its hello gets `status.updated`.
    pub const COMMANDS: &str = "commands";
    /// `plugin.*` and `tool.*` (the CLI and `h7 mcp-bridge`).
    pub const PLUGINS: &str = "plugins";
    /// `command.complete`; a client that lists it in its hello gets `command.changed`.
    pub const COMPLETION: &str = "completion";
    /// `plugin.approve`; a client that lists it in its hello gets `plugin.approval_needed`.
    pub const PLUGIN_APPROVALS: &str = "plugin_approvals";
    /// `config.list`, `config.get`, `config.set`.
    pub const CONFIG: &str = "config";
    /// Plugin UI: `ui.attach`, `ui.event`, `ui.patch`. Advertised only with a plugin host.
    pub const UI: &str = "ui";
    /// Plugin UI regions `header`, `statusline` and `inline`, and the `bar` widget. Advertised
    /// with `ui`.
    pub const UI_CHROME: &str = "ui_chrome";
    /// The `diff` widget and a custom event block's `diff`. Advertised with `ui`; a window
    /// listing it in its hello draws them.
    pub const UI_DIFF: &str = "ui_diff";
    /// Bar segments with a `command`, which a click runs. Advertised with `ui`; a window
    /// listing it in its hello runs them.
    pub const UI_ACTIONS: &str = "ui_actions";
    /// `ui.focus`: a window says when it gains or loses the user's focus, so plugins can
    /// tell whether anyone is watching a session (`h7.ui.focused`). Advertised with `ui`.
    pub const UI_FOCUS: &str = "ui_focus";
    /// `UiOp::Theme`: a window that lists it previews the themes plugins name. Advertised
    /// with `ui`, which is when plugins can read and set the theme (`h7.ui.theme`).
    pub const UI_THEME: &str = "ui_theme";
    /// `session.answer`: a client may answer an agent's questions (an
    /// `ApprovalRequested` for `AskUserQuestion`) itself; without it a client
    /// shows them as an ordinary approval.
    pub const QUESTIONS: &str = "questions";
    /// `tool.call` takes the session from `ToolCallParams.bridge_token`, never
    /// from a claimed `session_id`. Advertised only with a plugin host.
    pub const BRIDGE_TOKEN: &str = "bridge_token";
    /// Rich completion items, `mention.complete`, mentions on `session.send` and refusals (Task 13).
    pub const INPUT_HOOKS: &str = "input_hooks";
    /// A client listing it in its hello can do OS actions (`os.request`, `os.respond`) (Task 22).
    pub const OS: &str = "os";
    /// `plugin.logs` and `plugin.log` (Task 4).
    pub const PLUGIN_LOGS: &str = "plugin_logs";
    /// `plugin.dev` (Task 5).
    pub const PLUGIN_DEV: &str = "plugin_dev";
    /// Sessions survive a server restart: `SessionInfo.{suspended, resumable}`,
    /// `session.resume`, `server.shutdown { close_sessions }`, the
    /// `session_suspended`/`session_resumed` events. A client listing it
    /// reconnects and resubscribes after a lost connection.
    pub const RESUME: &str = "resume";
    /// AgentTunnel: `tunnel.*` methods, `tunnel.activity`, the `tunnel` and
    /// `tunnel_status` events.
    pub const TUNNEL: &str = "tunnel";
    /// Live events (`session.live`, `subscribe`'s `live` tail): tool output
    /// and partial reasoning that are never recorded.
    pub const LIVE_EVENTS: &str = "live_events";
    /// A window that can take typed input in a picker (`h7.ui.pick` with `text`).
    pub const UI_TEXT: &str = "ui_text";
    /// `session.create` takes `model`, checked against the backend's models.
    pub const SESSION_MODEL: &str = "session_model";
    /// `Usage` events carry `context_tokens` and `context_window` when the backend reports them.
    pub const CONTEXT_USAGE: &str = "context_usage";
}

/// Where something came from: the user (a window, the CLI), a plugin, or a session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "by", content = "name", rename_all = "snake_case")]
pub enum Origin {
    #[default]
    User,
    Plugin(String),
    Session(String),
}

impl Origin {
    pub fn is_user(&self) -> bool {
        matches!(self, Origin::User)
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    Cli,
    Plugin,
    Remote,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientInfo {
    pub name: String,
    pub version: String,
    pub kind: ClientKind,
    pub pid: u32,
    pub cwd: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HelloParams {
    pub protocol_version: u32,
    pub client: ClientInfo,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HelloResult {
    pub protocol_version: u32,
    pub server_version: String,
    pub client_id: u64,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerStatusResult {
    pub server_version: String,
    pub protocol_version: u32,
    pub pid: u32,
    pub uptime_ms: u64,
    pub clients: u32,
    pub sessions: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionCreateParams {
    pub backend: String,
    pub cwd: PathBuf,
    pub prompt: Option<String>,
    pub permission_mode: Option<String>,
    /// The model to start with, one of the backend's models; `None`: the
    /// agent's default. Capability `session_model`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionCreateResult {
    pub session_id: String,
    /// The turn of the prompt, if one was given and the server tracks turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    pub backend: String,
    pub cwd: PathBuf,
    pub state: SessionState,
    pub created_at_ms: u64,
    pub last_seq: u64,
    /// Messages waiting behind the turn in flight.
    #[serde(default)]
    pub queued: u32,
    /// Approval requests no client has answered yet.
    #[serde(default)]
    pub pending_approvals: u32,
    /// The model the backend reported in `SessionStarted`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The mode the session runs in, once it was set with `/permissions` or `session.create`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Labels plugins gave the session (`role`, `workflow`, ...). Absent on the wire when empty.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    /// The session's backend process is gone (the server restarted); it
    /// respawns on the next message or `session.resume`. Its `state` is `Idle`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub suspended: bool,
    /// The agent can pick this conversation up again after a restart.
    #[serde(default, skip_serializing_if = "is_false")]
    pub resumable: bool,
    /// Who created the session. Absent on the wire for the user.
    #[serde(default, skip_serializing_if = "Origin::is_user")]
    pub creator: Origin,
    /// Who set the session's current mode. Absent on the wire for the user.
    #[serde(default, skip_serializing_if = "Origin::is_user")]
    pub mode_origin: Origin,
}

/// The label that names a session's role; windows show it.
pub const ROLE_LABEL: &str = "role";
/// Labels one session may carry.
pub const MAX_LABELS: usize = 16;
/// The longest label value, in characters.
pub const LABEL_VALUE_CHARS: usize = 64;

/// `^[a-z][a-z0-9_.-]{0,31}$`: label keys.
pub fn is_label_key(key: &str) -> bool {
    let mut chars = key.chars();
    matches!(chars.next(), Some('a'..='z'))
        && key.len() <= 32
        && chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_' | '.' | '-'))
}

/// 1 to `LABEL_VALUE_CHARS` characters, none of them a control character.
pub fn is_label_value(value: &str) -> bool {
    let count = value.chars().count();
    (1..=LABEL_VALUE_CHARS).contains(&count) && !value.chars().any(char::is_control)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionListResult {
    pub sessions: Vec<SessionInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSubscribeParams {
    pub session_id: String,
    pub from_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSubscribeResult {
    pub last_seq: u64,
    /// With `live_events`: the live tail (open tool calls' last output, the
    /// partial reasoning and text of the turn in flight). Absent when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub live: Vec<AgentEvent>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSendParams {
    pub session_id: String,
    pub text: String,
    /// Mentions accepted from the popup that are still in `text` (`input_hooks`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<crate::input::MentionRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionIdParams {
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionApproveParams {
    pub session_id: String,
    pub approval_id: String,
    pub approved: bool,
}

/// Params of `session.answer`: the answer to each question, by its text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionAnswerParams {
    pub session_id: String,
    pub approval_id: String,
    pub answers: BTreeMap<String, String>,
}

/// Result of `session.send`: the turn the message was given. A Milestone 1
/// server answers `{}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSendResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u64>,
    /// The plugins that rewrote the message, comma-separated, if any did (`input_hooks`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rewritten_by: Option<String>,
}

/// Params of `server.shutdown`. Older clients send `{}`: sessions are then
/// suspended (capability `resume`), not closed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ServerShutdownParams {
    /// Close every session for good instead of suspending it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub close_sessions: bool,
}

/// Result of `session.resume`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionResumeResult {
    pub resumed: bool,
}

/// Params of the `session.live` notification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionLiveParams {
    pub session_id: String,
    pub event: AgentEvent,
}

/// Result of interrupt, close and shutdown (and of send on a Milestone 1 server).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Empty {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionEventParams {
    pub session_id: String,
    pub seq: u64,
    pub event: AgentEvent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionStateParams {
    pub session_id: String,
    pub state: SessionState,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_params_round_trip() {
        let params = HelloParams {
            protocol_version: crate::PROTOCOL_VERSION,
            client: ClientInfo {
                name: "h7".into(),
                version: "0.1.0".into(),
                kind: ClientKind::Cli,
                pid: 42,
                cwd: PathBuf::from("work"),
            },
            capabilities: vec!["a".into()],
        };
        let text = serde_json::to_string(&params).unwrap();
        let back: HelloParams = serde_json::from_str(&text).unwrap();
        assert_eq!(back, params);
    }

    #[test]
    fn client_kind_is_snake_case() {
        assert_eq!(serde_json::to_string(&ClientKind::Cli).unwrap(), r#""cli""#);
    }

    #[test]
    fn empty_is_an_object() {
        assert_eq!(serde_json::to_string(&Empty {}).unwrap(), "{}");
    }

    #[test]
    fn capability_names() {
        assert_eq!(capability::TURNS, "turns");
        assert_eq!(capability::UNSUBSCRIBE, "unsubscribe");
        assert_eq!(method::SESSION_UNSUBSCRIBE, "session.unsubscribe");
        assert_eq!(crate::rpc::code::SHUTTING_DOWN, -32006);
        assert_eq!(capability::APPROVALS, "approvals");
        assert_eq!(method::SESSION_APPROVE, "session.approve");
        assert_eq!(crate::rpc::code::APPROVAL_NOT_PENDING, -32005);
    }

    #[test]
    fn plugin_method_and_capability_names() {
        assert_eq!(method::COMMAND_LIST, "command.list");
        assert_eq!(method::COMMAND_RUN, "command.run");
        assert_eq!(method::STATUS_UPDATED, "status.updated");
        assert_eq!(method::PLUGIN_LIST, "plugin.list");
        assert_eq!(method::PLUGIN_RELOAD, "plugin.reload");
        assert_eq!(method::PLUGIN_ENABLE, "plugin.enable");
        assert_eq!(method::PLUGIN_DISABLE, "plugin.disable");
        assert_eq!(method::TOOL_LIST, "tool.list");
        assert_eq!(method::TOOL_CALL, "tool.call");
        assert_eq!(capability::COMMANDS, "commands");
        assert_eq!(capability::PLUGINS, "plugins");
    }

    #[test]
    fn answer_params_shape() {
        let params = SessionAnswerParams {
            session_id: "s".into(),
            approval_id: "a1".into(),
            answers: BTreeMap::from([("Which?".to_owned(), "A, B".to_owned())]),
        };
        assert_eq!(
            serde_json::to_string(&params).unwrap(),
            r#"{"session_id":"s","approval_id":"a1","answers":{"Which?":"A, B"}}"#
        );
        assert_eq!(method::SESSION_ANSWER, "session.answer");
        assert_eq!(capability::QUESTIONS, "questions");
    }

    #[test]
    fn approve_params_shape() {
        let params = SessionApproveParams {
            session_id: "s".into(),
            approval_id: "a1".into(),
            approved: true,
        };
        assert_eq!(
            serde_json::to_string(&params).unwrap(),
            r#"{"session_id":"s","approval_id":"a1","approved":true}"#
        );
    }

    #[test]
    fn send_result_carries_the_turn() {
        let result = SessionSendResult {
            turn: Some(4),
            rewritten_by: None,
        };
        assert_eq!(serde_json::to_string(&result).unwrap(), r#"{"turn":4}"#);
        // A Milestone 1 server answers `session.send` with `{}`.
        let old: SessionSendResult = serde_json::from_str("{}").unwrap();
        assert_eq!(
            old,
            SessionSendResult {
                turn: None,
                rewritten_by: None
            }
        );
    }

    #[test]
    fn sends_carry_mentions_and_rewrites_only_when_there_are_some() {
        let old: SessionSendParams =
            serde_json::from_value(serde_json::json!({"session_id": "s", "text": "t"})).unwrap();
        assert!(old.mentions.is_empty());
        assert_eq!(
            serde_json::to_value(&old).unwrap(),
            serde_json::json!({"session_id": "s", "text": "t"})
        );
        let back: SessionSendResult =
            serde_json::from_value(serde_json::json!({"turn": 4, "rewritten_by": "g"})).unwrap();
        assert_eq!(back.rewritten_by.as_deref(), Some("g"));
    }

    #[test]
    fn create_result_carries_the_turn() {
        let result = SessionCreateResult {
            session_id: "s".into(),
            turn: Some(1),
        };
        assert_eq!(
            serde_json::to_string(&result).unwrap(),
            r#"{"session_id":"s","turn":1}"#
        );
        let none = SessionCreateResult {
            session_id: "s".into(),
            turn: None,
        };
        assert_eq!(
            serde_json::to_string(&none).unwrap(),
            r#"{"session_id":"s"}"#
        );
        let old: SessionCreateResult = serde_json::from_str(r#"{"session_id":"s"}"#).unwrap();
        assert_eq!(old, none);
    }

    #[test]
    fn milestone_1_session_info_still_parses() {
        let old = r#"{"id":"a","backend":"fake","cwd":"w","state":"idle","created_at_ms":5,"last_seq":7}"#;
        let info: SessionInfo = serde_json::from_str(old).unwrap();
        assert_eq!(
            info,
            SessionInfo {
                id: "a".into(),
                backend: "fake".into(),
                cwd: PathBuf::from("w"),
                state: SessionState::Idle,
                created_at_ms: 5,
                last_seq: 7,
                queued: 0,
                pending_approvals: 0,
                model: None,
                mode: None,
                labels: Default::default(),
                suspended: false,
                resumable: false,
                creator: Default::default(),
                mode_origin: Default::default(),
            }
        );
    }

    #[test]
    fn session_info_carries_queue_and_model() {
        let info = SessionInfo {
            id: "a".into(),
            backend: "fake".into(),
            cwd: PathBuf::from("w"),
            state: SessionState::Running,
            created_at_ms: 5,
            last_seq: 7,
            queued: 2,
            pending_approvals: 1,
            model: Some("m".into()),
            mode: None,
            labels: Default::default(),
            suspended: false,
            resumable: false,
            creator: Default::default(),
            mode_origin: Default::default(),
        };
        let value = serde_json::to_value(&info).unwrap();
        assert_eq!(value["queued"], 2);
        assert_eq!(value["pending_approvals"], 1);
        assert_eq!(value["model"], "m");
        assert_eq!(serde_json::from_value::<SessionInfo>(value).unwrap(), info);
    }

    #[test]
    fn session_info_mode_is_optional() {
        let info: SessionInfo = serde_json::from_value(serde_json::json!({
            "id": "s", "backend": "fake", "cwd": "/", "state": "idle", "created_at_ms": 0, "last_seq": 0
        }))
        .unwrap();
        assert_eq!(info.mode, None);
        let with = SessionInfo {
            mode: Some("plan".into()),
            ..info
        };
        assert_eq!(serde_json::to_value(&with).unwrap()["mode"], "plan");
    }

    #[test]
    fn m5_method_and_capability_names() {
        assert_eq!(method::COMMAND_COMPLETE, "command.complete");
        assert_eq!(method::COMMAND_CHANGED, "command.changed");
        assert_eq!(method::PLUGIN_APPROVE, "plugin.approve");
        assert_eq!(method::PLUGIN_APPROVAL_NEEDED, "plugin.approval_needed");
        assert_eq!(
            (method::CONFIG_LIST, method::CONFIG_GET, method::CONFIG_SET),
            ("config.list", "config.get", "config.set")
        );
        assert_eq!(
            (
                capability::COMPLETION,
                capability::PLUGIN_APPROVALS,
                capability::CONFIG
            ),
            ("completion", "plugin_approvals", "config")
        );
        assert_eq!(capability::BRIDGE_TOKEN, "bridge_token");
    }

    #[test]
    fn session_info_labels_are_optional_on_the_wire() {
        // What an M5 server sends: no labels.
        let old = r#"{"id":"s1","backend":"fake","cwd":"/w","state":"idle","created_at_ms":1,"last_seq":0}"#;
        let info: SessionInfo = serde_json::from_str(old).unwrap();
        assert!(info.labels.is_empty());
        assert!(serde_json::to_value(&info).unwrap().get("labels").is_none());
        let mut labelled = info.clone();
        labelled.labels.insert("role".into(), "reviewer".into());
        let json = serde_json::to_value(&labelled).unwrap();
        assert_eq!(json["labels"], serde_json::json!({ "role": "reviewer" }));
        assert_eq!(
            serde_json::from_value::<SessionInfo>(json).unwrap(),
            labelled
        );
    }

    #[test]
    fn label_keys_and_values() {
        let long_key = "k".repeat(32);
        for good in [
            "role",
            "workflow",
            "a",
            "team.x",
            "a-b_c9",
            long_key.as_str(),
        ] {
            assert!(is_label_key(good), "{good}");
        }
        let too_long = "k".repeat(33);
        for bad in ["", "Role", "9a", "a b", "a/b", "é", too_long.as_str()] {
            assert!(!is_label_key(bad), "{bad}");
        }
        assert!(is_label_value("reviewer"));
        assert!(is_label_value(&"v".repeat(LABEL_VALUE_CHARS)));
        assert!(is_label_value("review-loop:3"));
        assert!(!is_label_value(""));
        assert!(!is_label_value(&"v".repeat(LABEL_VALUE_CHARS + 1)));
        assert!(!is_label_value("a\nb"));
        assert!(!is_label_value("a\u{7f}"));
    }

    fn bare_info() -> SessionInfo {
        SessionInfo {
            id: "a1".into(),
            backend: "fake".into(),
            cwd: PathBuf::from("w"),
            state: SessionState::Idle,
            created_at_ms: 1,
            last_seq: 2,
            queued: 0,
            pending_approvals: 0,
            model: None,
            mode: None,
            labels: BTreeMap::new(),
            suspended: false,
            resumable: false,
            creator: Origin::User,
            mode_origin: Origin::User,
        }
    }

    #[test]
    fn v1_session_info_fields_are_absent_by_default() {
        let wire = serde_json::to_value(bare_info()).unwrap();
        for key in ["suspended", "resumable", "creator", "mode_origin"] {
            assert!(wire.get(key).is_none(), "{key}");
        }
        // An M9 server's info reads with the defaults.
        let back: SessionInfo = serde_json::from_value(wire).unwrap();
        assert_eq!(back, bare_info());
    }

    #[test]
    fn v1_session_info_fields_round_trip() {
        let info = SessionInfo {
            suspended: true,
            resumable: true,
            creator: Origin::Plugin("dispatch".into()),
            mode_origin: Origin::Session("b2".into()),
            ..bare_info()
        };
        let wire = serde_json::to_value(&info).unwrap();
        assert_eq!(wire["suspended"], true);
        assert_eq!(
            wire["creator"],
            serde_json::json!({"by": "plugin", "name": "dispatch"})
        );
        assert_eq!(
            wire["mode_origin"],
            serde_json::json!({"by": "session", "name": "b2"})
        );
        assert_eq!(serde_json::from_value::<SessionInfo>(wire).unwrap(), info);
        assert_eq!(
            serde_json::to_value(Origin::User).unwrap(),
            serde_json::json!({"by": "user"})
        );
    }

    #[test]
    fn shutdown_params_default_to_suspending() {
        let old: ServerShutdownParams = serde_json::from_str("{}").unwrap();
        assert!(!old.close_sessions);
        assert_eq!(serde_json::to_string(&old).unwrap(), "{}");
        let close = ServerShutdownParams {
            close_sessions: true,
        };
        assert_eq!(
            serde_json::to_string(&close).unwrap(),
            r#"{"close_sessions":true}"#
        );
    }
}
