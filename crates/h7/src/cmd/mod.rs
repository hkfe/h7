//! Subcommand implementations that talk to the server.

pub mod approve;
pub mod attach;
pub mod close;
pub mod config;
pub mod install;
pub mod ls;
pub mod mcp_bridge;
pub mod plugin;
pub mod plugin_test;
pub mod profile;
pub mod registry;
pub mod run;
pub mod send;
pub mod server;
pub mod theme;

use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

use anyhow::{Context, bail};
use h7_client::{Client, ConnectOptions};
use h7_protocol::event::AgentEvent;
use h7_protocol::methods::{
    ClientKind, Empty, SessionEventParams, SessionIdParams, capability, method,
};
use tokio::signal::ctrl_c;

use crate::render::{Terminals, render};

/// Exit status of a command stopped by Ctrl+C (128 + SIGINT).
const EXIT_INTERRUPTED: u8 = 130;

/// Builds the tokio runtime used by the server and client commands. The
/// screensaver stays synchronous and never calls this.
pub fn runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?)
}

/// Connects as a CLI client; starts the server first when `autostart` is set.
pub async fn connect(autostart: bool) -> anyhow::Result<Client> {
    connect_with(autostart, vec![]).await
}

/// Like [`connect`], telling the server which optional capabilities the
/// client uses (`h7_protocol::methods::capability`).
pub async fn connect_with(autostart: bool, capabilities: Vec<String>) -> anyhow::Result<Client> {
    Ok(Client::connect(ConnectOptions {
        autostart,
        kind: ClientKind::Cli,
        capabilities,
    })
    .await?)
}

/// When `follow` stops reading events.
pub enum Stop {
    /// After the first turn that completes following a user message (the one
    /// in the replay counts), or when the session exits. The fallback for a
    /// server without turns.
    TurnCompleted,
    /// Skips every event before this turn's user message (other turns, queued
    /// ahead of it), then stops when this turn completes or the session exits.
    /// A turn whose message never reached the backend has no user message:
    /// its `TurnCompleted` is shown and ends the stream. A later turn's user
    /// message or end means this turn's end was missed: following stops there
    /// and the turn counts as failed.
    Turn(u64),
    /// Like [`Stop::Turn`], but every event before the turn's user message is
    /// shown too: the caller owns the whole session (`h7 run`), so a startup
    /// error belongs to it.
    ThroughTurn(u64),
    /// When the session exits.
    SessionExited,
    /// After the event with this seq (at once if it is 0): the end of a replay.
    UpTo(u64),
}

/// True if the server numbers turns (the `"turns"` capability).
pub fn has_turns(client: &Client) -> bool {
    client
        .hello()
        .capabilities
        .iter()
        .any(|c| c == capability::TURNS)
}

/// For `h7 send`: follow turn `turn` if the server tracks turns and gave one;
/// otherwise (a server without `"turns"`) stop at the next completed turn.
pub fn stop_for(turns: bool, turn: Option<u64>) -> Stop {
    match turn {
        Some(turn) if turns => Stop::Turn(turn),
        _ => Stop::TurnCompleted,
    }
}

/// For `h7 run`: as [`stop_for`], but the session's events before the turn are shown.
pub fn stop_for_run(turns: bool, turn: Option<u64>) -> Stop {
    match stop_for(turns, turn) {
        Stop::Turn(turn) => Stop::ThroughTurn(turn),
        other => other,
    }
}

/// What Ctrl+C does while following.
pub enum OnCtrlC {
    /// Ask the session to interrupt its turn; a second Ctrl+C gives up. While
    /// the user message of a followed turn has not been seen, the first
    /// Ctrl+C gives up at once (see [`ctrl_c_action`]).
    InterruptThenExit,
    /// Stop following.
    Exit,
}

/// What `follow` does on a Ctrl+C.
#[derive(Debug, PartialEq, Eq)]
enum CtrlCAction {
    /// Ask the session to interrupt its turn in flight, and keep following.
    Interrupt,
    /// Stop following.
    Exit,
    /// Stop following without interrupting: turn N's user message has not
    /// been seen, so the turn in flight may be another one.
    ExitNotStarted(u64),
}

/// Decides what the `interrupts`-th Ctrl+C (from 1) does.
fn ctrl_c_action(
    stop: &Stop,
    seen_user_message: bool,
    interrupts: u32,
    on_ctrl_c: &OnCtrlC,
) -> CtrlCAction {
    if let Stop::Turn(turn) = *stop
        && !seen_user_message
    {
        return CtrlCAction::ExitNotStarted(turn);
    }
    if interrupts == 1 && matches!(on_ctrl_c, OnCtrlC::InterruptThenExit) {
        CtrlCAction::Interrupt
    } else {
        CtrlCAction::Exit
    }
}

/// What `follow` does with an event.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// Not part of what is followed: neither shown nor counted.
    Skip,
    /// Shown and counted.
    Show,
    /// Turn `.0` has started or ended, after the followed one: the followed
    /// turn's end was missed. Not shown; following stops.
    Overtaken(u64),
}

fn verdict(stop: &Stop, seen_user_message: bool, event: &AgentEvent) -> Verdict {
    let (Stop::Turn(ours) | Stop::ThroughTurn(ours)) = *stop else {
        return Verdict::Show;
    };
    let turn = match event {
        AgentEvent::UserMessage { turn, .. } | AgentEvent::TurnCompleted { turn, .. } => *turn,
        _ => None,
    };
    if let Some(later) = turn.filter(|t| *t > ours) {
        return Verdict::Overtaken(later);
    }
    if matches!(stop, Stop::ThroughTurn(_))
        || seen_user_message
        || turn == Some(ours)
        || matches!(event, AgentEvent::SessionExited { .. })
    {
        Verdict::Show
    } else {
        // Not ours yet: an earlier turn, or the tail of one.
        Verdict::Skip
    }
}

/// How a followed stream ended.
pub struct Followed {
    /// The turn ended in error, the backend reported one, or the session exited non-zero.
    pub failed: bool,
    pub interrupted: bool,
}

impl Followed {
    pub fn exit_code(&self) -> ExitCode {
        if self.interrupted {
            ExitCode::from(EXIT_INTERRUPTED)
        } else if self.failed {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        }
    }
}

/// Renders the session's events to the terminal as they arrive, until `stop`.
/// The caller must already have subscribed to `session_id`.
pub async fn follow(
    client: &mut Client,
    session_id: &str,
    stop: Stop,
    on_ctrl_c: OnCtrlC,
) -> anyhow::Result<Followed> {
    let mut followed = Followed {
        failed: false,
        interrupted: false,
    };
    if matches!(stop, Stop::UpTo(0)) {
        return Ok(followed);
    }
    let mut seen_user_message = false;
    let mut interrupts = 0;
    // One live future at a time, so a Ctrl+C between two loop turns is not lost.
    let mut signal = Box::pin(ctrl_c());
    loop {
        let notification = tokio::select! {
            notification = client.next_notification() => notification,
            result = &mut signal => {
                result.context("cannot listen for Ctrl+C")?;
                signal = Box::pin(ctrl_c());
                interrupts += 1;
                match ctrl_c_action(&stop, seen_user_message, interrupts, &on_ctrl_c) {
                    CtrlCAction::Interrupt => {
                        let params = SessionIdParams { session_id: session_id.to_string() };
                        let _: Empty = client.request(method::SESSION_INTERRUPT, params).await?;
                        continue;
                    }
                    CtrlCAction::ExitNotStarted(turn) => {
                        eprintln!("turn {turn} may not have started yet; it was not interrupted");
                    }
                    CtrlCAction::Exit => {}
                }
                followed.interrupted = true;
                return Ok(followed);
            }
        };
        let Some(notification) = notification else {
            bail!("server connection closed");
        };
        if notification.method != method::SESSION_EVENT {
            continue;
        }
        let params: SessionEventParams = serde_json::from_value(notification.params)
            .context("malformed session.event notification")?;
        if params.session_id != session_id {
            continue;
        }
        let event = params.event;
        match verdict(&stop, seen_user_message, &event) {
            Verdict::Skip => continue,
            Verdict::Show => {}
            Verdict::Overtaken(later) => {
                eprintln!(
                    "turn {later} began before the end of the followed turn was seen; stopping"
                );
                followed.failed = true;
                return Ok(followed);
            }
        }
        render_event(&event)?;
        match &event {
            AgentEvent::UserMessage { .. } => seen_user_message = true,
            AgentEvent::TurnCompleted { is_error, .. } => followed.failed |= *is_error,
            AgentEvent::BackendError { .. } => followed.failed = true,
            AgentEvent::SessionExited { code } => followed.failed |= code.is_some_and(|c| c != 0),
            _ => {}
        }
        let done = match (&stop, &event) {
            (_, AgentEvent::SessionExited { .. }) => true,
            (Stop::TurnCompleted, AgentEvent::TurnCompleted { .. }) => seen_user_message,
            (
                Stop::Turn(ours) | Stop::ThroughTurn(ours),
                AgentEvent::TurnCompleted { turn, .. },
            ) => *turn == Some(*ours),
            (Stop::UpTo(last), _) => params.seq >= *last,
            _ => false,
        };
        if done {
            return Ok(followed);
        }
    }
}

/// Writes `event`; text from the backend shown on a terminal has its control
/// characters escaped.
fn render_event(event: &AgentEvent) -> io::Result<()> {
    let mut out = io::stdout().lock();
    let mut err = io::stderr().lock();
    let terminals = Terminals {
        out: out.is_terminal(),
        err: err.is_terminal(),
        reasoning: crate::render::reasoning_shown(),
    };
    render(event, &mut out, &mut err, terminals)?;
    out.flush()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::time::Duration;

    use h7_protocol::methods::{
        SessionCreateResult, SessionListResult, SessionSendResult, SessionSubscribeResult,
    };
    use h7_protocol::test_support::TempHome;
    use h7_server::{ServerConfig, run};
    use serde_json::{Value, json};

    use super::*;

    async fn connect_retry() -> Client {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            match connect(false).await {
                Ok(client) => return client,
                Err(e) if tokio::time::Instant::now() >= deadline => panic!("connect: {e}"),
                Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    }

    /// The session events still queued for `client`, waiting `quiet` for more.
    async fn leftover_events(client: &mut Client, quiet: Duration) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        while let Ok(Some(n)) = tokio::time::timeout(quiet, client.next_notification()).await {
            if n.method == method::SESSION_EVENT {
                let p: SessionEventParams = serde_json::from_value(n.params).unwrap();
                events.push(p.event);
            }
        }
        events
    }

    /// A scripted server: answers hello with `capabilities`, sends `events` as
    /// `session.event` notifications for session `s1` (seq from 1), then stays
    /// connected until the client goes.
    fn scripted_server(
        capabilities: Vec<&'static str>,
        events: Vec<Value>,
    ) -> tokio::task::JoinHandle<()> {
        use h7_protocol::codec::{MessageReader, write_message};
        use h7_protocol::rpc::{Message, Notification, Response};
        use h7_protocol::transport;

        let listener = transport::bind().unwrap();
        tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            let (read, mut write) = tokio::io::split(stream);
            let mut reader = MessageReader::new(read);
            let Ok(Some(Message::Request(hello))) = reader.next().await else {
                panic!("expected hello");
            };
            let result = json!({
                "protocol_version": h7_protocol::PROTOCOL_VERSION,
                "server_version": "scripted",
                "client_id": 1,
                "capabilities": capabilities,
            });
            write_message(
                &mut write,
                &Message::Response(Response::ok(hello.id, result)),
            )
            .await
            .unwrap();
            for (seq, event) in (1..).zip(events) {
                let params = json!({"session_id": "s1", "seq": seq, "event": event});
                let n = Notification::new(method::SESSION_EVENT, params);
                write_message(&mut write, &Message::Notification(n))
                    .await
                    .unwrap();
            }
            // Stay connected until the client is done.
            while let Ok(Some(_)) = reader.next().await {}
        })
    }

    /// A newer server may send event types this client does not know: they
    /// are skipped, and following goes on to the events after them.
    #[tokio::test]
    async fn follow_skips_an_unknown_event_type() {
        let _home = TempHome::new();
        let server = scripted_server(
            vec![],
            vec![
                json!({"type": "plan_updated", "steps": ["a"]}),
                json!({"type": "user_message", "text": "q"}),
            ],
        );
        let mut client = connect(false).await.unwrap();
        let followed = tokio::time::timeout(
            Duration::from_secs(5),
            follow(&mut client, "s1", Stop::UpTo(2), OnCtrlC::Exit),
        )
        .await
        .expect("follow never reached the event after the unknown one")
        .unwrap();
        assert!(!followed.failed && !followed.interrupted);
        drop(client);
        server.abort();
    }

    /// A turn whose message never reached the backend has no user message,
    /// only its `TurnCompleted`; following it must still end there, and skip
    /// the turn queued ahead of it.
    #[tokio::test]
    async fn follow_by_turn_ends_at_a_turn_without_a_user_message() {
        let _home = TempHome::new();
        let server = scripted_server(
            vec![capability::TURNS],
            vec![
                json!({"type": "user_message", "text": "first", "turn": 1}),
                json!({"type": "turn_completed", "is_error": false, "result": "ok", "turn": 1}),
                json!({"type": "turn_completed", "is_error": true, "result": "dropped", "turn": 2}),
            ],
        );
        let mut client = connect(false).await.unwrap();
        assert!(matches!(
            stop_for(has_turns(&client), Some(2)),
            Stop::Turn(2)
        ));
        let followed = tokio::time::timeout(
            Duration::from_secs(5),
            follow(&mut client, "s1", Stop::Turn(2), OnCtrlC::Exit),
        )
        .await
        .expect("follow never saw its turn end")
        .unwrap();
        // Turn 1 succeeded, so the failure is turn 2's own.
        assert!(followed.failed && !followed.interrupted);
        drop(client);
        server.abort();
    }

    /// Against a server without turns, following falls back to the next
    /// completed turn, even when given a turn id.
    #[tokio::test]
    async fn without_turns_follow_falls_back_to_the_next_turn() {
        let _home = TempHome::new();
        let server = scripted_server(
            vec![],
            vec![
                json!({"type": "user_message", "text": "q"}),
                json!({"type": "turn_completed", "is_error": false, "result": null}),
            ],
        );
        let mut client = connect(false).await.unwrap();
        let stop = stop_for(has_turns(&client), Some(7));
        assert!(matches!(stop, Stop::TurnCompleted));
        let followed = tokio::time::timeout(
            Duration::from_secs(5),
            follow(&mut client, "s1", stop, OnCtrlC::Exit),
        )
        .await
        .expect("follow never stopped")
        .unwrap();
        assert!(!followed.failed && !followed.interrupted);
        drop(client);
        server.abort();
    }

    fn user_message(turn: u64) -> AgentEvent {
        AgentEvent::UserMessage {
            text: "q".into(),
            turn: Some(turn),
        }
    }

    fn turn_end(turn: Option<u64>) -> AgentEvent {
        AgentEvent::TurnCompleted {
            is_error: false,
            result: None,
            turn,
        }
    }

    /// A later turn's user message or end, seen while following turn 2,
    /// means turn 2's end was missed: stop there without showing it.
    #[test]
    fn a_later_turn_overtakes_the_followed_one() {
        for seen in [false, true] {
            for stop in [Stop::Turn(2), Stop::ThroughTurn(2)] {
                assert_eq!(
                    verdict(&stop, seen, &user_message(3)),
                    Verdict::Overtaken(3)
                );
                assert_eq!(
                    verdict(&stop, seen, &turn_end(Some(4))),
                    Verdict::Overtaken(4)
                );
                assert_eq!(verdict(&stop, seen, &turn_end(Some(2))), Verdict::Show);
            }
        }
        // Other stops never look at turns.
        assert_eq!(
            verdict(&Stop::TurnCompleted, true, &user_message(9)),
            Verdict::Show
        );
        assert_eq!(
            verdict(&Stop::SessionExited, false, &turn_end(Some(9))),
            Verdict::Show
        );
    }

    /// `h7 send` skips what comes before its turn; `h7 run` owns the whole
    /// session and shows it.
    #[test]
    fn only_run_shows_the_events_before_its_turn() {
        let error = AgentEvent::BackendError {
            message: "no such model".into(),
        };
        assert_eq!(verdict(&Stop::Turn(1), false, &error), Verdict::Skip);
        assert_eq!(verdict(&Stop::ThroughTurn(1), false, &error), Verdict::Show);
        assert_eq!(
            verdict(&Stop::Turn(2), false, &user_message(1)),
            Verdict::Skip
        );
        assert_eq!(
            verdict(&Stop::Turn(2), false, &user_message(2)),
            Verdict::Show
        );
        assert_eq!(verdict(&Stop::Turn(2), true, &error), Verdict::Show);
        let exited = AgentEvent::SessionExited { code: None };
        assert_eq!(verdict(&Stop::Turn(2), false, &exited), Verdict::Show);
        assert!(matches!(stop_for_run(true, Some(1)), Stop::ThroughTurn(1)));
        assert!(matches!(stop_for_run(false, Some(1)), Stop::TurnCompleted));
        assert!(matches!(stop_for_run(true, None), Stop::TurnCompleted));
    }

    #[test]
    fn ctrl_c_interrupts_only_a_turn_known_to_have_started() {
        let interrupt = OnCtrlC::InterruptThenExit;
        // Our user message not seen: the turn in flight may be another one.
        assert_eq!(
            ctrl_c_action(&Stop::Turn(3), false, 1, &interrupt),
            CtrlCAction::ExitNotStarted(3)
        );
        assert_eq!(
            ctrl_c_action(&Stop::Turn(3), false, 1, &OnCtrlC::Exit),
            CtrlCAction::ExitNotStarted(3)
        );
        // Seen: the first Ctrl+C interrupts, the second gives up.
        assert_eq!(
            ctrl_c_action(&Stop::Turn(3), true, 1, &interrupt),
            CtrlCAction::Interrupt
        );
        assert_eq!(
            ctrl_c_action(&Stop::Turn(3), true, 2, &interrupt),
            CtrlCAction::Exit
        );
        // `h7 run` and the fallback have nothing queued ahead of them.
        for stop in [Stop::ThroughTurn(1), Stop::TurnCompleted] {
            assert_eq!(
                ctrl_c_action(&stop, false, 1, &interrupt),
                CtrlCAction::Interrupt
            );
        }
        assert_eq!(
            ctrl_c_action(&Stop::SessionExited, false, 1, &OnCtrlC::Exit),
            CtrlCAction::Exit
        );
    }

    /// If turn 2's end never arrives, following stops at turn 3's user
    /// message instead of waiting for ever or printing turn 3, and fails.
    #[tokio::test]
    async fn follow_stops_when_a_later_turn_begins() {
        let _home = TempHome::new();
        let server = scripted_server(
            vec![capability::TURNS],
            vec![
                json!({"type": "user_message", "text": "ours", "turn": 2}),
                json!({"type": "assistant_text", "text": "part", "partial": true}),
                json!({"type": "user_message", "text": "theirs", "turn": 3}),
                json!({"type": "assistant_text", "text": "their answer", "partial": false}),
            ],
        );
        let mut client = connect(false).await.unwrap();
        let followed = tokio::time::timeout(
            Duration::from_secs(5),
            follow(&mut client, "s1", Stop::Turn(2), OnCtrlC::Exit),
        )
        .await
        .expect("follow waited for a turn end that will never come")
        .unwrap();
        assert!(followed.failed && !followed.interrupted);
        assert_eq!(followed.exit_code(), ExitCode::FAILURE);
        // Following stopped at turn 3's message: turn 3's answer is unread.
        let left = leftover_events(&mut client, Duration::from_millis(300)).await;
        assert_eq!(
            left,
            vec![AgentEvent::AssistantText {
                text: "their answer".into(),
                partial: false,
            }]
        );
        drop(client);
        server.abort();
    }

    /// `h7 run` owns the session from its start: a backend error before the
    /// prompt's user message is shown and fails the run.
    #[tokio::test]
    async fn run_counts_an_error_before_its_turn() {
        let _home = TempHome::new();
        let server = scripted_server(
            vec![capability::TURNS],
            vec![
                json!({"type": "backend_error", "message": "no such model"}),
                json!({"type": "user_message", "text": "q", "turn": 1}),
                json!({"type": "turn_completed", "is_error": false, "result": null, "turn": 1}),
            ],
        );
        let mut client = connect(false).await.unwrap();
        let stop = stop_for_run(has_turns(&client), Some(1));
        let followed = tokio::time::timeout(
            Duration::from_secs(5),
            follow(&mut client, "s1", stop, OnCtrlC::Exit),
        )
        .await
        .expect("follow never stopped")
        .unwrap();
        assert!(followed.failed && !followed.interrupted);
        drop(client);
        server.abort();
    }

    /// `h7 send` subscribes before it sends; another client's whole turn, with
    /// the same text, can land in between. It must be skipped, and following
    /// must end at the turn that answers our own message.
    #[tokio::test]
    async fn send_follows_its_own_turn_not_an_earlier_one() {
        let _home = TempHome::new();
        let server = tokio::spawn(run(ServerConfig {
            enable_fake_backend: true,
            handle_signals: false,
            take_start_lock: true,
            ..Default::default()
        }));
        let mut me = connect_retry().await;
        let mut other = connect_retry().await;
        let params = json!({"backend": "fake", "cwd": std::env::temp_dir()});
        let created: SessionCreateResult =
            me.request(method::SESSION_CREATE, params).await.unwrap();
        let id = created.session_id;
        let list: SessionListResult = me.request(method::SESSION_LIST, json!({})).await.unwrap();
        let from_seq = list.sessions[0].last_seq;
        let _: SessionSubscribeResult = me
            .request(
                method::SESSION_SUBSCRIBE,
                json!({"session_id": id, "from_seq": from_seq}),
            )
            .await
            .unwrap();

        // Another client's turn runs to completion first.
        let _: SessionSubscribeResult = other
            .request(
                method::SESSION_SUBSCRIBE,
                json!({"session_id": id, "from_seq": from_seq}),
            )
            .await
            .unwrap();
        let _: Value = other
            .request(
                method::SESSION_SEND,
                json!({"session_id": id, "text": "same"}),
            )
            .await
            .unwrap();
        let other_turn = async {
            loop {
                let n = other.next_notification().await.unwrap();
                if n.method == method::SESSION_EVENT {
                    let p: SessionEventParams = serde_json::from_value(n.params).unwrap();
                    if matches!(p.event, AgentEvent::TurnCompleted { .. }) {
                        break;
                    }
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(5), other_turn)
            .await
            .expect("the other turn never completed");

        let sent: SessionSendResult = me
            .request(
                method::SESSION_SEND,
                json!({"session_id": id, "text": "same"}),
            )
            .await
            .unwrap();
        assert_eq!(sent.turn, Some(2));
        let followed = tokio::time::timeout(
            Duration::from_secs(5),
            follow(&mut me, &id, Stop::Turn(2), OnCtrlC::Exit),
        )
        .await
        .expect("follow never stopped")
        .unwrap();
        assert!(!followed.failed && !followed.interrupted);
        // Stopping at the other turn would leave ours unread.
        let left = leftover_events(&mut me, Duration::from_millis(500)).await;
        assert!(
            left.is_empty(),
            "follow stopped early; still queued: {left:?}"
        );

        let _: Value = me
            .request(method::SERVER_SHUTDOWN, json!({}))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .expect("server did not stop")
            .unwrap()
            .unwrap();
    }
}
