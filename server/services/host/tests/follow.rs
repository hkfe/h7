#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use h7_kernel::Address;
use h7_services_api::rt;
use h7_services_host::follow::{FollowError, FollowSink, Follower};
use h7_services_host::testing::TestEnv;
use h7_store::frame::StoredEntry;
use h7_store::log::NewEntry;

#[derive(Default)]
struct Seen {
    entries: Mutex<Vec<(String, u64)>>,
    resets: Mutex<u32>,
    rounds: Mutex<u32>,
}
impl FollowSink for Seen {
    fn name(&self) -> &'static str {
        "test"
    }
    fn entries<'a>(
        &'a self,
        thread: &'a Address,
        entries: &'a [StoredEntry],
    ) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        let mut seen = self.entries.lock().unwrap();
        seen.extend(entries.iter().map(|e| (thread.to_string(), e.entry.seq)));
        Box::pin(async { Ok(()) })
    }
    fn reset<'a>(&'a self, _: &'a Address) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        *self.resets.lock().unwrap() += 1;
        Box::pin(async { Ok(()) })
    }
    fn done<'a>(&'a self) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        *self.rounds.lock().unwrap() += 1;
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn follows_new_entries_once_and_remembers_where_it_was() {
    let env = TestEnv::new();
    let store = env.store();
    let t = env.addr("thread/1");
    for i in 0..3u8 {
        store
            .logs()
            .append(&t, NewEntry::new(t.clone(), "thread.text", vec![i]))
            .await
            .unwrap();
    }
    // The index learns a thread's head when its log syncs.
    store.logs().flush_all().await.unwrap();
    let sink = Arc::new(Seen::default());
    let f = Follower::new(env.node.clone(), store.clone(), sink.clone());
    assert_eq!(f.mark_all().unwrap(), 1);
    assert_eq!(f.step().await.unwrap(), 3);
    assert_eq!(f.position(&t).unwrap().0, 3);
    store
        .logs()
        .append(&t, NewEntry::new(t.clone(), "thread.text", vec![9]))
        .await
        .unwrap();
    f.appended(&t);
    assert_eq!(f.step().await.unwrap(), 1);
    assert_eq!(f.step().await.unwrap(), 0, "nothing new");
    let again = Follower::new(env.node.clone(), store.clone(), sink.clone());
    assert_eq!(
        again.position(&t).unwrap().0,
        4,
        "positions are stored in the index"
    );
    assert_eq!(
        sink.entries
            .lock()
            .unwrap()
            .iter()
            .map(|(_, s)| *s)
            .collect::<Vec<_>>(),
        [1, 2, 3, 4]
    );
    assert_eq!(*sink.rounds.lock().unwrap(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn reset_feeds_a_thread_again_from_its_start() {
    let env = TestEnv::new();
    let store = env.store();
    let t = env.addr("thread/2");
    store
        .logs()
        .append(&t, NewEntry::new(t.clone(), "thread.text", vec![1]))
        .await
        .unwrap();
    let sink = Arc::new(Seen::default());
    let f = Follower::new(env.node.clone(), store.clone(), sink.clone());
    f.appended(&t);
    assert_eq!(f.step().await.unwrap(), 1);
    f.reset(&t).await.unwrap();
    assert_eq!(*sink.resets.lock().unwrap(), 1);
    assert_eq!(f.step().await.unwrap(), 1);
}

/// Holds `entries` until the test lets it go, and fails a named thread once.
struct Gated {
    entered: tokio::sync::Notify,
    gate: tokio::sync::Semaphore,
    fail_once: Mutex<Option<String>>,
    fed: Mutex<Vec<String>>,
}
impl Gated {
    fn new(gated: bool, fail_once: Option<String>) -> Arc<Gated> {
        let permits = if gated {
            0
        } else {
            tokio::sync::Semaphore::MAX_PERMITS
        };
        Arc::new(Gated {
            entered: tokio::sync::Notify::new(),
            gate: tokio::sync::Semaphore::new(permits),
            fail_once: Mutex::new(fail_once),
            fed: Mutex::new(Vec::new()),
        })
    }
}
impl FollowSink for Gated {
    fn name(&self) -> &'static str {
        "gated"
    }
    fn entries<'a>(
        &'a self,
        thread: &'a Address,
        _: &'a [StoredEntry],
    ) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async move {
            self.entered.notify_one();
            let _permit = self.gate.acquire().await.unwrap();
            let mut fail = self.fail_once.lock().unwrap();
            if fail.as_deref() == Some(thread.to_string().as_str()) {
                *fail = None;
                return Err(FollowError::Sink {
                    code: "h7/internal",
                    message: "a test failure".into(),
                });
            }
            self.fed.lock().unwrap().push(thread.to_string());
            Ok(())
        })
    }
    fn reset<'a>(&'a self, _: &'a Address) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async { Ok(()) })
    }
    fn done<'a>(&'a self) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reset_during_a_round_is_not_saved_over() {
    let env = TestEnv::new();
    let store = env.store();
    let t = env.addr("thread/3");
    store
        .logs()
        .append(&t, NewEntry::new(t.clone(), "thread.text", vec![1]))
        .await
        .unwrap();
    let sink = Gated::new(true, None);
    let f = Follower::new(env.node.clone(), store.clone(), sink.clone());
    f.appended(&t);
    let stepping = tokio::spawn({
        let f = f.clone();
        async move { f.step().await.unwrap() }
    });
    sink.entered.notified().await;
    let resetting = tokio::spawn({
        let (f, t) = (f.clone(), t.clone());
        async move { f.reset(&t).await.unwrap() }
    });
    // test-rules: allow(sleep): no signal says the reset is waiting on the round lock
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(
        !resetting.is_finished(),
        "a reset waits for the round in progress"
    );
    sink.gate
        .add_permits(tokio::sync::Semaphore::MAX_PERMITS / 2);
    assert_eq!(stepping.await.unwrap(), 1);
    resetting.await.unwrap();
    assert_eq!(f.position(&t).unwrap().0, 0, "the reset's position stands");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_round_feeds_every_thread_again() {
    let env = TestEnv::new();
    let store = env.store();
    let (a, b) = (env.addr("thread/a"), env.addr("thread/b"));
    for t in [&a, &b] {
        store
            .logs()
            .append(t, NewEntry::new(t.clone(), "thread.text", vec![1]))
            .await
            .unwrap();
    }
    let sink = Gated::new(false, Some(b.to_string()));
    let f = Follower::new(env.node.clone(), store.clone(), sink.clone());
    f.appended(&a);
    f.appended(&b);
    assert!(f.step().await.is_err(), "thread b fails once");
    assert_eq!(f.position(&a).unwrap().0, 0, "nothing was saved");
    assert_eq!(
        f.step().await.unwrap(),
        2,
        "a is fed again with b, without a new append"
    );
    assert_eq!(f.position(&a).unwrap().0, 1);
    assert_eq!(f.position(&b).unwrap().0, 1);
}
