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
                let _stopped = stop().await?;
                start().await
            }
        }
    })
}

async fn run_foreground() -> anyhow::Result<ExitCode> {
    let enable_fake_backend = std::env::var("H7_ENABLE_FAKE_BACKEND").is_ok_and(|v| v == "1");
    h7_server::run(ServerConfig {
        enable_fake_backend,
        handle_signals: true,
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
    // A server that closes the connection before its reply arrives is
    // stopping all the same; the wait below confirms that it has stopped.
    match client
        .request::<_, Empty>(method::SERVER_SHUTDOWN, Empty {})
        .await
    {
        Ok(Empty {}) | Err(ClientError::Closed) => {}
        Err(e) => return Err(anyhow::Error::new(e).context("server.shutdown failed")),
    }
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use h7_protocol::PROTOCOL_VERSION;
    use h7_protocol::codec::{MessageReader, write_message};
    use h7_protocol::methods::HelloResult;
    use h7_protocol::rpc::{Message, Response};
    use h7_protocol::test_support::TempHome;

    use super::*;

    /// A server that goes away before its reply to `server.shutdown` reaches
    /// us has still stopped: `stop` must report success.
    #[tokio::test]
    async fn stop_succeeds_when_the_connection_closes_before_the_reply() {
        let _home = TempHome::new();
        let listener = transport::bind().unwrap();
        let server = tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            let (read, mut write) = tokio::io::split(stream);
            let mut reader = MessageReader::new(read);
            let Ok(Some(Message::Request(hello))) = reader.next().await else {
                panic!("expected hello");
            };
            let result = HelloResult {
                protocol_version: PROTOCOL_VERSION,
                server_version: "test".into(),
                client_id: 1,
                capabilities: vec![],
            };
            let response = Response::ok(hello.id, serde_json::to_value(result).unwrap());
            write_message(&mut write, &Message::Response(response))
                .await
                .unwrap();
            let Ok(Some(Message::Request(request))) = reader.next().await else {
                panic!("expected server.shutdown");
            };
            assert_eq!(request.method, method::SERVER_SHUTDOWN);
            // Listener and connection drop here, unanswered.
        });

        let code = stop().await.expect("stop must succeed");
        assert_eq!(format!("{code:?}"), format!("{:?}", ExitCode::SUCCESS));
        server.await.unwrap();
    }
}
