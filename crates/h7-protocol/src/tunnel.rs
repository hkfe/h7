//! AgentTunnel wire types: the envelope every message between sessions,
//! plugins and the user travels in, and the limits on it.
//!
//! Addresses are strings: `session:<id>`, `@<role>`, `plugin:<name>`,
//! `box:<scope>/<mailbox>/<to>` and `user`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The most bytes of UTF-8 an envelope's `body` holds.
pub const BODY_BYTES: usize = 32 * 1024;
/// The most bytes an envelope's `data`, serialised as JSON, holds.
pub const DATA_BYTES: usize = 16 * 1024;
/// The most characters in an envelope's `subject`.
pub const SUBJECT_CHARS: usize = 120;
/// The highest hop a delivery that starts a turn may carry. No plugin and no
/// config can lift it.
pub const MAX_HOPS: u32 = 4;
/// The most messages one inbox keeps.
pub const INBOX_MESSAGES: usize = 200;

/// The address of the human.
pub const USER: &str = "user";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    /// `msg_` + 16 lowercase hex from the OS RNG. Unique per H7 home.
    pub id: String,
    pub from: String,
    pub to: String,
    pub kind: MessageKind,
    /// The envelope this one answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    /// The conversation thread: the id of the first envelope of the chain;
    /// a reply inherits the correlation of what it answers.
    pub correlation: String,
    pub hop: u32,
    /// One line, at most `SUBJECT_CHARS` characters, no control characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// At most `BODY_BYTES` of UTF-8.
    pub body: String,
    /// Structured payload, at most `DATA_BYTES` of JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    /// A reply H7 made from the turn's final text because the agent did not
    /// call `h7_reply`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto: bool,
    pub sent_at_ms: u64,
}

/// The `Unknown` fallbacks of the enums here are lossy on write: a name from a
/// newer build reads as `Unknown` and is written back as `"unknown"`. Only a
/// downgrade that rewrites an inbox or snapshot meets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    /// Fire and forget.
    Tell,
    /// The sender waits for a `Reply`.
    Ask,
    Reply,
    /// From H7 itself: a target went idle, a message was refused, an ask expired.
    System,
    #[serde(other)]
    Unknown,
}

/// How a message reached its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Via {
    /// Started a turn of its own (alone or batched with others).
    Turn,
    /// Prepended to the next turn as context (a user message went first).
    Context,
    /// Stored in the inbox only.
    Inbox,
    /// Returned as the result of the target's waiting `h7_ask` tool call.
    ToolResult,
    /// Waiting for the user's approval in the target.
    Held,
    #[serde(other)]
    Unknown,
}

/// Which side of a message a `Tunnel` event is recorded on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Recorded in the target's log, when delivered.
    In,
    /// Recorded in the sender's log, when accepted.
    Out,
}

/// What became of a message (`TunnelStatus.status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunnelStatusKind {
    /// Accepted, not delivered yet.
    Sent,
    /// It reached the target's turn or inbox.
    Delivered,
    /// `h7_inbox` or a plugin read it.
    Read,
    /// A reply went back.
    Answered,
    /// Waiting for the user's approval.
    Held,
    /// Refused (`detail` says why).
    Refused,
    Expired,
    #[serde(other)]
    Unknown,
}

/// Which incoming turn messages a session takes (`tunnel.policy`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcceptPolicy {
    #[default]
    Open,
    /// Every incoming turn message waits for a user approval.
    Ask,
    /// Refuses all but replies to the session's own asks.
    Closed,
}

/// An inbox message with its flags (`tunnel.inbox` results, snapshots).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredEnvelope {
    pub envelope: Envelope,
    #[serde(default)]
    pub read: bool,
    #[serde(default)]
    pub answered: bool,
}

/// A tunnel message moved: the `tunnel.activity` notification, sent to every
/// window with the `tunnel` capability, so it can badge sessions it does not
/// follow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TunnelActivity {
    pub id: String,
    pub from: String,
    pub to: String,
    pub kind: MessageKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<Via>,
    pub status: TunnelStatusKind,
}

/// `tunnel.send`: a message from the user (`from` is always `user`, hop 0).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TunnelSendParams {
    /// A session id, `session:<id>`, `@<role>`, `plugin:<name>` or `box:<path>`.
    pub to: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// `turn` (the default) or `inbox`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
}

/// What `tunnel.send` returns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TunnelSendResult {
    pub id: String,
    pub correlation: String,
    pub via: Via,
}

/// `tunnel.inbox`: the inbox of an address, oldest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TunnelInboxParams {
    pub address: String,
    #[serde(default)]
    pub unread_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    /// Marks what is returned read (the default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark_read: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TunnelInboxResult {
    pub messages: Vec<StoredEnvelope>,
}

/// `tunnel.thread`: the recent envelopes of one correlation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TunnelThreadParams {
    pub correlation: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TunnelThreadResult {
    pub messages: Vec<Envelope>,
}

/// `tunnel.recent`: the latest envelopes across sessions, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TunnelRecentParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// One `tunnel.recent` entry: an envelope and where it stands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecentMessage {
    pub envelope: Envelope,
    pub status: TunnelStatusKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<Via>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TunnelRecentResult {
    pub messages: Vec<RecentMessage>,
}

/// `tunnel.policy`: reads a session's accept policy, setting it first when
/// `accept` is given.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TunnelPolicyParams {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept: Option<AcceptPolicy>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TunnelPolicyResult {
    pub accept: AcceptPolicy,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tunnel_method_params_take_their_defaults() {
        let send: TunnelSendParams =
            serde_json::from_value(json!({"to": "@reviewer", "body": "hi"})).unwrap();
        assert_eq!(
            (send.deliver, send.subject, send.reply_to),
            (None, None, None)
        );
        let inbox: TunnelInboxParams =
            serde_json::from_value(json!({"address": "plugin:dispatch"})).unwrap();
        assert!(!inbox.unread_only && inbox.limit.is_none() && inbox.mark_read.is_none());
        let policy: TunnelPolicyParams =
            serde_json::from_value(json!({"session_id": "a1", "accept": "ask"})).unwrap();
        assert_eq!(policy.accept, Some(AcceptPolicy::Ask));
        assert_eq!(
            serde_json::to_value(TunnelPolicyResult {
                accept: AcceptPolicy::Closed
            })
            .unwrap(),
            json!({"accept": "closed"})
        );
    }

    pub(crate) fn sample_envelope() -> Envelope {
        Envelope {
            id: "msg_9f2c4e1a7b3d5e60".into(),
            from: "session:3f2a".into(),
            to: "session:a1b2".into(),
            kind: MessageKind::Ask,
            reply_to: None,
            correlation: "msg_9f2c4e1a7b3d5e60".into(),
            hop: 1,
            subject: Some("review verdict".into()),
            body: "APPROVE".into(),
            data: None,
            auto: false,
            sent_at_ms: 1_765_600_000_000,
        }
    }

    #[test]
    fn an_envelope_leaves_out_its_empty_fields() {
        let mut envelope = sample_envelope();
        envelope.subject = None;
        assert_eq!(
            serde_json::to_value(&envelope).unwrap(),
            json!({"id": "msg_9f2c4e1a7b3d5e60", "from": "session:3f2a", "to": "session:a1b2",
                "kind": "ask", "correlation": "msg_9f2c4e1a7b3d5e60", "hop": 1, "body": "APPROVE",
                "sent_at_ms": 1_765_600_000_000u64})
        );
    }

    #[test]
    fn an_envelope_round_trips() {
        let mut envelope = sample_envelope();
        envelope.kind = MessageKind::Reply;
        envelope.reply_to = Some("msg_1".into());
        envelope.data = Some(json!({"error": true}));
        envelope.auto = true;
        let text = serde_json::to_string(&envelope).unwrap();
        assert!(text.contains(r#""auto":true"#));
        assert_eq!(serde_json::from_str::<Envelope>(&text).unwrap(), envelope);
    }

    #[test]
    fn names_from_a_newer_server_read_as_unknown() {
        assert_eq!(
            serde_json::from_value::<MessageKind>(json!("broadcast")).unwrap(),
            MessageKind::Unknown
        );
        assert_eq!(
            serde_json::from_value::<Via>(json!("pigeon")).unwrap(),
            Via::Unknown
        );
        assert_eq!(
            serde_json::from_value::<TunnelStatusKind>(json!("lost")).unwrap(),
            TunnelStatusKind::Unknown
        );
    }

    #[test]
    fn enums_are_snake_case() {
        assert_eq!(
            serde_json::to_value(Via::ToolResult).unwrap(),
            json!("tool_result")
        );
        assert_eq!(serde_json::to_value(Direction::Out).unwrap(), json!("out"));
        assert_eq!(
            serde_json::to_value(AcceptPolicy::default()).unwrap(),
            json!("open")
        );
        assert_eq!(
            serde_json::to_value(TunnelStatusKind::Refused).unwrap(),
            json!("refused")
        );
    }

    #[test]
    fn a_stored_envelope_defaults_its_flags() {
        let wire = json!({"envelope": serde_json::to_value(sample_envelope()).unwrap()});
        let stored: StoredEnvelope = serde_json::from_value(wire).unwrap();
        assert!(!stored.read && !stored.answered);
    }
}
