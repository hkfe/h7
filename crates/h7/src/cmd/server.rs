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
    Run {
        /// The caller holds the `server.lock` file lock and keeps it until
        /// this server accepts connections, so the server must not wait for
        /// it. Passed by a client that auto-starts the server.
        #[arg(long, hide = true)]
        lock_held: bool,
    },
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
            ServerCommand::Run { lock_held } => run_foreground(lock_held).await,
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

async fn run_foreground(lock_held: bool) -> anyhow::Result<ExitCode> {
    let enable_fake_backend = std::env::var("H7_ENABLE_FAKE_BACKEND").is_ok_and(|v| v == "1");
    h7_server::run(ServerConfig {
        enable_fake_backend,
        handle_signals: true,
        take_start_lock: !lock_held,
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

    wait_stopped(transport::connect, STOP_TIMEOUT).await?;
    println!("server stopped");
    Ok(ExitCode::SUCCESS)
}

/// Calls `probe` (a connect) until it fails the way it does when no server
/// is listening. Only that counts as stopped. Any other failure (a
/// permission error, a pipe that is busy while the server closes, ...) says
/// nothing either way, so the probe is tried again; if the last try before
/// the deadline still failed like that, its error is returned.
async fn wait_stopped<T, F>(mut probe: impl FnMut() -> F, timeout: Duration) -> anyhow::Result<()>
where
    F: Future<Output = std::io::Result<T>>,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let unclear = match probe().await {
            Ok(_) => None,
            Err(error) if h7_client::means_not_running(&error) => return Ok(()),
            Err(error) => Some(error),
        };
        if tokio::time::Instant::now() >= deadline {
            return Err(match unclear {
                None => anyhow::anyhow!("the server did not stop within {timeout:?}"),
                Some(error) => {
                    anyhow::Error::new(error).context("cannot tell whether the server has stopped")
                }
            });
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::io::{Error, ErrorKind};

    use h7_protocol::PROTOCOL_VERSION;
    use h7_protocol::codec::{MessageReader, write_message};
    use h7_protocol::methods::HelloResult;
    use h7_protocol::rpc::{Message, Response};
    use h7_protocol::test_support::TempHome;

    use super::*;

    fn failing(kind: ErrorKind) -> impl FnMut() -> std::future::Ready<std::io::Result<()>> {
        move || std::future::ready(Err(Error::from(kind)))
    }

    const SHORT: Duration = Duration::from_millis(120);

    #[tokio::test]
    async fn a_missing_or_refusing_socket_means_stopped() {
        wait_stopped(failing(ErrorKind::NotFound), SHORT)
            .await
            .unwrap();
        wait_stopped(failing(ErrorKind::ConnectionRefused), SHORT)
            .await
            .unwrap();
    }

    /// An error that says nothing about whether a server is listening must
    /// not be reported as "stopped".
    #[tokio::test]
    async fn another_probe_error_is_not_taken_for_stopped() {
        let error = wait_stopped(failing(ErrorKind::PermissionDenied), SHORT)
            .await
            .expect_err("a permission error is not a stopped server");
        let io = error
            .downcast_ref::<Error>()
            .expect("the probe error is not in the chain");
        assert_eq!(io.kind(), ErrorKind::PermissionDenied);
    }

    /// Such an error can be passing (a busy pipe while the server closes).
    #[tokio::test]
    async fn a_passing_probe_error_does_not_fail_the_stop() {
        let mut calls = 0;
        let probe = move || {
            calls += 1;
            let kind = if calls == 1 {
                ErrorKind::PermissionDenied
            } else {
                ErrorKind::NotFound
            };
            std::future::ready(Err::<(), _>(Error::from(kind)))
        };
        wait_stopped(probe, Duration::from_secs(5)).await.unwrap();
    }

    #[tokio::test]
    async fn a_server_that_keeps_accepting_is_a_timeout() {
        let error = wait_stopped(|| std::future::ready(Ok(())), SHORT)
            .await
            .expect_err("the server never stopped");
        assert!(error.to_string().contains("did not stop"), "{error}");
    }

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
