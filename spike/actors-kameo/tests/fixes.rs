//! Regression tests for the Task 3 review fixes (kameo only; the shared
//! five live in runtime.rs).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use actors_kameo::{BUSY_RETRY, KameoRuntime as Rt, PANIC_EVENT, Supervision};
use spike_core::{Address, BoxFut, Hash, LogStore, Msg, Runtime, RuntimeConfig, SendError, pb};
use tokio::sync::oneshot;

const WAIT: Duration = Duration::from_secs(5);

/// An in-memory hash-chained log; `delay` makes every append slow and
/// `fail_head` makes `head` (so every actor start) fail.
#[derive(Default)]
struct MemStore {
    logs: Mutex<HashMap<Address, Vec<pb::LogEntry>>>,
    delay: Duration,
    fail_head: AtomicBool,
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
        _thread: &Address,
        _seq: u64,
        _hash: Hash,
    ) -> BoxFut<'_, anyhow::Result<Vec<pb::LogEntry>>> {
        Box::pin(async { anyhow::bail!("not used") })
    }

    fn head(&self, thread: &Address) -> BoxFut<'_, anyhow::Result<(u64, Hash)>> {
        let thread = thread.clone();
        Box::pin(async move {
            anyhow::ensure!(!self.fail_head.load(Ordering::Relaxed), "head failed");
            let logs = self.logs.lock().unwrap();
            let log = logs.get(&thread).map(Vec::as_slice).unwrap_or_default();
            Ok((log.len() as u64, hash_of(log)))
        })
    }

    fn flush(&self, _thread: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

fn store(delay: Duration) -> Arc<MemStore> {
    Arc::new(MemStore {
        delay,
        ..MemStore::default()
    })
}

fn cfg(mailbox: usize, store: &Arc<MemStore>) -> RuntimeConfig {
    RuntimeConfig {
        mailbox,
        store: store.clone(),
    }
}

/// A policy with a short cooldown so tests can wait it out.
fn short_cold() -> Supervision {
    Supervision {
        restart_limit: 3,
        restart_window: Duration::from_secs(10),
        cold_for: Duration::from_millis(300),
    }
}

fn addr(i: u64) -> Address {
    format!("h7://t/n/thread/{i}").parse().unwrap()
}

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

fn panic(rt: &Rt, a: &Address) {
    rt.send(
        a,
        Msg::Event {
            kind: PANIC_EVENT.to_owned(),
            payload: Vec::new(),
        },
    )
    .expect("panic accepted");
}

/// Sends, retrying while busy, until the runtime accepts the message.
async fn accept(rt: &Rt, a: &Address, text: &str) -> oneshot::Receiver<u64> {
    loop {
        match send_msg(rt, a, text) {
            Ok(rx) => return rx,
            Err(SendError::Busy(d)) => tokio::time::sleep(d).await,
            Err(err) => panic!("send failed: {err}"),
        }
    }
}

/// Sends, retrying while busy, and waits for the reply seq.
async fn send_retry(rt: &Rt, a: &Address, text: &str) -> u64 {
    let rx = tokio::time::timeout(WAIT, accept(rt, a, text))
        .await
        .expect("accepted in time");
    tokio::time::timeout(WAIT, rx)
        .await
        .expect("reply in time")
        .expect("reply sent")
}

/// Polls `cond` until it holds, bounded by `WAIT`.
async fn until(what: &str, cond: impl Fn() -> bool) {
    tokio::time::timeout(WAIT, async {
        while !cond() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

/// I1: a park whose caller gives up still completes; the thread is not
/// wedged in `Parking`.
#[tokio::test]
async fn cancelled_park_does_not_wedge_the_thread() {
    let store = store(Duration::from_millis(200));
    let rt = Rt::new(cfg(16, &store));
    let a = addr(1);
    let rx = send_msg(&rt, &a, "slow").unwrap();
    let parked = tokio::time::timeout(Duration::from_millis(20), rt.park(&a)).await;
    assert!(parked.is_err(), "park should still be draining");
    assert_eq!(tokio::time::timeout(WAIT, rx).await.unwrap().unwrap(), 1);
    until("the drain to finish", || rt.live() == 0).await;
    assert_eq!(send_retry(&rt, &a, "after").await, 2);
    assert_eq!(rt.live(), 1);
}

/// I2: past the budget, queued messages are counted and announced, the
/// thread goes cold (busy with the remaining cooldown), then wakes again.
#[tokio::test]
async fn give_up_counts_undelivered_and_goes_cold() {
    let store = store(Duration::ZERO);
    let rt = Rt::with_supervision(cfg(16, &store), short_cold());
    let a = addr(1);
    // No await in between: all of this queues before the actor runs.
    for _ in 0..4 {
        panic(&rt, &a);
    }
    let queued: Vec<_> = (0..3)
        .map(|i| send_msg(&rt, &a, &format!("q{i}")).unwrap())
        .collect();
    until("the dead letters", || rt.undelivered() == 3).await;
    for rx in queued {
        assert!(tokio::time::timeout(WAIT, rx).await.unwrap().is_err());
    }
    until("the slot to be freed", || rt.live() == 0).await;

    match send_msg(&rt, &a, "cold") {
        Err(SendError::Busy(left)) => {
            assert!(
                left > BUSY_RETRY && left <= Duration::from_millis(300),
                "{left:?}"
            )
        }
        other => panic!("expected busy while cold, got {other:?}"),
    }
    let err = rt.ensure(&a).await.unwrap_err();
    assert!(err.to_string().contains("E-ACTOR-COLD"), "{err:#}");
    assert_eq!(rt.live(), 0);

    tokio::time::sleep(Duration::from_millis(350)).await;
    assert_eq!(send_retry(&rt, &a, "warm").await, 1);
    assert_eq!(rt.live(), 1);
}

/// I2: the restart budget is counted across incarnations, so park and
/// wake does not reset it.
#[tokio::test]
async fn restart_budget_survives_park_and_wake() {
    let store = store(Duration::ZERO);
    let rt = Rt::with_supervision(cfg(16, &store), short_cold());
    let a = addr(1);
    panic(&rt, &a);
    panic(&rt, &a);
    assert_eq!(send_retry(&rt, &a, "x").await, 1);
    rt.park(&a).await.unwrap();
    assert_eq!(rt.live(), 0);

    panic(&rt, &a);
    panic(&rt, &a);
    let lost = send_msg(&rt, &a, "y").unwrap();
    assert!(tokio::time::timeout(WAIT, lost).await.unwrap().is_err());
    assert_eq!(rt.undelivered(), 1);
    assert!(matches!(
        send_msg(&rt, &a, "z"),
        Err(SendError::Busy(left)) if left > BUSY_RETRY
    ));
}

/// M3: a wake whose start fails frees its slot on its own; the next send
/// after the store recovers works.
#[tokio::test]
async fn failed_start_frees_the_slot() {
    let store = store(Duration::ZERO);
    store.fail_head.store(true, Ordering::Relaxed);
    let rt = Rt::new(cfg(16, &store));
    let a = addr(1);
    let lost = send_msg(&rt, &a, "lost").unwrap();
    assert_eq!(rt.live(), 1);
    assert!(tokio::time::timeout(WAIT, lost).await.unwrap().is_err());
    until("the watcher to free the slot", || rt.live() == 0).await;

    store.fail_head.store(false, Ordering::Relaxed);
    assert_eq!(send_retry(&rt, &a, "ok").await, 1);
    assert_eq!(rt.live(), 1);
}

/// M4: an append by someone else resyncs the actor instead of panicking.
#[tokio::test]
async fn external_append_resyncs_seq() {
    let store = store(Duration::ZERO);
    let rt = Rt::new(cfg(16, &store));
    let a = addr(1);
    assert_eq!(send_retry(&rt, &a, "one").await, 1);
    store.append(&a, "other", &[], Vec::new()).await.unwrap();
    assert_eq!(send_retry(&rt, &a, "three").await, 3);
    assert_eq!(send_retry(&rt, &a, "four").await, 4);
    assert_eq!(rt.live(), 1);
}

/// M8: a zero mailbox capacity is raised to 1, not a broken runtime.
#[tokio::test]
async fn zero_mailbox_is_raised_to_one() {
    let store = store(Duration::ZERO);
    let rt = Rt::new(cfg(0, &store));
    assert_eq!(send_retry(&rt, &addr(1), "one").await, 1);
}

/// A panic among the messages that wake a thread (queued before its start
/// finished) keeps the rest of the queue. kameo 0.22.2's own `on_panic`
/// path drops them silently.
#[tokio::test]
async fn panic_while_waking_keeps_the_queue() {
    let store = store(Duration::ZERO);
    let rt = Rt::new(cfg(16, &store));
    let a = addr(1);
    panic(&rt, &a);
    let first = send_msg(&rt, &a, "a").unwrap();
    let second = send_msg(&rt, &a, "b").unwrap();
    assert_eq!(tokio::time::timeout(WAIT, first).await.unwrap().unwrap(), 1);
    assert_eq!(
        tokio::time::timeout(WAIT, second).await.unwrap().unwrap(),
        2
    );
    assert_eq!(rt.undelivered(), 0);
    assert_eq!(rt.live(), 1);
}
