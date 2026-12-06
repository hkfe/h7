//! Subcommand implementations that talk to the server.

pub mod attach;
pub mod close;
pub mod ls;
pub mod run;
pub mod send;
pub mod server;

use std::io::{self, Write};
use std::process::ExitCode;

use anyhow::{Context, bail};
use h7_client::{Client, ConnectOptions};
use h7_protocol::event::AgentEvent;
use h7_protocol::methods::{ClientKind, Empty, SessionEventParams, SessionIdParams, method};
use tokio::signal::ctrl_c;

use crate::render::render;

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
    Ok(Client::connect(ConnectOptions {
        autostart,
        kind: ClientKind::Cli,
    })
    .await?)
}

/// When `follow` stops reading events.
pub enum Stop {
    /// After the first turn that completes following a user message (the one
    /// in the replay counts), or when the session exits.
    TurnCompleted,
    /// When the session exits.
    SessionExited,
    /// After the event with this seq (at once if it is 0): the end of a replay.
    UpTo(u64),
}

/// What Ctrl+C does while following.
pub enum OnCtrlC {
    /// Ask the session to interrupt its turn; a second Ctrl+C gives up.
    InterruptThenExit,
    /// Stop following.
    Exit,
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
                if interrupts == 1 && matches!(on_ctrl_c, OnCtrlC::InterruptThenExit) {
                    let params = SessionIdParams { session_id: session_id.to_string() };
                    let _: Empty = client.request(method::SESSION_INTERRUPT, params).await?;
                    continue;
                }
                followed.interrupted = true;
                return Ok(followed);
            }
        };
        let Some(notification) = notification else {
            bail!("the server closed the connection");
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
            (Stop::UpTo(last), _) => params.seq >= *last,
            _ => false,
        };
        if done {
            return Ok(followed);
        }
    }
}

fn render_event(event: &AgentEvent) -> io::Result<()> {
    let mut out = io::stdout().lock();
    let mut err = io::stderr().lock();
    render(event, &mut out, &mut err)?;
    out.flush()
}
