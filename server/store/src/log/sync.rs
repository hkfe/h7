//! The write path: the background syncer (each dirty thread at most once
//! per window) and `sync_thread`, shared with `flush`.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout_at};

use super::{Inner, SyncedHead, ThreadLog, lock};
use crate::error::StoreError;
use crate::frame::{self, ChainStart, Checkpoint};

/// Threads synced at once.
const PARALLEL: usize = 16;

/// Spawns the syncer. It holds only a `Weak`, so it exits once the store is
/// dropped. `wake` (an append hit Busy) runs a pass early.
pub(super) fn spawn_syncer(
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
            let (heads, err) = sync_many(&inner, dirty).await;
            inner.run_hook(heads).await;
            if let Some(e) = err {
                inner.note_error(&e);
            }
        }
    });
}

/// Syncs `threads`, `PARALLEL` at a time. A thread that fails is marked
/// dirty again. Returns the new heads and the first error.
pub(super) async fn sync_many(
    inner: &Arc<Inner>,
    threads: Vec<Arc<ThreadLog>>,
) -> (Vec<SyncedHead>, Option<StoreError>) {
    let mut set = JoinSet::new();
    let mut heads = Vec::new();
    let mut first_err = None;
    let mut note =
        |res: Result<Result<Option<SyncedHead>, StoreError>, tokio::task::JoinError>| match res {
            Ok(Ok(Some(h))) => heads.push(h),
            Ok(Ok(None)) => {}
            Ok(Err(e)) => {
                first_err.get_or_insert(e);
            }
            Err(e) => {
                first_err.get_or_insert(StoreError::from_task(e));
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
                inner.mark_dirty(t);
            }
            res
        });
    }
    while let Some(res) = set.join_next().await {
        note(res);
    }
    (heads, first_err)
}

/// Writes the thread's unsynced tail (after the file header, for a new
/// file), fsyncs it, appends its checkpoints. Holds the thread's `io` lock,
/// so no frame is written twice; readers read only up to `durable_end`, so
/// they never see a half write.
pub(super) async fn sync_thread(
    inner: &Inner,
    t: &ThreadLog,
) -> Result<Option<SyncedHead>, StoreError> {
    let Some(st) = t.state.get() else {
        return Ok(None);
    };
    let _io = t.io.lock().await;
    let every = inner.opts.checkpoint_every.max(1);
    let (frames, upto, start, cps) = {
        let s = lock(st);
        let Some(last) = s.tail.back() else {
            return Ok(None);
        };
        let mut frames = Vec::with_capacity(s.tail_bytes + t.first as usize);
        if s.durable_end == 0 {
            frames.extend_from_slice(&frame::encode_header(&t.address.to_string())?);
        }
        let mut cps = Vec::new();
        for p in &s.tail {
            frames.extend_from_slice(&p.frame);
            if p.entry.seq.is_multiple_of(every) {
                cps.push(Checkpoint {
                    seq: p.entry.seq,
                    end: s.durable_end + frames.len() as u64,
                    hash: p.hash,
                });
            }
        }
        (
            frames,
            ChainStart {
                seq: last.entry.seq,
                hash: last.hash,
            },
            s.durable_end,
            cps,
        )
    };
    let n = frames.len() as u64;
    let (path, idx) = (t.path.clone(), t.idx.clone());
    let (syncs, idx_ok) = tokio::task::spawn_blocking(move || -> std::io::Result<(u64, bool)> {
        let syncs = frame::write_frames(&path, start, &frames)?;
        Ok((syncs, frame::append_checkpoints(&idx, &cps).is_ok()))
    })
    .await
    .map_err(StoreError::from_task)??;
    inner.syncs.fetch_add(syncs, Ordering::Relaxed);
    if !idx_ok {
        inner.idx_errors.fetch_add(1, Ordering::Relaxed);
    }
    let mut s = lock(st);
    while s.tail.front().is_some_and(|p| p.entry.seq <= upto.seq) {
        if let Some(p) = s.tail.pop_front() {
            s.tail_bytes -= p.frame.len();
        }
    }
    s.durable = upto;
    s.durable_end = start + n;
    Ok(Some(SyncedHead {
        address: t.address.clone(),
        seq: upto.seq,
        hash: upto.hash,
    }))
}
