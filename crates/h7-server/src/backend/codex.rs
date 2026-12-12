//! The `codex` backend: the OpenAI Codex CLI run as `codex app-server`, which
//! speaks a JSON-RPC-shaped protocol over stdio (one JSON object per line in
//! both directions, without a `"jsonrpc"` member). H7 starts one process per
//! session, opens one thread in it and sends one `turn/start` per user
//! message.
//!
//! This part of the adapter maps what Codex writes (notifications) to
//! `AgentEvent`s. A line is classified by its members: `method` and `id` is a
//! request from Codex, `id` alone a response to one of H7's requests, `method`
//! alone a notification. Requests and responses are not mapped here: they
//! pass through as `Raw`.
//!
//! # Tool kinds
//!
//! `commandExecution` items are `Shell` unless Codex's own classification of
//! the whole command (`commandActions`) says it only reads (`Read`) or
//! searches (`Search`); the tool name stays `commandExecution`. `fileChange`
//! is `Edit`, `webSearch` `Web`, `imageView` `Read`, an `mcpToolCall` to H7's
//! own server (`H7_MCP_SERVER`) `Plugin` and to any other server `Other`
//! (named `<server>.<tool>`), `dynamicToolCall` `Other`. Messages, reasoning,
//! plans and the rest are not tool uses and pass through as `Raw`.
//!
//! # What Codex emits
//!
//! Recorded (`tests/fixtures/codex`): `thread/started`, `thread/status/changed`,
//! `turn/started`, `item/started` and `item/completed` for user messages,
//! reasoning, agent messages, command executions and MCP tool calls,
//! `item/agentMessage/delta` and other deltas, `thread/tokenUsage/updated`,
//! `turn/completed` (`completed` and `interrupted`),
//! `mcpServer/startupStatus/updated` (`starting`, `ready`), `account/updated`,
//! `account/rateLimits/updated`, `remoteControl/status/changed`, and, in the
//! approval recording, a command approval request and `serverRequest/resolved`.
//! From the protocol schema only, never recorded: `fileChange`, `webSearch`
//! and `imageView` items, `error`, `warning`, `guardianWarning`,
//! `configWarning`, `deprecationNotice`, failed MCP server starts and failed
//! turns.
//!
//! - Agent message deltas are partial `AssistantText`; the completed message
//!   is the final one. A message interrupted mid-stream never gets its
//!   `item/completed`: the deltas are completed into a final text when the
//!   turn ends.
//! - A tool use is a `ToolCall` at `item/started` and a `ToolResult` at
//!   `item/completed` (a completion with no start gets its call first). A
//!   command is an error when its status is not `completed` or its exit code is
//!   not 0 (recorded: `failed` with -1, `declined`).
//! - Codex reports cumulative thread usage after every model call and no
//!   cost; H7 emits one `Usage` per turn, at its end, holding the growth since
//!   the previous turn.
//! - `turn/completed` ends the turn in flight: `is_error` unless its status is
//!   `completed`; the result is the last agent message, or the failure message.
//!
//! # Notices
//!
//! What the user should see although the agent did not say it becomes a
//! `Notice` (and is also kept as `Raw`): `warning`, `guardianWarning` and
//! `configWarning` (warn), `deprecationNotice` and a retried `error` (info),
//! and an MCP server that failed to start (warn: the agent will lack its
//! tools). An `error` that is not retried ends the turn with its message, or
//! is a `BackendError` when no turn is in flight.
//!
//! # Sensitive notifications
//!
//! Recorded `account/*` and `remoteControl/*` notifications carry the plan
//! type, the credit balance, the host name and an installation id. Events are
//! written to the session log and sent to every subscriber, so these are
//! reported by method name only: `{"method": .., "redacted": true}`.
//!
//! # Fixtures
//!
//! `tests/fixtures/codex/{multi,approval}.jsonl` are the stdout of a real
//! `codex app-server` (0.162.1) driven by a script, and the `.transcript.jsonl`
//! twins both directions (`{"t", "dir", "line"}`). `multi` is three turns in
//! one thread (`thread/start` with the `read-only` sandbox and `never`
//! approvals, ephemeral): `Reply with exactly: pong`, then `Read note.txt and
//! reply with its contents only.` (a shell read that failed on the Windows
//! sandbox, then an MCP tool call), then a long answer interrupted with
//! `turn/interrupt` after its first delta; stdin was closed afterwards. `approval`
//! is one turn (`read-only` sandbox, `untrusted` approvals) asking to create
//! `approved.txt` with a shell command, the approval answered `decline`. Both
//! ran in a scratch directory holding only `note.txt` (`h7 fixture`).
//!
//! Sanitised: paths under the user's home, `codexHome` and every `cwd`
//! replaced with `REDACTED_PATH`; `serverName`, `installationId`, `planType`,
//! credit `balance` and `serviceTier` values with `REDACTED`; UUIDs with
//! sequential placeholders; `msg_`/`rs_` ids with `msg_REDACTED_N` and
//! `rs_REDACTED_N`; the MCP servers `blender`, `cua_repl` and `codex_apps`
//! renamed `mcp_a`, `mcp_b` and `mcp_c` (`node_repl` stays: its call is under
//! test). Lines are re-serialised compactly, key order kept. A test checks
//! that nothing personal is left.

// Nothing outside the tests calls the codec until the process driver uses it
// (the codec's `LineCodec` impl); remove this then.
#![cfg_attr(not(test), allow(dead_code))]

use std::collections::HashMap;

use h7_protocol::event::{AgentEvent, NoticeLevel, ToolKind};
use serde_json::{Value, json};

use super::H7_MCP_SERVER;
use super::process::unparseable_line;

const BACKEND: &str = "codex";

/// The kind of a Codex thread item that is a tool use, by its type (and, for
/// a command, Codex's own classification of it); `None` for items that are
/// not tool uses (messages, reasoning, plans, ...).
pub fn item_kind(item: &Value) -> Option<ToolKind> {
    match item.get("type").and_then(Value::as_str)? {
        "commandExecution" => Some(command_kind(&item["commandActions"])),
        "fileChange" => Some(ToolKind::Edit),
        "mcpToolCall" if item.get("server").and_then(Value::as_str) == Some(H7_MCP_SERVER) => {
            Some(ToolKind::Plugin)
        }
        "mcpToolCall" | "dynamicToolCall" => Some(ToolKind::Other),
        "webSearch" => Some(ToolKind::Web),
        "imageView" => Some(ToolKind::Read),
        _ => None,
    }
}

/// The kind of a command from its `commandActions`: weaker than `Shell` only
/// when Codex itself parsed every part of the command as a read or a search.
pub fn command_kind(actions: &Value) -> ToolKind {
    let Some(actions) = actions.as_array().filter(|a| !a.is_empty()) else {
        return ToolKind::Shell;
    };
    let mut searches = false;
    for action in actions {
        match action.get("type").and_then(Value::as_str) {
            Some("read" | "listFiles") => {}
            Some("search") => searches = true,
            _ => return ToolKind::Shell,
        }
    }
    if searches {
        ToolKind::Search
    } else {
        ToolKind::Read
    }
}

/// The agent's own name for a tool use: the item type, or `<server>.<tool>`
/// for an MCP call.
fn tool_name(item: &Value) -> String {
    let ty = item["type"].as_str().unwrap_or_default();
    if ty == "mcpToolCall" {
        let part = |key: &str| item[key].as_str().unwrap_or_default().to_owned();
        format!("{}.{}", part("server"), part("tool"))
    } else {
        ty.to_owned()
    }
}

/// The `ToolCall` for a tool-use item, with its kind; `None` when the item is
/// not a tool use or has no id.
fn tool_call(item: &Value) -> Option<(ToolKind, AgentEvent)> {
    let kind = item_kind(item)?;
    let id = item.get("id")?.as_str()?.to_owned();
    let input = match item["type"].as_str() {
        Some("commandExecution") => json!({
            "command": item["command"],
            "cwd": item["cwd"],
            "commandActions": item["commandActions"],
        }),
        Some("mcpToolCall") => item["arguments"].clone(),
        _ => item.clone(),
    };
    let name = tool_name(item);
    Some((
        kind,
        AgentEvent::ToolCall {
            id,
            name,
            kind,
            input,
        },
    ))
}

/// The `ToolResult` for a completed tool-use item.
fn tool_result(item: &Value, id: String) -> AgentEvent {
    let status_ok = item["status"].as_str() == Some("completed");
    let (output, is_error) = match item["type"].as_str() {
        Some("commandExecution") => {
            let output = match &item["aggregatedOutput"] {
                text @ Value::String(_) => text.clone(),
                _ => item.clone(),
            };
            let bad_exit = item["exitCode"].as_i64().is_some_and(|code| code != 0);
            (output, !status_ok || bad_exit)
        }
        Some("mcpToolCall") => {
            let output = if item["result"].is_null() {
                item["error"].clone()
            } else {
                item["result"].clone()
            };
            (output, !status_ok || !item["error"].is_null())
        }
        _ => {
            let failed = item["status"].as_str().is_some_and(|s| s != "completed");
            (item.clone(), failed)
        }
    };
    AgentEvent::ToolResult {
        id,
        output,
        is_error,
    }
}

fn raw(data: Value) -> AgentEvent {
    AgentEvent::Raw {
        backend: BACKEND.into(),
        data,
    }
}

fn notice(level: NoticeLevel, text: String) -> AgentEvent {
    AgentEvent::Notice { level, text }
}

/// Maps Codex's stdout to events, remembering what it needs between lines.
#[derive(Debug, Default)]
pub struct CodexCodec {
    /// Item ids of tool uses whose `ToolCall` was emitted, with their kind.
    tools: HashMap<String, ToolKind>,
    /// `fileChange` item ids and their `changes`.
    tool_inputs: HashMap<String, Value>,
    /// The turn in flight.
    turn: Option<Turn>,
    /// The latest cumulative thread usage.
    total: Tokens,
    /// What earlier `Usage` events add up to.
    reported: Tokens,
}

#[derive(Debug, Default)]
struct Turn {
    /// Unknown until `turn/started`.
    id: Option<String>,
    /// (item id, deltas so far) of the agent message being streamed.
    open_message: Option<(String, String)>,
    /// Text of the last completed agent message.
    last_message: Option<String>,
    /// Message of an `error` that is not retried.
    error: Option<String>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Tokens {
    input: u64,
    output: u64,
}

impl CodexCodec {
    /// The events for one stdout line; never empty.
    pub(crate) fn map_line(&mut self, line: &str) -> Vec<AgentEvent> {
        let value: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(error) => return vec![unparseable_line(BACKEND, &error, line)],
        };
        let Some(object) = value.as_object() else {
            return vec![raw(value)];
        };
        if object.contains_key("id") {
            // Requests and responses.
            return vec![raw(value)];
        }
        match object.get("method").and_then(Value::as_str) {
            Some(method) => {
                let method = method.to_owned();
                self.notification(&method, value)
            }
            None => vec![raw(value)],
        }
    }

    /// The events for a notification; `message` is the whole line.
    fn notification(&mut self, method: &str, message: Value) -> Vec<AgentEvent> {
        let text = |key: &str| message["params"][key].as_str().map(str::to_owned);
        match method {
            "turn/started" => {
                let turn = self.turn.get_or_insert_with(Turn::default);
                if turn.id.is_none() {
                    turn.id = message["params"]["turn"]["id"].as_str().map(str::to_owned);
                }
                vec![raw(message)]
            }
            "item/started" => self.item_started(message),
            "item/completed" => self.item_completed(message),
            "item/agentMessage/delta" => {
                let Some(delta) = text("delta") else {
                    return vec![raw(message)];
                };
                let item_id = text("itemId");
                if let Some((open_id, so_far)) =
                    self.turn.as_mut().and_then(|t| t.open_message.as_mut())
                    && item_id.as_deref() == Some(open_id.as_str())
                {
                    so_far.push_str(&delta);
                }
                vec![AgentEvent::AssistantText {
                    text: delta,
                    partial: true,
                }]
            }
            "thread/tokenUsage/updated" => {
                let total = &message["params"]["tokenUsage"]["total"];
                self.total = Tokens {
                    input: total["inputTokens"].as_u64().unwrap_or(0),
                    output: total["outputTokens"].as_u64().unwrap_or(0),
                };
                vec![raw(message)]
            }
            "turn/completed" => self.turn_completed(message),
            "error" => {
                let error = message["params"]["error"]["message"]
                    .as_str()
                    .unwrap_or("unknown error")
                    .to_owned();
                if message["params"]["willRetry"].as_bool() == Some(true) {
                    vec![
                        notice(NoticeLevel::Info, format!("codex is retrying: {error}")),
                        raw(message),
                    ]
                } else if let Some(turn) = self.turn.as_mut() {
                    turn.error = Some(error);
                    vec![raw(message)]
                } else {
                    vec![AgentEvent::BackendError { message: error }]
                }
            }
            "warning" | "guardianWarning" => {
                let text = text("message").unwrap_or_default();
                vec![
                    notice(NoticeLevel::Warn, format!("codex: {text}")),
                    raw(message),
                ]
            }
            "configWarning" => {
                let mut line = format!(
                    "codex configuration: {}",
                    text("summary").unwrap_or_default()
                );
                if let Some(details) = text("details") {
                    line.push_str(&format!(" ({details})"));
                }
                vec![notice(NoticeLevel::Warn, line), raw(message)]
            }
            "deprecationNotice" => {
                let summary = text("summary").unwrap_or_default();
                vec![
                    notice(NoticeLevel::Info, format!("codex: {summary}")),
                    raw(message),
                ]
            }
            "mcpServer/startupStatus/updated" if text("status").as_deref() == Some("failed") => {
                let name = text("name").unwrap_or_default();
                let reason = text("error")
                    .or_else(|| text("failureReason"))
                    .unwrap_or_else(|| "no reason given".to_owned());
                vec![
                    notice(
                        NoticeLevel::Warn,
                        format!("codex could not start the MCP server {name}: {reason}"),
                    ),
                    raw(message),
                ]
            }
            m if m.starts_with("account/") || m.starts_with("remoteControl/") => {
                vec![raw(json!({"method": m, "redacted": true}))]
            }
            _ => vec![raw(message)],
        }
    }

    fn item_started(&mut self, message: Value) -> Vec<AgentEvent> {
        let item = &message["params"]["item"];
        if item["type"].as_str() == Some("agentMessage") {
            if let (Some(turn), Some(id)) = (self.turn.as_mut(), item["id"].as_str()) {
                turn.open_message = Some((id.to_owned(), String::new()));
            }
            return vec![raw(message)];
        }
        let Some((kind, call)) = tool_call(item) else {
            return vec![raw(message)];
        };
        if let AgentEvent::ToolCall { id, .. } = &call {
            self.tools.insert(id.clone(), kind);
            if item["type"].as_str() == Some("fileChange") {
                self.tool_inputs.insert(id.clone(), item["changes"].clone());
            }
        }
        vec![call]
    }

    fn item_completed(&mut self, message: Value) -> Vec<AgentEvent> {
        let item = &message["params"]["item"];
        if item["type"].as_str() == Some("agentMessage") {
            if let Some(turn) = self.turn.as_mut() {
                turn.open_message = None;
            }
            let text = item["text"].as_str().unwrap_or_default();
            if text.is_empty() {
                return vec![raw(message)];
            }
            if let Some(turn) = self.turn.as_mut() {
                turn.last_message = Some(text.to_owned());
            }
            return vec![AgentEvent::AssistantText {
                text: text.to_owned(),
                partial: false,
            }];
        }
        let Some((_, call)) = tool_call(item) else {
            return vec![raw(message)];
        };
        let AgentEvent::ToolCall { id, .. } = &call else {
            return vec![raw(message)];
        };
        let id = id.clone();
        let mut events = Vec::new();
        if !self.tools.contains_key(&id) {
            events.push(call);
        }
        events.push(tool_result(item, id.clone()));
        self.tools.remove(&id);
        self.tool_inputs.remove(&id);
        events
    }

    fn turn_completed(&mut self, message: Value) -> Vec<AgentEvent> {
        let finished = &message["params"]["turn"];
        let id = finished["id"].as_str();
        let Some(turn) = self
            .turn
            .take_if(|turn| turn.id.is_none() || turn.id.as_deref() == id)
        else {
            return vec![raw(message)];
        };
        let mut events = Vec::new();
        if let Some((_, deltas)) = turn.open_message
            && !deltas.is_empty()
        {
            events.push(AgentEvent::AssistantText {
                text: deltas,
                partial: false,
            });
        }
        let input = self.total.input.saturating_sub(self.reported.input);
        let output = self.total.output.saturating_sub(self.reported.output);
        if input > 0 || output > 0 {
            events.push(AgentEvent::Usage {
                input_tokens: input,
                output_tokens: output,
                cost_usd: None,
            });
        }
        self.reported = self.total;
        let status = finished["status"].as_str().unwrap_or_default();
        let result = match status {
            "completed" => finished["items"]
                .as_array()
                .and_then(|items| {
                    items
                        .iter()
                        .rev()
                        .find(|item| item["type"].as_str() == Some("agentMessage"))
                })
                .and_then(|item| item["text"].as_str().map(str::to_owned))
                .or(turn.last_message),
            "interrupted" => None,
            _ => {
                let mut reason = finished["error"]["message"]
                    .as_str()
                    .map(str::to_owned)
                    .or(turn.error)
                    .unwrap_or_else(|| "turn failed".to_owned());
                if finished["error"]["codexErrorInfo"].as_str() == Some("unauthorized") {
                    reason.push_str(" (run `codex login`)");
                }
                Some(reason)
            }
        };
        events.push(AgentEvent::TurnCompleted {
            is_error: status != "completed",
            result,
            turn: None,
        });
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use h7_protocol::event::AgentEvent as E;

    const MULTI: &str = include_str!("../../tests/fixtures/codex/multi.jsonl");
    const APPROVAL: &str = include_str!("../../tests/fixtures/codex/approval.jsonl");
    const MULTI_TRANSCRIPT: &str =
        include_str!("../../tests/fixtures/codex/multi.transcript.jsonl");
    const APPROVAL_TRANSCRIPT: &str =
        include_str!("../../tests/fixtures/codex/approval.transcript.jsonl");

    fn codec() -> CodexCodec {
        CodexCodec::default()
    }

    /// Every event of a fixture through one codec, without `Raw`.
    fn events(fixture: &str) -> Vec<E> {
        let mut codec = codec();
        fixture
            .lines()
            .flat_map(|line| codec.map_line(line))
            .filter(|e| !matches!(e, E::Raw { .. }))
            .collect()
    }

    fn all_events(fixture: &str) -> Vec<E> {
        let mut codec = codec();
        fixture.lines().flat_map(|l| codec.map_line(l)).collect()
    }

    fn json_of(line: &str) -> Value {
        serde_json::from_str(line).unwrap()
    }

    /// The line of a notification, as Codex writes it.
    fn note(method: &str, params: Value) -> String {
        json!({"method": method, "params": params}).to_string()
    }

    fn raw_of(line: &str) -> E {
        E::Raw {
            backend: "codex".into(),
            data: json_of(line),
        }
    }

    fn turn_completed(codec: &mut CodexCodec, id: &str, status: &str, error: Value) -> Vec<E> {
        codec.map_line(&note(
            "turn/completed",
            json!({"threadId": "t", "turn": {"id": id, "items": [], "status": status, "error": error}}),
        ))
    }

    fn started(codec: &mut CodexCodec, id: &str) {
        codec.map_line(&note(
            "turn/started",
            json!({"threadId": "t", "turn": {"id": id, "status": "inProgress"}}),
        ));
    }

    // ---- fixtures: nothing personal ----

    fn walk(value: &Value, visit: &mut dyn FnMut(&str, &Value)) {
        match value {
            Value::Object(map) => {
                for (key, inner) in map {
                    visit(key, inner);
                    walk(inner, visit);
                }
            }
            Value::Array(items) => items.iter().for_each(|i| walk(i, visit)),
            _ => {}
        }
    }

    #[test]
    fn fixtures_hold_nothing_personal() {
        let forbidden = [
            "Users",
            "AppData",
            "/home/",
            "@",
            "sk-",
            "blender",
            "cua_repl",
            "codex_apps",
        ];
        let fixtures = [
            ("multi", MULTI, 212),
            ("approval", APPROVAL, 63),
            ("multi.transcript", MULTI_TRANSCRIPT, 219),
            ("approval.transcript", APPROVAL_TRANSCRIPT, 68),
        ];
        for (name, text, count) in fixtures {
            assert_eq!(text.lines().count(), count, "{name}: line count");
            let mut texts = vec![text.to_owned()];
            let mut values = Vec::new();
            for line in text.lines() {
                let value = json_of(line);
                if let Some(inner) = value.get("line").and_then(Value::as_str) {
                    texts.push(inner.to_owned());
                    values.push(json_of(inner));
                } else {
                    values.push(value);
                }
            }
            for text in &texts {
                for word in forbidden {
                    assert!(!text.contains(word), "{name}: contains {word}");
                }
            }
            for value in &values {
                walk(value, &mut |key, inner| match key {
                    "serverName" | "installationId" | "planType" | "balance" | "serviceTier" => {
                        assert_eq!(inner, "REDACTED", "{name}: {key}")
                    }
                    "codexHome" | "cwd" => assert_eq!(inner, "REDACTED_PATH", "{name}: {key}"),
                    _ => {}
                });
            }
        }
    }

    // ---- kinds ----

    #[test]
    fn command_kinds() {
        let cases = [
            (json!([{"type": "read"}]), ToolKind::Read),
            (
                json!([{"type": "listFiles"}, {"type": "read"}]),
                ToolKind::Read,
            ),
            (json!([{"type": "search"}]), ToolKind::Search),
            (
                json!([{"type": "read"}, {"type": "search"}]),
                ToolKind::Search,
            ),
            (json!([]), ToolKind::Shell),
            (json!(null), ToolKind::Shell),
            (json!([{"type": "unknown"}]), ToolKind::Shell),
            (
                json!([{"type": "read"}, {"type": "unknown"}]),
                ToolKind::Shell,
            ),
            (json!([{"type": "rename"}]), ToolKind::Shell),
        ];
        for (actions, kind) in cases {
            assert_eq!(command_kind(&actions), kind, "{actions}");
        }
    }

    #[test]
    fn item_kinds() {
        let cases = [
            (
                json!({"type": "commandExecution", "commandActions": [{"type": "read"}]}),
                Some(ToolKind::Read),
            ),
            (
                json!({"type": "commandExecution", "commandActions": [{"type": "unknown"}]}),
                Some(ToolKind::Shell),
            ),
            (json!({"type": "commandExecution"}), Some(ToolKind::Shell)),
            (json!({"type": "fileChange"}), Some(ToolKind::Edit)),
            (
                json!({"type": "mcpToolCall", "server": "h7", "tool": "x"}),
                Some(ToolKind::Plugin),
            ),
            (
                json!({"type": "mcpToolCall", "server": "node_repl", "tool": "js"}),
                Some(ToolKind::Other),
            ),
            (json!({"type": "webSearch"}), Some(ToolKind::Web)),
            (json!({"type": "imageView"}), Some(ToolKind::Read)),
            (json!({"type": "dynamicToolCall"}), Some(ToolKind::Other)),
            (json!({"type": "agentMessage"}), None),
            (json!({"type": "reasoning"}), None),
            (json!({"type": "collabAgentToolCall"}), None),
            (json!({"type": "plan"}), None),
            (json!({}), None),
        ];
        for (item, kind) in cases {
            assert_eq!(item_kind(&item), kind, "{item}");
        }
    }

    // ---- the recordings ----

    fn completions(events: &[E]) -> Vec<usize> {
        events
            .iter()
            .enumerate()
            .filter(|(_, e)| matches!(e, E::TurnCompleted { .. }))
            .map(|(i, _)| i)
            .collect()
    }

    #[test]
    fn multi_fixture_is_three_turns() {
        let events = events(MULTI);
        let done = completions(&events);
        assert_eq!(done.len(), 3);
        let expected = [
            (false, Some("pong")),
            (false, Some("h7 fixture")),
            (true, None),
        ];
        for (index, (is_error, result)) in done.iter().zip(expected) {
            assert_eq!(
                events[*index],
                E::TurnCompleted {
                    is_error,
                    result: result.map(str::to_owned),
                    turn: None
                }
            );
        }
        let usages: Vec<(usize, &E)> = events
            .iter()
            .enumerate()
            .filter(|(_, e)| matches!(e, E::Usage { .. }))
            .collect();
        assert_eq!(usages.len(), 2);
        assert_eq!(
            usages[0].1,
            &E::Usage {
                input_tokens: 17711,
                output_tokens: 5,
                cost_usd: None
            }
        );
        assert_eq!(usages[0].0 + 1, done[0]);
        assert_eq!(
            usages[1].1,
            &E::Usage {
                input_tokens: 95321,
                output_tokens: 245,
                cost_usd: None
            }
        );
        assert_eq!(usages[1].0 + 1, done[1]);
        assert!(!events.iter().any(|e| matches!(e, E::SessionStarted { .. })));
    }

    #[test]
    fn deltas_are_partial_text_and_the_completed_message_is_final() {
        let events = events(MULTI);
        let usage = events
            .iter()
            .position(|e| matches!(e, E::Usage { .. }))
            .unwrap();
        assert_eq!(
            events[usage - 2..usage],
            [
                E::AssistantText {
                    text: "pong".into(),
                    partial: true
                },
                E::AssistantText {
                    text: "pong".into(),
                    partial: false
                },
            ]
        );
        let partials = events
            .iter()
            .filter(|e| matches!(e, E::AssistantText { partial: true, .. }))
            .count();
        assert_eq!(partials, 148);
    }

    #[test]
    fn a_failed_read_is_a_read_tool_error() {
        let events = events(MULTI);
        let (index, id, input) = events
            .iter()
            .enumerate()
            .find_map(|(i, e)| match e {
                E::ToolCall {
                    id,
                    name,
                    kind: ToolKind::Read,
                    input,
                } if name == "commandExecution" => Some((i, id.clone(), input.clone())),
                _ => None,
            })
            .expect("a read tool call");
        assert!(input["command"].as_str().unwrap().contains("Get-Content"));
        let mut keys: Vec<&String> = input.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(keys, ["command", "commandActions", "cwd"]);
        let (later, output) = events
            .iter()
            .enumerate()
            .find_map(|(i, e)| match e {
                E::ToolResult {
                    id: rid,
                    output,
                    is_error: true,
                } if *rid == id => Some((i, output)),
                _ => None,
            })
            .expect("its result");
        assert!(later > index);
        assert!(
            output
                .as_str()
                .unwrap()
                .starts_with("Failed to create unified exec process")
        );
    }

    #[test]
    fn an_mcp_call_pairs_with_its_result() {
        let events = events(MULTI);
        let (id, input) = events
            .iter()
            .find_map(|e| match e {
                E::ToolCall {
                    id,
                    name,
                    kind: ToolKind::Other,
                    input,
                } if name == "node_repl.js" => Some((id.clone(), input.clone())),
                _ => None,
            })
            .expect("the mcp call");
        assert_eq!(input["title"], "Reading note.txt");
        let output = events
            .iter()
            .find_map(|e| match e {
                E::ToolResult {
                    id: rid,
                    output,
                    is_error: false,
                } if *rid == id => Some(output),
                _ => None,
            })
            .expect("its result");
        assert!(output.to_string().contains("h7 fixture"));
    }

    #[test]
    fn an_interrupted_message_is_completed_from_its_deltas() {
        let events = events(MULTI);
        let done = completions(&events);
        let partials: String = events[done[1] + 1..done[2]]
            .iter()
            .filter_map(|e| match e {
                E::AssistantText {
                    text,
                    partial: true,
                } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(!partials.is_empty());
        assert_eq!(
            events[done[2] - 1],
            E::AssistantText {
                text: partials,
                partial: false
            }
        );
    }

    #[test]
    fn approval_fixture_declined_command() {
        let events = events(APPROVAL);
        let id = events
            .iter()
            .find_map(|e| match e {
                E::ToolCall {
                    id,
                    name,
                    kind: ToolKind::Shell,
                    ..
                } if name == "commandExecution" => Some(id),
                _ => None,
            })
            .expect("the shell call");
        assert!(
            events
                .iter()
                .any(|e| matches!(e, E::ToolResult { id: rid, is_error: true, .. } if rid == id))
        );
        let done = completions(&events);
        assert_eq!(done.len(), 1);
        assert_eq!(
            events[done[0] - 1],
            E::Usage {
                input_tokens: 35625,
                output_tokens: 118,
                cost_usd: None
            }
        );
        match &events[done[0]] {
            E::TurnCompleted {
                is_error: false,
                result: Some(text),
                ..
            } => {
                assert!(
                    text.starts_with("The shell command was not allowed"),
                    "{text}"
                )
            }
            other => panic!("{other:?}"),
        }
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, E::ApprovalRequested { .. }))
        );
    }

    #[test]
    fn every_fixture_line_yields_something() {
        for fixture in [MULTI, APPROVAL] {
            let mut codec = codec();
            for line in fixture.lines() {
                assert!(!codec.map_line(line).is_empty(), "{line}");
            }
        }
    }

    #[test]
    fn no_notice_in_the_recordings() {
        for fixture in [MULTI, APPROVAL] {
            assert!(
                !events(fixture)
                    .iter()
                    .any(|e| matches!(e, E::Notice { .. }))
            );
        }
    }

    #[test]
    fn sensitive_notifications_are_reported_without_their_payload() {
        let mut seen = 0;
        for fixture in [MULTI, APPROVAL] {
            let mut codec = codec();
            for line in fixture.lines() {
                let method = json_of(line)
                    .get("method")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let out = codec.map_line(line);
                if let Some(method) = method
                    && (method.starts_with("account/") || method.starts_with("remoteControl/"))
                {
                    seen += 1;
                    assert_eq!(
                        out,
                        [E::Raw {
                            backend: "codex".into(),
                            data: json!({"method": method, "redacted": true})
                        }]
                    );
                }
            }
            for event in all_events(fixture) {
                if let E::Raw { data, .. } = event {
                    walk(&data, &mut |key, _| {
                        assert!(
                            !["planType", "balance", "serverName", "installationId"].contains(&key),
                            "{key} in a raw payload"
                        )
                    });
                }
            }
        }
        assert!(seen >= 3);
    }

    // ---- what was not recorded ----

    fn command_item(status: &str, exit: Value, output: Value) -> Value {
        json!({"type": "commandExecution", "id": "c1", "command": "ls", "cwd": "x", "status": status,
               "commandActions": [{"type": "unknown"}], "aggregatedOutput": output, "exitCode": exit})
    }

    fn item_note(method: &str, item: &Value) -> String {
        note(
            method,
            json!({"threadId": "t", "turnId": "u", "item": item}),
        )
    }

    #[test]
    fn a_command_result_is_an_error_by_status_or_exit_code() {
        for (exit, error) in [(json!(0), false), (json!(2), true)] {
            let mut codec = codec();
            let item = command_item("completed", exit, json!("ok"));
            codec.map_line(&item_note("item/started", &item));
            let out = codec.map_line(&item_note("item/completed", &item));
            assert_eq!(
                out,
                [E::ToolResult {
                    id: "c1".into(),
                    output: json!("ok"),
                    is_error: error
                }]
            );
        }
    }

    #[test]
    fn a_file_change_is_an_edit() {
        let mut codec = codec();
        let item = json!({"type": "fileChange", "id": "f1", "status": "inProgress", "changes": []});
        let out = codec.map_line(&item_note("item/started", &item));
        assert_eq!(
            out,
            [E::ToolCall {
                id: "f1".into(),
                name: "fileChange".into(),
                kind: ToolKind::Edit,
                input: item.clone()
            }]
        );
        let done = json!({"type": "fileChange", "id": "f1", "status": "completed", "changes": []});
        assert_eq!(
            codec.map_line(&item_note("item/completed", &done)),
            [E::ToolResult {
                id: "f1".into(),
                output: done,
                is_error: false
            }]
        );
    }

    #[test]
    fn an_h7_tool_is_a_plugin_call_and_others_are_mapped_by_type() {
        let mut codec = codec();
        let item = json!({"type": "mcpToolCall", "id": "m1", "server": "h7", "tool": "note_add",
                          "arguments": {"text": "x"}, "status": "inProgress", "result": null, "error": null});
        assert_eq!(
            codec.map_line(&item_note("item/started", &item)),
            [E::ToolCall {
                id: "m1".into(),
                name: "h7.note_add".into(),
                kind: ToolKind::Plugin,
                input: json!({"text": "x"})
            }]
        );
        let done = json!({"type": "mcpToolCall", "id": "m1", "server": "h7", "tool": "note_add",
                          "arguments": {"text": "x"}, "status": "completed",
                          "result": {"content": []}, "error": null});
        assert_eq!(
            codec.map_line(&item_note("item/completed", &done)),
            [E::ToolResult {
                id: "m1".into(),
                output: json!({"content": []}),
                is_error: false
            }]
        );
        let failed = json!({"type": "mcpToolCall", "id": "m2", "server": "h7", "tool": "t",
                            "status": "failed", "result": null, "error": {"message": "no"}});
        let out = codec.map_line(&item_note("item/completed", &failed));
        assert_eq!(
            out[1],
            E::ToolResult {
                id: "m2".into(),
                output: json!({"message": "no"}),
                is_error: true
            }
        );
        for (kind_name, kind) in [("webSearch", ToolKind::Web), ("imageView", ToolKind::Read)] {
            let item = json!({"type": kind_name, "id": "w"});
            match &codec.map_line(&item_note("item/started", &item))[0] {
                E::ToolCall {
                    kind: got, name, ..
                } => {
                    assert_eq!(*got, kind);
                    assert_eq!(name, kind_name);
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn a_completion_without_a_start_gets_its_call_first_and_the_map_forgets() {
        let item = command_item("completed", json!(0), json!("ok"));
        let mut codec = codec();
        let mut conform = crate::backend::conform::Conform::default();
        for _ in 0..2 {
            let out = codec.map_line(&item_note("item/completed", &item));
            assert_eq!(out.len(), 2);
            assert!(matches!(out[0], E::ToolCall { .. }));
            assert!(matches!(out[1], E::ToolResult { .. }));
            for event in &out {
                conform.check(event).unwrap();
            }
        }
    }

    #[test]
    fn other_items_are_raw() {
        let mut codec = codec();
        let line = item_note(
            "item/completed",
            &json!({"type": "plan", "id": "p", "text": "x"}),
        );
        assert_eq!(codec.map_line(&line), [raw_of(&line)]);
        let line = item_note("item/started", &json!({"type": "reasoning", "id": "r"}));
        assert_eq!(codec.map_line(&line), [raw_of(&line)]);
    }

    #[test]
    fn a_failed_turn_says_why() {
        let mut codec = codec();
        started(&mut codec, "u1");
        let out = turn_completed(
            &mut codec,
            "u1",
            "failed",
            json!({"message": "boom", "codexErrorInfo": "unauthorized"}),
        );
        assert_eq!(
            out,
            [E::TurnCompleted {
                is_error: true,
                result: Some("boom (run `codex login`)".into()),
                turn: None
            }]
        );
        started(&mut codec, "u2");
        let out = turn_completed(&mut codec, "u2", "failed", Value::Null);
        assert_eq!(
            out,
            [E::TurnCompleted {
                is_error: true,
                result: Some("turn failed".into()),
                turn: None
            }]
        );
    }

    #[test]
    fn errors_retry_or_fail_the_turn() {
        let retry = note(
            "error",
            json!({"threadId": "t", "turnId": "u", "willRetry": true, "error": {"message": "overloaded"}}),
        );
        let mut codec = codec();
        assert_eq!(
            codec.map_line(&retry),
            [
                E::Notice {
                    level: NoticeLevel::Info,
                    text: "codex is retrying: overloaded".into()
                },
                raw_of(&retry)
            ]
        );
        let fatal = note(
            "error",
            json!({"threadId": "t", "turnId": "u", "willRetry": false, "error": {"message": "model unavailable"}}),
        );
        assert_eq!(
            codec.map_line(&fatal),
            [E::BackendError {
                message: "model unavailable".into()
            }]
        );
        started(&mut codec, "u");
        assert_eq!(codec.map_line(&fatal), [raw_of(&fatal)]);
        let out = turn_completed(&mut codec, "u", "failed", Value::Null);
        assert_eq!(
            out,
            [E::TurnCompleted {
                is_error: true,
                result: Some("model unavailable".into()),
                turn: None
            }]
        );
    }

    #[test]
    fn warnings_become_notices() {
        let cases = [
            (
                note("warning", json!({"message": "slow"})),
                NoticeLevel::Warn,
                "codex: slow",
            ),
            (
                note("guardianWarning", json!({"message": "careful"})),
                NoticeLevel::Warn,
                "codex: careful",
            ),
            (
                note(
                    "configWarning",
                    json!({"summary": "unknown key x", "details": null}),
                ),
                NoticeLevel::Warn,
                "codex configuration: unknown key x",
            ),
            (
                note(
                    "configWarning",
                    json!({"summary": "unknown key x", "details": "line 3"}),
                ),
                NoticeLevel::Warn,
                "codex configuration: unknown key x (line 3)",
            ),
            (
                note("deprecationNotice", json!({"summary": "old flag"})),
                NoticeLevel::Info,
                "codex: old flag",
            ),
            (
                note(
                    "mcpServer/startupStatus/updated",
                    json!({"name": "a", "status": "failed", "error": "spawn failed", "failureReason": null}),
                ),
                NoticeLevel::Warn,
                "codex could not start the MCP server a: spawn failed",
            ),
            (
                note(
                    "mcpServer/startupStatus/updated",
                    json!({"name": "a", "status": "failed", "error": null, "failureReason": "no binary"}),
                ),
                NoticeLevel::Warn,
                "codex could not start the MCP server a: no binary",
            ),
        ];
        for (line, level, text) in cases {
            let mut codec = codec();
            assert_eq!(
                codec.map_line(&line),
                [
                    E::Notice {
                        level,
                        text: text.into()
                    },
                    raw_of(&line)
                ],
                "{line}"
            );
        }
        let ready = note(
            "mcpServer/startupStatus/updated",
            json!({"name": "a", "status": "ready", "error": null}),
        );
        assert_eq!(codec().map_line(&ready), [raw_of(&ready)]);
    }

    #[test]
    fn a_turn_that_is_not_in_flight_is_not_completed() {
        let mut codec = codec();
        let out = turn_completed(&mut codec, "u", "completed", Value::Null);
        assert!(matches!(out.as_slice(), [E::Raw { .. }]));
        started(&mut codec, "u1");
        let out = turn_completed(&mut codec, "other", "completed", Value::Null);
        assert!(matches!(out.as_slice(), [E::Raw { .. }]));
        let out = turn_completed(&mut codec, "u1", "completed", Value::Null);
        assert!(matches!(out.as_slice(), [E::TurnCompleted { .. }]));
    }

    fn usage(codec: &mut CodexCodec, input: u64, output: u64) {
        codec.map_line(&note(
            "thread/tokenUsage/updated",
            json!({"tokenUsage": {"total": {"inputTokens": input, "outputTokens": output}}}),
        ));
    }

    #[test]
    fn usage_is_the_growth_and_never_underflows() {
        let mut codec = codec();
        started(&mut codec, "a");
        usage(&mut codec, 100, 10);
        let out = turn_completed(&mut codec, "a", "completed", Value::Null);
        assert_eq!(
            out[0],
            E::Usage {
                input_tokens: 100,
                output_tokens: 10,
                cost_usd: None
            }
        );
        started(&mut codec, "b");
        usage(&mut codec, 50, 5);
        let out = turn_completed(&mut codec, "b", "completed", Value::Null);
        assert!(matches!(out.as_slice(), [E::TurnCompleted { .. }]));
        started(&mut codec, "c");
        usage(&mut codec, 80, 5);
        let out = turn_completed(&mut codec, "c", "completed", Value::Null);
        assert_eq!(
            out[0],
            E::Usage {
                input_tokens: 30,
                output_tokens: 0,
                cost_usd: None
            }
        );
    }

    #[test]
    fn a_delta_for_an_unknown_item_is_partial_text_only() {
        let mut codec = codec();
        started(&mut codec, "u");
        let start = item_note(
            "item/started",
            &json!({"type": "agentMessage", "id": "m", "text": ""}),
        );
        assert_eq!(codec.map_line(&start), [raw_of(&start)]);
        let delta = |id: &str, text: &str| {
            note(
                "item/agentMessage/delta",
                json!({"itemId": id, "delta": text}),
            )
        };
        assert_eq!(
            codec.map_line(&delta("zzz", "ignored")),
            [E::AssistantText {
                text: "ignored".into(),
                partial: true
            }]
        );
        codec.map_line(&delta("m", "abc"));
        let out = turn_completed(&mut codec, "u", "interrupted", Value::Null);
        assert_eq!(
            out,
            [
                E::AssistantText {
                    text: "abc".into(),
                    partial: false
                },
                E::TurnCompleted {
                    is_error: true,
                    result: None,
                    turn: None
                }
            ]
        );
    }

    #[test]
    fn an_empty_final_message_is_raw() {
        let mut codec = codec();
        let line = item_note(
            "item/completed",
            &json!({"type": "agentMessage", "id": "m", "text": ""}),
        );
        assert_eq!(codec.map_line(&line), [raw_of(&line)]);
    }

    #[test]
    fn odd_lines_pass_through() {
        let mut codec = codec();
        let unknown = note("thread/realtime/foo", json!({"a": 1}));
        assert_eq!(codec.map_line(&unknown), [raw_of(&unknown)]);
        for line in ["[1,2]", r#"{"x":1}"#] {
            assert_eq!(codec.map_line(line), [raw_of(line)]);
        }
        let out = codec.map_line("not json");
        match out.as_slice() {
            [E::BackendError { message }] => {
                assert!(message.starts_with("unparseable codex output"))
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn lines_with_an_id_are_raw_for_now() {
        let mut codec = codec();
        for line in [
            r#"{"id":1,"result":{}}"#,
            r#"{"id":0,"method":"item/commandExecution/requestApproval","params":{}}"#,
        ] {
            assert_eq!(codec.map_line(line), [raw_of(line)]);
        }
    }
}
