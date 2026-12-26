#![allow(clippy::unwrap_used, clippy::expect_used)]

mod tree_support;

use h7_gateway::treesub::{TreeBatch, TreeOpen, TreeSub};
use h7_kernel::{Address, Hash};
use h7_statetree::Value;
use h7_statetree::image::{Mark, Src};
use h7_statetree::tree::{Change, StateTree};
use tree_support::*;

const T1: &str = "h7://you/laptop/thread/1";

fn src(t: &str, seq: u64) -> Option<Src> {
    Some(Src { thread: a(t), seq })
}

fn mark(seq: u64) -> Mark {
    Mark {
        seq,
        hash: Hash([seq as u8; 32]),
    }
}

fn fresh(p: &str) -> TreeOpen {
    TreeOpen {
        pattern: pat(p),
        rules: 1,
        marks: vec![],
        resume: false,
    }
}

fn drain(sub: &mut TreeSub, tree: &StateTree, page: usize) -> Vec<TreeBatch> {
    let mut out = Vec::new();
    while let Some(b) = sub.next_batch(tree, page) {
        let live = b.live;
        out.push(b);
        if live {
            break;
        }
    }
    out
}

fn props(b: &TreeBatch) -> Vec<(String, &'static str, Value)> {
    b.changes
        .iter()
        .filter_map(|c| match c {
            Change::Set {
                addr, prop, value, ..
            } => Some((addr.to_string(), *prop, value.clone())),
            Change::Removed { .. } => None,
        })
        .collect()
}

#[test]
fn a_fresh_subscription_pages_the_subtree_then_goes_live() {
    let mut tree = StateTree::new(types());
    for i in 0..10u64 {
        let th = format!("h7://you/laptop/thread/{i}");
        tree.set(&a(&th), "status", "running".into(), src(&th, 1))
            .unwrap();
        tree.set(&a(&th), "session_id", "hidden".into(), src(&th, 1))
            .unwrap();
        tree.set_position(&a(&th), mark(1));
    }
    let mut sub = TreeSub::open(&tree, 1, fresh("h7://you/laptop/thread/*"), &|_, _| true);
    let batches = drain(&mut sub, &tree, 3);
    assert!(batches[0].full);
    assert!(batches.len() >= 4, "10 nodes in pages of 3");
    assert!(batches.iter().all(|b| b.changes.len() <= 3));
    let total: usize = batches.iter().map(|b| b.changes.len()).sum();
    assert_eq!(total, 10, "session_id is server-only");
    let last = batches.last().unwrap();
    assert!(last.live);
    assert_eq!(last.marks.len(), 10);
    assert!(
        batches[..batches.len() - 1]
            .iter()
            .all(|b| b.marks.is_empty())
    );
    assert_eq!(sub.next_batch(&tree, 3), None);
    tree.set(
        &a("h7://you/laptop/thread/3"),
        "status",
        "idle".into(),
        src("h7://you/laptop/thread/3", 2),
    )
    .unwrap();
    tree.set_position(&a("h7://you/laptop/thread/3"), mark(2));
    let b = sub.next_batch(&tree, 3).unwrap();
    assert!(!b.full && b.live);
    assert_eq!(
        props(&b),
        vec![(
            "h7://you/laptop/thread/3".into(),
            "status",
            Value::from("idle")
        )]
    );
    assert_eq!(b.marks, vec![(a("h7://you/laptop/thread/3"), mark(2))]);
}

#[test]
fn a_slow_client_gets_only_the_latest_value() {
    let mut tree = StateTree::new(types());
    let mut sub = TreeSub::open(&tree, 1, fresh("h7://you/laptop/**"), &|_, _| true);
    drain(&mut sub, &tree, 100);
    for n in 1..=100u64 {
        tree.set(&a(T1), "tokens", Value::U64(n), src(T1, n))
            .unwrap();
    }
    let b = sub.next_batch(&tree, 100).unwrap();
    assert_eq!(props(&b), vec![(T1.into(), "tokens", Value::U64(100))]);
    assert_eq!(sub.next_batch(&tree, 100), None);
}

fn resumable_tree() -> StateTree {
    let mut tree = StateTree::new(types());
    tree.set(&a(T1), "status", "running".into(), src(T1, 1))
        .unwrap();
    tree.set(
        &a(&format!("{T1}/agent/7")),
        "status",
        "running".into(),
        src(T1, 2),
    )
    .unwrap();
    tree.set(&a(T1), "tokens", Value::U64(9), src(T1, 3))
        .unwrap();
    tree.set(
        &a("h7://you/laptop/client/tui-1"),
        "typing",
        true.into(),
        None,
    )
    .unwrap();
    tree.set_position(&a(T1), mark(3));
    tree
}

#[test]
fn resume_with_a_valid_mark_sends_only_what_is_newer() {
    let tree = resumable_tree();
    let open = TreeOpen {
        pattern: pat("h7://you/laptop/**"),
        rules: 1,
        marks: vec![(a(T1), mark(2))],
        resume: true,
    };
    let mut sub = TreeSub::open(&tree, 1, open, &|_, _| true);
    let b = drain(&mut sub, &tree, 100).pop().unwrap();
    assert!(!b.full && b.reset_ephemeral && b.resets.is_empty() && b.live);
    let mut got = props(&b);
    got.sort_by(|x, y| x.0.cmp(&y.0));
    assert_eq!(
        got,
        vec![
            (
                "h7://you/laptop/client/tui-1".into(),
                "typing",
                Value::Bool(true)
            ),
            (T1.into(), "tokens", Value::U64(9))
        ]
    );
    assert_eq!(b.marks, vec![(a(T1), mark(3))]);
}

#[test]
fn an_invalid_mark_resets_its_thread() {
    let tree = resumable_tree();
    let open = TreeOpen {
        pattern: pat("h7://you/laptop/**"),
        rules: 1,
        marks: vec![(a(T1), mark(2))],
        resume: true,
    };
    let mut sub = TreeSub::open(&tree, 1, open, &|_, _| false);
    let b = drain(&mut sub, &tree, 100).pop().unwrap();
    assert!(!b.full && b.reset_ephemeral && b.live);
    assert_eq!(b.resets, vec![a(T1)]);
    assert_eq!(props(&b).len(), 4);
}

#[test]
fn a_rules_change_means_a_full_resend() {
    let tree = resumable_tree();
    let open = TreeOpen {
        pattern: pat("h7://you/laptop/**"),
        rules: 7,
        marks: vec![(a(T1), mark(3))],
        resume: true,
    };
    let mut sub = TreeSub::open(&tree, 1, open, &|_, _| true);
    let b = drain(&mut sub, &tree, 100).pop().unwrap();
    assert!(b.full);
    assert_eq!(props(&b).len(), 4);
}

#[test]
fn resume_includes_removals_past_the_mark() {
    let mut tree = resumable_tree();
    tree.remove(&a(&format!("{T1}/agent/7")), src(T1, 4));
    tree.set_position(&a(T1), mark(4));
    let open = TreeOpen {
        pattern: pat("h7://you/laptop/**"),
        rules: 1,
        marks: vec![(a(T1), mark(3))],
        resume: true,
    };
    let mut sub = TreeSub::open(&tree, 1, open, &|_, _| true);
    let b = drain(&mut sub, &tree, 100).pop().unwrap();
    let removed: Vec<&Address> = b
        .changes
        .iter()
        .filter(|c| matches!(c, Change::Removed { .. }))
        .map(Change::addr)
        .collect();
    assert_eq!(removed, vec![&a(&format!("{T1}/agent/7"))]);
}

#[test]
fn forgotten_removals_turn_a_resume_into_a_full_resend() {
    let mut tree = StateTree::with_tombstones(types(), 1);
    for i in 1..=3u64 {
        let ag = format!("{T1}/agent/{i}");
        tree.set(&a(&ag), "status", "running".into(), src(T1, i))
            .unwrap();
    }
    tree.remove(&a(&format!("{T1}/agent/1")), src(T1, 4));
    tree.remove(&a(&format!("{T1}/agent/2")), src(T1, 5));
    tree.set_position(&a(T1), mark(5));
    let open = TreeOpen {
        pattern: pat("h7://you/laptop/**"),
        rules: 1,
        marks: vec![(a(T1), mark(3))],
        resume: true,
    };
    let mut sub = TreeSub::open(&tree, 1, open, &|_, _| true);
    let batches = drain(&mut sub, &tree, 100);
    assert!(batches[0].full);
    assert!(batches.last().unwrap().live);
    let total: usize = batches.iter().map(|b| props(b).len()).sum();
    assert_eq!(total, 1, "only agent/3 is left, sent in full");
}

#[test]
fn a_live_subscription_starts_over_when_removals_are_forgotten() {
    let mut tree = StateTree::with_tombstones(types(), 1);
    tree.set(&a(T1), "status", "running".into(), src(T1, 1))
        .unwrap();
    let mut sub = TreeSub::open(&tree, 1, fresh("h7://you/laptop/**"), &|_, _| true);
    drain(&mut sub, &tree, 100);
    for i in 1..=3u64 {
        let ag = format!("{T1}/agent/{i}");
        tree.set(&a(&ag), "status", "running".into(), src(T1, 1 + i))
            .unwrap();
        tree.remove(&a(&ag), src(T1, 10 + i));
    }
    let b = drain(&mut sub, &tree, 100);
    assert!(b[0].full);
    assert_eq!(
        props(b.last().unwrap()),
        vec![(T1.into(), "status", Value::from("running"))]
    );
}

const T2: &str = "h7://you/laptop/thread/2";
const OUTSIDE: &str = "h7://you/laptop/thread/99";

#[test]
fn resume_marks_never_name_threads_outside_the_pattern() {
    let mut tree = resumable_tree();
    tree.set_position(&a(OUTSIDE), mark(5));
    let open = TreeOpen {
        pattern: pat("h7://you/laptop/client/**"),
        rules: 1,
        // A mark valid for any thread (genesis-like) and an invalid one.
        marks: vec![(a(T1), mark(0)), (a(OUTSIDE), mark(9))],
        resume: true,
    };
    let mut sub = TreeSub::open(&tree, 1, open, &|t, _| *t == a(T1));
    let batches = drain(&mut sub, &tree, 100);
    let last = batches.last().unwrap();
    assert!(last.live && !last.full);
    assert_eq!(last.resets, vec![a(OUTSIDE)]);
    assert!(
        batches.iter().all(|b| b.marks.is_empty()),
        "no log head of a thread that sent nothing under the pattern"
    );
}

#[test]
fn an_invalid_mark_resends_its_threads_tombstones() {
    let mut tree = resumable_tree();
    tree.remove(&a(&format!("{T1}/agent/7")), src(T2, 1));
    tree.set_position(&a(T2), mark(1));
    let open = TreeOpen {
        pattern: pat("h7://you/laptop/**"),
        rules: 1,
        marks: vec![(a(T1), mark(3)), (a(T2), mark(9))],
        resume: true,
    };
    let mut sub = TreeSub::open(&tree, 1, open, &|t, _| *t == a(T1));
    let b = drain(&mut sub, &tree, 100).pop().unwrap();
    assert!(!b.full && b.reset_ephemeral && b.live);
    assert_eq!(b.resets, vec![a(T2)]);
    let removed: Vec<&Address> = b
        .changes
        .iter()
        .filter(|c| matches!(c, Change::Removed { .. }))
        .map(Change::addr)
        .collect();
    assert_eq!(removed, vec![&a(&format!("{T1}/agent/7"))]);
}

#[test]
fn a_live_batch_follows_a_long_run_of_slots_outside_the_pattern() {
    let mut tree = StateTree::new(types());
    let mut sub = TreeSub::open(&tree, 1, fresh("h7://you/laptop/client/**"), &|_, _| true);
    drain(&mut sub, &tree, 1);
    // Far more than 16 scans of 4 slots each (page 1).
    for i in 0..200u64 {
        let th = format!("h7://you/laptop/thread/{i}");
        tree.set(&a(&th), "status", "running".into(), src(&th, 1))
            .unwrap();
    }
    tree.set(
        &a("h7://you/laptop/client/tui-1"),
        "typing",
        true.into(),
        None,
    )
    .unwrap();
    let b = sub.next_batch(&tree, 1).unwrap();
    assert!(b.live && !b.full);
    assert_eq!(
        props(&b),
        vec![(
            "h7://you/laptop/client/tui-1".into(),
            "typing",
            Value::Bool(true)
        )]
    );
    assert_eq!(sub.next_batch(&tree, 1), None);
}

#[test]
fn a_resume_over_an_unchanged_subtree_skips_empty_pages() {
    let mut tree = StateTree::new(types());
    for i in 1..=50u64 {
        let ag = format!("{T1}/agent/{i}");
        tree.set(&a(&ag), "status", "running".into(), src(T1, i))
            .unwrap();
    }
    tree.set_position(&a(T1), mark(50));
    let open = TreeOpen {
        pattern: pat("h7://you/laptop/**"),
        rules: 1,
        marks: vec![(a(T1), mark(50))],
        resume: true,
    };
    let mut sub = TreeSub::open(&tree, 1, open, &|_, _| true);
    let batches = drain(&mut sub, &tree, 2);
    assert!(batches[0].reset_ephemeral && !batches[0].full);
    assert!(
        batches.len() <= 2,
        "50 unchanged nodes in pages of 2 took {} batches",
        batches.len()
    );
    assert!(batches.iter().all(|b| b.changes.is_empty()));
    assert!(batches.last().unwrap().live);
}

#[test]
fn a_fresh_subscription_starts_over_when_removals_are_forgotten_while_paging() {
    let mut tree = StateTree::with_tombstones(types(), 1);
    for i in 0..5u64 {
        let th = format!("h7://you/laptop/thread/{i}");
        tree.set(&a(&th), "status", "running".into(), src(&th, 1))
            .unwrap();
    }
    let mut sub = TreeSub::open(&tree, 1, fresh("h7://you/laptop/thread/*"), &|_, _| true);
    let first = sub.next_batch(&tree, 2).unwrap();
    assert!(first.full && !first.live);
    for i in 0..2u64 {
        let th = format!("h7://you/laptop/thread/{i}");
        tree.remove(&a(&th), src(&th, 2));
    }
    let rest = drain(&mut sub, &tree, 2);
    let restart = rest
        .iter()
        .position(|b| b.full)
        .expect("the subscription starts over");
    assert!(rest.last().unwrap().live);
    let total: usize = rest[restart..].iter().map(|b| props(b).len()).sum();
    assert_eq!(total, 3, "the three nodes left, sent again in full");
}
