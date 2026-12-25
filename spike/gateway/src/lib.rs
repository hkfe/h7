//! Bare replicating gateway (spike, Task 5).
//!
//! Folds thread log entries into a [`StateTree`] of derived properties and
//! replicates it to clients over WebSocket and a local pipe. A client
//! subscribes to an address pattern with the last version and epoch it
//! saw, gets the props changed since then as a snapshot, then live deltas.
//! Versions restart with every gateway lifetime, so a subscribe whose
//! epoch is missing or from another lifetime gets the full snapshot. Each session
//! has a bounded queue that coalesces by `(addr, prop)`, so a slow client
//! only slows itself and never makes the gateway grow.
//!
//! Wire (spike): every frame is one `pb::Envelope`. On the pipe a frame is
//! a 4-byte big-endian length then the bytes; on WebSocket one binary
//! message is one envelope (WS already frames). Payloads are JSON.

pub mod client;
mod session;
mod tree;

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::hash::{BuildHasher, RandomState};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::{Bytes, BytesMut};
use futures_util::{Sink, SinkExt, Stream, StreamExt, future};
use interprocess::local_socket::tokio::prelude::*;
use interprocess::local_socket::{GenericNamespaced, ListenerOptions, ToNsName};
use spike_core::{Address, BoxFut, LogStore, pb};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_util::codec::{Framed, LengthDelimitedCodec};

pub use tree::{Delta, StateTree};

use session::Session;

/// The `from` of every envelope the gateway sends (one gateway per node).
pub const GATEWAY_ADDR: &str = "h7://local/local/gateway/0";

/// Largest pipe frame accepted or sent.
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

/// How long a refused client should wait before retrying.
pub const BUSY_RETRY_MS: u64 = 100;

/// Pause after a failed accept (EMFILE, ECONNABORTED...) before the next.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(10);

#[derive(Clone, Debug)]
pub struct GatewayConfig {
    /// Live deltas queued per session before coalescing turns into a resync.
    pub session_queue: usize,
    /// Connections beyond this get `BUSY` and are closed.
    pub max_sessions: usize,
    /// Replies queued per session; the reader waits for room past this.
    pub control_queue: usize,
    /// Bytes tungstenite buffers before it writes to the socket.
    pub ws_write_buffer: usize,
    /// A WS connection that has not finished its handshake by then is
    /// dropped and its session slot freed.
    pub handshake_timeout: Duration,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        GatewayConfig {
            session_queue: 1024,
            max_sessions: 1024,
            control_queue: 64,
            ws_write_buffer: 16 * 1024,
            handshake_timeout: Duration::from_secs(5),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct GatewayStats {
    /// Open sessions.
    pub sessions: usize,
    /// Log entries published.
    pub published: u64,
    /// Deltas the tree produced.
    pub deltas: u64,
    /// Largest live queue any session reached.
    pub queue_high_water: usize,
    /// Deltas folded into a queued delta for the same `(addr, prop)`.
    pub coalesced: u64,
    /// Times a full queue was dropped for a snapshot of what changed.
    pub resyncs: u64,
    /// Connections refused with `BUSY`.
    pub busy: u64,
    /// Log entries that arrived after a seq gap (applied anyway; the real
    /// replicator would fetch the gap first).
    pub gaps: u64,
    /// Log entries whose payload could not be read.
    pub skipped: u64,
}

/// Handles a `CALL` that is not a subscribe (Task 7 routes sends here).
pub trait CallHandler: Send + Sync + 'static {
    fn call(&self, payload: serde_json::Value) -> BoxFut<'_, anyhow::Result<serde_json::Value>>;
}

/// Outgoing frames of one connection, whatever the transport.
pub type FrameSink = Pin<Box<dyn Sink<Bytes, Error = io::Error> + Send>>;
/// Incoming frames of one connection, whatever the transport.
pub type FrameStream = Pin<Box<dyn Stream<Item = io::Result<Bytes>> + Send>>;

#[derive(Clone)]
pub struct Gateway(Arc<Inner>);

pub(crate) struct Inner {
    store: Arc<dyn LogStore>,
    /// Random per gateway lifetime; versions from another epoch are void.
    pub(crate) epoch: u64,
    cfg: GatewayConfig,
    tree: Mutex<StateTree>,
    /// Subscribed sessions. Lock order: tree, then subs, then an outbox.
    subs: Mutex<Vec<Arc<Session>>>,
    handler: RwLock<Option<Arc<dyn CallHandler>>>,
    active: AtomicUsize,
    published: AtomicU64,
    deltas: AtomicU64,
    high_water: AtomicUsize,
    coalesced: AtomicU64,
    resyncs: AtomicU64,
    busy: AtomicU64,
}

impl Gateway {
    pub fn new(store: Arc<dyn LogStore>) -> Self {
        Self::with_config(store, GatewayConfig::default())
    }

    pub fn with_config(store: Arc<dyn LogStore>, cfg: GatewayConfig) -> Self {
        Gateway(Arc::new(Inner {
            store,
            // Nonzero, so a client's "no epoch yet" (0) never matches.
            epoch: RandomState::new().hash_one(new_id()) | 1,
            cfg,
            tree: Mutex::new(StateTree::default()),
            subs: Mutex::new(Vec::new()),
            handler: RwLock::new(None),
            active: AtomicUsize::new(0),
            published: AtomicU64::new(0),
            deltas: AtomicU64::new(0),
            high_water: AtomicUsize::new(0),
            coalesced: AtomicU64::new(0),
            resyncs: AtomicU64::new(0),
            busy: AtomicU64::new(0),
        }))
    }

    /// Routes `CALL`s other than subscribe to `h`.
    pub fn set_handler(&self, h: Arc<dyn CallHandler>) {
        *self
            .0
            .handler
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(h);
    }

    /// Feeds the tree and fans the resulting deltas out to every session
    /// whose pattern matches. Never blocks on a client.
    pub fn publish(&self, thread: &Address, e: &pb::LogEntry) {
        let inner = &self.0;
        inner.published.fetch_add(1, Ordering::Relaxed);
        let mut tree = lock(&inner.tree);
        let deltas = tree.apply_addressed(thread, e);
        if deltas.is_empty() {
            return;
        }
        inner
            .deltas
            .fetch_add(deltas.len() as u64, Ordering::Relaxed);
        // Still under the tree lock, so sessions see deltas in version order.
        let subs = lock(&inner.subs);
        for sess in subs.iter() {
            sess.push_matching(inner, &deltas);
        }
    }

    /// Rebuilds `thread`'s part of the tree from its log; returns the
    /// number of entries read.
    pub async fn hydrate(&self, thread: &Address) -> anyhow::Result<u64> {
        let entries = self.0.store.since(thread, 0, [0; 32]).await?;
        for e in &entries {
            self.publish(thread, e);
        }
        Ok(entries.len() as u64)
    }

    /// Every property under `pattern`, oldest change first.
    pub fn snapshot(&self, pattern: &str) -> Vec<Delta> {
        lock(&self.0.tree).snapshot(pattern)
    }

    /// The version of the latest change.
    pub fn version(&self) -> u64 {
        lock(&self.0.tree).version()
    }

    /// This gateway lifetime's epoch, sent in every subscribe reply.
    pub fn epoch(&self) -> u64 {
        self.0.epoch
    }

    pub fn stats(&self) -> GatewayStats {
        let i = &self.0;
        let (gaps, skipped) = lock(&i.tree).anomalies();
        GatewayStats {
            gaps,
            skipped,
            sessions: i.active.load(Ordering::Relaxed),
            published: i.published.load(Ordering::Relaxed),
            deltas: i.deltas.load(Ordering::Relaxed),
            queue_high_water: i.high_water.load(Ordering::Relaxed),
            coalesced: i.coalesced.load(Ordering::Relaxed),
            resyncs: i.resyncs.load(Ordering::Relaxed),
            busy: i.busy.load(Ordering::Relaxed),
        }
    }

    pub async fn serve_ws(&self, addr: SocketAddr) -> anyhow::Result<()> {
        self.serve_ws_listener(tokio::net::TcpListener::bind(addr).await?)
            .await
    }

    /// Serves WebSocket clients on an already bound listener.
    pub async fn serve_ws_listener(&self, listener: tokio::net::TcpListener) -> anyhow::Result<()> {
        let write_buffer = self.0.cfg.ws_write_buffer;
        let handshake_timeout = self.0.cfg.handshake_timeout;
        loop {
            let tcp = match listener.accept().await {
                Ok((tcp, _)) => tcp,
                Err(e) => {
                    accept_failed(&e).await;
                    continue;
                }
            };
            let _ = tcp.set_nodelay(true);
            let admitted = self.admit();
            let inner = self.0.clone();
            tokio::spawn(async move {
                let cfg = WebSocketConfig::default().write_buffer_size(write_buffer);
                let handshake = tokio_tungstenite::accept_async_with_config(tcp, Some(cfg));
                let Ok(Ok(ws)) = tokio::time::timeout(handshake_timeout, handshake).await else {
                    if admitted {
                        inner.active.fetch_sub(1, Ordering::Relaxed);
                    }
                    return;
                };
                let (sink, stream) = ws_transport(ws);
                run_or_refuse(inner, admitted, sink, stream).await;
            });
        }
    }

    /// Serves pipe clients on a local socket: an abstract socket on Linux,
    /// a named pipe on Windows.
    pub async fn serve_pipe(&self, name: &str) -> anyhow::Result<()> {
        let name = name.to_ns_name::<GenericNamespaced>()?;
        let listener = ListenerOptions::new().name(name).create_tokio()?;
        loop {
            match listener.accept().await {
                Ok(conn) => {
                    let gw = self.clone();
                    tokio::spawn(async move { gw.serve_io(conn).await });
                }
                Err(e) => accept_failed(&e).await,
            }
        }
    }

    /// Serves one client over any byte stream, framed like the pipe
    /// (length-prefixed envelopes). Returns when the connection ends.
    pub async fn serve_io<T>(&self, io: T)
    where
        T: AsyncRead + AsyncWrite + Send + 'static,
    {
        let admitted = self.admit();
        let (sink, stream) = pipe_transport(io);
        run_or_refuse(self.0.clone(), admitted, sink, stream).await;
    }

    /// Counts a new connection in, unless the gateway is full.
    fn admit(&self) -> bool {
        let max = self.0.cfg.max_sessions;
        self.0
            .active
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < max).then_some(n + 1)
            })
            .is_ok()
    }
}

/// A failed accept is usually transient under load: note it, pause, and
/// keep serving.
async fn accept_failed(e: &io::Error) {
    eprintln!("gateway: accept failed: {e}");
    tokio::time::sleep(ACCEPT_BACKOFF).await;
}

async fn run_or_refuse(
    inner: Arc<Inner>,
    admitted: bool,
    mut sink: FrameSink,
    stream: FrameStream,
) {
    if admitted {
        session::run(inner, sink, stream).await;
    } else {
        inner.busy.fetch_add(1, Ordering::Relaxed);
        let busy = envelope(
            pb::Kind::Busy,
            String::new(),
            Vec::new(),
            serde_json::json!({ "retry_after_ms": BUSY_RETRY_MS }),
        );
        let _ = sink.send(encode(&busy)).await;
        let _ = sink.close().await;
    }
}

/// Adapts a WebSocket to frames: binary messages carry envelopes, text
/// messages are passed on as bytes (and rejected as bad envelopes).
pub fn ws_transport<S>(ws: WebSocketStream<S>) -> (FrameSink, FrameStream)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (sink, stream) = ws.split();
    let sink = sink
        .with(|b: Bytes| {
            future::ready(Ok::<_, tokio_tungstenite::tungstenite::Error>(
                Message::Binary(b),
            ))
        })
        .sink_map_err(io::Error::other);
    let stream = stream.filter_map(|m| {
        future::ready(match m {
            Ok(Message::Binary(b)) => Some(Ok(b)),
            Ok(Message::Text(t)) => Some(Ok(Bytes::copy_from_slice(t.as_bytes()))),
            Ok(_) => None,
            Err(e) => Some(Err(io::Error::other(e))),
        })
    });
    (Box::pin(sink), Box::pin(stream))
}

/// Adapts a byte stream (the local socket) to length-prefixed frames.
pub fn pipe_transport<T>(io: T) -> (FrameSink, FrameStream)
where
    T: AsyncRead + AsyncWrite + Send + 'static,
{
    let codec = LengthDelimitedCodec::builder()
        .max_frame_length(MAX_FRAME)
        .new_codec();
    let (sink, stream) = Framed::new(io, codec).split();
    let stream = stream.map(|r| r.map(BytesMut::freeze));
    (Box::pin(sink), Box::pin(stream))
}

/// A time-ordered 128-bit id: unix ms then a process-wide counter.
pub fn new_id() -> Vec<u8> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut id = Vec::with_capacity(16);
    id.extend_from_slice(&ms.to_be_bytes());
    id.extend_from_slice(&n.to_be_bytes());
    id
}

/// A gateway envelope with a JSON payload.
pub(crate) fn envelope(
    kind: pb::Kind,
    to: String,
    cause: Vec<u8>,
    payload: serde_json::Value,
) -> pb::Envelope {
    envelope_raw(
        kind,
        to,
        cause,
        serde_json::to_vec(&payload).unwrap_or_default(),
    )
}

/// A gateway envelope with an already serialized payload.
pub(crate) fn envelope_raw(
    kind: pb::Kind,
    to: String,
    cause: Vec<u8>,
    payload: Vec<u8>,
) -> pb::Envelope {
    pb::Envelope {
        ver: 1,
        kind: kind as i32,
        id: new_id(),
        from: GATEWAY_ADDR.to_owned(),
        to,
        grant: Vec::new(),
        cause,
        payload,
    }
}

pub(crate) fn encode(env: &pb::Envelope) -> Bytes {
    use prost::Message as _;
    Bytes::from(env.encode_to_vec())
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
