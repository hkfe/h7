#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::support;

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use h7_statetree::schema::{Lifetime, NodeType, NodeTypes, PropDef, Visibility};
use h7_statetree::{TreeError, Value, ValueKind};
use support::*;

const KINDS: [ValueKind; 12] = [
    ValueKind::Bool,
    ValueKind::I64,
    ValueKind::U64,
    ValueKind::F64,
    ValueKind::Str,
    ValueKind::Bytes,
    ValueKind::Addr,
    ValueKind::Time,
    ValueKind::List,
    ValueKind::Map,
    ValueKind::Message,
    ValueKind::Any,
];

#[test]
fn a_value_fits_only_its_own_kinds_and_any() {
    // (value, its kind name, the kinds it fits besides Any)
    let rows: &[(Value, &str, Vec<ValueKind>)] = &[
        (Value::Null, "null", KINDS.to_vec()),
        (Value::Bool(true), "bool", vec![ValueKind::Bool]),
        (Value::I64(-3), "i64", vec![ValueKind::I64]),
        (Value::U64(3), "u64", vec![ValueKind::U64]),
        (Value::F64(0.5), "f64", vec![ValueKind::F64]),
        (Value::from("s"), "string", vec![ValueKind::Str]),
        // An address written as a string is still a string.
        (
            Value::from("h7://you/laptop/thread/1"),
            "string",
            vec![ValueKind::Str],
        ),
        (
            Value::Bytes(Bytes::from_static(b"b")),
            "bytes",
            vec![ValueKind::Bytes, ValueKind::Message],
        ),
        (
            Value::Addr(a("h7://you/laptop/thread/1")),
            "address",
            vec![ValueKind::Addr],
        ),
        (Value::Time(9), "time", vec![ValueKind::Time]),
        // A list is not checked inside: its own kind is all `fits` sees.
        (
            Value::from(vec![Value::from("a"), Value::from(1_u64)]),
            "list",
            vec![ValueKind::List],
        ),
        (
            Value::Map(BTreeMap::new()),
            "map",
            vec![ValueKind::Map, ValueKind::Message],
        ),
    ];
    for (value, name, fits) in rows.iter().cloned() {
        assert_eq!(value.kind_name(), name);
        assert_eq!(value.is_null(), name == "null", "{name}");
        for kind in KINDS {
            let want = kind == ValueKind::Any || fits.contains(&kind);
            assert_eq!(value.fits(kind), want, "{name} in {}", kind.name());
            // A kind's name is the name of the values that fit only it.
            if fits == [kind] {
                assert_eq!(kind.name(), name);
            }
        }
    }
}

#[test]
fn conversions_never_cross_variants_or_lose_range() {
    let addr = a("h7://you/laptop/thread/1");
    // (value, as_bool, as_i64, as_u64, as_f64, as_str, as_addr)
    type Row = (
        Value,
        Option<bool>,
        Option<i64>,
        Option<u64>,
        Option<f64>,
        Option<&'static str>,
        bool,
    );
    let rows: &[Row] = &[
        (Value::Null, None, None, None, None, None, false),
        (
            Value::Bool(false),
            Some(false),
            None,
            None,
            None,
            None,
            false,
        ),
        (Value::I64(-1), None, Some(-1), None, None, None, false),
        (Value::I64(4), None, Some(4), Some(4), None, None, false),
        (
            Value::I64(i64::MIN),
            None,
            Some(i64::MIN),
            None,
            None,
            None,
            false,
        ),
        (
            Value::I64(i64::MAX),
            None,
            Some(i64::MAX),
            Some(i64::MAX.unsigned_abs()),
            None,
            None,
            false,
        ),
        (Value::U64(7), None, Some(7), Some(7), None, None, false),
        (
            Value::U64(i64::MAX.unsigned_abs()),
            None,
            Some(i64::MAX),
            Some(i64::MAX.unsigned_abs()),
            None,
            None,
            false,
        ),
        (
            Value::U64(u64::MAX),
            None,
            None,
            Some(u64::MAX),
            None,
            None,
            false,
        ),
        (Value::Time(5), None, Some(5), Some(5), None, None, false),
        (
            Value::Time(u64::MAX),
            None,
            None,
            Some(u64::MAX),
            None,
            None,
            false,
        ),
        (Value::F64(1.0), None, None, None, Some(1.0), None, false),
        (Value::F64(1.5), None, None, None, Some(1.5), None, false),
        (Value::from("x"), None, None, None, None, Some("x"), false),
        (
            Value::Addr(addr.clone()),
            None,
            None,
            None,
            None,
            None,
            true,
        ),
        (
            Value::Bytes(Bytes::from_static(b"b")),
            None,
            None,
            None,
            None,
            None,
            false,
        ),
        (
            Value::List(vec![Value::U64(1)]),
            None,
            None,
            None,
            None,
            None,
            false,
        ),
        (
            Value::Map(BTreeMap::new()),
            None,
            None,
            None,
            None,
            None,
            false,
        ),
    ];
    for (value, b, i, u, f, s, has_addr) in rows.iter().cloned() {
        let name = format!("{value:?}");
        assert_eq!(value.as_bool(), b, "{name}");
        assert_eq!(value.as_i64(), i, "{name}");
        assert_eq!(value.as_u64(), u, "{name}");
        assert_eq!(value.as_f64(), f, "{name}");
        assert_eq!(value.as_str(), s, "{name}");
        assert_eq!(value.as_addr(), has_addr.then_some(&addr), "{name}");
    }

    // `From` picks the matching variant.
    for (from, want) in [
        (Value::from(true), Value::Bool(true)),
        (Value::from(-1_i64), Value::I64(-1)),
        (Value::from(1_u64), Value::U64(1)),
        (Value::from(1.5_f64), Value::F64(1.5)),
        (Value::from("a"), Value::Str("a".into())),
        (Value::from(String::from("b")), Value::Str("b".into())),
        (Value::from(addr.clone()), Value::Addr(addr.clone())),
        (
            Value::from(Bytes::from_static(b"x")),
            Value::Bytes(Bytes::from_static(b"x")),
        ),
        (
            Value::from(vec![Value::Null, Value::from(2_u64)]),
            Value::List(vec![Value::Null, Value::U64(2)]),
        ),
    ] {
        assert_eq!(from, want);
    }
}

#[test]
fn node_types_are_found_by_the_last_kind_of_an_address() {
    let t = types();
    for (addr, want) in [
        ("h7://you/laptop/thread/1", Some("Thread")),
        ("h7://you/laptop/thread/1/agent/7/agent/3", Some("Agent")),
        ("h7://you/laptop/svc/x/client/c1", Some("Presence")),
        ("h7://you/laptop", None),
        ("h7://you/laptop/svc/files", None),
    ] {
        assert_eq!(t.for_addr(&a(addr)).map(|ty| ty.name), want, "{addr}");
    }
}

#[test]
fn lookups_by_kind_name_and_prop_are_exact() {
    let t = types();
    // Lookups by kind, by name and of props agree, for every type.
    assert_eq!(t.iter().count(), 4);
    for ty in t.iter() {
        assert_eq!(t.for_kind(ty.kind), Some(ty));
        assert_eq!(t.for_name(ty.name), Some(ty));
        for prop in ty.props {
            assert_eq!(ty.prop(prop.name), Some(prop));
        }
    }
    assert_eq!(t.for_name("Presence").unwrap().kind, "client");

    // Names, kinds and props are matched exactly.
    assert!(t.for_kind("Thread").is_none());
    assert!(t.for_name("thread").is_none());
    assert!(t.for_kind("").is_none());
    assert!(t.for_kind("thread").unwrap().prop("nope").is_none());
}

#[test]
fn an_empty_schema_knows_no_type() {
    for empty in [NodeTypes::new(&[]).unwrap(), NodeTypes::default()] {
        assert_eq!(empty.iter().count(), 0);
        assert!(empty.for_kind("thread").is_none());
        assert!(empty.for_name("Thread").is_none());
        assert!(empty.for_addr(&a("h7://you/laptop/thread/1")).is_none());
    }
}

#[test]
fn a_prop_shows_only_when_it_and_its_node_are_replicated() {
    static OPEN: PropDef = PropDef {
        name: "open",
        n: 1,
        kind: ValueKind::Str,
        visibility: Visibility::Replicated,
        coalesce: false,
    };
    static HIDDEN: PropDef = PropDef {
        name: "hidden",
        n: 2,
        kind: ValueKind::Str,
        visibility: Visibility::ServerOnly,
        coalesce: false,
    };
    let status = THREAD.prop("status").unwrap();
    let session_id = THREAD.prop("session_id").unwrap();
    let key = VAULT.prop("key").unwrap();
    for (node, prop, shows) in [
        (&THREAD, &OPEN, true),
        (&THREAD, &HIDDEN, false),
        (&VAULT, &OPEN, false),
        (&VAULT, &HIDDEN, false),
        (&THREAD, status, true),
        (&THREAD, session_id, false),
        (&VAULT, key, false),
    ] {
        assert_eq!(node.shows(prop), shows, "{} {}", node.name, prop.name);
    }
}

static TWIN_PROPS: [PropDef; 0] = [];
/// Another type that reuses the thread's address kind under its own name.
static TWIN: NodeType = NodeType {
    name: "ThreadTwin",
    kind: "thread",
    visibility: Visibility::Replicated,
    lifetime: Lifetime::Derived,
    props: &TWIN_PROPS,
};

#[test]
fn duplicate_kinds_are_refused() {
    for types in [
        &[&THREAD, &THREAD][..],
        &[&AGENT, &VAULT, &TWIN, &PRESENCE, &THREAD][..],
    ] {
        let err = NodeTypes::new(types).unwrap_err();
        assert_eq!(err, TreeError::DuplicateKind("thread".into()));
    }
}

/// The agent type, live when its parent is a vault.
static LIVE_AGENT: NodeType = NodeType {
    name: "Agent",
    kind: "agent",
    visibility: Visibility::Replicated,
    lifetime: Lifetime::Ephemeral,
    props: &AGENT_PROPS,
};

#[test]
fn a_type_can_take_its_lifetime_from_its_parent() {
    let t = types().with_under("vault", &LIVE_AGENT).unwrap();
    let under = |s: &str| t.for_addr(&a(s)).unwrap().lifetime;
    assert_eq!(
        under("h7://you/laptop/vault/v/agent/1"),
        Lifetime::Ephemeral
    );
    assert_eq!(under("h7://you/laptop/thread/t/agent/1"), Lifetime::Derived);
    assert_eq!(under("h7://you/laptop/agent/1"), Lifetime::Derived);
    assert_eq!(under("h7://you/laptop/vault/v"), Lifetime::Derived);
    // Lists and names stay one type per kind.
    assert_eq!(t.iter().count(), types().iter().count());
    assert_eq!(t.for_name("Agent").unwrap().lifetime, Lifetime::Derived);
}

#[test]
fn a_parent_type_must_match_its_kind_and_come_once() {
    let err = types().with_under("vault", &TWIN).unwrap_err();
    assert!(matches!(err, TreeError::UnknownType(_)), "{err:?}");
    let err = types()
        .with_under("vault", &LIVE_AGENT)
        .unwrap()
        .with_under("vault", &LIVE_AGENT)
        .unwrap_err();
    assert!(matches!(err, TreeError::DuplicateKind(_)), "{err:?}");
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
