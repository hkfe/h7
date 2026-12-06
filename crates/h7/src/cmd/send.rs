//! `h7 send`: send a follow-up message and print events until the turn ends.
//! A session that is mid-turn is refused: the check is client-side, so two
//! clients sending at the same moment can still both get through.

use std::process::ExitCode;

use clap::Args;
use h7_protocol::event::SessionState;
use h7_protocol::methods::{
    Empty, SessionListResult, SessionSendParams, SessionSubscribeParams, SessionSubscribeResult,
    method,
};

use super::{OnCtrlC, Stop, connect, follow};

#[derive(Debug, Args)]
pub struct SendArgs {
    /// Session to send to.
    session_id: String,
    /// The message.
    text: String,
}

pub fn run(args: SendArgs) -> anyhow::Result<ExitCode> {
    super::runtime()?.block_on(async {
        let mut client = connect(false).await?;
        // Subscribe from the current end of the log, before sending, so the
        // reply cannot be missed and earlier turns (which may hold a message
        // with the same text) are not replayed. Other clients' turns can still
        // land before ours; `Stop::TurnOf` skips them.
        let list: SessionListResult = client
            .request(method::SESSION_LIST, serde_json::json!({}))
            .await?;
        let session = list.sessions.iter().find(|s| s.id == args.session_id);
        // A message sent mid-turn could not be told apart from the turn in
        // progress, whose answer would then be printed as ours.
        if session.is_some_and(|s| s.state == SessionState::Running) {
            anyhow::bail!(
                "session {} is busy; wait for the current turn to finish",
                args.session_id
            );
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
        let _: Empty = client
            .request(
                method::SESSION_SEND,
                SessionSendParams {
                    session_id: args.session_id.clone(),
                    text: args.text.clone(),
                },
            )
            .await?;
        let followed = follow(
            &mut client,
            &args.session_id,
            Stop::TurnOf(args.text),
            OnCtrlC::InterruptThenExit,
        )
        .await?;
        Ok(followed.exit_code())
    })
}
