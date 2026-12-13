//! Events emitted by agent backends and the session state machine.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::tunnel::{Direction, Envelope, TunnelStatusKind, Via};
use crate::ui::Block;

/// Claude Code's tool that asks the user questions. Its `ApprovalRequested`
/// is a question, not a risky action: a client with the `questions`
/// capability answers it with `session.answer`. Input:
/// `{"questions":[{"question","header","multiSelect","options":[{"label","description"}]}]}`.
pub const QUESTION_TOOL: &str = "AskUserQuestion";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    SessionStarted {
        backend: String,
        model: Option<String>,
        backend_session_id: Option<String>,
    },
    UserMessage {
        text: String,
        /// The turn this message starts; absent from servers without turns.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<u64>,
    },
    AssistantText {
        text: String,
        partial: bool,
    },
    ToolCall {
        id: String,
        /// The agent's own name for the tool.
        name: String,
        /// What the tool does, in H7's terms; `Other` in events written
        /// before kinds existed.
        #[serde(default)]
        kind: ToolKind,
        input: Value,
    },
    ToolResult {
        id: String,
        output: Value,
        is_error: bool,
    },
    ApprovalRequested {
        id: String,
        /// The agent's own name for the tool.
        tool: String,
        /// What the tool does, in H7's terms; `Other` in events written
        /// before kinds existed.
        #[serde(default)]
        kind: ToolKind,
        input: Value,
    },
    ApprovalResolved {
        id: String,
        approved: bool,
    },
    Usage {
        input_tokens: u64,
        output_tokens: u64,
        cost_usd: Option<f64>,
        /// How full the context is after the turn: the tokens of the last
        /// model call (its input, cached input and output). `None`: the
        /// backend did not say. Capability `context_usage`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_tokens: Option<u64>,
        /// The model's context window in tokens; `None`: unknown.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_window: Option<u64>,
    },
    TurnCompleted {
        is_error: bool,
        result: Option<String>,
        /// The turn this ends; absent for a turn the server did not start
        /// (and from servers without turns).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<u64>,
    },
    BackendError {
        message: String,
    },
    SessionExited {
        code: Option<i32>,
    },
    Raw {
        backend: String,
        data: Value,
    },
    /// A message from H7 or a plugin rather than from the agent.
    Notice {
        level: NoticeLevel,
        text: String,
    },
    /// Context a plugin (or H7) attached; recorded right before the user message it was prepended to.
    Context {
        text: String,
        from: String,
    },
    /// A message delivered from one session to another. Recorded in both logs.
    Relay {
        from: String,
        to: String,
        hop: u32,
        text: String,
    },
    /// A plugin's own event, recorded by the server with the view its formatter made; never passed through plugins.
    Custom {
        plugin: String,
        name: String,
        data: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<Block>,
    },
    /// The backend's own word on the session's permission mode, when it
    /// differs from what H7 last recorded: it refused a switch, or the
    /// agent changed mode itself (Claude Code leaving plan mode). The server
    /// takes it as the session's mode. Never passes through plugins.
    ModeChanged {
        mode: String,
    },
    /// Reasoning ("thinking") text. `partial: true` only on the live channel
    /// (a delta to append); the recorded event is the whole block, `partial: false`.
    Reasoning {
        /// Groups the deltas of one block; backend-made (Claude:
        /// `<message id>:<index>`, Codex: the item id).
        id: String,
        text: String,
        partial: bool,
        /// A summary the backend wrote of its reasoning (Codex), not the reasoning itself.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        summary: bool,
    },
    /// Output of a running tool, live channel only: append `chunk` to call
    /// `id`'s output. Never recorded.
    ToolProgress {
        id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        chunk: String,
        #[serde(default)]
        stream: OutputStream,
        /// Time since the call started, when the backend reports it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        elapsed_ms: Option<u64>,
    },
    /// An AgentTunnel message, recorded in the sender's log (`dir: out`, when
    /// accepted) and in the target session's log (`dir: in`, when delivered).
    Tunnel {
        dir: Direction,
        via: Via,
        /// Boxed: an envelope is far larger than any other event.
        envelope: Box<Envelope>,
    },
    /// What became of a tunnel message, recorded in the sender's log.
    TunnelStatus {
        id: String,
        status: TunnelStatusKind,
        #[serde(default)]
        detail: Option<String>,
    },
    /// The session's backend process is gone while the session lives on
    /// (`reason`: `server_stop`, `crash`). Recorded by the server.
    SessionSuspended {
        reason: String,
    },
    /// A suspended session has a backend again. `fresh`: the agent could not
    /// pick its conversation up and started anew (a recap is attached).
    SessionResumed {
        backend_session_id: Option<String>,
        fresh: bool,
    },
    /// What a client reads for an event type it does not know, sent by a
    /// newer server; its fields are dropped. Clients show nothing for it and
    /// keep going. Only ever produced by deserialisation: a server must never
    /// emit it.
    #[serde(other)]
    Unknown,
}

/// Every event type, in variant order; the ones in `NOT_HOOKABLE` never pass through plugins.
pub const EVENT_TYPES: [&str; 23] = [
    "session_started",
    "user_message",
    "assistant_text",
    "tool_call",
    "tool_result",
    "approval_requested",
    "approval_resolved",
    "usage",
    "turn_completed",
    "backend_error",
    "session_exited",
    "raw",
    "notice",
    "context",
    "relay",
    "custom",
    "mode_changed",
    "reasoning",
    "tool_progress",
    "tunnel",
    "tunnel_status",
    "session_suspended",
    "session_resumed",
];

/// Event types recorded by the server itself, the backend's word on the
/// permission mode (`mode_changed`), or live-only (`tool_progress`): never
/// passed through plugins, refused by h7.on.
pub const NOT_HOOKABLE: [&str; 10] = [
    "notice",
    "context",
    "relay",
    "custom",
    "mode_changed",
    "tool_progress",
    "tunnel",
    "tunnel_status",
    "session_suspended",
    "session_resumed",
];

impl AgentEvent {
    /// The value of the event's `type` field on the wire; "unknown" for `Unknown`.
    pub fn type_name(&self) -> &'static str {
        match self {
            AgentEvent::SessionStarted { .. } => "session_started",
            AgentEvent::UserMessage { .. } => "user_message",
            AgentEvent::AssistantText { .. } => "assistant_text",
            AgentEvent::ToolCall { .. } => "tool_call",
            AgentEvent::ToolResult { .. } => "tool_result",
            AgentEvent::ApprovalRequested { .. } => "approval_requested",
            AgentEvent::ApprovalResolved { .. } => "approval_resolved",
            AgentEvent::Usage { .. } => "usage",
            AgentEvent::TurnCompleted { .. } => "turn_completed",
            AgentEvent::BackendError { .. } => "backend_error",
            AgentEvent::SessionExited { .. } => "session_exited",
            AgentEvent::Raw { .. } => "raw",
            AgentEvent::Notice { .. } => "notice",
            AgentEvent::Context { .. } => "context",
            AgentEvent::Relay { .. } => "relay",
            AgentEvent::Custom { .. } => "custom",
            AgentEvent::ModeChanged { .. } => "mode_changed",
            AgentEvent::Reasoning { .. } => "reasoning",
            AgentEvent::ToolProgress { .. } => "tool_progress",
            AgentEvent::Tunnel { .. } => "tunnel",
            AgentEvent::TunnelStatus { .. } => "tunnel_status",
            AgentEvent::SessionSuspended { .. } => "session_suspended",
            AgentEvent::SessionResumed { .. } => "session_resumed",
            AgentEvent::Unknown => "unknown",
        }
    }
}

/// What a tool does, whatever the agent calls it. Each backend maps its own
/// tool names to a kind, so that a rule such as "always allow reads" means
/// the same for every agent. A kind this build does not know (sent by a newer
/// server) reads as `Other`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Read,
    Edit,
    Shell,
    Search,
    Web,
    /// A tool a plugin added (spec §6.2, Milestone 4).
    Plugin,
    /// An AgentTunnel tool (`h7_send`, `h7_ask`, ...) or a held tunnel message.
    Tunnel,
    // `#[serde(other)]` must be on the last variant.
    #[default]
    #[serde(other)]
    Other,
}

impl ToolKind {
    /// The kind's name, as on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Edit => "edit",
            Self::Shell => "shell",
            Self::Search => "search",
            Self::Web => "web",
            Self::Plugin => "plugin",
            Self::Tunnel => "tunnel",
            Self::Other => "other",
        }
    }
}

/// Which output of a tool a `ToolProgress` chunk is. A stream this build does
/// not know reads as `Text`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputStream {
    Stdout,
    Stderr,
    // `#[serde(other)]` must be on the last variant.
    #[default]
    #[serde(other)]
    Text,
}

/// How much a `Notice` matters. A level this build does not know (sent by a
/// newer server) reads as `Info`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Error,
    Warn,
    // `#[serde(other)]` must be on the last variant.
    #[serde(other)]
    Info,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Starting,
    Running,
    Idle,
    Exited,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Span, StyleToken};
    use serde_json::json;

    #[test]
    fn type_name_matches_the_wire_type() {
        let samples = vec![
            AgentEvent::SessionStarted {
                backend: "b".into(),
                model: None,
                backend_session_id: None,
            },
            AgentEvent::UserMessage {
                text: "t".into(),
                turn: None,
            },
            AgentEvent::AssistantText {
                text: "t".into(),
                partial: false,
            },
            AgentEvent::ToolCall {
                id: "1".into(),
                name: "n".into(),
                kind: ToolKind::Read,
                input: json!({}),
            },
            AgentEvent::ToolResult {
                id: "1".into(),
                output: json!("o"),
                is_error: false,
            },
            AgentEvent::ApprovalRequested {
                id: "1".into(),
                tool: "n".into(),
                kind: ToolKind::Read,
                input: json!({}),
            },
            AgentEvent::ApprovalResolved {
                id: "1".into(),
                approved: true,
            },
            AgentEvent::Usage {
                input_tokens: 1,
                output_tokens: 1,
                cost_usd: None,
                context_tokens: None,
                context_window: None,
            },
            AgentEvent::TurnCompleted {
                is_error: false,
                result: None,
                turn: None,
            },
            AgentEvent::BackendError {
                message: "m".into(),
            },
            AgentEvent::SessionExited { code: None },
            AgentEvent::Raw {
                backend: "b".into(),
                data: json!(1),
            },
            AgentEvent::Notice {
                level: NoticeLevel::Info,
                text: "n".into(),
            },
            AgentEvent::Context {
                text: "c".into(),
                from: "h7".into(),
            },
            AgentEvent::Relay {
                from: "a".into(),
                to: "b".into(),
                hop: 1,
                text: "r".into(),
            },
            AgentEvent::Custom {
                plugin: "p".into(),
                name: "n".into(),
                data: json!({}),
                view: None,
            },
            AgentEvent::ModeChanged { mode: "m".into() },
            AgentEvent::Reasoning {
                id: "r".into(),
                text: "t".into(),
                partial: false,
                summary: false,
            },
            AgentEvent::ToolProgress {
                id: "1".into(),
                chunk: "c".into(),
                stream: OutputStream::Stdout,
                elapsed_ms: None,
            },
            AgentEvent::Tunnel {
                dir: Direction::Out,
                via: Via::Turn,
                envelope: Box::new(crate::tunnel::tests::sample_envelope()),
            },
            AgentEvent::TunnelStatus {
                id: "msg_1".into(),
                status: TunnelStatusKind::Delivered,
                detail: None,
            },
            AgentEvent::SessionSuspended {
                reason: "server_stop".into(),
            },
            AgentEvent::SessionResumed {
                backend_session_id: None,
                fresh: true,
            },
        ];
        let names: Vec<&str> = samples.iter().map(AgentEvent::type_name).collect();
        assert_eq!(names, EVENT_TYPES);
        for event in &samples {
            assert_eq!(
                serde_json::to_value(event).unwrap()["type"],
                event.type_name()
            );
        }
        assert_eq!(AgentEvent::Unknown.type_name(), "unknown");
    }

    #[test]
    fn every_variant_round_trips() {
        let events = vec![
            AgentEvent::SessionStarted {
                backend: "claude".into(),
                model: Some("m".into()),
                backend_session_id: None,
            },
            AgentEvent::UserMessage {
                text: "q".into(),
                turn: None,
            },
            AgentEvent::AssistantText {
                text: "a".into(),
                partial: true,
            },
            AgentEvent::ToolCall {
                id: "1".into(),
                name: "Bash".into(),
                kind: ToolKind::Shell,
                input: json!({"c": "ls"}),
            },
            AgentEvent::ToolResult {
                id: "1".into(),
                output: json!("out"),
                is_error: false,
            },
            AgentEvent::ApprovalRequested {
                id: "2".into(),
                tool: "Bash".into(),
                kind: ToolKind::Shell,
                input: json!({}),
            },
            AgentEvent::ApprovalResolved {
                id: "2".into(),
                approved: true,
            },
            AgentEvent::Usage {
                input_tokens: 1,
                output_tokens: 2,
                cost_usd: Some(0.5),
                context_tokens: None,
                context_window: None,
            },
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("done".into()),
                turn: Some(2),
            },
            AgentEvent::BackendError {
                message: "boom".into(),
            },
            AgentEvent::SessionExited { code: Some(0) },
            AgentEvent::Raw {
                backend: "claude".into(),
                data: json!({"x": [1]}),
            },
            AgentEvent::Notice {
                level: NoticeLevel::Warn,
                text: "plugin slow".into(),
            },
            AgentEvent::Context {
                text: "remember: tabs".into(),
                from: "memory".into(),
            },
            AgentEvent::Relay {
                from: "s1".into(),
                to: "s2".into(),
                hop: 1,
                text: "what is 2+2?".into(),
            },
            AgentEvent::Custom {
                plugin: "build".into(),
                name: "result".into(),
                data: json!({ "ok": true }),
                view: Some(Block {
                    lines: vec![Span::styled("build passed", StyleToken::Ok)],
                    diff: None,
                }),
            },
        ];
        for event in events {
            let text = serde_json::to_string(&event).unwrap();
            let back: AgentEvent = serde_json::from_str(&text).unwrap();
            assert_eq!(back, event);
        }
    }

    #[test]
    fn an_unknown_event_type_is_read_as_unknown() {
        let newer = json!({"type": "plan_updated", "steps": ["a", "b"], "n": 2});
        let event: AgentEvent = serde_json::from_value(newer).unwrap();
        assert_eq!(event, AgentEvent::Unknown);
        let bare: AgentEvent = serde_json::from_str(r#"{"type":"thinking"}"#).unwrap();
        assert_eq!(bare, AgentEvent::Unknown);
    }

    /// The fallback changes nothing for the known types: their wire shape is
    /// pinned here, field for field.
    #[test]
    fn known_variants_keep_their_wire_shape() {
        let cases = [
            (
                AgentEvent::SessionStarted {
                    backend: "claude".into(),
                    model: None,
                    backend_session_id: Some("b".into()),
                },
                json!({"type": "session_started", "backend": "claude", "model": null, "backend_session_id": "b"}),
            ),
            (
                AgentEvent::UserMessage {
                    text: "q".into(),
                    turn: None,
                },
                json!({"type": "user_message", "text": "q"}),
            ),
            (
                AgentEvent::TurnCompleted {
                    is_error: false,
                    result: None,
                    turn: None,
                },
                json!({"type": "turn_completed", "is_error": false, "result": null}),
            ),
            (
                AgentEvent::SessionExited { code: Some(0) },
                json!({"type": "session_exited", "code": 0}),
            ),
            (
                AgentEvent::Raw {
                    backend: "claude".into(),
                    data: json!({"x": 1}),
                },
                json!({"type": "raw", "backend": "claude", "data": {"x": 1}}),
            ),
        ];
        for (event, wire) in cases {
            assert_eq!(serde_json::to_value(&event).unwrap(), wire);
            assert_eq!(serde_json::from_value::<AgentEvent>(wire).unwrap(), event);
        }
        // A known type with a malformed body is still an error, not `Unknown`.
        assert!(serde_json::from_value::<AgentEvent>(json!({"type": "user_message"})).is_err());
    }

    /// Without a turn, the two events are byte-for-byte what Milestone 1 sent.
    #[test]
    fn turnless_events_keep_their_milestone_1_bytes() {
        let user = AgentEvent::UserMessage {
            text: "q".into(),
            turn: None,
        };
        assert_eq!(
            serde_json::to_string(&user).unwrap(),
            r#"{"type":"user_message","text":"q"}"#
        );
        let done = AgentEvent::TurnCompleted {
            is_error: false,
            result: Some("r".into()),
            turn: None,
        };
        assert_eq!(
            serde_json::to_string(&done).unwrap(),
            r#"{"type":"turn_completed","is_error":false,"result":"r"}"#
        );
    }

    #[test]
    fn events_with_a_turn_carry_it() {
        let user = AgentEvent::UserMessage {
            text: "q".into(),
            turn: Some(3),
        };
        assert_eq!(
            serde_json::to_string(&user).unwrap(),
            r#"{"type":"user_message","text":"q","turn":3}"#
        );
        let done = AgentEvent::TurnCompleted {
            is_error: true,
            result: None,
            turn: Some(3),
        };
        assert_eq!(
            serde_json::to_string(&done).unwrap(),
            r#"{"type":"turn_completed","is_error":true,"result":null,"turn":3}"#
        );
        for event in [user, done] {
            let text = serde_json::to_string(&event).unwrap();
            assert_eq!(serde_json::from_str::<AgentEvent>(&text).unwrap(), event);
        }
    }

    #[test]
    fn milestone_1_events_without_a_turn_still_parse() {
        let user: AgentEvent =
            serde_json::from_str(r#"{"type":"user_message","text":"q"}"#).unwrap();
        assert_eq!(
            user,
            AgentEvent::UserMessage {
                text: "q".into(),
                turn: None
            }
        );
        let done: AgentEvent =
            serde_json::from_str(r#"{"type":"turn_completed","is_error":false,"result":null}"#)
                .unwrap();
        assert_eq!(
            done,
            AgentEvent::TurnCompleted {
                is_error: false,
                result: None,
                turn: None
            }
        );
    }

    #[test]
    fn assistant_text_exact_json() {
        let event = AgentEvent::AssistantText {
            text: "hi".into(),
            partial: false,
        };
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"type":"assistant_text","text":"hi","partial":false}"#
        );
    }

    #[test]
    fn session_state_is_snake_case() {
        assert_eq!(
            serde_json::to_string(&SessionState::Idle).unwrap(),
            r#""idle""#
        );
    }

    #[test]
    fn tool_events_carry_their_kind_on_the_wire() {
        let call = AgentEvent::ToolCall {
            id: "1".into(),
            name: "Bash".into(),
            kind: ToolKind::Shell,
            input: json!({"command": "ls"}),
        };
        assert_eq!(
            serde_json::to_value(&call).unwrap(),
            json!({"type": "tool_call", "id": "1", "name": "Bash", "kind": "shell", "input": {"command": "ls"}})
        );
        let asked = AgentEvent::ApprovalRequested {
            id: "a1".into(),
            tool: "Write".into(),
            kind: ToolKind::Edit,
            input: json!({}),
        };
        assert_eq!(
            serde_json::to_value(&asked).unwrap(),
            json!({"type": "approval_requested", "id": "a1", "tool": "Write", "kind": "edit", "input": {}})
        );
    }

    #[test]
    fn every_kind_is_named_as_on_the_wire() {
        use ToolKind::*;
        for kind in [Read, Edit, Shell, Search, Web, Plugin, Tunnel, Other] {
            assert_eq!(serde_json::to_value(kind).unwrap(), json!(kind.as_str()));
        }
        assert_eq!(ToolKind::default(), ToolKind::Other);
    }

    /// A kind added by a newer server must not make the whole event unreadable.
    #[test]
    fn a_kind_from_a_newer_server_reads_as_other() {
        let newer = json!({"type": "tool_call", "id": "1", "name": "Task", "kind": "delegate", "input": null});
        let event: AgentEvent = serde_json::from_value(newer).unwrap();
        assert!(
            matches!(
                event,
                AgentEvent::ToolCall {
                    kind: ToolKind::Other,
                    ..
                }
            ),
            "{event:?}"
        );
    }

    /// Session log lines (and events from a milestone 2 server) written
    /// before kinds existed still read, with every kind `Other`.
    #[test]
    fn pre_m3_log_lines_still_read() {
        #[derive(Deserialize)]
        struct LogLine {
            seq: u64,
            event: AgentEvent,
        }
        let lines = [
            r#"{"seq":4,"event":{"type":"tool_call","id":"toolu_1","name":"Read","input":{"file_path":"note.txt"}}}"#,
            r#"{"seq":5,"event":{"type":"approval_requested","id":"a1","tool":"shell","input":{"command":"echo hi"}}}"#,
        ];
        let read: Vec<LogLine> = lines
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(read[0].seq, 4);
        assert_eq!(
            read[0].event,
            AgentEvent::ToolCall {
                id: "toolu_1".into(),
                name: "Read".into(),
                kind: ToolKind::Other,
                input: json!({"file_path": "note.txt"}),
            }
        );
        assert_eq!(read[1].seq, 5);
        assert_eq!(
            read[1].event,
            AgentEvent::ApprovalRequested {
                id: "a1".into(),
                tool: "shell".into(),
                kind: ToolKind::Other,
                input: json!({"command": "echo hi"}),
            }
        );
    }

    #[test]
    fn a_notice_has_a_level_and_a_text() {
        let notice = AgentEvent::Notice {
            level: NoticeLevel::Warn,
            text: "plugin slow".into(),
        };
        assert_eq!(
            serde_json::to_string(&notice).unwrap(),
            r#"{"type":"notice","level":"warn","text":"plugin slow"}"#
        );
        for (level, name) in [
            (NoticeLevel::Info, "info"),
            (NoticeLevel::Warn, "warn"),
            (NoticeLevel::Error, "error"),
        ] {
            assert_eq!(serde_json::to_value(level).unwrap(), json!(name));
        }
        // A level added by a newer server reads as info.
        let newer: AgentEvent =
            serde_json::from_str(r#"{"type":"notice","level":"debug","text":"t"}"#).unwrap();
        assert_eq!(
            newer,
            AgentEvent::Notice {
                level: NoticeLevel::Info,
                text: "t".into(),
            }
        );
    }

    #[test]
    fn context_and_relay_on_the_wire() {
        let context = AgentEvent::Context {
            text: "t".into(),
            from: "h7".into(),
        };
        assert_eq!(
            serde_json::to_value(&context).unwrap(),
            json!({"type": "context", "text": "t", "from": "h7"})
        );
        let relay = AgentEvent::Relay {
            from: "a".into(),
            to: "b".into(),
            hop: 2,
            text: "x".into(),
        };
        assert_eq!(
            serde_json::to_value(&relay).unwrap(),
            json!({"type": "relay", "from": "a", "to": "b", "hop": 2, "text": "x"})
        );
    }

    #[test]
    fn mode_changed_on_the_wire() {
        let event = AgentEvent::ModeChanged {
            mode: "auto".into(),
        };
        let wire = json!({"type": "mode_changed", "mode": "auto"});
        assert_eq!(serde_json::to_value(&event).unwrap(), wire);
        assert_eq!(serde_json::from_value::<AgentEvent>(wire).unwrap(), event);
    }

    #[test]
    fn every_variant_has_its_type_name_in_event_types() {
        let names: Vec<&str> = [
            AgentEvent::Context {
                text: String::new(),
                from: String::new(),
            },
            AgentEvent::Relay {
                from: String::new(),
                to: String::new(),
                hop: 0,
                text: String::new(),
            },
            AgentEvent::Custom {
                plugin: String::new(),
                name: String::new(),
                data: Value::Null,
                view: None,
            },
            AgentEvent::ModeChanged {
                mode: String::new(),
            },
        ]
        .iter()
        .map(AgentEvent::type_name)
        .collect();
        assert_eq!(names, ["context", "relay", "custom", "mode_changed"]);
        assert_eq!(
            &EVENT_TYPES[13..17],
            ["context", "relay", "custom", "mode_changed"]
        );
        for name in NOT_HOOKABLE {
            assert!(EVENT_TYPES.contains(&name), "{name}");
        }
    }

    #[test]
    fn a_custom_event_round_trips_and_is_unknown_to_nobody() {
        let event = AgentEvent::Custom {
            plugin: "build".into(),
            name: "result".into(),
            data: json!({ "ok": true }),
            view: Some(Block {
                lines: vec![Span::styled("build passed", StyleToken::Ok)],
                diff: None,
            }),
        };
        let wire = serde_json::to_value(&event).unwrap();
        assert_eq!(wire["type"], "custom");
        assert_eq!(serde_json::from_value::<AgentEvent>(wire).unwrap(), event);
        assert_eq!(event.type_name(), "custom");
        assert!(EVENT_TYPES.contains(&"custom"));
        // No view: the field is left out.
        let bare = AgentEvent::Custom {
            plugin: "b".into(),
            name: "n".into(),
            data: json!(null),
            view: None,
        };
        assert!(serde_json::to_value(&bare).unwrap().get("view").is_none());
        // Recorded by the server itself: never passed through plugins.
        assert!(NOT_HOOKABLE.contains(&"custom"));
    }

    /// An M4 client reads the new variants as `Unknown` and keeps going.
    #[test]
    fn older_readers_skip_the_new_variants() {
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum M4Event {
            #[allow(dead_code)]
            Notice { text: String },
            #[serde(other)]
            Unknown,
        }
        let line = serde_json::to_string(&AgentEvent::Relay {
            from: "a".into(),
            to: "b".into(),
            hop: 1,
            text: "x".into(),
        })
        .unwrap();
        assert!(matches!(
            serde_json::from_str::<M4Event>(&line).unwrap(),
            M4Event::Unknown
        ));
    }

    #[test]
    fn v1_events_on_the_wire() {
        let cases = [
            (
                AgentEvent::Reasoning {
                    id: "m1:0".into(),
                    text: "hmm".into(),
                    partial: true,
                    summary: false,
                },
                json!({"type": "reasoning", "id": "m1:0", "text": "hmm", "partial": true}),
            ),
            (
                AgentEvent::Reasoning {
                    id: "r".into(),
                    text: "s".into(),
                    partial: false,
                    summary: true,
                },
                json!({"type": "reasoning", "id": "r", "text": "s", "partial": false, "summary": true}),
            ),
            (
                AgentEvent::ToolProgress {
                    id: "t".into(),
                    chunk: String::new(),
                    stream: OutputStream::Text,
                    elapsed_ms: Some(1500),
                },
                json!({"type": "tool_progress", "id": "t", "stream": "text", "elapsed_ms": 1500}),
            ),
            (
                AgentEvent::TunnelStatus {
                    id: "msg_1".into(),
                    status: TunnelStatusKind::Answered,
                    detail: None,
                },
                json!({"type": "tunnel_status", "id": "msg_1", "status": "answered", "detail": null}),
            ),
            (
                AgentEvent::SessionSuspended {
                    reason: "crash".into(),
                },
                json!({"type": "session_suspended", "reason": "crash"}),
            ),
            (
                AgentEvent::SessionResumed {
                    backend_session_id: Some("b".into()),
                    fresh: false,
                },
                json!({"type": "session_resumed", "backend_session_id": "b", "fresh": false}),
            ),
        ];
        for (event, wire) in cases {
            assert_eq!(serde_json::to_value(&event).unwrap(), wire);
            assert_eq!(serde_json::from_value::<AgentEvent>(wire).unwrap(), event);
        }
        let tunnel = AgentEvent::Tunnel {
            dir: Direction::In,
            via: Via::Context,
            envelope: Box::new(crate::tunnel::tests::sample_envelope()),
        };
        let wire = serde_json::to_value(&tunnel).unwrap();
        assert_eq!(wire["type"], "tunnel");
        assert_eq!(wire["dir"], "in");
        assert_eq!(wire["via"], "context");
        assert_eq!(serde_json::from_value::<AgentEvent>(wire).unwrap(), tunnel);
        // A stream from a newer server reads as text; a missing one too.
        let newer: AgentEvent =
            serde_json::from_value(json!({"type": "tool_progress", "id": "t", "stream": "pty"}))
                .unwrap();
        assert!(matches!(
            newer,
            AgentEvent::ToolProgress {
                stream: OutputStream::Text,
                ..
            }
        ));
    }

    #[test]
    fn v1_hookability() {
        assert!(!NOT_HOOKABLE.contains(&"reasoning"));
        for name in [
            "tool_progress",
            "tunnel",
            "tunnel_status",
            "session_suspended",
            "session_resumed",
        ] {
            assert!(NOT_HOOKABLE.contains(&name), "{name}");
        }
    }

    /// An M9 client reads the v1 events as `Unknown` and `ToolKind::Tunnel` as `other`.
    #[test]
    fn an_m9_client_skips_the_v1_events() {
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum M9Event {
            #[allow(dead_code)]
            ModeChanged { mode: String },
            #[serde(other)]
            Unknown,
        }
        for event in [
            AgentEvent::SessionSuspended {
                reason: "server_stop".into(),
            },
            AgentEvent::SessionResumed {
                backend_session_id: None,
                fresh: true,
            },
            AgentEvent::Tunnel {
                dir: Direction::Out,
                via: Via::Turn,
                envelope: Box::new(crate::tunnel::tests::sample_envelope()),
            },
        ] {
            let line = serde_json::to_string(&event).unwrap();
            assert!(matches!(
                serde_json::from_str::<M9Event>(&line).unwrap(),
                M9Event::Unknown
            ));
        }
        #[derive(Deserialize, PartialEq, Debug)]
        #[serde(rename_all = "snake_case")]
        enum M9Kind {
            Plugin,
            #[serde(other)]
            Other,
        }
        let kind = serde_json::to_string(&ToolKind::Tunnel).unwrap();
        assert_eq!(
            serde_json::from_str::<M9Kind>(&kind).unwrap(),
            M9Kind::Other
        );
    }
}
