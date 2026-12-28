//! One client connection: a reader that handles `CALL`s and a writer that
//! drains the session's outbox. A slow client only parks its own writer;
//! meanwhile new deltas coalesce in a bounded map.

use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::mem;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use indexmap::{Equivalent, IndexMap};
use prost::Message as _;
use serde_json::{Value, json};
use spike_core::{Address, pb};
use tokio::sync::Notify;

use crate::tree::Pattern;
use crate::{Delta, FrameSink, FrameStream, Inner, encode, envelope, envelope_raw, lock};

/// How long the writer may keep sending replies after the client stops
/// sending (a half-closed client still gets its answers).
const DRAIN: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(crate) struct Session {
    /// Set once, by the session's first subscribe.
    sub: OnceLock<Sub>,
    outbox: Mutex<Outbox>,
    /// Something was queued for the writer.
    wake: Notify,
    /// The writer took the replies; there is room in `control` again.
    space: Notify,
}

struct Sub {
    pat: Pattern,
    /// The client's `from`, used as `to` on events.
    peer: String,
}

#[derive(Default)]
struct Outbox {
    /// Replies, bounded by `GatewayConfig::control_queue`.
    control: VecDeque<pb::Envelope>,
    /// The subscribe snapshot, written before any live delta.
    snapshot: Vec<Delta>,
    /// Live deltas keyed by `(addr, prop)`, at most `session_queue` keys.
    dirty: IndexMap<(String, String), Delta>,
    /// A new key arrived while `dirty` was full: `dirty` was dropped and
    /// the writer resends what changed after `watermark` instead, in
    /// chunks of at most `session_queue` scanned changes.
    overflow: bool,
    /// Highest version already taken for sending (or covered by the
    /// subscribe snapshot). Every later delta is above it.
    watermark: u64,
    closed: bool,
    /// The reader ended: send the queued replies, then stop.
    draining: bool,
}

struct Batch {
    control: VecDeque<pb::Envelope>,
    deltas: Vec<Delta>,
    /// A resync is still under way: take the next batch without waiting.
    more: bool,
    draining: bool,
}

/// A borrowed `(addr, prop)` key, to look up `dirty` without allocating.
/// Hashes exactly like `(String, String)`.
struct KeyRef<'a>(&'a str, &'a str);

impl Hash for KeyRef<'_> {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.0.hash(h);
        self.1.hash(h);
    }
}

impl Equivalent<(String, String)> for KeyRef<'_> {
    fn equivalent(&self, key: &(String, String)) -> bool {
        self.0 == key.0 && self.1 == key.1
    }
}

impl Session {
    /// Queues the deltas this session's pattern matches. Called by
    /// `publish` under the tree and subs locks, so arrival is in version
    /// order.
    pub(crate) fn push_matching(&self, inner: &Inner, deltas: &[(Address, Delta)]) {
        let Some(sub) = self.sub.get() else {
            return;
        };
        let mut queued = false;
        let mut outbox = None;
        for (addr, delta) in deltas {
            if !sub.pat.matches(addr) {
                continue;
            }
            let ob = outbox.get_or_insert_with(|| lock(&self.outbox));
            if ob.closed {
                return;
            }
            ob.push(inner, delta.clone());
            queued = true;
        }
        drop(outbox);
        if queued {
            self.wake.notify_one();
        }
    }

    /// Takes everything queued; `None` once the session is closed. On
    /// overflow the live part is the next resync chunk, read under the
    /// tree lock; the lock is held for at most `session_queue` changes.
    fn take_batch(&self, inner: &Inner) -> Option<Batch> {
        let mut tree = None;
        loop {
            let mut ob = lock(&self.outbox);
            if ob.closed {
                return None;
            }
            if ob.overflow && tree.is_none() {
                // Lock order is tree, then outbox: let go and retake both.
                drop(ob);
                tree = Some(lock(&inner.tree));
                continue;
            }
            let control = mem::take(&mut ob.control);
            let mut deltas = mem::take(&mut ob.snapshot);
            let dirty = mem::take(&mut ob.dirty);
            match (&tree, self.sub.get()) {
                (Some(tree), Some(sub)) if ob.overflow => {
                    let max_scan = inner.cfg.session_queue.max(1);
                    let (chunk, cursor, done) =
                        tree.changes_after(&sub.pat, ob.watermark, max_scan);
                    deltas.extend(chunk);
                    ob.watermark = cursor;
                    ob.overflow = !done;
                }
                _ => {
                    let mut live: Vec<Delta> = dirty.into_values().collect();
                    live.sort_by_key(|d| d.seq);
                    if let Some(d) = live.last() {
                        ob.watermark = d.seq;
                    }
                    deltas.extend(live);
                }
            }
            return Some(Batch {
                control,
                deltas,
                more: ob.overflow,
                draining: ob.draining,
            });
        }
    }

    /// Queues a reply, waiting while `control` is full.
    async fn push_control(&self, env: pb::Envelope, cap: usize) -> bool {
        loop {
            {
                let mut ob = lock(&self.outbox);
                if ob.closed {
                    return false;
                }
                if ob.control.len() < cap.max(1) {
                    ob.control.push_back(env);
                    drop(ob);
                    self.wake.notify_one();
                    return true;
                }
            }
            self.space.notified().await;
        }
    }
}

impl Outbox {
    fn push(&mut self, inner: &Inner, delta: Delta) {
        use std::sync::atomic::Ordering::Relaxed;
        if self.overflow {
            // The pending resync snapshot will carry it.
            inner.coalesced.fetch_add(1, Relaxed);
            return;
        }
        if let Some(slot) = self.dirty.get_mut(&KeyRef(&delta.addr, &delta.prop)) {
            *slot = delta;
            inner.coalesced.fetch_add(1, Relaxed);
        } else if self.dirty.len() < inner.cfg.session_queue {
            self.dirty
                .insert((delta.addr.clone(), delta.prop.clone()), delta);
            inner.high_water.fetch_max(self.dirty.len(), Relaxed);
        } else {
            self.dirty.clear();
            self.overflow = true;
            inner.resyncs.fetch_add(1, Relaxed);
        }
    }
}

/// Runs one connection until either side ends. When the client stops
/// sending, the writer still gets `DRAIN` to deliver the queued replies.
pub(crate) async fn run(inner: Arc<Inner>, mut sink: FrameSink, mut stream: FrameStream) {
    let sess = Arc::new(Session::default());
    let _guard = Guard {
        inner: inner.clone(),
        sess: sess.clone(),
    };
    let writer = writer(&inner, &sess, &mut sink);
    tokio::pin!(writer);
    tokio::select! {
        () = reader(&inner, &sess, &mut stream) => {
            lock(&sess.outbox).draining = true;
            sess.wake.notify_one();
            let _ = tokio::time::timeout(DRAIN, &mut writer).await;
        }
        _ = &mut writer => {}
    }
}

struct Guard {
    inner: Arc<Inner>,
    sess: Arc<Session>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering::Relaxed;
        // One lock at a time: no lock-order question here.
        lock(&self.sess.outbox).closed = true;
        lock(&self.inner.subs).retain(|s| !Arc::ptr_eq(s, &self.sess));
        self.inner.active.fetch_sub(1, Relaxed);
    }
}

async fn reader(inner: &Arc<Inner>, sess: &Arc<Session>, stream: &mut FrameStream) {
    // One call at a time: a flooding client is throttled by its own socket.
    while let Some(Ok(frame)) = stream.next().await {
        let reply = match pb::Envelope::decode(frame) {
            Ok(env) => handle(inner, sess, env).await,
            Err(_) => Some(error_reply(String::new(), Vec::new(), "bad envelope")),
        };
        if let Some(reply) = reply
            && !sess.push_control(reply, inner.cfg.control_queue).await
        {
            return;
        }
    }
}

async fn handle(
    inner: &Arc<Inner>,
    sess: &Arc<Session>,
    env: pb::Envelope,
) -> Option<pb::Envelope> {
    if env.kind != pb::Kind::Call as i32 {
        return Some(error_reply(env.from, env.id, "expected call"));
    }
    let payload: Value = serde_json::from_slice(&env.payload).unwrap_or(Value::Null);
    if let Some(pattern) = payload["subscribe"].as_str() {
        // A version only means something in the lifetime that issued it.
        let last_seq = if payload["epoch"].as_u64() == Some(inner.epoch) {
            payload["last_seq"].as_u64().unwrap_or(0)
        } else {
            0
        };
        return subscribe(inner, sess, pattern, last_seq, env);
    }
    let handler = inner
        .handler
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let Some(handler) = handler else {
        return Some(error_reply(env.from, env.id, "unknown call"));
    };
    let out = match handler.call(payload).await {
        Ok(v) => v,
        Err(e) => json!({ "error": e.to_string() }),
    };
    Some(envelope(pb::Kind::Reply, env.from, env.id, out))
}

/// Registers the session and queues the reply and snapshot, all under the
/// tree lock, so nothing published slips between snapshot and live.
fn subscribe(
    inner: &Arc<Inner>,
    sess: &Arc<Session>,
    pattern: &str,
    last_seq: u64,
    env: pb::Envelope,
) -> Option<pb::Envelope> {
    if sess.sub.get().is_some() {
        return Some(error_reply(env.from, env.id, "already subscribed"));
    }
    let tree = lock(&inner.tree);
    let snapshot = tree.snapshot_since(pattern, last_seq);
    let version = tree.version();
    let mut subs = lock(&inner.subs);
    let _ = sess.sub.set(Sub {
        pat: Pattern::new(pattern),
        peer: env.from.clone(),
    });
    subs.push(sess.clone());
    let mut ob = lock(&sess.outbox);
    ob.control.push_back(envelope(
        pb::Kind::Reply,
        env.from,
        env.id,
        json!({ "seq": version, "epoch": inner.epoch, "count": snapshot.len() }),
    ));
    ob.snapshot = snapshot;
    ob.watermark = version;
    drop(ob);
    drop(subs);
    drop(tree);
    sess.wake.notify_one();
    None
}

async fn writer(inner: &Inner, sess: &Session, sink: &mut FrameSink) -> std::io::Result<()> {
    loop {
        let Some(batch) = sess.take_batch(inner) else {
            return Ok(());
        };
        if batch.control.is_empty() && batch.deltas.is_empty() {
            if batch.draining {
                return sink.flush().await;
            }
            if !batch.more {
                sess.wake.notified().await;
            }
            continue;
        }
        if !batch.control.is_empty() {
            sess.space.notify_one();
        }
        let peer = sess.sub.get().map(|s| s.peer.clone()).unwrap_or_default();
        for env in &batch.control {
            sink.feed(encode(env)).await?;
        }
        for delta in &batch.deltas {
            let payload = serde_json::to_vec(delta).unwrap_or_default();
            let event = envelope_raw(pb::Kind::Event, peer.clone(), Vec::new(), payload);
            sink.feed(encode(&event)).await?;
        }
        // Parks here while the client is slow; publishes keep coalescing.
        sink.flush().await?;
        if batch.draining && !batch.more {
            return Ok(());
        }
    }
}

fn error_reply(to: String, cause: Vec<u8>, msg: &str) -> pb::Envelope {
    envelope(pb::Kind::Reply, to, cause, json!({ "error": msg }))
}
