//! Live events: what a session streams while it works and never records
//! (v1 core design, §4.1).
//!
//! `ToolProgress` (a running tool's output) and partial `Reasoning` are live
//! for every backend; partial `AssistantText` is live for a backend whose
//! [`Backend::live_text`](crate::backend::Backend::live_text) says so
//! (Claude). Live events get no seq, never reach the disk or the bus (no
//! hooks: hundreds of chunks against 100 ms hook budgets), and go out as
//! `SessionUpdate::Live` to the subscribers whose client has the capability
//! `live_events` (`session.live`). The final, consolidated event (the
//! `ToolResult`, the whole `Reasoning` block, the final text) is recorded as
//! usual.
//!
//! So that a window that attaches mid-tool shows something at once, the
//! session keeps a [`LiveTail`]: the last [`TOOL_TAIL_BYTES`] of each open
//! tool call's output, and the partial reasoning and text of the turn in
//! flight. `session.subscribe` returns it as `live`.

use h7_protocol::event::{AgentEvent, OutputStream};

/// The most of an open tool call's live output kept for a late subscriber.
pub const TOOL_TAIL_BYTES: usize = 4 * 1024;

/// The most partial reasoning or text kept for a late subscriber.
pub const TEXT_TAIL_BYTES: usize = 64 * 1024;

/// Whether `event` belongs on the live channel. `live_text`: the backend's
/// text deltas are live (see the module docs).
pub fn is_live(event: &AgentEvent, live_text: bool) -> bool {
    match event {
        AgentEvent::ToolProgress { .. } => true,
        AgentEvent::Reasoning { partial, .. } => *partial,
        AgentEvent::AssistantText { partial, .. } => *partial && live_text,
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq)]
struct ToolTail {
    id: String,
    stream: OutputStream,
    output: String,
    elapsed_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
struct ReasoningTail {
    id: String,
    summary: bool,
    text: String,
}

/// What a late subscriber needs to show the live state at once.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct LiveTail {
    /// Open tool calls with live output, in the order their output began.
    tools: Vec<ToolTail>,
    /// Partial reasoning blocks of the turn in flight, in order.
    reasoning: Vec<ReasoningTail>,
    /// Partial assistant text of the turn in flight (live text deltas only).
    text: String,
}

/// Keeps the last `max` bytes of `text` (cut at a character boundary).
fn keep_last(text: &mut String, max: usize) {
    if text.len() <= max {
        return;
    }
    let mut cut = text.len() - max;
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    text.drain(..cut);
}

impl LiveTail {
    /// Adds a live event.
    pub fn push(&mut self, event: &AgentEvent) {
        match event {
            AgentEvent::ToolProgress {
                id,
                chunk,
                stream,
                elapsed_ms,
            } => {
                let tail = match self.tools.iter_mut().find(|t| t.id == *id) {
                    Some(tail) => tail,
                    None => {
                        self.tools.push(ToolTail {
                            id: id.clone(),
                            stream: *stream,
                            output: String::new(),
                            elapsed_ms: None,
                        });
                        let last = self.tools.len() - 1;
                        &mut self.tools[last]
                    }
                };
                tail.output.push_str(chunk);
                keep_last(&mut tail.output, TOOL_TAIL_BYTES);
                if !chunk.is_empty() {
                    tail.stream = *stream;
                }
                if elapsed_ms.is_some() {
                    tail.elapsed_ms = *elapsed_ms;
                }
            }
            AgentEvent::Reasoning {
                id, text, summary, ..
            } => {
                let tail = match self.reasoning.iter_mut().find(|t| t.id == *id) {
                    Some(tail) => tail,
                    None => {
                        self.reasoning.push(ReasoningTail {
                            id: id.clone(),
                            summary: *summary,
                            text: String::new(),
                        });
                        let last = self.reasoning.len() - 1;
                        &mut self.reasoning[last]
                    }
                };
                tail.text.push_str(text);
                keep_last(&mut tail.text, TEXT_TAIL_BYTES);
            }
            AgentEvent::AssistantText { text, .. } => {
                self.text.push_str(text);
                keep_last(&mut self.text, TEXT_TAIL_BYTES);
            }
            _ => {}
        }
    }

    /// Drops what a recorded event completes: a tool call's output at its
    /// result, a reasoning block at its final, the text at the final text,
    /// the turn's partials at its end, everything at the exit.
    pub fn settle(&mut self, recorded: &AgentEvent) {
        match recorded {
            AgentEvent::ToolResult { id, .. } => self.tools.retain(|t| t.id != *id),
            AgentEvent::Reasoning {
                id, partial: false, ..
            } => self.reasoning.retain(|t| t.id != *id),
            AgentEvent::AssistantText { partial: false, .. } => self.text.clear(),
            AgentEvent::TurnCompleted { .. } => {
                self.reasoning.clear();
                self.text.clear();
            }
            AgentEvent::SessionExited { .. } => *self = LiveTail::default(),
            _ => {}
        }
    }

    /// The tail as live events, each a whole delta: tool output first, then
    /// reasoning, then text.
    pub fn events(&self) -> Vec<AgentEvent> {
        let mut events: Vec<AgentEvent> = self
            .tools
            .iter()
            .map(|t| AgentEvent::ToolProgress {
                id: t.id.clone(),
                chunk: t.output.clone(),
                stream: t.stream,
                elapsed_ms: t.elapsed_ms,
            })
            .collect();
        events.extend(self.reasoning.iter().map(|t| AgentEvent::Reasoning {
            id: t.id.clone(),
            text: t.text.clone(),
            partial: true,
            summary: t.summary,
        }));
        if !self.text.is_empty() {
            events.push(AgentEvent::AssistantText {
                text: self.text.clone(),
                partial: true,
            });
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    fn progress(id: &str, chunk: &str) -> AgentEvent {
        AgentEvent::ToolProgress {
            id: id.into(),
            chunk: chunk.into(),
            stream: OutputStream::Stdout,
            elapsed_ms: None,
        }
    }

    fn thinking(id: &str, text: &str, partial: bool) -> AgentEvent {
        AgentEvent::Reasoning {
            id: id.into(),
            text: text.into(),
            partial,
            summary: false,
        }
    }

    fn text(text: &str, partial: bool) -> AgentEvent {
        AgentEvent::AssistantText {
            text: text.into(),
            partial,
        }
    }

    #[test]
    fn what_is_live() {
        assert!(is_live(&progress("t", "x"), false));
        assert!(is_live(&thinking("r", "x", true), false));
        assert!(!is_live(&thinking("r", "x", false), true));
        assert!(
            !is_live(&text("x", true), false),
            "Codex's deltas are recorded"
        );
        assert!(is_live(&text("x", true), true), "Claude's are live");
        assert!(!is_live(&text("x", false), true));
        assert!(!is_live(
            &AgentEvent::ToolResult {
                id: "t".into(),
                output: Value::Null,
                is_error: false
            },
            true
        ));
    }

    #[test]
    fn the_tail_gathers_deltas_and_settles_on_finals() {
        let mut tail = LiveTail::default();
        tail.push(&progress("t1", "a\n"));
        tail.push(&progress("t1", "b\n"));
        tail.push(&thinking("m:0", "hm", true));
        tail.push(&thinking("m:0", "m", true));
        tail.push(&text("Hel", true));
        tail.push(&text("lo", true));
        assert_eq!(
            tail.events(),
            [
                progress("t1", "a\nb\n"),
                thinking("m:0", "hmm", true),
                text("Hello", true)
            ]
        );
        tail.settle(&thinking("m:0", "hmm", false));
        tail.settle(&text("Hello", false));
        assert_eq!(tail.events(), [progress("t1", "a\nb\n")]);
        tail.settle(&AgentEvent::ToolResult {
            id: "t1".into(),
            output: Value::Null,
            is_error: false,
        });
        assert!(tail.events().is_empty());
    }

    #[test]
    fn a_turn_end_drops_partials_but_not_open_tools() {
        let mut tail = LiveTail::default();
        tail.push(&progress("t1", "x"));
        tail.push(&thinking("m:0", "hm", true));
        tail.push(&text("He", true));
        tail.settle(&AgentEvent::TurnCompleted {
            is_error: true,
            result: None,
            turn: None,
        });
        assert_eq!(tail.events(), [progress("t1", "x")]);
        tail.settle(&AgentEvent::SessionExited { code: None });
        assert!(tail.events().is_empty());
    }

    #[test]
    fn a_tool_keeps_only_the_last_bytes_on_a_char_boundary() {
        let mut tail = LiveTail::default();
        tail.push(&progress("t1", &"\u{e9}".repeat(TOOL_TAIL_BYTES)));
        tail.push(&progress("t1", "end"));
        let [AgentEvent::ToolProgress { chunk, .. }] = &tail.events()[..] else {
            panic!()
        };
        assert!(chunk.len() <= TOOL_TAIL_BYTES, "{}", chunk.len());
        assert!(chunk.ends_with("end"));
    }
}

/// The live channel inside a session, with the fake backend's `script`.
#[cfg(test)]
mod session_tests {
    use std::sync::Arc;

    use h7_protocol::event::AgentEvent;
    use serde_json::json;

    use crate::backend::fake::FakeBackend;
    use crate::backend::{Backend, BackendHandle, BackendInfo, BackendRegistry, SessionConfig};
    use crate::bus::EventBus;
    use crate::session::test_sessions::{WAIT, params};
    use crate::session::{SessionManager, SessionUpdate};

    /// The fake, but its text deltas are live (as Claude's are).
    struct LiveTextFake;

    #[async_trait::async_trait]
    impl Backend for LiveTextFake {
        fn name(&self) -> &'static str {
            "fake-live"
        }
        fn describe(&self) -> BackendInfo {
            BackendInfo {
                name: "fake-live",
                ..FakeBackend.describe()
            }
        }
        fn live_text(&self) -> bool {
            true
        }
        async fn spawn(&self, config: SessionConfig) -> anyhow::Result<BackendHandle> {
            FakeBackend.spawn(config).await
        }
    }

    fn manager() -> SessionManager {
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(FakeBackend));
        registry.register(Arc::new(LiveTextFake));
        SessionManager::new(registry, EventBus::new())
    }

    fn call(id: &str) -> serde_json::Value {
        json!({"type": "tool_call", "id": id, "name": "Bash", "kind": "shell", "input": {}})
    }

    fn progress(id: &str, chunk: &str) -> serde_json::Value {
        json!({"type": "tool_progress", "id": id, "chunk": chunk, "stream": "stdout"})
    }

    fn thinking(text: &str, partial: bool) -> serde_json::Value {
        json!({"type": "reasoning", "id": "m:0", "text": text, "partial": partial})
    }

    fn text(text: &str, partial: bool) -> serde_json::Value {
        json!({"type": "assistant_text", "text": text, "partial": partial})
    }

    /// Runs `events` as one scripted turn of a new `backend` session; returns the session, the
    /// recorded events of the turn and the live ones, in order.
    async fn turn(
        sessions: &SessionManager,
        backend: &str,
        events: serde_json::Value,
    ) -> (String, Vec<AgentEvent>, Vec<AgentEvent>) {
        let mut create = params(None);
        create.backend = backend.into();
        let id = sessions.create(create).await.unwrap().session_id;
        let mut sub = sessions.subscribe(&id, 0).unwrap();
        sessions
            .send(&id, format!("script {events}"))
            .await
            .unwrap();
        let (mut recorded, mut live) = (Vec::new(), Vec::new());
        loop {
            let update = tokio::time::timeout(WAIT, sub.live.recv())
                .await
                .expect("timed out")
                .unwrap();
            match update {
                SessionUpdate::Event { event, .. } => {
                    let end = matches!(event, AgentEvent::TurnCompleted { .. });
                    recorded.push(event);
                    if end {
                        break;
                    }
                }
                SessionUpdate::Live(event) => live.push(event),
                _ => {}
            }
        }
        (id, recorded, live)
    }

    fn of_type<'a>(events: &'a [AgentEvent], name: &str) -> Vec<&'a AgentEvent> {
        events.iter().filter(|e| e.type_name() == name).collect()
    }

    #[tokio::test]
    async fn live_events_are_broadcast_and_never_recorded() {
        let sessions = manager();
        let script = json!([
            call("t1"),
            progress("t1", "a\n"),
            progress("nobody", "x"),
            thinking("hm", true),
            text("He", true),
            thinking("hmm", false),
            {"type": "tool_result", "id": "t1", "output": "a", "is_error": false},
            progress("t1", "late"),
            text("Hello", false),
        ]);
        let (id, recorded, live) = turn(&sessions, "fake", script).await;
        // Live: the open call's output and the partial reasoning; not the unknown or
        // finished call's output, and (for the fake, like Codex) not the text delta.
        assert_eq!(
            live,
            [
                serde_json::from_value::<AgentEvent>(progress("t1", "a\n")).unwrap(),
                serde_json::from_value::<AgentEvent>(thinking("hm", true)).unwrap(),
            ]
        );
        assert!(
            of_type(&recorded, "tool_progress").is_empty(),
            "{recorded:?}"
        );
        assert_eq!(of_type(&recorded, "reasoning").len(), 1, "the final only");
        // Codex-style partial text is still recorded.
        assert!(recorded.contains(&serde_json::from_value(text("He", true)).unwrap()));
        assert!(
            !recorded
                .iter()
                .any(|e| matches!(e, AgentEvent::BackendError { .. })),
            "a live event for a closed call is dropped silently: {recorded:?}"
        );
        // Nothing live in the stored log either.
        let stored = sessions.subscribe(&id, 0).unwrap().replay;
        assert!(stored.iter().all(|(_, e)| e.type_name() != "tool_progress"));
    }

    #[tokio::test]
    async fn a_backend_with_live_text_streams_its_deltas_unrecorded() {
        let sessions = manager();
        let script = json!([text("He", true), text("llo", true), text("Hello", false)]);
        let (_, recorded, live) = turn(&sessions, "fake-live", script).await;
        assert_eq!(
            live,
            [
                serde_json::from_value::<AgentEvent>(text("He", true)).unwrap(),
                serde_json::from_value::<AgentEvent>(text("llo", true)).unwrap(),
            ]
        );
        let texts = of_type(&recorded, "assistant_text");
        assert_eq!(
            texts,
            [&serde_json::from_value::<AgentEvent>(text("Hello", false)).unwrap()]
        );
    }

    #[tokio::test]
    async fn subscribe_returns_the_live_tail_of_open_tool_calls() {
        let sessions = manager();
        let script = json!([
            call("t1"),
            progress("t1", "one\n"),
            progress("t1", "two\n"),
            thinking("hm", true),
        ]);
        let (id, _, _) = turn(&sessions, "fake", script).await;
        // The turn ended (its partial reasoning went with it); the call is still open.
        let tail = sessions.subscribe(&id, 0).unwrap().live_tail;
        assert_eq!(
            tail,
            [serde_json::from_value::<AgentEvent>(progress("t1", "one\ntwo\n")).unwrap()]
        );
    }
}
