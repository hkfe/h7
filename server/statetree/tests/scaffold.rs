#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::collections::BTreeSet;

use bytes::Bytes;
use h7_kernel::genesis_hash;
use h7_statetree::image::Mark;
use h7_statetree::schema::{NodeTypes, Visibility};
use h7_statetree::{TreeError, Value, ValueKind};
use support::*;

#[test]
fn values_fit_their_kinds() {
    assert!(Value::Null.fits(ValueKind::U64));
    assert!(Value::U64(3).fits(ValueKind::U64));
    assert!(!Value::U64(3).fits(ValueKind::I64));
    assert!(Value::from("x").fits(ValueKind::Str));
    assert!(Value::Bytes(Bytes::from_static(b"m")).fits(ValueKind::Message));
    assert!(Value::Map(Default::default()).fits(ValueKind::Message));
    assert!(Value::List(vec![]).fits(ValueKind::Any));
    assert!(Value::Addr(a("h7://you/laptop/thread/1")).fits(ValueKind::Addr));
    assert!(!Value::from("h7://you/laptop/thread/1").fits(ValueKind::Addr));
    assert_eq!(Value::Time(5).as_u64(), Some(5));
    assert_eq!(Value::I64(-1).as_u64(), None);
    assert_eq!(Value::U64(7).as_i64(), Some(7));
    assert_eq!(Value::from(true).kind_name(), "bool");
    assert_eq!(ValueKind::Addr.name(), "address");
}

#[test]
fn integer_and_time_edges_do_not_convert_silently() {
    assert!(!Value::U64(5).fits(ValueKind::Time));
    assert!(!Value::Time(5).fits(ValueKind::U64));
    assert!(!Value::I64(5).fits(ValueKind::U64));
    assert_eq!(Value::U64(u64::MAX).as_i64(), None);
    assert_eq!(Value::Time(u64::MAX).as_i64(), None);
    assert_eq!(Value::I64(i64::MIN).as_u64(), None);
    assert_eq!(Value::U64(1).as_f64(), None);
    assert_eq!(Value::I64(1).as_f64(), None);
    assert_eq!(Value::F64(1.5).as_f64(), Some(1.5));
    assert_eq!(Value::F64(1.0).as_i64(), None);
}

#[test]
fn node_types_are_found_by_the_last_kind_of_an_address() {
    let t = types();
    assert_eq!(
        t.for_addr(&a("h7://you/laptop/thread/1")).unwrap().name,
        "Thread"
    );
    assert_eq!(
        t.for_addr(&a("h7://you/laptop/thread/1/agent/7/agent/3"))
            .unwrap()
            .name,
        "Agent"
    );
    assert!(t.for_addr(&a("h7://you/laptop")).is_none());
    assert!(t.for_addr(&a("h7://you/laptop/svc/files")).is_none());
    assert_eq!(t.for_name("Presence").unwrap().kind, "client");
    assert_eq!(t.iter().count(), 4);
    let thread = t.for_kind("thread").unwrap();
    let sid = thread.prop("session_id").unwrap();
    assert_eq!(sid.visibility, Visibility::ServerOnly);
    assert!(!thread.shows(sid));
    assert!(thread.shows(thread.prop("status").unwrap()));
    let vault = t.for_kind("vault").unwrap();
    assert!(!vault.shows(vault.prop("key").unwrap()));
    assert!(thread.prop("nope").is_none());
}

#[test]
fn duplicate_kinds_are_refused() {
    let err = NodeTypes::new(&[&THREAD, &THREAD]).unwrap_err();
    assert_eq!(err, TreeError::DuplicateKind("thread".into()));
}

#[test]
fn genesis_mark_is_bound_to_its_thread() {
    let t = a("h7://you/laptop/thread/1");
    assert_eq!(
        Mark::genesis(&t),
        Mark {
            seq: 0,
            hash: genesis_hash(&t)
        }
    );
    assert_ne!(
        Mark::genesis(&t),
        Mark::genesis(&a("h7://you/laptop/thread/2"))
    );
}

#[test]
fn every_error_has_a_unique_listed_code_and_a_next_step() {
    let all = vec![
        TreeError::UnknownType("x".into()),
        TreeError::UnknownProp {
            ty: "T".into(),
            prop: "p".into(),
        },
        TreeError::WrongKind {
            ty: "T".into(),
            prop: "p".into(),
            want: "u64",
            got: "string",
        },
        TreeError::DuplicateKind("thread".into()),
        TreeError::NotEphemeral("h7://you/laptop/thread/1".into()),
        TreeError::BadCheckpoint("short".into()),
        TreeError::CheckpointVersion(9),
        TreeError::Source("gone".into()),
        TreeError::Stopped,
        TreeError::Deriver("tree.notice panicked".into()),
    ];
    let codes: BTreeSet<&str> = all.iter().map(TreeError::code).collect();
    assert_eq!(codes.len(), all.len());
    assert_eq!(codes, TreeError::CODES.into_iter().collect());
    for e in &all {
        assert!(e.code().starts_with("h7/tree_"));
        assert!(!e.next_step().is_empty());
        assert!(!e.to_string().contains("h7/"));
    }
}
