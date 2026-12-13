//! `h7 send`: send a follow-up message and print events until its turn ends.
//! A session that is mid-turn queues the message on the server; only this
//! message's turn is printed. Against a server without turns (Milestone 1) a
//! busy session is refused, as it was then.

use std::process::ExitCode;

use clap::Args;
use h7_protocol::event::SessionState;
use h7_protocol::methods::{
    SessionInfo, SessionListResult, SessionSendParams, SessionSendResult, SessionSubscribeParams,
    SessionSubscribeResult, method,
};

use super::{OnCtrlC, connect, follow};

#[derive(Debug, Args)]
pub struct SendArgs {
    /// Session to send to.
    session_id: String,
    /// The message.
    text: String,
    /// Also print the agent's reasoning, dimmed, behind `∴`.
    #[arg(long)]
    reasoning: bool,
}

pub fn run(args: SendArgs) -> anyhow::Result<ExitCode> {
    crate::render::show_reasoning(args.reasoning);
    super::runtime()?.block_on(async {
        let mut client = connect(false).await?;
        // Subscribe from the current end of the log, before sending, so the
        // reply cannot be missed and earlier turns are not replayed. Turns
        // queued ahead of ours still arrive first; `Stop::Turn` skips them.
        let list: SessionListResult = client
            .request(method::SESSION_LIST, serde_json::json!({}))
            .await?;
        let session = list.sessions.iter().find(|s| s.id == args.session_id);
        let turns = super::has_turns(&client);
        if let Some(refusal) = refuse_send(turns, session) {
            anyhow::bail!(refusal);
        }
        let from_seq = session.map_or(0, |s| s.last_seq);
        // An unknown id is reported by `session.subscribe` just below.
        let _: SessionSubscribeResult = client
            .request(
                method::SESSION_SUBSCRIBE,
                SessionSubscribeParams {
                    session_id: args.session_id.clone(),
                    from_seq,
                },
            )
            .await?;
        // A Milestone 1 server answers `{}`, which reads as no turn.
        let sent: SessionSendResult = client
            .request(
                method::SESSION_SEND,
                SessionSendParams {
                    session_id: args.session_id.clone(),
                    text: args.text,
                    mentions: Vec::new(),
                },
            )
            .await?;
        let stop = super::stop_for(turns, sent.turn);
        let followed = follow(
            &mut client,
            &args.session_id,
            stop,
            OnCtrlC::InterruptThenExit,
        )
        .await?;
        Ok(followed.exit_code())
    })
}

/// Why a send must be refused, if it must. A server without turns cannot tell
/// a message sent mid-turn from the turn in progress, whose answer would then
/// be printed as ours, so a busy session is refused (the Milestone 1 rule; the
/// check is client-side, so two clients sending at once can still both get
/// through). A server with turns queues the message instead.
fn refuse_send(turns: bool, session: Option<&SessionInfo>) -> Option<String> {
    match session {
        Some(session) if !turns && session.state == SessionState::Running => Some(format!(
            "session {} is busy; wait for the current turn to finish",
            session.id
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::cmd::{Stop, stop_for};

    fn info(state: SessionState) -> SessionInfo {
        SessionInfo {
            id: "s1".into(),
            backend: "fake".into(),
            cwd: PathBuf::from("."),
            state,
            created_at_ms: 0,
            last_seq: 0,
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
    }

    #[test]
    fn without_turns_a_busy_session_is_refused() {
        let running = info(SessionState::Running);
        assert_eq!(
            refuse_send(false, Some(&running)).as_deref(),
            Some("session s1 is busy; wait for the current turn to finish")
        );
        for state in [SessionState::Starting, SessionState::Idle] {
            assert_eq!(refuse_send(false, Some(&info(state))), None, "{state:?}");
        }
        // An unknown id is left to `session.subscribe` to report.
        assert_eq!(refuse_send(false, None), None);
    }

    #[test]
    fn with_turns_a_busy_session_queues_the_message() {
        assert_eq!(refuse_send(true, Some(&info(SessionState::Running))), None);
    }

    #[test]
    fn without_turns_the_send_follows_the_next_turn() {
        assert!(matches!(stop_for(false, Some(3)), Stop::TurnCompleted));
        assert!(matches!(stop_for(true, Some(3)), Stop::Turn(3)));
        assert!(matches!(stop_for(true, None), Stop::TurnCompleted));
    }
}
