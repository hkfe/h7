//! `h7 send`: send a follow-up message and print events until the turn ends.

use std::process::ExitCode;

use clap::Args;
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
        let from_seq = list
            .sessions
            .iter()
            .find(|s| s.id == args.session_id)
            .map_or(0, |s| s.last_seq);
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
