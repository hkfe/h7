#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 9 Task 7: spawns over the concurrency cap wait in a bounded FIFO.

use h7_threads::msg::{ChildAsk, SpawnChild, ThreadKind};
use h7_threads::spawnq::SpawnQueue;

fn spawn(id: &str) -> SpawnChild {
    SpawnChild {
        kind: ThreadKind::Agent,
        id: id.into(),
        title: id.into(),
        backend: "fake".into(),
        model: None,
        prompt: "go".into(),
        ask: ChildAsk::default(),
    }
}

#[test]
fn spawns_wait_in_order() {
    let mut q = SpawnQueue::new(8);
    assert_eq!(q.push(spawn("a")).unwrap(), 1);
    assert_eq!(q.push(spawn("b")).unwrap(), 2);
    assert!(q.contains(ThreadKind::Agent, "a"));
    assert_eq!(q.pop().unwrap().id, "a");
    assert_eq!(q.pop().unwrap().id, "b");
    assert!(q.pop().is_none() && q.is_empty());
}

#[test]
fn a_full_queue_or_a_duplicate_hands_the_spawn_back() {
    let mut q = SpawnQueue::new(1);
    q.push(spawn("a")).unwrap();
    assert_eq!(q.push(spawn("b")).unwrap_err().id, "b");
    let mut q = SpawnQueue::new(4);
    q.push(spawn("a")).unwrap();
    assert_eq!(q.push(spawn("a")).unwrap_err().id, "a");
    assert_eq!(q.drain().len(), 1);
    assert_eq!(q.len(), 0);
}

#[test]
fn a_zero_cap_still_holds_one_and_kinds_are_distinct() {
    let mut q = SpawnQueue::new(0);
    q.push(spawn("a")).unwrap();
    let mut w = spawn("a");
    w.kind = ThreadKind::Workflow;
    assert!(q.push(w).is_err(), "cap clamps to 1");
    let mut q = SpawnQueue::new(4);
    q.push(spawn("a")).unwrap();
    let mut w = spawn("a");
    w.kind = ThreadKind::Workflow;
    assert_eq!(
        q.push(w).unwrap(),
        2,
        "same id, other kind is a different child"
    );
    assert!(!q.contains(ThreadKind::Thread, "a"));
}
