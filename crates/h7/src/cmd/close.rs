//! `h7 close`: end a session.

use std::process::ExitCode;

use clap::Args;
use h7_protocol::methods::{Empty, SessionIdParams, method};

use super::connect;

#[derive(Debug, Args)]
pub struct CloseArgs {
    /// Session to close.
    session_id: String,
}

pub fn run(args: CloseArgs) -> anyhow::Result<ExitCode> {
    super::runtime()?.block_on(async {
        let client = connect(false).await?;
        let _: Empty = client
            .request(
                method::SESSION_CLOSE,
                SessionIdParams {
                    session_id: args.session_id,
                },
            )
            .await?;
        Ok(ExitCode::SUCCESS)
    })
}
