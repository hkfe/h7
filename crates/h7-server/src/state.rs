//! Shared server state: the client registry, the sessions and the shutdown signal.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use h7_protocol::rpc::{Message, Notification};
use serde_json::Value;
use tokio::sync::mpsc::error::SendTimeoutError;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::config::ConfigStore;
use crate::plugins::PluginHost;
use crate::session::SessionManager;
use crate::ui::UiHub;

/// How long a client's outbound queue may stay full before the client is
/// considered stalled and disconnected, unless registration says otherwise.
pub(crate) const SLOW_CLIENT_TIMEOUT: Duration = Duration::from_secs(5);

/// A connected client. Anything that wants to push a message to the client
/// (responses, session notifications) goes through [`ClientHandle::send`],
/// which disconnects a client that stopped reading.
///
/// A task that keeps a clone of this must stop when `disconnected` fires:
/// the clone holds `outbound` open, and the client's writer only finishes
/// once every sender is gone.
#[derive(Clone)]
pub struct ClientHandle {
    pub id: u64,
    outbound: mpsc::Sender<Message>,
    /// How long `send` waits for room before evicting the client.
    slow_client_timeout: Duration,
    disconnected: watch::Receiver<bool>,
    evicted: Arc<watch::Sender<bool>>,
    /// The forwarder task of each session this client is subscribed to.
    forwarders: Arc<Mutex<HashMap<String, JoinHandle<()>>>>,
    /// What the client said in `hello` it can handle.
    capabilities: Arc<Mutex<Vec<String>>>,
}

impl ClientHandle {
    /// Records the capabilities the client announced in `hello`.
    pub(crate) fn set_capabilities(&self, capabilities: Vec<String>) {
        *self.capabilities.lock().unwrap_or_else(|e| e.into_inner()) = capabilities;
    }

    /// True if the client announced `name` in `hello`.
    pub(crate) fn has_capability(&self, name: &str) -> bool {
        self.capabilities
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|c| c == name)
    }

    /// What the client announced in `hello`.
    pub(crate) fn capabilities(&self) -> Vec<String> {
        self.capabilities
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The raw outbound queue, for tests that need to fill it.
    #[cfg(test)]
    pub(crate) fn outbound(&self) -> &mpsc::Sender<Message> {
        &self.outbound
    }

    fn forwarders(&self) -> MutexGuard<'_, HashMap<String, JoinHandle<()>>> {
        self.forwarders.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Records `task` as the client's forwarder for `session_id`. The caller
    /// stops any previous one first (see [`Self::stop_forwarder`]); one still
    /// found here is aborted. Forgets forwarders that have finished.
    pub(crate) fn add_forwarder(&self, session_id: String, task: JoinHandle<()>) {
        let mut forwarders = self.forwarders();
        forwarders.retain(|_, task| !task.is_finished());
        if let Some(previous) = forwarders.insert(session_id, task) {
            previous.abort();
        }
    }

    /// Stops the client's forwarder for `session_id`, if it has one, and
    /// waits until it has stopped: once this returns, it queues nothing more.
    pub(crate) async fn stop_forwarder(&self, session_id: &str) {
        // Taken out under the lock, awaited outside it.
        let task = self.forwarders().remove(session_id);
        if let Some(task) = task {
            task.abort();
            // A cancelled (or, by a bug, panicked) forwarder is equally stopped.
            let _ = task.await;
        }
    }

    /// True once the client has been unregistered.
    pub(crate) fn is_disconnected(&self) -> bool {
        *self.disconnected.borrow()
    }

    /// Completes once the client has been unregistered (immediately if it already was).
    pub async fn wait_disconnected(&self) {
        let mut rx = self.disconnected.clone();
        // The sender lives in the registry until `unregister_client` signals it.
        let _ = rx.wait_for(|gone| *gone).await;
    }

    /// Queues a message for the client. If the queue stays full for the
    /// client's slow-client timeout, the client has stopped reading: it is
    /// evicted (its connection closes) and the message is dropped. False if
    /// the message was not queued.
    pub(crate) async fn send(&self, message: Message) -> bool {
        match self
            .outbound
            .send_timeout(message, self.slow_client_timeout)
            .await
        {
            Ok(()) => true,
            Err(SendTimeoutError::Timeout(_)) => {
                tracing::warn!(
                    client_id = self.id,
                    timeout_ms =
                        u64::try_from(self.slow_client_timeout.as_millis()).unwrap_or(u64::MAX),
                    "client stopped reading; disconnecting it"
                );
                self.evicted.send_replace(true);
                false
            }
            Err(SendTimeoutError::Closed(_)) => false,
        }
    }

    pub(crate) fn is_evicted(&self) -> bool {
        *self.evicted.borrow()
    }

    /// Completes once the client has been evicted (immediately if it already was).
    pub(crate) async fn wait_evicted(&self) {
        let mut rx = self.evicted.subscribe();
        // `self` holds the sender, so the channel cannot close underneath us.
        let _ = rx.wait_for(|evicted| *evicted).await;
    }
}

struct Inner {
    started: Instant,
    next_client_id: AtomicU64,
    clients: Mutex<HashMap<u64, (ClientHandle, watch::Sender<bool>)>>,
    sessions: SessionManager,
    plugins: Option<Arc<dyn PluginHost>>,
    ui: UiHub,
    config: ConfigStore,
    /// OS actions for plugins (`h7.os`): which window does them, and the fallback.
    os: crate::os_bridge::OsRouter,
    /// Set when shutdown begins, before sessions are closed.
    closing: watch::Sender<bool>,
    /// Set once sessions are closed: connections and the accept loop stop.
    shutdown: watch::Sender<bool>,
}

/// Cheaply cloneable handle to everything the server shares between tasks.
#[derive(Clone)]
pub struct ServerState {
    inner: Arc<Inner>,
}

/// A [`ServerState`] that does not keep the state alive.
#[derive(Clone)]
pub struct WeakState(std::sync::Weak<Inner>);

impl WeakState {
    pub fn upgrade(&self) -> Option<ServerState> {
        self.0.upgrade().map(|inner| ServerState { inner })
    }
}

impl ServerState {
    pub fn new(sessions: SessionManager) -> Self {
        Self::with_plugins(sessions, None)
    }

    pub fn with_plugins(sessions: SessionManager, plugins: Option<Arc<dyn PluginHost>>) -> Self {
        let state = Self {
            inner: Arc::new(Inner {
                started: Instant::now(),
                next_client_id: AtomicU64::new(1),
                clients: Mutex::new(HashMap::new()),
                sessions,
                plugins,
                ui: UiHub::new(),
                config: ConfigStore::new(h7_protocol::paths::config_file()),
                os: crate::os_bridge::OsRouter::default(),
                closing: watch::channel(false).0,
                shutdown: watch::channel(false).0,
            }),
        };
        // The user's `[tunnel] auto_approve`, read from config.toml at each use.
        let weak = state.downgrade();
        state
            .sessions()
            .tunnel()
            .set_auto_approve(Arc::new(move |class| {
                weak.upgrade().is_some_and(|state| {
                    state
                        .config()
                        .tunnel_auto_approve()
                        .iter()
                        .any(|c| c == class.name())
                })
            }));
        state
            .sessions()
            .tunnel()
            .set_mode_grants(Arc::new(ConfigGrants(state.downgrade())));
        state
    }

    fn clients(&self) -> MutexGuard<'_, HashMap<u64, (ClientHandle, watch::Sender<bool>)>> {
        self.inner.clients.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Assigns the next client id (starting at 1) and adds the client to the
    /// registry, with the default slow-client timeout.
    pub fn register_client(&self, outbound: mpsc::Sender<Message>) -> ClientHandle {
        self.register_client_with(outbound, SLOW_CLIENT_TIMEOUT)
    }

    /// [`Self::register_client`] with a slow-client timeout of `slow_client_timeout`.
    pub(crate) fn register_client_with(
        &self,
        outbound: mpsc::Sender<Message>,
        slow_client_timeout: Duration,
    ) -> ClientHandle {
        let id = self.inner.next_client_id.fetch_add(1, Ordering::Relaxed);
        let (gone, disconnected) = watch::channel(false);
        let handle = ClientHandle {
            id,
            outbound,
            slow_client_timeout,
            disconnected,
            evicted: Arc::new(watch::channel(false).0),
            forwarders: Arc::new(Mutex::new(HashMap::new())),
            capabilities: Arc::new(Mutex::new(Vec::new())),
        };
        self.clients().insert(id, (handle.clone(), gone));
        handle
    }

    /// Removes the client and signals `wait_disconnected`; its outbound channel
    /// closes once every clone is dropped. Its overlays go with it, however
    /// its connection ended and whether or not it ever called `ui.attach`.
    pub fn unregister_client(&self, id: u64) {
        if let Some((_, gone)) = self.clients().remove(&id) {
            gone.send_replace(true);
        }
        self.ui().remove_client(id);
        self.inner.os.forget_client(id);
    }

    pub fn os(&self) -> &crate::os_bridge::OsRouter {
        &self.inner.os
    }

    /// Connected clients that listed `capability` in their hello.
    pub(crate) fn clients_with(&self, capability: &str) -> Vec<ClientHandle> {
        self.clients()
            .values()
            .map(|(handle, _)| handle.clone())
            .filter(|handle| handle.has_capability(capability))
            .collect()
    }

    pub fn client_count(&self) -> u32 {
        u32::try_from(self.clients().len()).unwrap_or(u32::MAX)
    }

    pub fn sessions(&self) -> &SessionManager {
        &self.inner.sessions
    }

    pub fn ui(&self) -> &UiHub {
        &self.inner.ui
    }

    pub fn plugins(&self) -> Option<&Arc<dyn PluginHost>> {
        self.inner.plugins.as_ref()
    }

    /// The user's `config.toml`.
    pub fn config(&self) -> &ConfigStore {
        &self.inner.config
    }

    /// A handle that does not keep the state alive.
    pub fn downgrade(&self) -> WeakState {
        WeakState(Arc::downgrade(&self.inner))
    }

    /// Sends a notification to every client whose hello listed `capability`. The
    /// handles are cloned under the clients lock and sent to after it is released;
    /// `ClientHandle::send` evicts a client that stays full (as for session events).
    pub(crate) async fn notify(&self, capability: &str, method: &str, params: Value) {
        let clients: Vec<ClientHandle> = self
            .clients()
            .values()
            .filter(|(client, _)| client.has_capability(capability))
            .map(|(client, _)| client.clone())
            .collect();
        for client in clients {
            client
                .send(Message::Notification(Notification::new(
                    method,
                    params.clone(),
                )))
                .await;
        }
    }

    pub fn uptime_ms(&self) -> u64 {
        u64::try_from(self.inner.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Marks the start of shutdown, before sessions are closed. From here on
    /// session forwarders stop, so clients see the connection close rather
    /// than their sessions exiting.
    pub(crate) fn begin_shutdown(&self) {
        self.inner.closing.send_replace(true);
    }

    /// True once shutdown has begun.
    pub(crate) fn is_closing(&self) -> bool {
        *self.inner.closing.borrow()
    }

    /// Completes once shutdown has begun (immediately if it already has).
    pub(crate) async fn wait_closing(&self) {
        let mut rx = self.inner.closing.subscribe();
        // The sender lives in `self`, so the channel cannot close underneath us.
        let _ = rx.wait_for(|closing| *closing).await;
    }

    pub fn request_shutdown(&self) {
        self.inner.closing.send_replace(true);
        self.inner.shutdown.send_replace(true);
    }

    /// Completes once shutdown has been requested (immediately if it already was).
    pub async fn wait_shutdown(&self) {
        let mut rx = self.inner.shutdown.subscribe();
        // The sender lives in `self`, so the channel cannot close underneath us.
        let _ = rx.wait_for(|requested| *requested).await;
    }
}

/// The user's grants for sessions that do not ask, read from `config.toml`.
struct ConfigGrants(WeakState);

impl crate::tunnel::ModeGrants for ConfigGrants {
    fn allowed_modes(&self, plugin: &str) -> Vec<String> {
        let Some(state) = self.0.upgrade() else {
            return Vec::new();
        };
        match state
            .config()
            .plugin_value(plugin, h7_protocol::plugin::ALLOW_MODES)
        {
            Some(Value::Array(modes)) => modes
                .into_iter()
                .filter_map(|mode| mode.as_str().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        }
    }

    fn trust_unasked(&self) -> bool {
        self.0
            .upgrade()
            .is_some_and(|state| state.config().tunnel_trust_unasked())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::BackendRegistry;
    use crate::bus::EventBus;

    fn state() -> ServerState {
        ServerState::new(SessionManager::new(BackendRegistry::new(), EventBus::new()))
    }

    #[test]
    fn a_client_has_the_capabilities_it_announced() {
        let state = state();
        let client = state.register_client(mpsc::channel(1).0);
        assert!(!client.has_capability("commands"));
        client.set_capabilities(vec!["commands".into()]);
        assert!(client.has_capability("commands"));
        assert!(!client.has_capability("plugins"));
    }

    #[test]
    fn unregistering_a_client_drops_its_overlays_and_its_attachment() {
        use h7_protocol::ui::{PanelSpec, Region, Widget, panel_id};
        let state = state();
        let client = state.register_client(mpsc::channel(1).0);
        state.ui().attach(client.id);
        let overlay = PanelSpec {
            id: panel_id("p", "pick", Some(client.id)),
            plugin: "p".into(),
            region: Region::Overlay,
            title: String::new(),
            order: 0,
            width: None,
            height: None,
            session: None,
            client: Some(client.id),
            events: vec![],
            widget: Widget::Text { lines: vec![] },
        };
        state.ui().upsert(overlay.clone()).unwrap();
        state.unregister_client(client.id);
        assert!(state.ui().get(&overlay.id).is_none());
        assert!(!state.ui().is_attached(client.id));
        assert!(state.ui().upsert(overlay).is_err());
    }

    #[test]
    fn a_weak_state_upgrades_only_while_the_state_lives() {
        let state = state();
        let weak = state.downgrade();
        assert!(weak.upgrade().is_some());
        drop(state);
        assert!(weak.upgrade().is_none());
    }
}
