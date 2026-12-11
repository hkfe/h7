//! An in-process scripted backend for tests. It echoes every message back;
//! the messages `slow` and `crash` trigger the interrupt and crash scripts.
//! After the message `stubborn` it takes [`STUBBORN_DELAY`] to obey
//! `Shutdown`, ignoring every command meanwhile, so closing it takes time.

use std::time::Duration;

use h7_protocol::event::AgentEvent;
use tokio::sync::mpsc;
use tracing::instrument::WithSubscriber;

use super::{Backend, BackendCommand, BackendHandle, SessionConfig};

const CHANNEL_CAPACITY: usize = 64;
/// How long a `slow` turn waits between its partial and final text.
const SLOW_DELAY: Duration = Duration::from_millis(500);
/// How long a session told `stubborn` waits before it obeys `Shutdown`.
/// Shorter than the session close timeout, so the close still succeeds.
pub const STUBBORN_DELAY: Duration = Duration::from_secs(2);

pub struct FakeBackend;

#[async_trait::async_trait]
impl Backend for FakeBackend {
    fn name(&self) -> &'static str {
        "fake"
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
async fn script(mut commands: mpsc::Receiver<BackendCommand>, events: mpsc::Sender<AgentEvent>) {
    let mut stubborn = false;
    let code = loop {
        let text = match commands.recv().await {
            Some(BackendCommand::UserMessage(text)) => text,
            // Nothing to interrupt between turns.
            Some(BackendCommand::Interrupt) => continue,
            Some(BackendCommand::Shutdown) => {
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

enum SlowOutcome {
    Finished,
    Interrupted,
    Exit(Option<i32>),
}

/// Waits `SLOW_DELAY`, watching for commands. Messages that arrive meanwhile
/// are dropped: the fake handles one turn at a time.
async fn wait_slow(commands: &mut mpsc::Receiver<BackendCommand>) -> SlowOutcome {
    let delay = tokio::time::sleep(SLOW_DELAY);
    tokio::pin!(delay);
    loop {
        tokio::select! {
            () = &mut delay => return SlowOutcome::Finished,
            command = commands.recv() => match command {
                Some(BackendCommand::Interrupt) => return SlowOutcome::Interrupted,
                Some(BackendCommand::Shutdown) => return SlowOutcome::Exit(Some(0)),
                Some(BackendCommand::UserMessage(_)) => {}
                None => return SlowOutcome::Exit(None),
            },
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

    async fn send(handle: &BackendHandle, command: BackendCommand) {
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
        send(&h, BackendCommand::UserMessage("hi".into())).await;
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
    async fn slow_turn_can_be_interrupted() {
        let mut h = spawn().await;
        send(&h, BackendCommand::UserMessage("slow".into())).await;
        assert_eq!(
            next_n(&mut h, 2).await,
            vec![partial("echo: "), partial("slow")]
        );
        send(&h, BackendCommand::Interrupt).await;
        assert_eq!(
            next(&mut h).await,
            Some(AgentEvent::TurnCompleted {
                is_error: true,
                result: None,
                turn: None,
            })
        );
        // The session survives the interrupt.
        send(&h, BackendCommand::UserMessage("again".into())).await;
        assert_eq!(next(&mut h).await, Some(partial("echo: ")));
    }

    #[tokio::test]
    async fn slow_turn_completes_without_interrupt() {
        let mut h = spawn().await;
        send(&h, BackendCommand::UserMessage("slow".into())).await;
        let events = next_n(&mut h, 5).await;
        assert_eq!(
            events[4],
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("echo: slow".into()),
                turn: None,
            }
        );
    }

    #[tokio::test]
    async fn crash_exits_with_code_1() {
        let mut h = spawn().await;
        send(&h, BackendCommand::UserMessage("crash".into())).await;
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
        send(&h, BackendCommand::UserMessage("stubborn".into())).await;
        let turn = next_n(&mut h, 5).await;
        assert!(matches!(turn[4], AgentEvent::TurnCompleted { .. }));
        let asked = tokio::time::Instant::now();
        send(&h, BackendCommand::Shutdown).await;
        assert_eq!(
            next(&mut h).await,
            Some(AgentEvent::SessionExited { code: Some(0) })
        );
        assert!(asked.elapsed() >= STUBBORN_DELAY, "{:?}", asked.elapsed());
    }

    #[tokio::test]
    async fn shutdown_exits_with_code_0() {
        let mut h = spawn().await;
        send(&h, BackendCommand::Shutdown).await;
        assert_eq!(
            next(&mut h).await,
            Some(AgentEvent::SessionExited { code: Some(0) })
        );
        assert_eq!(next(&mut h).await, None, "the event channel must close");
    }
}
