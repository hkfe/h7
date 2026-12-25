//! The write path: the background syncer (each dirty thread at most once
//! per window) and `sync_thread`, shared with `flush`.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout_at};

use super::{Inner, SyncedHead, ThreadLog, backoff_clear, lock};
use crate::error::StoreError;
use crate::frame::{self, ChainStart, Checkpoint};

/// Threads synced at once.
const PARALLEL: usize = 16;

/// Spawns the syncer. It holds only a `Weak`, so it exits once the store is
/// dropped. It never holds the store across an `.await`: only the blocking
/// writes it starts do, so a dropped store closes (and frees its `LOCK`) as
/// soon as those writes end, even when this task is not polled again (a
/// current-thread runtime blocked in a reopen). `wake` (an append hit Busy)
/// runs a pass early. A thread whose last sync failed is left for later
/// passes until its backoff runs out.
pub(super) fn spawn_syncer(
    rt: &tokio::runtime::Handle,
    weak: Weak<Inner>,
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
            let (ready, backing_off) = {
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                let now = std::time::Instant::now();
                let (ready, waiting): (Vec<_>, Vec<_>) = lock(&inner.dirty)
                    .drain()
                    .map(|(_, t)| t)
                    .partition(|t| !inner.backing_off(t, now));
                let backing_off = !waiting.is_empty();
                for t in waiting {
                    inner.mark_dirty(t);
                }
                (ready, backing_off)
            };
            let tried = !ready.is_empty();
            let (heads, err) = sync_many(&weak, ready).await;
            let hook = {
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                match err {
                    Some(e) => inner.note_error(&e),
                    None if tried && !backing_off => *lock(&inner.last_error) = None,
                    None => {}
                }
                lock(&inner.hook).clone()
            };
            if let Some(hook) = hook.filter(|_| !heads.is_empty())
                && let Err(e) = tokio::task::spawn_blocking(move || hook(&heads)).await
                && let Some(inner) = weak.upgrade()
            {
                inner.note_error(&StoreError::from_task(format!("sync hook: {e}")));
            }
        }
    });
}

/// Syncs `threads`, `PARALLEL` at a time. A thread that fails is marked
/// dirty again and backs off. Returns the new heads and the first error.
/// Takes a `Weak` so no task holds the store while it waits (see
/// [`spawn_syncer`]); once the store is gone the rest is skipped.
pub(super) async fn sync_many(
    inner: &Weak<Inner>,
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
                if let Some(inner) = inner.upgrade() {
                    inner.backoff_failed(&t);
                    inner.mark_dirty(t);
                }
            } else {
                backoff_clear(&t);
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
/// they never see a half write. The write and the state update run to the
/// end on a blocking thread that owns the `io` guard, so dropping this
/// future (a timed-out `flush`) never leaves a writer running unguarded.
/// Only that blocking write holds the store (it must: the store's `LOCK`
/// keeps a second store off the file while it writes); the waits before it
/// hold a `Weak`, and a store dropped meanwhile skips the write.
pub(super) async fn sync_thread(
    inner: &Weak<Inner>,
    t: &Arc<ThreadLog>,
) -> Result<Option<SyncedHead>, StoreError> {
    let Some(st) = t.state.get() else {
        return Ok(None);
    };
    let io = t.io.clone().lock_owned().await;
    let Some(inner) = inner.upgrade() else {
        return Ok(None);
    };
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
    let t = t.clone();
    tokio::task::spawn_blocking(move || -> Result<Option<SyncedHead>, StoreError> {
        let _io = io;
        let n = frames.len() as u64;
        let syncs = frame::write_frames(&t.path, start, &frames)?;
        inner.syncs.fetch_add(syncs, Ordering::Relaxed);
        if frame::append_checkpoints(&t.idx, &cps).is_err() {
            inner.idx_errors.fetch_add(1, Ordering::Relaxed);
        }
        let Some(st) = t.state.get() else {
            return Ok(None);
        };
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
    })
    .await
    .map_err(StoreError::from_task)?
}
