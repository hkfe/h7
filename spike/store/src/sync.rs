//! The write path: the background syncer (each dirty thread at most once
//! per window) and `sync_thread`, shared with explicit `flush`.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout_at};

use crate::{Inner, ThreadLog, lock, segment};

/// Threads synced at once by the syncer and `flush_all`.
const PARALLEL: usize = 16;

/// Spawns the syncer. It holds only a `Weak`, so it exits once the store
/// is dropped (at its next tick). The first tick is one window away, not
/// immediate. `wake` (an append hit Busy) runs a pass early without moving
/// the tick schedule.
pub(crate) fn spawn_syncer(
    rt: &tokio::runtime::Handle,
    inner: Weak<Inner>,
    wake: Arc<Notify>,
    window: Duration,
) {
    rt.spawn(async move {
        let mut next = Instant::now() + window;
        loop {
            let woken = timeout_at(next, wake.notified()).await.is_ok();
            if !woken {
                // After a slow pass, delay rather than burst.
                next += window;
                let now = Instant::now();
                if next <= now {
                    next = now + window;
                }
            }
            let Some(inner) = inner.upgrade() else {
                break;
            };
            let dirty: Vec<_> = lock(&inner.dirty).drain().map(|(_, t)| t).collect();
            if let Err(e) = sync_many(&inner, dirty).await {
                eprintln!("spike-store: background sync failed (will retry): {e:#}");
            }
        }
    });
}

/// Syncs `threads`, `PARALLEL` at a time. A thread that fails is marked
/// dirty again (retried next tick); the first error is returned.
pub(crate) async fn sync_many(
    inner: &Arc<Inner>,
    threads: Vec<Arc<ThreadLog>>,
) -> anyhow::Result<()> {
    let mut set = JoinSet::new();
    let mut first_err = None;
    let mut note = |res: Result<anyhow::Result<()>, tokio::task::JoinError>| {
        let res = res.map_err(anyhow::Error::from).and_then(|r| r);
        if let Err(e) = res {
            first_err.get_or_insert(e);
        }
    };
    for t in threads {
        if set.len() >= PARALLEL
            && let Some(res) = set.join_next().await
        {
            note(res);
        }
        let inner = inner.clone();
        set.spawn(async move {
            let res = sync_thread(&inner, &t).await;
            if res.is_err() {
                lock(&inner.dirty).insert(t.id, t);
            }
            res
        });
    }
    while let Some(res) = set.join_next().await {
        note(res);
    }
    first_err.map_or(Ok(()), Err)
}

/// Writes the thread's unsynced tail to its file and fsyncs it. Holds the
/// thread's `io` lock, so the syncer and `flush` never write a frame twice;
/// readers only read up to `durable_bytes`, so they never see a half write.
/// The file is opened and closed each time: 100k threads cannot keep fds.
pub(crate) async fn sync_thread(inner: &Inner, t: &ThreadLog) -> anyhow::Result<()> {
    let Some(st) = t.state.get() else {
        return Ok(()); // never loaded, so nothing appended
    };
    let _io = t.io.lock().await;
    let (frames, upto, start) = {
        let s = lock(st);
        let Some(last) = s.tail.back() else {
            return Ok(());
        };
        let mut frames = Vec::with_capacity(s.tail_bytes);
        for p in &s.tail {
            frames.extend_from_slice(&p.frame);
        }
        (frames, last.entry.seq, s.durable_bytes)
    };
    let n = frames.len() as u64;
    let path = t.path.clone();
    let syncs =
        tokio::task::spawn_blocking(move || segment::write_frames(&path, start, &frames)).await??;
    inner.syncs.fetch_add(syncs, Ordering::Relaxed);
    let mut s = lock(st);
    while s.tail.front().is_some_and(|p| p.entry.seq <= upto) {
        let p = s.tail.pop_front().expect("front checked");
        s.tail_bytes -= p.frame.len();
    }
    s.durable_seq = upto;
    s.durable_bytes = start + n;
    Ok(())
}
