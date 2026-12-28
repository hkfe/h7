//! ractor-only checks on the runtime's bookkeeping (not part of the shared
//! contract in runtime.rs).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use actors_ractor::{RactorRuntime, RuntimeStats};
use futures::stream::{self, StreamExt};
use spike_core::{Address, BoxFut, Hash, LogStore, Msg, Runtime, RuntimeConfig, SendError, pb};
use tokio::sync::{Semaphore, oneshot};

/// Counts appends; every thread shares one counter (seqs are not per thread).
#[derive(Default)]
struct CountStore(AtomicU64);

impl LogStore for CountStore {
    fn append(
        &self,
        _: &Address,
        _: &str,
        _: &[u8],
        _: Vec<u8>,
    ) -> BoxFut<'_, anyhow::Result<u64>> {
        let seq = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move { Ok(seq) })
    }

    fn since(&self, _: &Address, _: u64, _: Hash) -> BoxFut<'_, anyhow::Result<Vec<pb::LogEntry>>> {
        Box::pin(async { Ok(vec![]) })
    }

    fn head(&self, _: &Address) -> BoxFut<'_, anyhow::Result<(u64, Hash)>> {
        Box::pin(async { Ok((0, [0; 32])) })
    }

    fn flush(&self, _: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

fn rt() -> RactorRuntime {
    RactorRuntime::new(RuntimeConfig {
        mailbox: 4,
        store: Arc::new(CountStore::default()),
    })
}

fn addr(i: u64) -> Address {
    format!("h7://t/n/thread/{i}").parse().unwrap()
}

fn send(rt: &RactorRuntime, a: &Address) -> Result<oneshot::Receiver<u64>, SendError> {
    let (tx, rx) = oneshot::channel();
    rt.send(
        a,
        Msg::Send {
            text: "x".into(),
            reply: Some(tx),
        },
    )?;
    Ok(rx)
}

/// Waits (briefly) for asynchronous supervisor events to settle.
async fn stats_when(rt: &RactorRuntime, done: impl Fn(&RuntimeStats) -> bool) -> RuntimeStats {
    let mut stats = rt.stats();
    for _ in 0..100 {
        if done(&stats) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        stats = rt.stats();
    }
    stats
}

/// Appends wait for a permit, so messages stay queued until the test opens the gate.
struct GateStore {
    seq: AtomicU64,
    gate: Semaphore,
}

impl LogStore for GateStore {
    fn append(
        &self,
        _: &Address,
        _: &str,
        _: &[u8],
        _: Vec<u8>,
    ) -> BoxFut<'_, anyhow::Result<u64>> {
        Box::pin(async move {
            self.gate.acquire().await?.forget();
            Ok(self.seq.fetch_add(1, Ordering::SeqCst) + 1)
        })
    }

    fn since(&self, _: &Address, _: u64, _: Hash) -> BoxFut<'_, anyhow::Result<Vec<pb::LogEntry>>> {
        Box::pin(async { Ok(vec![]) })
    }

    fn head(&self, _: &Address) -> BoxFut<'_, anyhow::Result<(u64, Hash)>> {
        Box::pin(async { Ok((0, [0; 32])) })
    }

    fn flush(&self, _: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

/// The first append panics, and so does the reload right after it.
#[derive(Default)]
struct PanicStore {
    seq: AtomicU64,
    appended: AtomicBool,
    heads: AtomicU64,
}

impl LogStore for PanicStore {
    fn append(
        &self,
        _: &Address,
        _: &str,
        _: &[u8],
        _: Vec<u8>,
    ) -> BoxFut<'_, anyhow::Result<u64>> {
        if !self.appended.swap(true, Ordering::SeqCst) {
            panic!("store append panics once");
        }
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move { Ok(seq) })
    }

    fn since(&self, _: &Address, _: u64, _: Hash) -> BoxFut<'_, anyhow::Result<Vec<pb::LogEntry>>> {
        Box::pin(async { Ok(vec![]) })
    }

    fn head(&self, _: &Address) -> BoxFut<'_, anyhow::Result<(u64, Hash)>> {
        // Call 0 is the first load; call 1 is the reload after the panic.
        if self.heads.fetch_add(1, Ordering::SeqCst) == 1 {
            panic!("store head panics during the restart");
        }
        Box::pin(async { Ok((0, [0; 32])) })
    }

    fn flush(&self, _: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parked_threads_leave_nothing_behind() {
    let rt = rt();
    let rt = &rt;
    stream::iter(0..10_000u64)
        .map(|i| async move {
            let a = addr(i);
            rt.ensure(&a).await.unwrap();
            rt.park(&a).await.unwrap();
        })
        .buffer_unordered(256)
        .collect::<Vec<_>>()
        .await;
    // Supervisor events are asynchronous: give them a moment to land.
    let stats = stats_when(rt, |s| s.by_id == 0).await;
    assert_eq!(
        stats,
        RuntimeStats {
            slots: 0,
            preds: 0,
            by_id: 0,
            restarts: 0
        }
    );
}

#[tokio::test]
async fn panic_counts_a_restart() {
    let rt = rt();
    let a = addr(1);
    rt.send(
        &a,
        Msg::Event {
            kind: "panic".into(),
            payload: vec![],
        },
    )
    .unwrap();
    rt.ensure(&a).await.unwrap();
    assert_eq!(rt.stats().restarts, 1);
    assert_eq!(rt.stats().slots, 1);
}

#[tokio::test]
async fn park_right_after_send_loses_nothing() {
    let rt = rt();
    let a = addr(1);
    let mut replies = Vec::new();
    for _ in 0..200 {
        let (tx, rx) = tokio::sync::oneshot::channel();
        rt.send(
            &a,
            Msg::Send {
                text: "x".into(),
                reply: Some(tx),
            },
        )
        .unwrap();
        replies.push(rx);
        rt.park(&a).await.unwrap();
    }
    for rx in replies {
        rx.await.expect("an accepted send was dropped");
    }
    assert_eq!(rt.live(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_parks_and_sends_lose_nothing() {
    let rt = Arc::new(RactorRuntime::new(RuntimeConfig {
        mailbox: 64,
        store: Arc::new(CountStore::default()),
    }));
    let a = addr(1);
    let stop = Arc::new(AtomicBool::new(false));
    let parker = {
        let (rt, a, stop) = (rt.clone(), a.clone(), stop.clone());
        tokio::spawn(async move {
            let mut parks = 0u32;
            while !stop.load(Ordering::Relaxed) {
                rt.park(&a).await.unwrap();
                parks += 1;
                tokio::task::yield_now().await;
            }
            parks
        })
    };
    let senders: Vec<_> = (0..4)
        .map(|_| {
            let (rt, a) = (rt.clone(), a.clone());
            tokio::spawn(async move {
                let (mut ok, mut gone, mut lost) = (0u32, 0u32, 0u32);
                for _ in 0..2_000 {
                    match send(&rt, &a) {
                        Ok(rx) => match tokio::time::timeout(Duration::from_secs(5), rx).await {
                            Ok(Ok(_)) => ok += 1,
                            _ => lost += 1,
                        },
                        Err(SendError::Busy(_)) => {}
                        Err(SendError::Gone) => gone += 1,
                    }
                }
                (ok, gone, lost)
            })
        })
        .collect();
    let (mut ok, mut gone, mut lost) = (0, 0, 0);
    for s in senders {
        let (o, g, l) = s.await.unwrap();
        ok += o;
        gone += g;
        lost += l;
    }
    stop.store(true, Ordering::Relaxed);
    let parks = parker.await.unwrap();
    assert_eq!(lost, 0, "accepted sends lost under {parks} parks");
    assert_eq!(gone, 0, "Gone under {parks} parks");
    assert!(ok > 0);
}

#[tokio::test]
async fn dropped_park_future_does_not_wedge() {
    let rt = rt();
    let a = addr(1);
    rt.ensure(&a).await.unwrap();
    drop(rt.park(&a));
    let rx = send(&rt, &a).expect("accepted");
    tokio::time::timeout(Duration::from_secs(1), rx)
        .await
        .expect("thread wedged after a dropped park future")
        .expect("reply dropped");
    let stats = stats_when(&rt, |s| s.by_id == 1 && s.preds == 0).await;
    assert_eq!((stats.slots, stats.preds, stats.by_id), (1, 0, 1));
}

#[tokio::test]
async fn mailbox_bound_holds_across_a_park() {
    let store = Arc::new(GateStore {
        seq: AtomicU64::new(0),
        gate: Semaphore::new(0),
    });
    let rt = RactorRuntime::new(RuntimeConfig {
        mailbox: 2,
        store: store.clone(),
    });
    let a = addr(1);
    let r1 = send(&rt, &a).unwrap();
    let r2 = send(&rt, &a).unwrap();
    assert!(matches!(send(&rt, &a), Err(SendError::Busy(_))));
    let park = rt.park(&a);
    assert!(
        matches!(send(&rt, &a), Err(SendError::Busy(_))),
        "a park must not reset the thread's bound"
    );
    store.gate.add_permits(16);
    park.await.unwrap();
    r1.await.unwrap();
    r2.await.unwrap();
    send(&rt, &a).unwrap().await.unwrap();
}

#[tokio::test]
async fn panic_during_restart_keeps_the_queue() {
    let rt = RactorRuntime::new(RuntimeConfig {
        mailbox: 4,
        store: Arc::new(PanicStore::default()),
    });
    let a = addr(1);
    let first = send(&rt, &a).unwrap();
    let second = send(&rt, &a).unwrap();
    assert!(first.await.is_err(), "the panicked message has no reply");
    tokio::time::timeout(Duration::from_secs(1), second)
        .await
        .expect("queued message stuck")
        .expect("queued message dropped by a restart panic");
    assert_eq!(rt.stats().restarts, 1);
    assert_eq!(rt.stats().slots, 1);
}
