//! ractor-only checks on the runtime's bookkeeping (not part of the shared
//! contract in runtime.rs).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use actors_ractor::{RactorRuntime, RuntimeStats};
use futures::stream::{self, StreamExt};
use spike_core::{Address, BoxFut, Hash, LogStore, Msg, Runtime, RuntimeConfig, pb};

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
    let mut stats = rt.stats();
    for _ in 0..100 {
        if stats.by_id == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        stats = rt.stats();
    }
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
async fn park_racing_a_send_loses_nothing() {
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
