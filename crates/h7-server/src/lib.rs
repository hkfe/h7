//! The H7 server: accepts local-socket clients, speaks the protocol and owns shared state.

pub mod args;
pub mod backend;
pub mod bus;
pub mod child;
pub mod commands;
pub mod config;
pub mod connection;
pub mod devtools;
pub mod exec;
pub mod file_watch;
mod glob;
pub mod handlers;
pub mod http;
pub mod input;
pub mod jobs;
pub mod live;
pub mod memory;
pub mod os_bridge;
pub mod plugins;
pub mod project;
pub mod session;
pub mod snapshot;
pub mod state;
pub mod status;
pub mod themes;
mod tree;
pub mod tunnel;
pub mod ui;
pub mod watch;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use h7_protocol::plugin::{PermissionSet, PluginApprovalNeededParams, PluginInfo, PluginState};
use h7_protocol::{paths, transport};
use tokio::task::JoinSet;
use tracing::instrument::WithSubscriber;

use crate::backend::BackendRegistry;
use crate::backend::McpLaunch;
use crate::backend::claude::ClaudeBackend;
use crate::backend::codex::CodexBackend;
use crate::backend::fake::FakeBackend;
use crate::bus::EventBus;
use crate::plugins::{PluginHost, ServerActions, SessionActions};
use crate::session::{ResumePolicy, SessionManager, SessionOptions};
use crate::state::ServerState;

/// How long `run` waits for connections to flush after shutdown. Longer than
/// a connection's own wait for its long-running requests, so that the replies
/// those queue (the one to `server.shutdown` among them) still go out.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const _: () = assert!(DRAIN_TIMEOUT.as_millis() > connection::LONG_REQUEST_GRACE.as_millis());

#[derive(Default)]
pub struct ServerConfig {
    /// Registers the scripted test backend `fake`.
    pub enable_fake_backend: bool,
    /// Shuts down, as `server.shutdown` does, on Ctrl+C (and on SIGTERM on
    /// Unix). For the server process; in-process test servers leave it off,
    /// so that they do not take the signals of the test process.
    pub handle_signals: bool,
    /// Holds the `server.lock` file lock while the socket is bound, so that
    /// servers started at the same moment bind one after the other: on Unix
    /// the second would otherwise take the first one's fresh socket for a
    /// stale one. Off only for the server a client auto-starts: that client
    /// holds the lock for it until the server accepts connections.
    pub take_start_lock: bool,
    /// The plugin host, if the server runs with plugins.
    pub plugins: Option<Arc<dyn PluginHost>>,
    /// The executable agent CLIs start as `h7 mcp-bridge` to reach plugin tools.
    pub bridge_exe: Option<PathBuf>,
    /// Reloads a plugin when its files change (`file_watch::watch_plugins`). On in
    /// the server process; tests that place plugin files and reload them by
    /// hand leave it off.
    pub watch_plugins: bool,
    /// OS actions with no window to do them (`h7.os`): off unless set; the `h7` server uses
    /// `Native`.
    pub os_fallback: os_bridge::OsFallback,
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

async fn serve(mut config: ServerConfig) -> anyhow::Result<()> {
    let listener = {
        // Held until the socket is bound (or binding has failed).
        let _start_lock = if config.take_start_lock {
            Some(start_lock().await.context("take the server start lock")?)
        } else {
            None
        };
        match transport::bind() {
            Ok(listener) => listener,
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                return Err(name_in_use(transport::connect().await.map(drop)));
            }
            Err(error) => return Err(anyhow::Error::new(error).context("bind the server socket")),
        }
    };
    let plugins = config.plugins.clone();
    let mut bus = EventBus::new();
    if let Some(plugins) = &plugins {
        bus.add(plugins.interceptor());
    }
    let (ready_tx, ready_rx) = tokio::sync::watch::channel(plugins.is_none());
    let options = SessionOptions {
        ready: Some(ready_rx),
        plugins: plugins.clone(),
        bridge: config.bridge_exe.clone().map(McpLaunch::bridge),
    };
    let state = ServerState::with_plugins(
        SessionManager::with_options(backends(&config), bus, options),
        plugins.clone(),
    );
    state
        .os()
        .configure(std::mem::take(&mut config.os_fallback));
    tunnel::methods::spawn_activity_forwarder(&state);
    // A turn message into a suspended session respawns it.
    let weak = state.downgrade();
    state
        .sessions()
        .tunnel()
        .set_waker(Arc::new(move |id: String| {
            let Some(state) = weak.upgrade() else { return };
            tokio::spawn(
                async move {
                    if let Err(error) = state.sessions().resume(&id).await {
                        tracing::warn!(session_id = %id, %error, "cannot respawn the session for a tunnel message");
                    }
                }
                .with_current_subscriber(),
            );
        }));
    // Sessions an earlier server left come back suspended; those the
    // `[sessions] resume` policy says to respawn do, once plugins are ready
    // (their tools and hooks apply from the first event).
    let loaded = state.sessions().load_suspended();
    if !loaded.is_empty() {
        let policy = state
            .config()
            .value("sessions", "resume")
            .and_then(|v| v.as_str().and_then(ResumePolicy::parse))
            .unwrap_or_default();
        let state = state.clone();
        tokio::spawn(
            async move {
                state.sessions().wait_ready().await;
                state.sessions().respawn_loaded(&loaded, policy).await;
            }
            .with_current_subscriber(),
        );
    }
    if let Some(plugins) = plugins {
        spawn_change_watcher(&state, Arc::clone(&plugins));
        let actions: Arc<dyn SessionActions> = Arc::new(ServerActions(state.downgrade()));
        let watched = config.watch_plugins.then(paths::plugins_dir);
        let state = state.clone();
        tokio::spawn(
            async move {
                plugins.start(actions).await;
                ready_tx.send_replace(true);
                if let Some(dir) = watched {
                    let hub = state.ui().clone();
                    tokio::select! {
                        () = file_watch::watch_plugins(plugins, Some(hub), dir) => {}
                        () = state.wait_shutdown() => {}
                    }
                }
            }
            .with_current_subscriber(),
        );
    }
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
                        async move { handlers::shut_down(&state, false).await }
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

/// Pushes `command.changed` to the clients that asked for completion whenever
/// the plugin host's `changes` moves, and `plugin.approval_needed` to those that asked
/// for approvals, once for each plugin and set of permissions it waits on. Ends when
/// the host drops its sender or the server shuts down.
fn spawn_change_watcher(state: &ServerState, host: Arc<dyn PluginHost>) {
    let state = state.clone();
    let mut changes = host.changes();
    let mut announced: std::collections::HashMap<String, PermissionSet> =
        std::collections::HashMap::new();
    tokio::spawn(
        async move {
            loop {
                tokio::select! {
                    changed = changes.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        state
                            .notify(
                                h7_protocol::methods::capability::COMPLETION,
                                h7_protocol::methods::method::COMMAND_CHANGED,
                                serde_json::json!({}),
                            )
                            .await;
                        let waiting: Vec<PluginInfo> = host
                            .list()
                            .into_iter()
                            .filter(|info| info.state == PluginState::NeedsApproval)
                            .collect();
                        announced.retain(|name, _| waiting.iter().any(|w| &w.name == name));
                        for plugin in waiting {
                            let asked = plugin.permissions.clone().unwrap_or_default();
                            if announced.get(&plugin.name) == Some(&asked) {
                                continue;
                            }
                            announced.insert(plugin.name.clone(), asked);
                            if let Ok(params) =
                                serde_json::to_value(PluginApprovalNeededParams { plugin })
                            {
                                state
                                    .notify(
                                        h7_protocol::methods::capability::PLUGIN_APPROVALS,
                                        h7_protocol::methods::method::PLUGIN_APPROVAL_NEEDED,
                                        params,
                                    )
                                    .await;
                            }
                        }
                    }
                    () = state.wait_shutdown() => return,
                }
            }
        }
        .with_current_subscriber(),
    );
}

/// The error for a socket name that is in use, given what connecting to it
/// gave. Usually that is a server of this home. A connection refused for
/// lack of permission is not one: on Windows, a pipe of that name that
/// another user created (and that this user cannot open, or that clients
/// refuse because it is not theirs).
fn name_in_use(probe: std::io::Result<()>) -> anyhow::Error {
    match probe {
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            anyhow::Error::new(error).context(
                "the server's socket name is taken by something this user may not use \
                 (on Windows, a pipe of the same name created by another user)",
            )
        }
        _ => anyhow::anyhow!("an H7 server is already running"),
    }
}

/// Takes the exclusive lock on `server.lock`, the one a client holds while it
/// auto-starts a server, waiting (on a worker thread) for whoever has it. It
/// is released when the returned file is dropped.
///
/// The wait is short: another server holds the lock only while it binds, and
/// a client only until the server it started accepts connections or its
/// start timeout runs out.
async fn start_lock() -> std::io::Result<std::fs::File> {
    tokio::task::spawn_blocking(|| {
        use fs4::fs_std::FileExt;
        std::fs::create_dir_all(paths::home_dir())?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(paths::lock_file())?;
        file.lock_exclusive()?;
        Ok(file)
    })
    .await
    .map_err(std::io::Error::other)?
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

/// The backends `config` enables. `claude` and `codex` are always registered;
/// a missing CLI is reported when a session is created.
fn backends(config: &ServerConfig) -> BackendRegistry {
    let mut registry = BackendRegistry::new();
    registry.register(Arc::new(ClaudeBackend));
    // `[backends.codex] ephemeral = true`: threads Codex does not keep.
    let ephemeral = config::ConfigStore::new(paths::config_file())
        .value("backends", "codex")
        .and_then(|codex| codex.get("ephemeral").and_then(serde_json::Value::as_bool))
        .unwrap_or(false);
    registry.register(Arc::new(CodexBackend::new().ephemeral(ephemeral)));
    if config.enable_fake_backend {
        registry.register(Arc::new(FakeBackend));
    }
    registry
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: Duration = Duration::from_secs(10);

    fn hold_start_lock() -> std::fs::File {
        use fs4::fs_std::FileExt;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(paths::lock_file())
            .unwrap();
        file.lock_exclusive().unwrap();
        file
    }

    fn config(take_start_lock: bool) -> ServerConfig {
        ServerConfig {
            enable_fake_backend: false,
            handle_signals: false,
            take_start_lock,
            ..Default::default()
        }
    }

    /// Connects, retrying until `LIMIT`, and tells the server to stop.
    async fn stop(server: tokio::task::JoinHandle<anyhow::Result<()>>) {
        use h7_protocol::PROTOCOL_VERSION;
        use h7_protocol::codec::{MessageReader, write_message};
        use h7_protocol::methods::{ClientInfo, ClientKind, HelloParams, method};
        use h7_protocol::rpc::{Message, Request};

        let connecting = async {
            loop {
                match transport::connect().await {
                    Ok(stream) => return stream,
                    Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
                }
            }
        };
        let stream = tokio::time::timeout(LIMIT, connecting)
            .await
            .expect("the server never accepted a connection");
        let (read, mut write) = tokio::io::split(stream);
        let mut reader = MessageReader::new(read);
        let hello = HelloParams {
            protocol_version: PROTOCOL_VERSION,
            client: ClientInfo {
                name: "test".into(),
                version: "0".into(),
                kind: ClientKind::Other,
                pid: std::process::id(),
                cwd: std::env::temp_dir(),
            },
            capabilities: vec![],
        };
        let requests = [
            Request::new(1, method::HELLO, serde_json::to_value(hello).unwrap()),
            Request::new(2, method::SERVER_SHUTDOWN, serde_json::json!({})),
        ];
        for request in requests {
            write_message(&mut write, &Message::Request(request))
                .await
                .unwrap();
            tokio::time::timeout(LIMIT, reader.next())
                .await
                .expect("no answer")
                .unwrap();
        }
        tokio::time::timeout(LIMIT, server)
            .await
            .expect("the server did not stop")
            .unwrap()
            .unwrap();
    }

    /// A server that takes the start lock does not bind while another
    /// process (here: this test) holds it, and binds once it is released.
    #[tokio::test]
    async fn the_server_binds_only_once_it_has_the_start_lock() {
        let _home = h7_protocol::test_support::TempHome::new();
        std::fs::create_dir_all(paths::home_dir()).unwrap();
        let lock = hold_start_lock();
        let server = tokio::spawn(run(config(true)));

        // Long enough for a server that does not wait to have bound.
        let deadline = tokio::time::Instant::now() + Duration::from_millis(400);
        while tokio::time::Instant::now() < deadline {
            assert!(
                transport::connect().await.is_err(),
                "the server bound while the start lock was held"
            );
            assert!(
                !server.is_finished(),
                "the server gave up instead of waiting"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        drop(lock);
        stop(server).await;
    }

    /// The auto-started server must not wait for the lock: the client that
    /// starts it holds the lock until the server accepts connections.
    #[tokio::test]
    async fn a_server_told_not_to_take_the_start_lock_binds_while_it_is_held() {
        let _home = h7_protocol::test_support::TempHome::new();
        std::fs::create_dir_all(paths::home_dir()).unwrap();
        let _lock = hold_start_lock();
        let server = tokio::spawn(run(config(false)));
        stop(server).await;
    }

    #[test]
    fn a_name_in_use_is_a_running_server_unless_it_refuses_this_user() {
        use std::io::{Error, ErrorKind};
        let running = name_in_use(Ok(())).to_string();
        assert!(running.contains("already running"), "{running}");
        let busy = name_in_use(Err(Error::from(ErrorKind::WouldBlock))).to_string();
        assert!(busy.contains("already running"), "{busy}");
        let squatted = name_in_use(Err(Error::from(ErrorKind::PermissionDenied)));
        assert!(
            !squatted.to_string().contains("already running"),
            "{squatted:#}"
        );
        assert!(
            squatted.to_string().contains("another user"),
            "{squatted:#}"
        );
    }

    #[test]
    fn fake_backend_is_registered_only_when_enabled() {
        let on = backends(&ServerConfig {
            enable_fake_backend: true,
            handle_signals: false,
            take_start_lock: true,
            ..Default::default()
        });
        assert!(on.get("fake").is_some());
        let off = backends(&ServerConfig {
            enable_fake_backend: false,
            handle_signals: false,
            take_start_lock: true,
            ..Default::default()
        });
        assert!(off.get("fake").is_none());
    }

    #[test]
    fn claude_backend_is_always_registered() {
        for enable_fake_backend in [false, true] {
            let registry = backends(&ServerConfig {
                enable_fake_backend,
                handle_signals: false,
                take_start_lock: true,
                ..Default::default()
            });
            assert!(registry.get("claude").is_some());
        }
    }

    #[test]
    fn codex_backend_is_always_registered() {
        for enable_fake_backend in [false, true] {
            let registry = backends(&ServerConfig {
                enable_fake_backend,
                handle_signals: false,
                take_start_lock: true,
                ..Default::default()
            });
            assert!(registry.get("codex").is_some());
        }
    }
}
