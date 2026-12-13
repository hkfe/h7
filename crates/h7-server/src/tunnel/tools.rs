//! The agent tools of AgentTunnel, served by the bridge to every session
//! whose backend takes extra tools, whether or not a plugin is loaded:
//! `h7_sessions`, `h7_send`, `h7_ask`, `h7_reply`, `h7_wait` and `h7_inbox`.
//! The names `h7_*` are reserved: no plugin tool may take one.
//!
//! A result is JSON text; a failure is an error result whose text is
//! `{"error": "<code>", "message": "..."}` (codes: `not_found`, `exited`,
//! `limit`, `timeout`, `refused`, `deadlock`, `expired`, `invalid_argument`).

use std::time::Duration;

use h7_protocol::plugin::{ToolCallResult, ToolInfo};
use h7_protocol::tunnel::{Envelope, MessageKind};
use serde_json::{Map, Value, json};

use super::{ASK_DEFAULT, Deliver, OnDone, Outgoing, Tunnel, TunnelError};
use crate::session::WaitFor;

pub const SESSIONS: &str = "h7_sessions";
/// The label a plugin puts on a session it starts on behalf of another session (for a command
/// run there): that session's id. `h7_sessions` lists such a session to its origin even when
/// it runs in another project.
pub const ORIGIN_LABEL: &str = "origin";
pub const SEND: &str = "h7_send";
pub const ASK: &str = "h7_ask";
pub const REPLY: &str = "h7_reply";
pub const WAIT: &str = "h7_wait";
pub const INBOX: &str = "h7_inbox";

/// The default and the longest wait of `h7_wait`.
const WAIT_DEFAULT: Duration = Duration::from_secs(300);

/// True for a name in H7's reserved `h7_*` space.
pub fn is_builtin(name: &str) -> bool {
    name.starts_with("h7_")
}

/// What a tool does, for `[tunnel] auto_approve` (`read`, `send`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// `h7_sessions`, `h7_inbox`, `h7_wait`: they reveal other sessions.
    Read,
    /// `h7_send`, `h7_ask`, `h7_reply`.
    Send,
}

impl Class {
    pub fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Send => "send",
        }
    }
}

/// The class of built-in `name` (an agent CLI's name for it too, like
/// `mcp__h7__h7_send` or `h7.h7_send`).
pub fn class(name: &str) -> Option<Class> {
    let (_, bare) = name.rsplit_once("h7_")?;
    match bare {
        "sessions" | "inbox" | "wait" => Some(Class::Read),
        "send" | "ask" | "reply" => Some(Class::Send),
        _ => None,
    }
}

/// The instruction each session starts with (at most 600 characters).
pub fn instructions(session_id: &str, role: Option<&str>) -> String {
    let role = role.map(|r| format!(" (role: {r})")).unwrap_or_default();
    format!(
        "You are running inside H7 as session {session_id}{role}. Other sessions and plugins may \
         send you messages, shown as \"[h7 message ...]\". When a message is an ask, answer it \
         with the h7_reply tool. Use h7_sessions to see the other sessions, h7_send/h7_ask to \
         talk to them, h7_inbox to read stored messages."
    )
}

fn tool(name: &str, description: &str, schema: Value) -> ToolInfo {
    ToolInfo {
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema: schema,
    }
}

/// The six built-ins, in the order agents see them.
pub fn builtin_tools() -> Vec<ToolInfo> {
    let address = "A session id, session:<id>, @<role> (the one session with that role in your \
                   project), plugin:<name> or user";
    vec![
        tool(
            SESSIONS,
            "List the H7 sessions (id, role, state, title, what each waits on). By default: \
             the sessions of your project, plus the sessions started on your behalf elsewhere \
             (a plugin's fixer or reviewer for a command run in your session: label origin = \
             your id); same_project says which is which. all_projects: true lists every \
             session on this machine.",
            json!({"type": "object", "properties": {
                "all_projects": {"type": "boolean"}
            }}),
        ),
        tool(
            SEND,
            "Send a message to another H7 session (or a plugin, or the user) without waiting. By \
             default it starts a turn of the target, and you hear in your inbox when that turn \
             ends (on_done).",
            json!({"type": "object", "required": ["to", "body"], "properties": {
                "to": {"type": "string", "description": address},
                "body": {"type": "string"},
                "subject": {"type": "string"},
                "reply_to": {"type": "string", "description": "The id of the message this answers"},
                "deliver": {"type": "string", "enum": ["turn", "inbox"]},
                "on_done": {"type": "string", "enum": ["inbox", "wake", "none"]},
                "data": {"type": "object"}
            }}),
        ),
        tool(
            ASK,
            "Ask another H7 session a question and wait for its answer. Use it when you need the \
             result before you go on (a review verdict, a measurement). The answer comes back as \
             this tool's result.",
            json!({"type": "object", "required": ["to", "body"], "properties": {
                "to": {"type": "string", "description": address},
                "body": {"type": "string"},
                "subject": {"type": "string"},
                "timeout_s": {"type": "integer", "minimum": 10, "maximum": 1800}
            }}),
        ),
        tool(
            REPLY,
            "Answer an H7 message by its id (the id in its \"[h7 message ...]\" line). Answer \
             every ask you receive with this tool.",
            json!({"type": "object", "required": ["id", "body"], "properties": {
                "id": {"type": "string"},
                "body": {"type": "string"},
                "data": {"type": "object"}
            }}),
        ),
        tool(
            WAIT,
            "Wait until another H7 session is idle (or has exited) and get the end of its last \
             turn.",
            json!({"type": "object", "required": ["session"], "properties": {
                "session": {"type": "string"},
                "until": {"type": "string", "enum": ["idle", "exited"]},
                "timeout_s": {"type": "integer", "minimum": 1, "maximum": 1800}
            }}),
        ),
        tool(
            INBOX,
            "Read your unread H7 messages, oldest first. They are marked read unless peek is true.",
            json!({"type": "object", "properties": {
                "peek": {"type": "boolean"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 50}
            }}),
        ),
    ]
}

fn ok(value: Value) -> ToolCallResult {
    ToolCallResult {
        text: value.to_string(),
        is_error: false,
    }
}

fn failed(error: &TunnelError) -> ToolCallResult {
    ToolCallResult {
        text: json!({"error": error.code(), "message": error.to_string()}).to_string(),
        is_error: true,
    }
}

fn invalid(message: impl Into<String>) -> TunnelError {
    TunnelError::Invalid(message.into())
}

struct Args<'a>(&'a Map<String, Value>);

impl Args<'_> {
    fn text(&self, name: &str) -> Result<String, TunnelError> {
        self.opt_text(name)?
            .ok_or_else(|| invalid(format!("{name} is required")))
    }

    fn opt_text(&self, name: &str) -> Result<Option<String>, TunnelError> {
        match self.0.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.clone())),
            Some(_) => Err(invalid(format!("{name} must be a string"))),
        }
    }

    fn flag(&self, name: &str) -> Result<bool, TunnelError> {
        match self.0.get(name) {
            None | Some(Value::Null) => Ok(false),
            Some(Value::Bool(b)) => Ok(*b),
            Some(_) => Err(invalid(format!("{name} must be a boolean"))),
        }
    }

    fn int(&self, name: &str, min: u64, max: u64, default: u64) -> Result<u64, TunnelError> {
        match self.0.get(name) {
            None | Some(Value::Null) => Ok(default),
            Some(value) => value
                .as_u64()
                .filter(|n| (min..=max).contains(n))
                .ok_or_else(|| {
                    invalid(format!("{name} must be a whole number from {min} to {max}"))
                }),
        }
    }

    fn data(&self) -> Result<Option<Value>, TunnelError> {
        match self.0.get("data") {
            None | Some(Value::Null) => Ok(None),
            Some(value @ Value::Object(_)) => Ok(Some(value.clone())),
            Some(_) => Err(invalid("data must be an object")),
        }
    }
}

fn kind_name(kind: MessageKind) -> Value {
    serde_json::to_value(kind).unwrap_or(Value::Null)
}

fn message(envelope: &Envelope) -> Value {
    json!({
        "id": envelope.id, "kind": kind_name(envelope.kind), "from": envelope.from,
        "subject": envelope.subject, "body": envelope.body, "data": envelope.data,
        "reply_to": envelope.reply_to, "correlation": envelope.correlation,
        "sent_at": envelope.sent_at_ms, "auto": envelope.auto,
    })
}

impl Tunnel {
    /// Runs built-in tool `name` for the agent of session `caller`.
    pub async fn call_tool(&self, caller: &str, name: &str, input: Value) -> ToolCallResult {
        let empty = Map::new();
        let args = Args(input.as_object().unwrap_or(&empty));
        let result = match name {
            SESSIONS => self.tool_sessions(caller, &args),
            SEND => self.tool_send(caller, &args).await,
            ASK => self.tool_ask(caller, &args).await,
            REPLY => self.tool_reply(caller, &args).await,
            WAIT => self.tool_wait(caller, &args).await,
            INBOX => self.tool_inbox(caller, &args),
            other => Err(TunnelError::NotFound(format!("unknown tool: {other}"))),
        };
        match result {
            Ok(value) => ok(value),
            Err(error) => failed(&error),
        }
    }

    fn tool_sessions(&self, caller: &str, args: &Args<'_>) -> Result<Value, TunnelError> {
        let all = args.flag("all_projects")?;
        let registry = self.registry.upgrade().ok_or(TunnelError::ShuttingDown)?;
        let sessions = crate::session::all_sessions(&registry);
        let project = sessions
            .iter()
            .find(|s| s.id() == caller)
            .map(|s| crate::project::project_root(s.cwd()));
        let list: Vec<Value> = sessions
            .iter()
            .filter_map(|s| {
                let info = s.info();
                let same_project = project
                    .as_ref()
                    .is_none_or(|p| crate::project::project_root(s.cwd()) == *p);
                // Started on the caller's behalf, wherever it runs (a plugin's session in the
                // plugin's data folder, say): the plugin labels it with the caller's id.
                let for_caller = info.labels.get(ORIGIN_LABEL).map(String::as_str) == Some(caller);
                (all || same_project || for_caller).then(|| {
                    json!({
                        "id": info.id, "role": info.labels.get("role"), "labels": info.labels,
                        "backend": info.backend, "model": info.model, "state": info.state,
                        "cwd": info.cwd, "title": s.title(), "queued": info.queued,
                        "waiting_on": self.waiting_on(s.id()), "is_you": s.id() == caller,
                        "same_project": same_project,
                    })
                })
            })
            .collect();
        Ok(Value::Array(list))
    }

    fn outgoing(&self, caller: &str, args: &Args<'_>) -> Result<Outgoing, TunnelError> {
        let mut outgoing = Outgoing::new(
            format!("session:{caller}"),
            args.text("to")?,
            args.text("body")?,
        );
        outgoing.subject = args.opt_text("subject")?;
        outgoing.data = args.data()?;
        Ok(outgoing)
    }

    async fn tool_send(&self, caller: &str, args: &Args<'_>) -> Result<Value, TunnelError> {
        let mut outgoing = self.outgoing(caller, args)?;
        outgoing.reply_to = args.opt_text("reply_to")?;
        if let Some(deliver) = args.opt_text("deliver")? {
            outgoing.deliver =
                Deliver::parse(&deliver).ok_or_else(|| invalid("deliver is turn or inbox"))?;
        }
        if let Some(on_done) = args.opt_text("on_done")? {
            outgoing.on_done =
                OnDone::parse(&on_done).ok_or_else(|| invalid("on_done is inbox, wake or none"))?;
        }
        let sent = self.send(outgoing).await?;
        Ok(json!({"id": sent.id, "correlation": sent.correlation, "via": sent.via}))
    }

    async fn tool_ask(&self, caller: &str, args: &Args<'_>) -> Result<Value, TunnelError> {
        let outgoing = self.outgoing(caller, args)?;
        let timeout = args.int("timeout_s", 10, 1800, ASK_DEFAULT.as_secs())?;
        let reply = self.ask(outgoing, Duration::from_secs(timeout)).await?;
        Ok(json!({
            "id": reply.reply_to,
            "reply": {"id": reply.id, "from": reply.from, "body": reply.body,
                "data": reply.data, "auto": reply.auto},
        }))
    }

    async fn tool_reply(&self, caller: &str, args: &Args<'_>) -> Result<Value, TunnelError> {
        let id = args.text("id")?;
        let mut outgoing = Outgoing::new(format!("session:{caller}"), "", args.text("body")?);
        outgoing.data = args.data()?;
        let sent = self.reply(outgoing, &id, false).await?;
        Ok(json!({"id": sent.id, "delivered_via": sent.via}))
    }

    async fn tool_wait(&self, caller: &str, args: &Args<'_>) -> Result<Value, TunnelError> {
        let target = args.text("session")?;
        let target = target
            .strip_prefix("session:")
            .unwrap_or(&target)
            .to_owned();
        let until = match args.opt_text("until")?.as_deref() {
            None | Some("idle") => WaitFor::Idle,
            Some("exited") => WaitFor::Exited,
            Some(_) => return Err(invalid("until is idle or exited")),
        };
        if target == caller {
            return Err(invalid("a session cannot wait for itself"));
        }
        let timeout = args.int("timeout_s", 1, 1800, WAIT_DEFAULT.as_secs())?;
        let outcome = self
            .wait(caller, &target, until, Duration::from_secs(timeout))
            .await?;
        let last = self.session(&target).and_then(|s| s.last_turn_end());
        Ok(json!({
            "state": outcome.state,
            "turn": last.as_ref().map(|t| t.turn),
            "is_error": last.as_ref().map(|t| t.is_error),
            "result": last.and_then(|t| t.result),
        }))
    }

    fn tool_inbox(&self, caller: &str, args: &Args<'_>) -> Result<Value, TunnelError> {
        let peek = args.flag("peek")?;
        let limit = args.int("limit", 1, 50, 20)?;
        let limit = usize::try_from(limit).unwrap_or(20);
        let messages = self.inbox(&format!("session:{caller}"), true, limit, !peek)?;
        Ok(Value::Array(
            messages.iter().map(|m| message(&m.envelope)).collect(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_are_six_reserved_builtins() {
        let names: Vec<String> = builtin_tools().into_iter().map(|t| t.name).collect();
        assert_eq!(names, [SESSIONS, SEND, ASK, REPLY, WAIT, INBOX]);
        assert!(names.iter().all(|n| is_builtin(n)));
        assert!(!is_builtin("echo"));
    }

    #[test]
    fn tools_are_classed_by_any_name_they_go_by() {
        assert_eq!(class("h7_send"), Some(Class::Send));
        assert_eq!(class("mcp__h7__h7_ask"), Some(Class::Send));
        assert_eq!(class("h7.h7_inbox"), Some(Class::Read));
        assert_eq!(class("mcp__h7__echo"), None);
    }

    #[test]
    fn the_instruction_is_short_and_names_the_role_when_there_is_one() {
        let text = instructions("a1b2c3d4", Some("fixer"));
        assert!(text.len() <= 600, "{}", text.len());
        assert!(text.starts_with("You are running inside H7 as session a1b2c3d4 (role: fixer)."));
        assert!(!instructions("a1b2c3d4", None).contains("role"));
    }
}
