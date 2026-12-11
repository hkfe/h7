//! `h7 send`: send a follow-up message and print events until its turn ends.
//! A session that is mid-turn queues the message on the server; only this
//! message's turn is printed.

use std::process::ExitCode;

use clap::Args;
use h7_protocol::methods::{
    SessionListResult, SessionSendParams, SessionSendResult, SessionSubscribeParams,
    SessionSubscribeResult, method,
};

use super::{OnCtrlC, connect, follow};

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
        // reply cannot be missed and earlier turns are not replayed. Turns
        // queued ahead of ours still arrive first; `Stop::Turn` skips them.
        let list: SessionListResult = client
            .request(method::SESSION_LIST, serde_json::json!({}))
            .await?;
        let session = list.sessions.iter().find(|s| s.id == args.session_id);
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
                },
            )
            .await?;
        let stop = super::stop_for(&client, sent.turn);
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
