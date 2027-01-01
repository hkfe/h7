#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::support;

use h7_kernel::Hash;
use h7_statetree::image::{Mark, Src};
use h7_statetree::traits::TreeRead;
use h7_statetree::tree::{Change, DEFAULT_TOMBSTONES, StateTree, View};
use h7_statetree::{TreeError, Value};
use support::*;

fn src(t: &str, seq: u64) -> Option<Src> {
    Some(Src { thread: a(t), seq })
}

const T1: &str = "h7://you/laptop/thread/1";
const T2: &str = "h7://you/laptop/thread/2";

#[test]
fn set_creates_nodes_and_versions_only_real_changes() {
    let mut t = StateTree::new(types());
    let c = t
        .set(&a(T1), "status", "running".into(), src(T1, 1))
        .unwrap()
        .unwrap();
    assert_eq!(
        c,
        Change::Set {
            addr: a(T1),
            ty: "Thread",
            prop: "status",
            value: "running".into(),
            ver: 1,
            src: src(T1, 1)
        }
    );
    // Same-value sets are no change: no version, and no node is made.
    // `Null` is absent, so clearing a prop or node that is not there is one.
    for (what, addr, prop, value) in [
        ("the same value again", T1, "status", Value::from("running")),
        ("clearing an absent prop", T1, "title", Value::Null),
        (
            "clearing a prop of an absent node",
            T2,
            "status",
            Value::Null,
        ),
    ] {
        assert_eq!(
            t.set(&a(addr), prop, value, src(T1, 2)).unwrap(),
            None,
            "{what}"
        );
        assert_eq!(t.version(), 1, "{what}");
    }
    assert!(!t.exists(&a(T2)), "no ghost node");
    assert_eq!(t.get(&a(T1), "status"), Some(&Value::from("running")));
    assert!(t.exists(&a(T1)));
    assert_eq!(t.node_type(&a(T1)).unwrap().name, "Thread");
    assert_eq!(t.len(), 1);
}

#[test]
fn schema_violations_are_typed_errors() {
    let mut t = StateTree::new(types());
    assert_eq!(
        t.set(&a("h7://you/laptop/svc/files"), "x", Value::Null, None),
        Err(TreeError::UnknownType("h7://you/laptop/svc/files".into()))
    );
    assert_eq!(
        t.set(&a(T1), "nope", Value::Null, None),
        Err(TreeError::UnknownProp {
            ty: "Thread".into(),
            prop: "nope".into()
        })
    );
    assert_eq!(
        t.set(&a(T1), "tokens", "many".into(), None),
        Err(TreeError::WrongKind {
            ty: "Thread".into(),
            prop: "tokens".into(),
            want: "u64",
            got: "string"
        })
    );
    assert!(t.is_empty());
}

#[test]
fn changes_after_filters_by_pattern_and_view_and_keeps_only_latest() {
    let mut t = StateTree::new(types());
    t.set(&a(T1), "status", "running".into(), src(T1, 1))
        .unwrap();
    t.set(&a(T1), "session_id", "secret-ish".into(), src(T1, 1))
        .unwrap();
    t.set(&a(T2), "status", "idle".into(), src(T2, 1)).unwrap();
    for n in 1..=10u64 {
        t.set(&a(T1), "tokens", Value::U64(n), src(T1, 1 + n))
            .unwrap();
    }
    t.set(&a("h7://you/laptop/vault/v"), "key", "k".into(), None)
        .unwrap();
    let only_t1 = pat("h7://you/laptop/thread/1/**");
    let scan = t.changes_after(0, &only_t1, View::Client, usize::MAX);
    assert!(scan.done && !scan.reset);
    assert_eq!(scan.cursor, t.version());
    let props: Vec<(&str, Value)> = scan
        .changes
        .iter()
        .map(|c| match c {
            Change::Set { prop, value, .. } => (*prop, value.clone()),
            Change::Removed { .. } => panic!("no removals"),
        })
        .collect();
    assert_eq!(
        props,
        vec![
            ("status", Value::from("running")),
            ("tokens", Value::U64(10))
        ]
    );
    let server = t.changes_after(0, &pat("h7://you/laptop/**"), View::Server, usize::MAX);
    assert_eq!(
        server.changes.len(),
        5,
        "status, session_id, status, tokens, key"
    );
    let client = t.changes_after(0, &pat("h7://you/laptop/**"), View::Client, usize::MAX);
    assert_eq!(client.changes.len(), 3, "server-only prop and node hidden");
}

#[test]
fn chunked_scans_add_up_to_one_scan() {
    let mut t = StateTree::new(types());
    for i in 0..40u64 {
        let th = format!("h7://you/laptop/thread/{i}");
        t.set(&a(&th), "status", "running".into(), src(&th, 1))
            .unwrap();
        if i % 3 == 0 {
            t.set(&a(&th), "tokens", Value::U64(i), src(&th, 2))
                .unwrap();
        }
    }
    let p = pat("h7://you/laptop/thread/*");
    let mut after = 3;
    let mut all = Vec::new();
    loop {
        let s = t.changes_after(after, &p, View::Client, 7);
        assert!(s.changes.len() <= 7);
        all.extend(s.changes);
        after = s.cursor;
        if s.done {
            break;
        }
    }
    assert_eq!(after, t.version());
    assert_eq!(
        all,
        t.changes_after(3, &p, View::Client, usize::MAX).changes
    );
}

#[test]
fn remove_takes_the_subtree_and_leaves_tombstones() {
    let mut t = StateTree::new(types());
    let agent = format!("{T1}/agent/7");
    let deep = format!("{T1}/agent/7/agent/3");
    t.set(&a(T1), "status", "running".into(), src(T1, 1))
        .unwrap();
    t.set(&a(&agent), "status", "running".into(), src(T1, 2))
        .unwrap();
    t.set(&a(&deep), "status", "running".into(), src(T1, 3))
        .unwrap();
    t.set(
        &a("h7://you/laptop/thread/10"),
        "status",
        "idle".into(),
        src("h7://you/laptop/thread/10", 1),
    )
    .unwrap();
    let v = t.version();
    let gone = t.remove(&a(&agent), src(T1, 4));
    let addrs: Vec<String> = gone.iter().map(|c| c.addr().to_string()).collect();
    assert_eq!(addrs, vec![agent.clone(), deep.clone()]);
    assert!(!t.exists(&a(&agent)) && !t.exists(&a(&deep)) && t.exists(&a(T1)));
    let scan = t.changes_after(v, &pat("h7://you/laptop/**"), View::Client, usize::MAX);
    assert_eq!(scan.changes, gone);
    assert!(
        matches!(&scan.changes[0], Change::Removed { ty: "Agent", src: Some(s), .. } if s.seq == 4)
    );
    let since = t.tombstones_since(&pat("h7://you/laptop/**"), View::Client, &a(T1), 3);
    assert_eq!(since.len(), 2);
    assert!(
        t.tombstones_since(&pat("h7://you/laptop/**"), View::Client, &a(T1), 4)
            .is_empty()
    );
    assert_eq!(t.remove(&a("h7://you/laptop/thread/404"), None), vec![]);
}

#[test]
fn forgotten_tombstones_raise_floors_and_force_a_reset() {
    let mut t = StateTree::with_tombstones(types(), 2);
    for i in 1..=3u64 {
        let ag = format!("{T1}/agent/{i}");
        t.set(&a(&ag), "status", "running".into(), src(T1, i))
            .unwrap();
    }
    let before = t.version();
    for i in 1..=3u64 {
        t.remove(&a(&format!("{T1}/agent/{i}")), src(T1, 10 + i));
    }
    assert_eq!(t.floor(&a(T1)), 11, "the first removal was forgotten");
    let scan = t.changes_after(before, &pat("h7://you/laptop/**"), View::Client, usize::MAX);
    assert!(scan.reset);
    let late = t.changes_after(
        t.version() - 1,
        &pat("h7://you/laptop/**"),
        View::Client,
        usize::MAX,
    );
    assert!(!late.reset);
}

#[test]
fn subtree_pages_add_up_to_the_subtree() {
    let mut t = StateTree::new(types());
    for i in 0..25u64 {
        let th = format!("h7://you/laptop/thread/{i}");
        t.set(&a(&th), "status", "running".into(), src(&th, 1))
            .unwrap();
        t.set(&a(&th), "session_id", "s".into(), src(&th, 1))
            .unwrap();
    }
    t.set(&a("h7://you/laptop/vault/v"), "key", "k".into(), None)
        .unwrap();
    let p = pat("h7://you/laptop/**");
    let mut from: Option<String> = None;
    let mut all = Vec::new();
    loop {
        let page = t.subtree_page(&p, View::Client, from.as_deref(), 4, &mut |_| true);
        all.extend(page.changes);
        match page.next {
            Some(n) => from = Some(n),
            None => break,
        }
    }
    assert_eq!(all.len(), 25, "one replicated prop per thread, no vault");
    let mut whole = t.subtree(&p, View::Client);
    whole.sort_by_key(|c| c.addr().to_string());
    all.sort_by_key(|c| c.addr().to_string());
    assert_eq!(all, whole);
    let odd = t.subtree_page(&p, View::Client, None, usize::MAX, &mut |c| {
        c.src().unwrap().thread.id().unwrap().ends_with('1')
    });
    assert_eq!(odd.changes.len(), 3, "threads 1, 11, 21");
}

#[test]
fn drop_thread_removes_what_only_the_thread_set() {
    let mut t = StateTree::new(types());
    let agent = a(&format!("{T1}/agent/7"));
    t.set(&a(T1), "status", "running".into(), src(T1, 1))
        .unwrap();
    t.set(&a(T1), "title", "mine".into(), src(T2, 1)).unwrap();
    t.set(&agent, "tokens", Value::U64(3), src(T1, 2)).unwrap();
    let changes = t.drop_thread(&a(T1));
    assert_eq!(changes.len(), 2, "status cleared, agent/7 removed");
    assert_eq!(
        t.get(&a(T1), "status"),
        Some(&Value::Null),
        "null means absent; T1 keeps its title"
    );
    assert_eq!(t.get(&a(T1), "title"), Some(&Value::from("mine")));
    assert!(!t.exists(&agent), "no ghost node is left behind");
    assert!(
        changes
            .iter()
            .any(|c| matches!(c, Change::Removed { addr, .. } if *addr == agent))
    );
}

fn pos(seq: u64) -> Mark {
    Mark {
        seq,
        hash: Hash([seq as u8; 32]),
    }
}

/// `drop_head` is the highest position seq a thread had when `drop_thread`
/// ran, 0 if it never ran.
#[test]
fn drop_head_is_the_highest_position_a_drop_replaced() {
    for (case, drops, want) in [
        ("before any drop", &[][..], 0),
        ("the position at the drop", &[5][..], 5),
        ("the max over two drops", &[7, 3][..], 7),
    ] {
        let mut t = StateTree::new(types());
        for &seq in drops {
            t.set_position(&a(T1), pos(seq));
            t.drop_thread(&a(T1));
            t.clear_position(&a(T1));
        }
        assert_eq!(t.drop_head(&a(T1)), want, "{case}");
        assert_eq!(t.drop_head(&a(T2)), 0, "{case}: another thread");
    }
}

/// A restart forgets drop heads: `from_image` raises the floor to the
/// position instead, which turns every older resume fresh.
#[test]
fn a_restart_forgets_drop_heads_and_the_floor_covers_them() {
    let mut t = StateTree::new(types());
    t.set_position(&a(T1), pos(5));
    t.drop_thread(&a(T1));
    t.set_position(&a(T1), pos(2));
    let (back, _) = StateTree::from_image(types(), &t.image(1), 16);
    assert_eq!(back.drop_head(&a(T1)), 0);
    assert_eq!(back.floor(&a(T1)), 2);
}

#[test]
fn from_image_raises_floors_to_positions() {
    let mut t = StateTree::new(types());
    t.set(&a(T1), "status", "running".into(), src(T1, 3))
        .unwrap();
    t.set_position(
        &a(T1),
        Mark {
            seq: 3,
            hash: Hash([3; 32]),
        },
    );
    let (back, skipped) = StateTree::from_image(types(), &t.image(1), 16);
    assert_eq!(skipped, 0);
    assert_eq!(
        back.floor(&a(T1)),
        3,
        "removals before the checkpoint are unknown"
    );
}

#[test]
fn positions_are_kept_per_thread() {
    let mut t = StateTree::new(types());
    assert_eq!(t.position(&a(T1)), None);
    let m = Mark {
        seq: 4,
        hash: Hash([4; 32]),
    };
    t.set_position(&a(T1), m);
    assert_eq!(t.position(&a(T1)), Some(m));
    assert_eq!(t.positions().count(), 1);
    t.clear_position(&a(T1));
    assert_eq!(t.position(&a(T1)), None);
}

#[test]
fn visit_reads_nodes_under_a_pattern() {
    let mut t = StateTree::new(types());
    t.set(&a(T1), "status", "running".into(), None).unwrap();
    t.set(&a(T1), "session_id", "s".into(), None).unwrap();
    t.set(&a(&format!("{T1}/agent/1")), "tokens", Value::U64(5), None)
        .unwrap();
    let mut seen = Vec::new();
    t.visit(
        &pat("h7://you/laptop/thread/1/**"),
        View::Client,
        &mut |n| {
            seen.push((
                n.ty.name,
                n.get("status").cloned(),
                n.get("session_id").cloned(),
            ));
        },
    );
    assert_eq!(
        seen,
        vec![
            ("Thread", Some(Value::from("running")), None),
            ("Agent", None, None)
        ]
    );
}

#[test]
fn images_round_trip_without_ephemeral_nodes() {
    let mut t = StateTree::new(types());
    t.set(&a(T1), "status", "running".into(), src(T1, 3))
        .unwrap();
    t.set(
        &a("h7://you/laptop/client/tui-1"),
        "typing",
        true.into(),
        None,
    )
    .unwrap();
    t.set_position(
        &a(T1),
        Mark {
            seq: 3,
            hash: Hash([3; 32]),
        },
    );
    let img = t.image(7);
    assert_eq!(img.rules, 7);
    assert_eq!(img.nodes.len(), 1, "presence is ephemeral");
    let (back, skipped) = StateTree::from_image(types(), &img, DEFAULT_TOMBSTONES);
    assert_eq!(skipped, 0);
    assert_eq!(back.get(&a(T1), "status"), Some(&Value::from("running")));
    assert_eq!(
        back.position(&a(T1)),
        Some(Mark {
            seq: 3,
            hash: Hash([3; 32])
        })
    );
    let again = back.image(7);
    assert_eq!(
        (again.nodes, again.positions),
        (img.nodes.clone(), img.positions.clone())
    );
    assert_eq!(
        again.floors,
        vec![(a(T1), 3)],
        "from_image raised the floor to the position"
    );
}

#[test]
fn an_image_restores_null_props_and_all_null_nodes() {
    let mut t = StateTree::new(types());
    // T1: every prop cleared, so the node holds only null props.
    t.set(&a(T1), "status", "running".into(), src(T1, 1))
        .unwrap();
    t.set(&a(T1), "status", Value::Null, src(T1, 2)).unwrap();
    // T2: a null prop that sorts before the node's first non-null prop.
    t.set(&a(T2), "status", "idle".into(), src(T2, 1)).unwrap();
    t.set(&a(T2), "status", Value::Null, src(T2, 2)).unwrap();
    t.set(&a(T2), "title", "kept".into(), src(T2, 3)).unwrap();
    let img = t.image(1);
    let (back, skipped) = StateTree::from_image(types(), &img, DEFAULT_TOMBSTONES);
    assert_eq!(skipped, 0);
    assert!(back.exists(&a(T1)), "an all-null node survives an image");
    assert_eq!(back.get(&a(T1), "status"), Some(&Value::Null));
    assert_eq!(back.get(&a(T2), "status"), Some(&Value::Null));
    assert_eq!(back.get(&a(T2), "title"), Some(&Value::from("kept")));
    assert_eq!(back.image(1).nodes, img.nodes, "the image restores exactly");
}

#[test]
fn drop_thread_never_leaves_an_all_null_node() {
    // (case, sets as (prop, value, setting thread), drops as (thread, node
    // left after it)). Every drop here changes exactly one thing.
    type Set = (&'static str, Value, &'static str);
    type Row = (&'static str, Vec<Set>, Vec<(&'static str, bool)>);
    let rows: [Row; 2] = [
        (
            "a prop cleared by an earlier drop is left as null",
            vec![
                ("status", "running".into(), T1),
                ("title", "mine".into(), T2),
            ],
            vec![(T1, true), (T2, false)],
        ),
        (
            "a prop cleared by its own thread is left as null",
            vec![
                ("status", "running".into(), T1),
                ("tokens", Value::U64(1), T2),
                ("tokens", Value::Null, T2),
            ],
            vec![(T1, false)],
        ),
    ];
    for (case, sets, drops) in rows {
        let mut t = StateTree::new(types());
        for (seq, (prop, value, by)) in (1..).zip(sets) {
            t.set(&a(T1), prop, value, src(by, seq)).unwrap().unwrap();
        }
        for (thread, left) in drops {
            let changes = t.drop_thread(&a(thread));
            assert_eq!(changes.len(), 1, "{case}: {changes:?}");
            assert_eq!(t.exists(&a(T1)), left, "{case}");
            if !left {
                assert!(
                    matches!(&changes[0], Change::Removed { addr, .. } if *addr == a(T1)),
                    "{case}: the node is removed, not left all null"
                );
                assert!(t.is_empty(), "{case}");
            }
        }
    }
}

#[test]
fn zero_max_scan_still_makes_progress() {
    let mut t = StateTree::new(types());
    t.set(&a(T1), "status", "running".into(), src(T1, 1))
        .unwrap();
    t.set(&a(T2), "status", "idle".into(), src(T2, 1)).unwrap();
    let p = pat("h7://you/laptop/**");
    let s = t.changes_after(0, &p, View::Client, 0);
    assert_eq!(s.cursor, 1, "one slot per call at least");
    assert_eq!(s.changes.len(), 1);
    assert!(!s.done);
    let rest = t.changes_after(s.cursor, &p, View::Client, 0);
    assert_eq!(rest.cursor, 2);
    assert_eq!(rest.changes.len(), 1);
}

#[test]
fn drop_thread_removes_in_key_order() {
    let mut t = StateTree::new(types());
    for i in [7u64, 3, 12, 1, 9, 30, 4, 22, 15, 2, 18, 11] {
        t.set(
            &a(&format!("{T1}/agent/{i}")),
            "tokens",
            Value::U64(i),
            src(T1, i),
        )
        .unwrap();
    }
    let removed = t.drop_thread(&a(T1));
    assert_eq!(removed.len(), 12);
    let in_order: Vec<String> = removed.iter().map(|c| c.addr().to_string()).collect();
    let mut keys = in_order.clone();
    keys.sort();
    assert_eq!(in_order, keys, "removals follow node key order");
}

#[test]
fn server_only_removals_stay_hidden_from_clients() {
    let mut t = StateTree::new(types());
    let vault = a("h7://you/laptop/vault/v");
    let agent = a(&format!("{T1}/agent/7"));
    let other = a(&format!("{T2}/agent/1"));
    t.set(&vault, "key", "k".into(), src(T1, 1)).unwrap();
    t.set(&agent, "status", "running".into(), src(T1, 2))
        .unwrap();
    t.set(&other, "status", "running".into(), src(T2, 1))
        .unwrap();
    let v = t.version();
    t.remove(&vault, src(T1, 3));
    t.remove(&agent, src(T1, 4));
    t.remove(&other, src(T2, 2));
    let all = pat("h7://you/laptop/**");
    let addrs = |cs: &[Change]| cs.iter().map(|c| c.addr().clone()).collect::<Vec<_>>();

    let client = t.changes_after(v, &all, View::Client, usize::MAX);
    assert_eq!(addrs(&client.changes), vec![agent.clone(), other.clone()]);
    let server = t.changes_after(v, &all, View::Server, usize::MAX);
    assert_eq!(
        addrs(&server.changes),
        vec![vault.clone(), agent.clone(), other.clone()]
    );

    assert_eq!(
        addrs(&t.tombstones_since(&all, View::Client, &a(T1), 0)),
        vec![agent.clone()]
    );
    assert_eq!(
        addrs(&t.tombstones_since(&all, View::Server, &a(T1), 0)),
        vec![vault.clone(), agent.clone()]
    );

    let t1 = a(T1);
    let t2 = a(T2);
    assert_eq!(
        addrs(&t.tombstones_where(&all, View::Client, &|th| *th == t1)),
        vec![agent.clone()]
    );
    assert_eq!(
        addrs(&t.tombstones_where(&all, View::Server, &|th| *th == t1)),
        vec![vault.clone(), agent.clone()]
    );
    assert_eq!(
        addrs(&t.tombstones_where(&all, View::Server, &|th| *th == t2)),
        vec![other.clone()],
        "only T2 tombstones"
    );

    t.set(&vault, "key", "k2".into(), src(T1, 5)).unwrap();
    let mut seen = Vec::new();
    t.visit(&all, View::Client, &mut |n| seen.push(n.addr.clone()));
    assert!(
        seen.is_empty(),
        "a server-only node is never visited by clients"
    );
    t.visit(&all, View::Server, &mut |n| seen.push(n.addr.clone()));
    assert_eq!(seen, vec![vault.clone()]);
}

#[test]
fn floats_compare_by_bits_for_no_change() {
    let mut t = StateTree::new(types());
    let agent = a(&format!("{T1}/agent/7"));
    assert!(
        t.set(&agent, "load", Value::F64(f64::NAN), src(T1, 1))
            .unwrap()
            .is_some()
    );
    let v = t.version();
    assert_eq!(
        t.set(&agent, "load", Value::F64(f64::NAN), src(T1, 2))
            .unwrap(),
        None,
        "re-setting NaN is no change"
    );
    assert_eq!(t.version(), v);
    t.set(&agent, "load", Value::F64(0.0), src(T1, 3)).unwrap();
    assert!(
        t.set(&agent, "load", Value::F64(-0.0), src(T1, 4))
            .unwrap()
            .is_some(),
        "0.0 -> -0.0 is a change"
    );
    assert!(matches!(
        t.get(&agent, "load"),
        Some(Value::F64(x)) if x.is_sign_negative()
    ));
}
