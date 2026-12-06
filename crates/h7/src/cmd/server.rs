//! `h7 server run|start|status|stop|restart`.

use std::process::ExitCode;
use std::time::Duration;

use anyhow::Context;
use clap::Subcommand;
use h7_client::{Client, ClientError, ConnectOptions};
use h7_protocol::methods::{ClientKind, Empty, ServerStatusResult, method};
use h7_protocol::transport;
use h7_server::ServerConfig;

/// How long `stop` waits for the server to stop accepting connections.
const STOP_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Subcommand)]
pub enum ServerCommand {
    /// Run the server in the foreground (what auto-start spawns).
    Run,
    /// Start the server in the background if it is not running.
    Start,
    /// Show whether the server is running.
    Status,
    /// Stop the server.
    Stop,
    /// Stop the server, then start it again.
    Restart,
}

pub fn run(command: ServerCommand) -> anyhow::Result<ExitCode> {
    let runtime = super::runtime()?;
    runtime.block_on(async {
        match command {
            ServerCommand::Run => run_foreground().await,
            ServerCommand::Start => start().await,
            ServerCommand::Status => status().await,
            ServerCommand::Stop => stop().await,
            ServerCommand::Restart => {
                stop().await?;
                start().await
            }
        }
    })
}

async fn run_foreground() -> anyhow::Result<ExitCode> {
    let enable_fake_backend = std::env::var("H7_ENABLE_FAKE_BACKEND").is_ok_and(|v| v == "1");
    h7_server::run(ServerConfig {
        enable_fake_backend,
    })
    .await?;
    Ok(ExitCode::SUCCESS)
}

fn options(autostart: bool) -> ConnectOptions {
    ConnectOptions {
        autostart,
        kind: ClientKind::Cli,
    }
}

async fn server_status(client: &Client) -> anyhow::Result<ServerStatusResult> {
    client
        .request(method::SERVER_STATUS, Empty {})
        .await
        .context("server.status failed")
}

async fn start() -> anyhow::Result<ExitCode> {
    let client = Client::connect(options(true)).await?;
    let status = server_status(&client).await?;
    println!("server running (pid {})", status.pid);
    Ok(ExitCode::SUCCESS)
}

async fn status() -> anyhow::Result<ExitCode> {
    let client = match Client::connect(options(false)).await {
        Ok(client) => client,
        Err(ClientError::NotRunning) => {
            println!("server not running");
            return Ok(ExitCode::FAILURE);
        }
        Err(e) => return Err(e.into()),
    };
    let s = server_status(&client).await?;
    println!("server running");
    println!("version: {}", s.server_version);
    println!("pid: {}", s.pid);
    println!("uptime: {}s", s.uptime_ms / 1000);
    println!("clients: {}", s.clients);
    println!("sessions: {}", s.sessions);
    Ok(ExitCode::SUCCESS)
}

async fn stop() -> anyhow::Result<ExitCode> {
    let client = match Client::connect(options(false)).await {
        Ok(client) => client,
        Err(ClientError::NotRunning) => {
            println!("server not running");
            return Ok(ExitCode::SUCCESS);
        }
        Err(e) => return Err(e.into()),
    };
    let _: Empty = client
        .request(method::SERVER_SHUTDOWN, Empty {})
        .await
        .context("server.shutdown failed")?;
    // Close our own connection so the server's drain does not wait on it.
    drop(client);

    let deadline = tokio::time::Instant::now() + STOP_TIMEOUT;
    while transport::connect().await.is_ok() {
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!(
                "the server did not stop within {} s",
                STOP_TIMEOUT.as_secs()
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    println!("server stopped");
    Ok(ExitCode::SUCCESS)
}
