//! `h7 run`: create a session and print its events until the turn ends.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::Args;
use h7_protocol::methods::{
    SessionCreateParams, SessionCreateResult, SessionSubscribeParams, SessionSubscribeResult,
    method,
};

use super::{OnCtrlC, connect, follow};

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
    /// Also print the agent's reasoning, dimmed, behind `∴`.
    #[arg(long)]
    reasoning: bool,
    /// The first message to send.
    prompt: String,
}

pub fn run(args: RunArgs) -> anyhow::Result<ExitCode> {
    crate::render::show_reasoning(args.reasoning);
    super::runtime()?.block_on(async {
        let cwd = match args.cwd {
            Some(cwd) => cwd,
            None => std::env::current_dir().context("cannot read the current directory")?,
        };
        let cwd = std::path::absolute(&cwd)
            .with_context(|| format!("cannot resolve {}", cwd.display()))?;
        // The protocol carries paths as JSON strings. Fail here, by name,
        // rather than with a serialisation error from the request.
        anyhow::ensure!(
            cwd.to_str().is_some(),
            "the working directory {} is not valid Unicode, which H7 cannot pass to the server",
            cwd.display()
        );

        let mut client = connect(true).await?;
        let created: SessionCreateResult = client
            .request(
                method::SESSION_CREATE,
                SessionCreateParams {
                    backend: args.backend,
                    cwd,
                    prompt: Some(args.prompt),
                    permission_mode: args.permission_mode,
                    model: None,
                },
            )
            .await?;
        let session_id = created.session_id;
        eprintln!("session {session_id}");
        let stop = super::stop_for_run(super::has_turns(&client), created.turn);

        let _: SessionSubscribeResult = client
            .request(
                method::SESSION_SUBSCRIBE,
                SessionSubscribeParams {
                    session_id: session_id.clone(),
                    from_seq: 0,
                },
            )
            .await?;
        let followed = follow(&mut client, &session_id, stop, OnCtrlC::InterruptThenExit).await?;
        Ok(followed.exit_code())
    })
}
