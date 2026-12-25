use actors_ractor::RactorRuntime as Rt;
// The five shared runtime tests. This file is byte-identical in
// spike/actors-ractor and spike/actors-kameo apart from line 1, so the
// crate comparison is fair.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;
use spike_core::{Address, BoxFut, Hash, LogStore, Msg, Runtime, RuntimeConfig, SendError, pb};
use tokio::sync::oneshot;

const WAIT: Duration = Duration::from_secs(5);

/// An in-memory hash-chained log; `delay` makes every append slow.
#[derive(Default)]
struct MemStore {
    logs: Mutex<HashMap<Address, Vec<pb::LogEntry>>>,
    delay: Duration,
}

impl MemStore {
    fn kinds(&self, thread: &Address) -> Vec<String> {
        let logs = self.logs.lock().unwrap();
        logs.get(thread)
            .map(|log| log.iter().map(|e| e.kind.clone()).collect())
            .unwrap_or_default()
    }
}

fn hash_of(log: &[pb::LogEntry]) -> Hash {
    log.last().map(spike_core::entry_hash).unwrap_or([0; 32])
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
            let seq = log.len() as u64 + 1;
            let prev_hash = hash_of(log).to_vec();
            log.push(pb::LogEntry {
                seq,
                prev_hash,
                time_ms: 0,
                cause,
                actor: thread.to_string(),
                kind,
                taint: 0,
                payload,
            });
            Ok(seq)
        })
    }

    fn since(
        &self,
        thread: &Address,
        seq: u64,
        hash: Hash,
    ) -> BoxFut<'_, anyhow::Result<Vec<pb::LogEntry>>> {
        let thread = thread.clone();
        Box::pin(async move {
            let logs = self.logs.lock().unwrap();
            let log = logs.get(&thread).map(Vec::as_slice).unwrap_or_default();
            let at = usize::try_from(seq)?;
            anyhow::ensure!(at <= log.len(), "seq {seq} past head");
            anyhow::ensure!(hash_of(&log[..at]) == hash, "hash mismatch at {seq}");
            Ok(log[at..].to_vec())
        })
    }

    fn head(&self, thread: &Address) -> BoxFut<'_, anyhow::Result<(u64, Hash)>> {
        let thread = thread.clone();
        Box::pin(async move {
            let logs = self.logs.lock().unwrap();
            let log = logs.get(&thread).map(Vec::as_slice).unwrap_or_default();
            Ok((log.len() as u64, hash_of(log)))
        })
    }

    fn flush(&self, _thread: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

fn rt(mailbox: usize, delay: Duration) -> (Rt, Arc<MemStore>) {
    let store = Arc::new(MemStore {
        logs: Mutex::default(),
        delay,
    });
    let rt = Rt::new(RuntimeConfig {
        mailbox,
        store: store.clone(),
    });
    (rt, store)
}

fn addr(i: u64) -> Address {
    format!("h7://t/n/thread/{i}").parse().unwrap()
}

/// Queues a `Msg::Send` and returns its reply receiver.
fn send_msg(rt: &Rt, a: &Address, text: &str) -> Result<oneshot::Receiver<u64>, SendError> {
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

/// Sends a message and waits (bounded) for the seq it was appended at.
async fn send(rt: &Rt, a: &Address, text: &str) -> u64 {
    let rx = send_msg(rt, a, text).expect("send accepted");
    tokio::time::timeout(WAIT, rx)
        .await
        .expect("reply in time")
        .expect("reply sent")
}

#[tokio::test]
async fn send_appends_and_replies_seq() {
    let (rt, store) = rt(16, Duration::ZERO);
    let a = addr(1);
    assert_eq!(send(&rt, &a, "one").await, 1);
    assert_eq!(send(&rt, &a, "two").await, 2);
    assert_eq!(store.kinds(&a), ["send", "send"]);
}

#[tokio::test]
async fn full_mailbox_is_busy() {
    let (rt, _store) = rt(2, Duration::from_millis(200));
    let a = addr(1);
    // No await between these: on the current-thread runtime the actor
    // cannot take anything out of its mailbox in between.
    let rx_a = send_msg(&rt, &a, "a").expect("a accepted");
    let rx_b = send_msg(&rt, &a, "b").expect("b accepted");
    let third = rt.send(
        &a,
        Msg::Send {
            text: "c".to_owned(),
            reply: None,
        },
    );
    assert!(matches!(third, Err(SendError::Busy(_))), "{third:?}");
    assert_eq!(tokio::time::timeout(WAIT, rx_a).await.unwrap().unwrap(), 1);
    assert_eq!(tokio::time::timeout(WAIT, rx_b).await.unwrap().unwrap(), 2);
    // Busy is transient: once the queue drains, sends are accepted again.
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
            kind: "panic".to_owned(),
            payload: Vec::new(),
        },
    )
    .unwrap();
    // Queued right behind the panic, without waiting: it must survive.
    assert_eq!(send(&rt, &a, "after").await, 2);
    assert_eq!(rt.live(), 1);
    assert_eq!(store.kinds(&a), ["send", "send"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hundred_thousand_parked_threads() {
    let (rt, _store) = rt(4, Duration::ZERO);
    let rt = &rt;
    let failures = futures::stream::iter(0..100_000u64)
        .map(|i| async move {
            let a = addr(i);
            rt.ensure(&a).await?;
            rt.park(&a).await
        })
        .buffer_unordered(256)
        .filter(|res| std::future::ready(res.is_err()))
        .count()
        .await;
    assert_eq!(failures, 0);
    assert_eq!(rt.live(), 0);
}
