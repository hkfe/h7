//! The H7 server: accepts local-socket clients, speaks the protocol and owns shared state.

pub mod backend;
pub mod bus;
pub mod connection;
pub mod handlers;
pub mod session;
pub mod state;

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use h7_protocol::{paths, transport};
use tokio::task::JoinSet;
use tracing::instrument::WithSubscriber;

use crate::backend::BackendRegistry;
use crate::backend::claude::ClaudeBackend;
use crate::backend::fake::FakeBackend;
use crate::bus::EventBus;
use crate::session::SessionManager;
use crate::state::ServerState;

/// How long `run` waits for connections to flush after shutdown.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

pub struct ServerConfig {
    /// Registers the scripted test backend `fake`.
    pub enable_fake_backend: bool,
    /// Shuts down, as `server.shutdown` does, on Ctrl+C (and on SIGTERM on
    /// Unix). For the server process; in-process test servers leave it off,
    /// so that they do not take the signals of the test process.
    pub handle_signals: bool,
}

/// Runs the server until a client sends `server.shutdown` (or, with
/// `handle_signals`, until the process is told to stop).
///
/// Fails if another server already owns the socket for this home. Logs go to
/// `<home>/logs/server.log` through a subscriber scoped to this call, so many
/// servers can run in one process (tests) without touching the global default.
/// Tasks spawned inside must use `.with_current_subscriber()` to keep logging.
pub async fn run(config: ServerConfig) -> anyhow::Result<()> {
    let logs = paths::logs_dir();
    std::fs::create_dir_all(&logs).with_context(|| format!("create {}", logs.display()))?;
    let (file, _flush_guard) =
        tracing_appender::non_blocking(tracing_appender::rolling::never(&logs, "server.log"));
    let subscriber = tracing_subscriber::fmt()
        .with_writer(file)
        .with_ansi(false)
        .finish();
    // `_flush_guard` drops after `serve` finishes and flushes the log file.
    serve(config).with_subscriber(subscriber).await
}

async fn serve(config: ServerConfig) -> anyhow::Result<()> {
    let listener = transport::bind().map_err(|e| match e.kind() {
        std::io::ErrorKind::AddrInUse => anyhow::anyhow!("an H7 server is already running"),
        _ => anyhow::Error::new(e).context("bind the server socket"),
    })?;
    let state = ServerState::new(SessionManager::new(backends(&config), EventBus::new()));
    tracing::info!(pid = std::process::id(), "server started");

    let mut connections = JoinSet::new();
    let signal = async {
        if config.handle_signals {
            stop_signal().await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    tokio::pin!(signal);
    let mut signalled = false;
    loop {
        tokio::select! {
            () = &mut signal, if !signalled => {
                signalled = true;
                tracing::info!("stop signal received; shutting down");
                // The same path as `server.shutdown`. Spawned, so that
                // clients are still served while sessions close; its end
                // fires `wait_shutdown` below.
                tokio::spawn(
                    {
                        let state = state.clone();
                        async move { handlers::shut_down(&state).await }
                    }
                    .with_current_subscriber(),
                );
            }
            accepted = listener.accept() => match accepted {
                Ok(stream) => {
                    connections.spawn(
                        connection::handle(state.clone(), stream).with_current_subscriber(),
                    );
                }
                Err(error) => {
                    tracing::warn!(%error, "accept failed");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            },
            // Reap finished connections so they do not accumulate, and surface panics.
            Some(result) = connections.join_next(), if !connections.is_empty() => {
                if let Err(error) = result {
                    tracing::warn!(%error, "connection task failed");
                }
            }
            () = state.wait_shutdown() => break,
        }
    }

    tracing::info!("server shutting down");
    drop(listener);
    let drain = async { while connections.join_next().await.is_some() {} };
    if tokio::time::timeout(DRAIN_TIMEOUT, drain).await.is_err() {
        tracing::warn!("connections did not close in time");
    }
    tracing::info!("server stopped");
    Ok(())
}

/// Completes on Ctrl+C, or on SIGTERM on Unix. If no handler can be
/// installed, logs why and never completes.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                tokio::select! {
                    () = ctrl_c() => {}
                    _ = terminate.recv() => {}
                }
            }
            Err(error) => {
                tracing::warn!(%error, "cannot handle SIGTERM");
                ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    ctrl_c().await;
}

/// Completes on Ctrl+C; never, if that cannot be listened for.
async fn ctrl_c() {
    if let Err(error) = tokio::signal::ctrl_c().await {
        tracing::warn!(%error, "cannot handle Ctrl+C");
        std::future::pending::<()>().await;
    }
}

/// The backends `config` enables. `claude` is always registered; a missing
/// CLI is reported when a session is created.
fn backends(config: &ServerConfig) -> BackendRegistry {
    let mut registry = BackendRegistry::new();
    registry.register(Arc::new(ClaudeBackend));
    if config.enable_fake_backend {
        registry.register(Arc::new(FakeBackend));
    }
    registry
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_backend_is_registered_only_when_enabled() {
        let on = backends(&ServerConfig {
            enable_fake_backend: true,
            handle_signals: false,
        });
        assert!(on.get("fake").is_some());
        let off = backends(&ServerConfig {
            enable_fake_backend: false,
            handle_signals: false,
        });
        assert!(off.get("fake").is_none());
    }

    #[test]
    fn claude_backend_is_always_registered() {
        for enable_fake_backend in [false, true] {
            let registry = backends(&ServerConfig {
                enable_fake_backend,
                handle_signals: false,
            });
            assert!(registry.get("claude").is_some());
        }
    }
}
