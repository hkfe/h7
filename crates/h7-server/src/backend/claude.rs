//! Claude Code adapter: drives the `claude` CLI in headless streaming-JSON mode
//! (`claude -p --output-format stream-json --input-format stream-json --verbose`)
//! through the generic driver in [`super::process`]. This module knows the
//! flags, the stdout line format and the stdin line format; nothing about
//! process plumbing.
//!
//! # What the CLI emits (observed with Claude Code 2.1.337)
//!
//! One JSON object per stdout line, each with a `type`:
//!
//! - `system` / `subtype: "hook_started" | "hook_response"`: hook progress,
//!   before `init`. Mapped to `Raw`.
//! - `system` / `subtype: "init"`: `session_id`, `model`, `cwd`, `tools`,
//!   `permissionMode` and a large inventory. Mapped to `SessionStarted`. In
//!   streaming-input mode it is emitted again at the start of every turn, with
//!   the same `session_id`; the process driver forwards the later ones as
//!   `Raw`.
//! - `assistant`: `message.content` is a list of blocks: `{"type":"text",
//!   "text"}` (mapped to a final `AssistantText`) and `{"type":"tool_use",
//!   "id","name","input"}` (mapped to `ToolCall`).
//! - `user`: tool results come back as `message.content` blocks
//!   `{"type":"tool_result","tool_use_id","content","is_error"?}` (mapped to
//!   `ToolResult`). After an interrupt the CLI emits a `user` line whose only
//!   block is the text `[Request interrupted by user]` (mapped to `Raw`).
//! - `rate_limit_event`: account rate-limit status. Mapped to `Raw`.
//! - `result`: ends a turn. `subtype` is `success` or e.g.
//!   `error_during_execution` (after an interrupt), with `is_error`, `result`
//!   (the final text, or null), `total_cost_usd` and `usage` (`input_tokens`,
//!   `cache_creation_input_tokens`, `cache_read_input_tokens`,
//!   `output_tokens`). Mapped to `Usage` then `TurnCompleted`.
//! - `control_response`: the answer to a control request such as an interrupt.
//!   Mapped to `Raw`.
//!
//! In an `assistant` or `user` line any other block (`thinking`, images, user
//! text, ...) is not mapped on its own: if a line has at least one such block,
//! one `Raw` carrying the whole line follows the mapped events, so nothing is
//! lost.
//!
//! `--include-partial-messages` is not passed, so the CLI sends whole messages
//! only and this adapter never produces `AssistantText { partial: true }` in
//! this milestone.
//!
//! Any other type is passed through as `Raw`; a line that is not JSON becomes
//! `BackendError`.
//!
//! # What the CLI accepts on stdin
//!
//! One JSON object per line. A user message is
//! `{"type":"user","message":{"role":"user","content":"<text>"}}`: each one
//! runs a turn that ends with a `result` line while the process stays alive
//! for the next message; closing stdin makes the process exit (code 0 after a
//! successful turn). An interrupt is the control request
//! `{"type":"control_request","request_id":"<id>","request":{"subtype":"interrupt"}}`:
//! the CLI answers with a `control_response` (`subtype: "success"`, same
//! `request_id`), ends the running turn with an `error_during_execution`
//! result and stays alive.
//!
//! # Fixtures
//!
//! `tests/fixtures/claude/{text,tool}.jsonl` are real output of
//! `claude -p "Reply with exactly: pong" --output-format stream-json --verbose`
//! and `claude -p "Read note.txt and reply with its contents only." ...`, run
//! in a scratch directory holding only `note.txt` (`h7 fixture`), then
//! sanitised: absolute paths replaced with `REDACTED_PATH` (emails would be
//! `REDACTED_EMAIL`, ids and keys `REDACTED`, though none were present), the
//! credential expiry and messaging socket path replaced with `REDACTED`, the
//! init line's inventories (tools, MCP servers, slash commands, agents,
//! skills, plugins, capabilities) reduced to at most two generic entries, and
//! the `hook_started`/`hook_response` lines dropped.

use std::sync::atomic::{AtomicU64, Ordering};

use h7_protocol::event::AgentEvent;
use serde_json::{Value, json};

use super::process::{ProcessSpec, spawn_json_lines};
use super::{Backend, BackendHandle, SessionConfig};

const BACKEND: &str = "claude";

pub struct ClaudeBackend;

#[async_trait::async_trait]
impl Backend for ClaudeBackend {
    fn name(&self) -> &'static str {
        BACKEND
    }

    /// Starts `claude` from PATH. On Windows a `.cmd` shim is run through
    /// `cmd.exe /c` (see [`super::process::spawn_json_lines`]).
    async fn spawn(&self, config: SessionConfig) -> anyhow::Result<BackendHandle> {
        let program =
            which::which("claude").map_err(|_| anyhow::anyhow!("claude CLI not found on PATH"))?;
        spawn_json_lines(ProcessSpec {
            backend: BACKEND,
            program,
            args: claude_args(&config),
            cwd: config.cwd,
            parse: parse_line,
            encode_user_message: user_message_line,
            encode_interrupt: Some(interrupt_line),
        })
    }
}

/// The `claude` command line for a session (without the program name).
pub fn claude_args(config: &SessionConfig) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--input-format",
        "stream-json",
        "--verbose",
    ]
    .map(String::from)
    .to_vec();
    if let Some(mode) = &config.permission_mode {
        args.extend(["--permission-mode".to_string(), mode.clone()]);
    }
    args
}

/// Maps one line of `claude` stdout to events.
pub fn parse_line(line: &str) -> Vec<AgentEvent> {
    let value: Value = match serde_json::from_str(line.trim()) {
        Ok(value) => value,
        Err(error) => {
            return vec![AgentEvent::BackendError {
                message: format!("unparseable claude output ({error}): {line}"),
            }];
        }
    };
    // `complete`: every part of the line is represented by `events`.
    let (mut events, complete) = match value.get("type").and_then(Value::as_str) {
        Some("system") if value["subtype"] == "init" => (
            vec![AgentEvent::SessionStarted {
                backend: BACKEND.into(),
                model: string(&value["model"]),
                backend_session_id: string(&value["session_id"]),
            }],
            true,
        ),
        Some("assistant") => map_blocks(&value, |block| match block["type"].as_str() {
            Some("text") => Some(AgentEvent::AssistantText {
                text: string(&block["text"])?,
                partial: false,
            }),
            Some("tool_use") => Some(AgentEvent::ToolCall {
                id: string(&block["id"])?,
                name: string(&block["name"])?,
                input: block["input"].clone(),
            }),
            _ => None,
        }),
        Some("user") => map_blocks(&value, |block| match block["type"].as_str() {
            Some("tool_result") => Some(AgentEvent::ToolResult {
                id: string(&block["tool_use_id"])?,
                output: block["content"].clone(),
                is_error: block["is_error"].as_bool().unwrap_or(false),
            }),
            _ => None,
        }),
        Some("result") => (result_events(&value), true),
        _ => (Vec::new(), false),
    };
    if events.is_empty() || !complete {
        events.push(AgentEvent::Raw {
            backend: BACKEND.into(),
            data: value,
        });
    }
    events
}

/// Maps each block of `message.content` with `map`; the flag is false if
/// some block was not mapped.
fn map_blocks(
    value: &Value,
    map: impl Fn(&Value) -> Option<AgentEvent>,
) -> (Vec<AgentEvent>, bool) {
    let mut events = Vec::new();
    let mut complete = true;
    for block in content_blocks(value) {
        match map(block) {
            Some(event) => events.push(event),
            None => complete = false,
        }
    }
    (events, complete)
}

/// `Usage` and `TurnCompleted` for a `result` line. Input tokens include the
/// cached ones, so the figure is what the turn actually consumed.
fn result_events(value: &Value) -> Vec<AgentEvent> {
    let usage = &value["usage"];
    let tokens = |key: &str| usage[key].as_u64().unwrap_or(0);
    vec![
        AgentEvent::Usage {
            input_tokens: tokens("input_tokens")
                + tokens("cache_creation_input_tokens")
                + tokens("cache_read_input_tokens"),
            output_tokens: tokens("output_tokens"),
            cost_usd: value["total_cost_usd"].as_f64(),
        },
        AgentEvent::TurnCompleted {
            is_error: value["is_error"].as_bool().unwrap_or(true),
            result: string(&value["result"]),
            turn: None,
        },
    ]
}

/// The blocks of `message.content`, if it is a list.
fn content_blocks(value: &Value) -> impl Iterator<Item = &Value> {
    value["message"]["content"].as_array().into_iter().flatten()
}

fn string(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string)
}

/// One stdin line (no trailing newline) that sends `text` as a user message.
pub fn user_message_line(text: &str) -> String {
    json!({"type": "user", "message": {"role": "user", "content": text}}).to_string()
}

/// One stdin line (no trailing newline) that interrupts the running turn.
pub fn interrupt_line() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    json!({
        "type": "control_request",
        "request_id": format!("h7-interrupt-{id}"),
        "request": {"subtype": "interrupt"},
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    const TEXT: &str = include_str!("../../tests/fixtures/claude/text.jsonl");
    const TOOL: &str = include_str!("../../tests/fixtures/claude/tool.jsonl");

    /// Every event of a fixture, in order, without `Raw`.
    fn parse_fixture(fixture: &str) -> Vec<AgentEvent> {
        fixture
            .lines()
            .flat_map(parse_line)
            .filter(|e| !matches!(e, AgentEvent::Raw { .. }))
            .collect()
    }

    fn position(events: &[AgentEvent], what: &str, pred: impl Fn(&AgentEvent) -> bool) -> usize {
        events
            .iter()
            .position(pred)
            .unwrap_or_else(|| panic!("no {what} in {events:#?}"))
    }

    /// Checks the events every recorded turn produces, in order; returns them.
    fn assert_turn(fixture: &str, reply: &str) -> Vec<AgentEvent> {
        let events = parse_fixture(fixture);
        let started: Vec<_> = events
            .iter()
            .filter(|e| matches!(e, AgentEvent::SessionStarted { .. }))
            .collect();
        assert_eq!(started.len(), 1, "{events:#?}");
        let AgentEvent::SessionStarted {
            backend,
            model,
            backend_session_id,
        } = started[0]
        else {
            unreachable!()
        };
        assert_eq!(backend, "claude");
        assert!(model.as_deref().is_some_and(|m| !m.is_empty()), "{model:?}");
        assert!(
            backend_session_id.as_deref().is_some_and(|s| !s.is_empty()),
            "{backend_session_id:?}"
        );

        let start = position(&events, "SessionStarted", |e| {
            matches!(e, AgentEvent::SessionStarted { .. })
        });
        let text = position(
            &events,
            "final AssistantText",
            |e| matches!(e, AgentEvent::AssistantText { text, partial: false } if text.contains(reply)),
        );
        let usage = position(&events, "Usage", |e| matches!(e, AgentEvent::Usage { .. }));
        let done = position(&events, "TurnCompleted", |e| {
            matches!(
                e,
                AgentEvent::TurnCompleted {
                    is_error: false,
                    ..
                }
            )
        });
        assert!(start < text && text < usage && usage < done, "{events:#?}");
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, AgentEvent::Usage { .. }))
                .count(),
            1
        );
        assert_eq!(done, events.len() - 1, "TurnCompleted must come last");
        events
    }

    #[test]
    fn text_fixture_is_one_plain_turn() {
        let events = assert_turn(TEXT, "pong");
        assert_eq!(
            events.last(),
            Some(&AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("pong".into()),
                turn: None,
            })
        );
        let usage = events
            .iter()
            .find(|e| matches!(e, AgentEvent::Usage { .. }))
            .unwrap();
        let AgentEvent::Usage {
            input_tokens,
            output_tokens,
            cost_usd,
        } = usage
        else {
            unreachable!()
        };
        assert!(*input_tokens > 0 && *output_tokens > 0, "{usage:?}");
        assert!(cost_usd.is_some_and(|c| c > 0.0), "{usage:?}");
    }

    #[test]
    fn tool_fixture_pairs_a_call_with_its_result() {
        let events = assert_turn(TOOL, "h7 fixture");
        let call = position(&events, "ToolCall", |e| {
            matches!(e, AgentEvent::ToolCall { .. })
        });
        let AgentEvent::ToolCall { id, name, input } = &events[call] else {
            unreachable!()
        };
        assert_eq!(name, "Read");
        assert!(input.get("file_path").is_some(), "{input}");
        let result = position(
            &events,
            "ToolResult",
            |e| matches!(e, AgentEvent::ToolResult { id: r, .. } if r == id),
        );
        assert!(call < result, "{events:#?}");
        let AgentEvent::ToolResult {
            output, is_error, ..
        } = &events[result]
        else {
            unreachable!()
        };
        assert!(!is_error);
        assert!(output.to_string().contains("h7 fixture"), "{output}");
    }

    #[test]
    fn every_fixture_line_yields_something() {
        for line in TEXT.lines().chain(TOOL.lines()) {
            assert!(!parse_line(line).is_empty(), "{line}");
        }
    }

    #[test]
    fn non_json_is_a_backend_error() {
        let events = parse_line("this is not json");
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(
            matches!(&events[0], AgentEvent::BackendError { message } if message.contains("this is not json")),
            "{events:?}"
        );
    }

    #[test]
    fn unknown_type_is_raw_with_the_whole_line() {
        let line = r#"{"type":"something_new","x":[1,2],"nested":{"a":"b"}}"#;
        let events = parse_line(line);
        assert_eq!(
            events,
            vec![AgentEvent::Raw {
                backend: "claude".into(),
                data: serde_json::from_str(line).unwrap(),
            }]
        );
    }

    #[test]
    fn unmapped_blocks_beside_mapped_ones_add_one_raw_with_the_whole_line() {
        let line = r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"hmm","signature":"s"},{"type":"text","text":"hi"}]}}"#;
        assert_eq!(
            parse_line(line),
            vec![
                AgentEvent::AssistantText {
                    text: "hi".into(),
                    partial: false
                },
                AgentEvent::Raw {
                    backend: "claude".into(),
                    data: serde_json::from_str(line).unwrap(),
                },
            ]
        );
    }

    #[test]
    fn user_text_beside_a_tool_result_adds_one_raw() {
        let line = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"},{"type":"text","text":"note"}]}}"#;
        assert_eq!(
            parse_line(line),
            vec![
                AgentEvent::ToolResult {
                    id: "t1".into(),
                    output: Value::from("ok"),
                    is_error: false,
                },
                AgentEvent::Raw {
                    backend: "claude".into(),
                    data: serde_json::from_str(line).unwrap(),
                },
            ]
        );
    }

    #[test]
    fn fully_mapped_lines_add_no_raw() {
        let line = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hi"}]}}"#;
        assert_eq!(
            parse_line(line),
            vec![AgentEvent::AssistantText {
                text: "hi".into(),
                partial: false
            }]
        );
    }

    #[test]
    fn recorded_interrupt_result_is_an_error_turn() {
        // The `result` line recorded after an interrupt (trimmed to the fields
        // the parser reads).
        let line = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":null,"total_cost_usd":0.25,"usage":{"input_tokens":0,"output_tokens":0}}"#;
        let events = parse_line(line);
        assert_eq!(
            events.last(),
            Some(&AgentEvent::TurnCompleted {
                is_error: true,
                result: None,
                turn: None,
            })
        );
    }

    #[test]
    fn user_message_line_is_one_json_line() {
        let line = user_message_line("hi\nthere");
        assert!(!line.contains('\n'), "{line}");
        let value: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["type"], "user");
        assert_eq!(value["message"]["role"], "user");
        assert_eq!(value["message"]["content"], "hi\nthere");
    }

    fn config(permission_mode: Option<&str>) -> SessionConfig {
        SessionConfig {
            cwd: std::env::temp_dir(),
            permission_mode: permission_mode.map(str::to_string),
        }
    }

    const BASE_ARGS: [&str; 6] = [
        "-p",
        "--output-format",
        "stream-json",
        "--input-format",
        "stream-json",
        "--verbose",
    ];

    #[test]
    fn args_without_a_permission_mode() {
        assert_eq!(claude_args(&config(None)), BASE_ARGS);
    }

    #[test]
    fn args_with_a_permission_mode() {
        let mut expected = BASE_ARGS.map(String::from).to_vec();
        expected.extend(["--permission-mode".into(), "acceptEdits".into()]);
        assert_eq!(claude_args(&config(Some("acceptEdits"))), expected);
    }

    #[test]
    fn interrupt_line_is_a_control_request_with_a_fresh_id() {
        let first: Value = serde_json::from_str(&interrupt_line()).unwrap();
        let second: Value = serde_json::from_str(&interrupt_line()).unwrap();
        assert_eq!(first["type"], "control_request");
        assert_eq!(first["request"]["subtype"], "interrupt");
        assert!(first["request_id"].is_string(), "{first}");
        assert_ne!(first["request_id"], second["request_id"]);
    }
}
