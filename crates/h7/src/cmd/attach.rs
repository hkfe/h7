//! `h7 attach`: replay a session's events, then follow it live.

use std::process::ExitCode;

use anyhow::bail;
use clap::Args;
use h7_protocol::methods::{
    SessionListResult, SessionSubscribeParams, SessionSubscribeResult, method,
};

use super::{OnCtrlC, Stop, connect, follow};

#[derive(Debug, Args)]
pub struct AttachArgs {
    /// Session to attach to (default: the most recently created one).
    session_id: Option<String>,
    /// Exit after the replay instead of following live events.
    #[arg(long)]
    no_follow: bool,
    /// Also print the agent's reasoning, dimmed, behind `∴`.
    #[arg(long)]
    reasoning: bool,
}

pub fn run(args: AttachArgs) -> anyhow::Result<ExitCode> {
    crate::render::show_reasoning(args.reasoning);
    super::runtime()?.block_on(async {
        let mut client = connect(false).await?;
        let session_id = match args.session_id {
            Some(id) => id,
            None => {
                let list: SessionListResult = client
                    .request(method::SESSION_LIST, serde_json::json!({}))
                    .await?;
                match list.sessions.last() {
                    Some(session) => session.id.clone(),
                    None => bail!("there are no sessions to attach to"),
                }
            }
        };
        let subscribed: SessionSubscribeResult = client
            .request(
                method::SESSION_SUBSCRIBE,
                SessionSubscribeParams {
                    session_id: session_id.clone(),
                    from_seq: 0,
                },
            )
            .await?;
        let stop = if args.no_follow {
            Stop::UpTo(subscribed.last_seq)
        } else {
            Stop::SessionExited
        };
        let followed = follow(&mut client, &session_id, stop, OnCtrlC::Exit).await?;
        // Attaching only watches: how the session fared is not this command's status.
        Ok(if followed.interrupted {
            followed.exit_code()
        } else {
            ExitCode::SUCCESS
        })
    })
}
