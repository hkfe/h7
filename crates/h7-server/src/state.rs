//! Shared server state: the client registry, the sessions and the shutdown signal.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use h7_protocol::rpc::Message;
use tokio::sync::mpsc::error::SendTimeoutError;
use tokio::sync::{mpsc, watch};

use crate::session::SessionManager;

/// How long a client's outbound queue may stay full before the client is
/// considered stalled and disconnected.
pub(crate) const SLOW_CLIENT_TIMEOUT: Duration = Duration::from_secs(5);

/// A connected client. Anything that wants to push a message to the client
/// (responses, session notifications) sends it through `outbound`, normally
/// with `ClientHandle::send`, which disconnects a client that stopped reading.
///
/// A task that keeps a clone of this must stop when `disconnected` fires:
/// the clone holds `outbound` open, and the client's writer only finishes
/// once every sender is gone.
#[derive(Clone)]
pub struct ClientHandle {
    pub id: u64,
    pub outbound: mpsc::Sender<Message>,
    disconnected: watch::Receiver<bool>,
    evicted: Arc<watch::Sender<bool>>,
}

impl ClientHandle {
    /// Completes once the client has been unregistered (immediately if it already was).
    pub async fn wait_disconnected(&self) {
        let mut rx = self.disconnected.clone();
        // The sender lives in the registry until `unregister_client` signals it.
        let _ = rx.wait_for(|gone| *gone).await;
    }

    /// Queues a message for the client. If the queue stays full for
    /// [`SLOW_CLIENT_TIMEOUT`], the client has stopped reading: it is evicted
    /// (its connection closes) and the message is dropped. False if the
    /// message was not queued.
    pub(crate) async fn send(&self, message: Message) -> bool {
        match self
            .outbound
            .send_timeout(message, SLOW_CLIENT_TIMEOUT)
            .await
        {
            Ok(()) => true,
            Err(SendTimeoutError::Timeout(_)) => {
                tracing::warn!(
                    client_id = self.id,
                    timeout_s = SLOW_CLIENT_TIMEOUT.as_secs(),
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

impl ServerState {
    pub fn new(sessions: SessionManager) -> Self {
        Self {
            inner: Arc::new(Inner {
                started: Instant::now(),
                next_client_id: AtomicU64::new(1),
                clients: Mutex::new(HashMap::new()),
                sessions,
                closing: watch::channel(false).0,
                shutdown: watch::channel(false).0,
            }),
        }
    }

    fn clients(&self) -> MutexGuard<'_, HashMap<u64, (ClientHandle, watch::Sender<bool>)>> {
        self.inner.clients.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Assigns the next client id (starting at 1) and adds the client to the registry.
    pub fn register_client(&self, outbound: mpsc::Sender<Message>) -> ClientHandle {
        let id = self.inner.next_client_id.fetch_add(1, Ordering::Relaxed);
        let (gone, disconnected) = watch::channel(false);
        let handle = ClientHandle {
            id,
            outbound,
            disconnected,
            evicted: Arc::new(watch::channel(false).0),
        };
        self.clients().insert(id, (handle.clone(), gone));
        handle
    }

    /// Removes the client and signals `wait_disconnected`; its outbound channel
    /// closes once every clone is dropped.
    pub fn unregister_client(&self, id: u64) {
        if let Some((_, gone)) = self.clients().remove(&id) {
            gone.send_replace(true);
        }
    }

    pub fn client_count(&self) -> u32 {
        u32::try_from(self.clients().len()).unwrap_or(u32::MAX)
    }

    pub fn sessions(&self) -> &SessionManager {
        &self.inner.sessions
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
