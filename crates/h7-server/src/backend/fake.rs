//! An in-process scripted backend for tests. It echoes every message back;
//! the messages `slow` and `crash` trigger the interrupt and crash scripts.
//! The message `approve` asks for approval [`APPROVAL_ID`] (tool `shell`, kind
//! `shell`, input `{"command":"echo hi"}`), waits for the answer, then replies
//! `approved` or `denied` and ends the turn; an interrupt ends the turn in
//! error instead.
//! The message `tool` reads `note.txt`: a `ToolCall` (name `read`, kind
//! `read`, ids `t1`, `t2`, ... in the session), its `ToolResult` `hi`, a
//! final text and the end of the turn.
//! The message `burst N` is answered with N whole texts, `line 1` to
//! `line N`, as fast as they are taken, then the end of the turn; commands
//! that arrive meanwhile wait until it is over. `drip N` is the same turn
//! with a short pause after every 50th text, so that it lasts long enough
//! for a test to do something in the middle of it.
//! After the message `stubborn` it takes [`STUBBORN_DELAY`] to obey
//! `Shutdown`, ignoring every command meanwhile, so closing it takes time.

use std::time::Duration;

use h7_protocol::event::{AgentEvent, ToolKind};
use tokio::sync::mpsc;
use tracing::instrument::WithSubscriber;

use super::{AgentCommand, Backend, BackendHandle, BackendInfo, SessionConfig};

const CHANNEL_CAPACITY: usize = 64;
/// How long a `slow` turn waits between its partial and final text.
const SLOW_DELAY: Duration = Duration::from_millis(500);
/// How long a session told `stubborn` waits before it obeys `Shutdown`.
/// Shorter than the fake's close timeout of 5 s, so the close still succeeds.
pub const STUBBORN_DELAY: Duration = Duration::from_secs(2);
/// How many texts a `drip` turn emits between two pauses of `DRIP_PAUSE`.
const DRIP_BATCH: u32 = 50;
const DRIP_PAUSE: Duration = Duration::from_millis(5);
/// The id of the approval the `approve` script asks for.
pub const APPROVAL_ID: &str = "a1";

pub struct FakeBackend;

#[async_trait::async_trait]
impl Backend for FakeBackend {
    fn name(&self) -> &'static str {
        "fake"
    }

    /// Scripted, so it can stand in for a backend that takes extra tools.
    fn describe(&self) -> BackendInfo {
        BackendInfo {
            name: "fake",
            tool_injection: true,
        }
    }

    async fn spawn(&self, _config: SessionConfig) -> anyhow::Result<BackendHandle> {
        let (commands, command_rx) = mpsc::channel(CHANNEL_CAPACITY);
        let (event_tx, events) = mpsc::channel(CHANNEL_CAPACITY);
        // Queued before `spawn` returns, so it is always the first event a caller sees.
        event_tx.try_send(AgentEvent::SessionStarted {
            backend: "fake".into(),
            model: Some("fake-1".into()),
            backend_session_id: None,
        })?;
        tokio::spawn(script(command_rx, event_tx).with_current_subscriber());
        Ok(BackendHandle { commands, events })
    }
}

/// Runs until `Shutdown`, `crash`, or the command channel closes, then emits
/// `SessionExited` and drops `events`, which closes the stream.
async fn script(mut commands: mpsc::Receiver<AgentCommand>, events: mpsc::Sender<AgentEvent>) {
    let mut stubborn = false;
    let mut tool_calls = 0u32;
    let code = loop {
        let text = match commands.recv().await {
            Some(AgentCommand::UserMessage(text)) => text,
            // Nothing to interrupt between turns.
            Some(AgentCommand::Interrupt) => continue,
            // Nothing pending between turns.
            Some(AgentCommand::Approval { .. }) => continue,
            Some(AgentCommand::Shutdown) => {
                if stubborn {
                    tokio::time::sleep(STUBBORN_DELAY).await;
                }
                break Some(0);
            }
            None => break None,
        };
        stubborn |= text == "stubborn";
        if text == "crash" {
            let _ = events
                .send(AgentEvent::BackendError {
                    message: "crashed".into(),
                })
                .await;
            break Some(1);
        }
        if text == "tool" {
            tool_calls += 1;
            for event in tool_turn(format!("t{tool_calls}")) {
                let _ = events.send(event).await;
            }
            continue;
        }
        if text == "approve" {
            let _ = events
                .send(AgentEvent::ApprovalRequested {
                    id: APPROVAL_ID.into(),
                    tool: "shell".into(),
                    kind: ToolKind::Shell,
                    input: serde_json::json!({"command": "echo hi"}),
                })
                .await;
            let reply = match wait_approval(&mut commands).await {
                ApprovalOutcome::Answered(true) => "approved",
                ApprovalOutcome::Answered(false) => "denied",
                ApprovalOutcome::Interrupted => {
                    let _ = events
                        .send(AgentEvent::TurnCompleted {
                            is_error: true,
                            result: None,
                            turn: None,
                        })
                        .await;
                    continue;
                }
                ApprovalOutcome::Exit(code) => break code,
            };
            for event in [
                AgentEvent::AssistantText {
                    text: reply.into(),
                    partial: false,
                },
                AgentEvent::TurnCompleted {
                    is_error: false,
                    result: Some(reply.into()),
                    turn: None,
                },
            ] {
                let _ = events.send(event).await;
            }
            continue;
        }
        if let Some((count, paced)) = burst_count(&text) {
            for line in 1..=count {
                let _ = events
                    .send(AgentEvent::AssistantText {
                        text: format!("line {line}"),
                        partial: false,
                    })
                    .await;
                if paced && line % DRIP_BATCH == 0 {
                    tokio::time::sleep(DRIP_PAUSE).await;
                }
            }
            let _ = events
                .send(AgentEvent::TurnCompleted {
                    is_error: false,
                    result: Some(format!("burst of {count}")),
                    turn: None,
                })
                .await;
            continue;
        }
        for chunk in ["echo: ", text.as_str()] {
            let _ = events
                .send(AgentEvent::AssistantText {
                    text: chunk.into(),
                    partial: true,
                })
                .await;
        }
        if text == "slow" {
            match wait_slow(&mut commands).await {
                SlowOutcome::Finished => {}
                SlowOutcome::Interrupted => {
                    let _ = events
                        .send(AgentEvent::TurnCompleted {
                            is_error: true,
                            result: None,
                            turn: None,
                        })
                        .await;
                    continue;
                }
                SlowOutcome::Exit(code) => break code,
            }
        }
        let reply = format!("echo: {text}");
        for event in [
            AgentEvent::AssistantText {
                text: reply.clone(),
                partial: false,
            },
            AgentEvent::Usage {
                input_tokens: 1,
                output_tokens: 1,
                cost_usd: None,
            },
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some(reply),
                turn: None,
            },
        ] {
            let _ = events.send(event).await;
        }
    };
    let _ = events.send(AgentEvent::SessionExited { code }).await;
}

/// N and whether the turn pauses on its way, if `text` is `burst N` (it
/// does not) or `drip N` (it does).
fn burst_count(text: &str) -> Option<(u32, bool)> {
    let (count, paced) = match text.strip_prefix("burst ") {
        Some(count) => (count, false),
        None => (text.strip_prefix("drip ")?, true),
    };
    Some((count.parse().ok()?, paced))
}

/// The events of a `tool` turn, with tool call `id`.
fn tool_turn(id: String) -> [AgentEvent; 4] {
    let reply = "note.txt says hi";
    [
        AgentEvent::ToolCall {
            id: id.clone(),
            name: "read".into(),
            kind: ToolKind::Read,
            input: serde_json::json!({"file_path": "note.txt"}),
        },
        AgentEvent::ToolResult {
            id,
            output: serde_json::json!("hi"),
            is_error: false,
        },
        AgentEvent::AssistantText {
            text: reply.into(),
            partial: false,
        },
        AgentEvent::TurnCompleted {
            is_error: false,
            result: Some(reply.into()),
            turn: None,
        },
    ]
}

enum SlowOutcome {
    Finished,
    Interrupted,
    Exit(Option<i32>),
}

/// Waits `SLOW_DELAY`, watching for commands. Messages that arrive meanwhile
/// are dropped: the fake handles one turn at a time.
async fn wait_slow(commands: &mut mpsc::Receiver<AgentCommand>) -> SlowOutcome {
    let delay = tokio::time::sleep(SLOW_DELAY);
    tokio::pin!(delay);
    loop {
        tokio::select! {
            () = &mut delay => return SlowOutcome::Finished,
            command = commands.recv() => match command {
                Some(AgentCommand::Interrupt) => return SlowOutcome::Interrupted,
                Some(AgentCommand::Shutdown) => return SlowOutcome::Exit(Some(0)),
                Some(AgentCommand::UserMessage(_) | AgentCommand::Approval { .. }) => {}
                None => return SlowOutcome::Exit(None),
            },
        }
    }
}

enum ApprovalOutcome {
    Answered(bool),
    Interrupted,
    Exit(Option<i32>),
}

/// Waits for the answer to approval [`APPROVAL_ID`]. Answers to other ids
/// and messages that arrive meanwhile are dropped.
async fn wait_approval(commands: &mut mpsc::Receiver<AgentCommand>) -> ApprovalOutcome {
    loop {
        match commands.recv().await {
            Some(AgentCommand::Approval { id, approved }) if id == APPROVAL_ID => {
                return ApprovalOutcome::Answered(approved);
            }
            Some(AgentCommand::Approval { .. } | AgentCommand::UserMessage(_)) => {}
            Some(AgentCommand::Interrupt) => return ApprovalOutcome::Interrupted,
            Some(AgentCommand::Shutdown) => return ApprovalOutcome::Exit(Some(0)),
            None => return ApprovalOutcome::Exit(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn spawn() -> BackendHandle {
        let config = SessionConfig {
            cwd: std::env::temp_dir(),
            permission_mode: None,
        };
        let mut handle = FakeBackend.spawn(config).await.unwrap();
        assert_eq!(
            next(&mut handle).await,
            Some(AgentEvent::SessionStarted {
                backend: "fake".into(),
                model: Some("fake-1".into()),
                backend_session_id: None,
            })
        );
        handle
    }

    async fn next(handle: &mut BackendHandle) -> Option<AgentEvent> {
        tokio::time::timeout(Duration::from_secs(5), handle.events.recv())
            .await
            .expect("timed out waiting for a fake event")
    }

    async fn next_n(handle: &mut BackendHandle, n: usize) -> Vec<AgentEvent> {
        let mut out = Vec::new();
        for _ in 0..n {
            out.push(next(handle).await.expect("event stream ended early"));
        }
        out
    }

    async fn send(handle: &BackendHandle, command: AgentCommand) {
        handle.commands.send(command).await.unwrap();
    }

    fn partial(text: &str) -> AgentEvent {
        AgentEvent::AssistantText {
            text: text.into(),
            partial: true,
        }
    }

    #[tokio::test]
    async fn echoes_a_message() {
        let mut h = spawn().await;
        send(&h, AgentCommand::UserMessage("hi".into())).await;
        assert_eq!(
            next_n(&mut h, 5).await,
            vec![
                partial("echo: "),
                partial("hi"),
                AgentEvent::AssistantText {
                    text: "echo: hi".into(),
                    partial: false
                },
                AgentEvent::Usage {
                    input_tokens: 1,
                    output_tokens: 1,
                    cost_usd: None
                },
                AgentEvent::TurnCompleted {
                    is_error: false,
                    result: Some("echo: hi".into()),
                    turn: None,
                },
            ]
        );
    }

    #[tokio::test]
    async fn burst_emits_that_many_texts_and_ends_the_turn() {
        let mut h = spawn().await;
        send(&h, AgentCommand::UserMessage("burst 300".into())).await;
        let events = next_n(&mut h, 301).await;
        for (i, event) in events[..300].iter().enumerate() {
            let expected = AgentEvent::AssistantText {
                text: format!("line {}", i + 1),
                partial: false,
            };
            assert_eq!(event, &expected);
        }
        assert_eq!(
            events[300],
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("burst of 300".into()),
                turn: None,
            }
        );
        // `drip` is the same turn, with pauses.
        send(&h, AgentCommand::UserMessage("drip 120".into())).await;
        let events = next_n(&mut h, 121).await;
        assert_eq!(
            events[119],
            AgentEvent::AssistantText {
                text: "line 120".into(),
                partial: false,
            }
        );
        assert_eq!(
            events[120],
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("burst of 120".into()),
                turn: None,
            }
        );
        // Not a number: an ordinary message.
        send(&h, AgentCommand::UserMessage("burst x".into())).await;
        assert_eq!(next(&mut h).await, Some(partial("echo: ")));
    }

    #[tokio::test]
    async fn slow_turn_can_be_interrupted() {
        let mut h = spawn().await;
        send(&h, AgentCommand::UserMessage("slow".into())).await;
        assert_eq!(
            next_n(&mut h, 2).await,
            vec![partial("echo: "), partial("slow")]
        );
        send(&h, AgentCommand::Interrupt).await;
        assert_eq!(
            next(&mut h).await,
            Some(AgentEvent::TurnCompleted {
                is_error: true,
                result: None,
                turn: None,
            })
        );
        // The session survives the interrupt.
        send(&h, AgentCommand::UserMessage("again".into())).await;
        assert_eq!(next(&mut h).await, Some(partial("echo: ")));
    }

    #[tokio::test]
    async fn slow_turn_completes_without_interrupt() {
        let mut h = spawn().await;
        send(&h, AgentCommand::UserMessage("slow".into())).await;
        assert_eq!(
            next_n(&mut h, 5).await,
            vec![
                partial("echo: "),
                partial("slow"),
                AgentEvent::AssistantText {
                    text: "echo: slow".into(),
                    partial: false
                },
                AgentEvent::Usage {
                    input_tokens: 1,
                    output_tokens: 1,
                    cost_usd: None
                },
                AgentEvent::TurnCompleted {
                    is_error: false,
                    result: Some("echo: slow".into()),
                    turn: None,
                },
            ]
        );
    }

    #[tokio::test]
    async fn crash_exits_with_code_1() {
        let mut h = spawn().await;
        send(&h, AgentCommand::UserMessage("crash".into())).await;
        assert_eq!(
            next_n(&mut h, 2).await,
            vec![
                AgentEvent::BackendError {
                    message: "crashed".into()
                },
                AgentEvent::SessionExited { code: Some(1) },
            ]
        );
        assert_eq!(next(&mut h).await, None, "the event channel must close");
    }

    #[tokio::test]
    async fn stubborn_takes_its_time_to_shut_down() {
        let mut h = spawn().await;
        send(&h, AgentCommand::UserMessage("stubborn".into())).await;
        let turn = next_n(&mut h, 5).await;
        assert!(matches!(turn[4], AgentEvent::TurnCompleted { .. }));
        let asked = tokio::time::Instant::now();
        send(&h, AgentCommand::Shutdown).await;
        assert_eq!(
            next(&mut h).await,
            Some(AgentEvent::SessionExited { code: Some(0) })
        );
        assert!(asked.elapsed() >= STUBBORN_DELAY, "{:?}", asked.elapsed());
    }

    fn approval_requested() -> AgentEvent {
        AgentEvent::ApprovalRequested {
            id: "a1".into(),
            tool: "shell".into(),
            kind: ToolKind::Shell,
            input: serde_json::json!({"command": "echo hi"}),
        }
    }

    fn answered(text: &str) -> Vec<AgentEvent> {
        vec![
            AgentEvent::AssistantText {
                text: text.into(),
                partial: false,
            },
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some(text.into()),
                turn: None,
            },
        ]
    }

    fn approval(id: &str, approved: bool) -> AgentCommand {
        AgentCommand::Approval {
            id: id.into(),
            approved,
        }
    }

    /// What a `tool` turn with tool call `id` must emit, spelled out.
    fn expected_tool_turn(id: &str) -> Vec<AgentEvent> {
        vec![
            AgentEvent::ToolCall {
                id: id.into(),
                name: "read".into(),
                kind: ToolKind::Read,
                input: serde_json::json!({"file_path": "note.txt"}),
            },
            AgentEvent::ToolResult {
                id: id.into(),
                output: serde_json::json!("hi"),
                is_error: false,
            },
            AgentEvent::AssistantText {
                text: "note.txt says hi".into(),
                partial: false,
            },
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("note.txt says hi".into()),
                turn: None,
            },
        ]
    }

    #[tokio::test]
    async fn tool_reads_a_file_with_a_fresh_call_id_each_time() {
        let mut h = spawn().await;
        for id in ["t1", "t2"] {
            send(&h, AgentCommand::UserMessage("tool".into())).await;
            assert_eq!(next_n(&mut h, 4).await, expected_tool_turn(id));
        }
    }

    #[tokio::test]
    async fn approve_waits_for_the_answer() {
        for (approved, reply) in [(true, "approved"), (false, "denied")] {
            let mut h = spawn().await;
            send(&h, AgentCommand::UserMessage("approve".into())).await;
            assert_eq!(next(&mut h).await, Some(approval_requested()));
            // Nothing more until the answer; another id is not the answer.
            send(&h, approval("other", true)).await;
            let early = tokio::time::timeout(Duration::from_millis(100), h.events.recv()).await;
            assert!(early.is_err(), "emitted before the answer: {early:?}");
            send(&h, approval("a1", approved)).await;
            assert_eq!(next_n(&mut h, 2).await, answered(reply));
        }
    }

    #[tokio::test]
    async fn a_pending_approval_can_be_interrupted() {
        let mut h = spawn().await;
        send(&h, AgentCommand::UserMessage("approve".into())).await;
        assert_eq!(next(&mut h).await, Some(approval_requested()));
        send(&h, AgentCommand::Interrupt).await;
        assert_eq!(
            next(&mut h).await,
            Some(AgentEvent::TurnCompleted {
                is_error: true,
                result: None,
                turn: None,
            })
        );
        // A late answer is ignored; the session goes on.
        send(&h, approval("a1", true)).await;
        send(&h, AgentCommand::UserMessage("again".into())).await;
        assert_eq!(next(&mut h).await, Some(partial("echo: ")));
    }

    #[tokio::test]
    async fn a_pending_approval_ends_at_shutdown() {
        let mut h = spawn().await;
        send(&h, AgentCommand::UserMessage("approve".into())).await;
        assert_eq!(next(&mut h).await, Some(approval_requested()));
        send(&h, AgentCommand::Shutdown).await;
        assert_eq!(
            next(&mut h).await,
            Some(AgentEvent::SessionExited { code: Some(0) })
        );
    }

    #[tokio::test]
    async fn shutdown_exits_with_code_0() {
        let mut h = spawn().await;
        send(&h, AgentCommand::Shutdown).await;
        assert_eq!(
            next(&mut h).await,
            Some(AgentEvent::SessionExited { code: Some(0) })
        );
        assert_eq!(next(&mut h).await, None, "the event channel must close");
    }
}
