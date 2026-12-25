//! The runtime contract every spike actor runtime must meet. This file is
//! byte-identical in actors-ractor and actors-kameo apart from the one
//! `use ... as Rt` line, so the comparison is fair.
//!
//! Shared rules: seqs start at 1; an `Event` of kind "panic" panics before
//! it is appended; `Busy` counts the message being handled; `ensure` on a
//! busy actor is Ok.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use actors_ractor::RactorRuntime as Rt;
use futures::stream::{self, StreamExt};
use spike_core::{
    Address, BoxFut, Hash, LogStore, Msg, Runtime, RuntimeConfig, SendError, entry_hash, pb,
};
use tokio::sync::oneshot;
use tokio::time::timeout;

/// An in-memory log store; `append` sleeps `delay` first when non-zero.
struct MemStore {
    logs: Mutex<HashMap<Address, Vec<pb::LogEntry>>>,
    delay: Duration,
}

impl MemStore {
    fn new(delay: Duration) -> Self {
        MemStore {
            logs: Mutex::new(HashMap::new()),
            delay,
        }
    }

    fn entries(&self, thread: &Address) -> Vec<pb::LogEntry> {
        self.logs
            .lock()
            .unwrap()
            .get(thread)
            .cloned()
            .unwrap_or_default()
    }
}

fn head_of(log: &[pb::LogEntry]) -> (u64, Hash) {
    match log.last() {
        Some(last) => (last.seq, entry_hash(last)),
        None => (0, [0; 32]),
    }
}

impl LogStore for MemStore {
    fn append(
        &self,
        thread: &Address,
        kind: &str,
        cause: &[u8],
        payload: Vec<u8>,
    ) -> BoxFut<'_, anyhow::Result<u64>> {
        let thread = thread.clone();
        let kind = kind.to_owned();
        let cause = cause.to_vec();
        Box::pin(async move {
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            let mut logs = self.logs.lock().unwrap();
            let log = logs.entry(thread.clone()).or_default();
            let (seq, prev_hash) = head_of(log);
            let entry = pb::LogEntry {
                seq: seq + 1,
                prev_hash: prev_hash.to_vec(),
                time_ms: 0,
                cause,
                actor: thread.to_string(),
                kind,
                taint: 0,
                payload,
            };
            log.push(entry);
            Ok(seq + 1)
        })
    }

    fn since(
        &self,
        thread: &Address,
        seq: u64,
        hash: Hash,
    ) -> BoxFut<'_, anyhow::Result<Vec<pb::LogEntry>>> {
        let log = self.entries(thread);
        Box::pin(async move {
            if seq > 0 {
                let at = log
                    .get(seq as usize - 1)
                    .ok_or_else(|| anyhow::anyhow!("no entry {seq}"))?;
                anyhow::ensure!(entry_hash(at) == hash, "hash mismatch at {seq}");
            }
            Ok(log.into_iter().skip(seq as usize).collect())
        })
    }

    fn head(&self, thread: &Address) -> BoxFut<'_, anyhow::Result<(u64, Hash)>> {
        let head = head_of(&self.entries(thread));
        Box::pin(async move { Ok(head) })
    }

    fn flush(&self, _thread: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

fn rt(mailbox: usize, delay: Duration) -> (Rt, Arc<MemStore>) {
    let store = Arc::new(MemStore::new(delay));
    let rt = Rt::new(RuntimeConfig {
        mailbox,
        store: store.clone(),
    });
    (rt, store)
}

fn addr(i: u64) -> Address {
    format!("h7://t/n/thread/{i}").parse().unwrap()
}

/// Sends `text` and returns the reply receiver.
fn send_rx(rt: &Rt, a: &Address, text: &str) -> Result<oneshot::Receiver<u64>, SendError> {
    let (tx, rx) = oneshot::channel();
    rt.send(
        a,
        Msg::Send {
            text: text.to_owned(),
            reply: Some(tx),
        },
    )?;
    Ok(rx)
}

async fn reply(rx: oneshot::Receiver<u64>) -> u64 {
    timeout(Duration::from_secs(5), rx)
        .await
        .expect("reply timed out")
        .expect("reply dropped")
}

/// Sends `text` and waits for the seq it was appended at.
async fn send(rt: &Rt, a: &Address, text: &str) -> u64 {
    reply(send_rx(rt, a, text).expect("send refused")).await
}

#[tokio::test]
async fn send_appends_and_replies_seq() {
    let (rt, store) = rt(16, Duration::ZERO);
    let a = addr(1);
    assert_eq!(send(&rt, &a, "one").await, 1);
    assert_eq!(send(&rt, &a, "two").await, 2);
    let log = store.entries(&a);
    assert_eq!(log.len(), 2);
    assert!(log.iter().all(|e| e.kind == "send"));
    assert_eq!(log[1].payload, b"two");
}

#[tokio::test]
async fn full_mailbox_is_busy() {
    let (rt, _store) = rt(2, Duration::from_millis(200));
    let a = addr(1);
    let rx_a = send_rx(&rt, &a, "a").expect("first send accepted");
    let rx_b = send_rx(&rt, &a, "b").expect("second send accepted");
    assert!(matches!(send_rx(&rt, &a, "c"), Err(SendError::Busy(_))));
    assert_eq!(reply(rx_a).await, 1);
    assert_eq!(reply(rx_b).await, 2);
    assert_eq!(send(&rt, &a, "d").await, 3);
}

#[tokio::test]
async fn park_then_send_wakes_with_seq_restored() {
    let (rt, _store) = rt(16, Duration::ZERO);
    let a = addr(1);
    for want in 1..=3 {
        assert_eq!(send(&rt, &a, "x").await, want);
    }
    rt.park(&a).await.unwrap();
    assert_eq!(rt.live(), 0);
    assert_eq!(send(&rt, &a, "y").await, 4);
    assert_eq!(rt.live(), 1);
}

#[tokio::test]
async fn panicking_actor_is_restarted() {
    let (rt, store) = rt(16, Duration::ZERO);
    let a = addr(1);
    assert_eq!(send(&rt, &a, "before").await, 1);
    rt.send(
        &a,
        Msg::Event {
            kind: "panic".into(),
            payload: vec![],
        },
    )
    .expect("panic event accepted");
    // No wait: the message queued behind the panic must survive it.
    assert_eq!(send(&rt, &a, "after").await, 2);
    assert_eq!(rt.live(), 1);
    assert_eq!(store.entries(&a).len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hundred_thousand_parked_threads() {
    let (rt, _store) = rt(4, Duration::ZERO);
    let rt = &rt;
    let failures = stream::iter(0..100_000u64)
        .map(|i| async move {
            let a = addr(i);
            rt.ensure(&a).await?;
            rt.park(&a).await
        })
        .buffer_unordered(256)
        .filter(|r| std::future::ready(r.is_err()))
        .count()
        .await;
    assert_eq!(failures, 0);
    assert_eq!(rt.live(), 0);
}
