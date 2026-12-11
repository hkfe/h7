//! `h7 run`: create a session and print its events until the turn ends.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::Args;
use h7_protocol::methods::{
    SessionCreateParams, SessionCreateResult, SessionSubscribeParams, SessionSubscribeResult,
    method,
};

use super::{OnCtrlC, Stop, connect, follow};

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Backend to run the session on.
    #[arg(long, default_value = "claude")]
    backend: String,
    /// Working directory for the session (default: the current directory).
    #[arg(long)]
    cwd: Option<PathBuf>,
    /// Permission mode to pass to the backend.
    #[arg(long)]
    permission_mode: Option<String>,
    /// The first message to send.
    prompt: String,
}

pub fn run(args: RunArgs) -> anyhow::Result<ExitCode> {
    super::runtime()?.block_on(async {
        let cwd = match args.cwd {
            Some(cwd) => cwd,
            None => std::env::current_dir().context("cannot read the current directory")?,
        };
        let cwd = std::path::absolute(&cwd)
            .with_context(|| format!("cannot resolve {}", cwd.display()))?;

        let mut client = connect(true).await?;
        let created: SessionCreateResult = client
            .request(
                method::SESSION_CREATE,
                SessionCreateParams {
                    backend: args.backend,
                    cwd,
                    prompt: Some(args.prompt),
                    permission_mode: args.permission_mode,
                },
            )
            .await?;
        let session_id = created.session_id;
        eprintln!("session {session_id}");

        let _: SessionSubscribeResult = client
            .request(
                method::SESSION_SUBSCRIBE,
                SessionSubscribeParams {
                    session_id: session_id.clone(),
                    from_seq: 0,
                },
            )
            .await?;
        let followed = follow(
            &mut client,
            &session_id,
            Stop::TurnCompleted,
            OnCtrlC::InterruptThenExit,
        )
        .await?;
        Ok(followed.exit_code())
    })
}
