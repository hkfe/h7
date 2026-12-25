//! Coverage of the parts of h7-statetree that are not stubs yet:
//! `value.rs`, `schema.rs` and `image.rs` (tree, codec, derive and the
//! rest come with Plan 8 Task 3). The only code schema and value code
//! can raise is `h7/tree_duplicate_kind`; the others are raised by the
//! tree and the checkpoint code, and are listed as deferred in the PR.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::collections::BTreeMap;

use bytes::Bytes;
use h7_statetree::image::{Image, NodeImage, PropImage};
use h7_statetree::schema::{Lifetime, NodeType, NodeTypes, PropDef, Visibility};
use h7_statetree::{Mark, Src, TreeError, Value, ValueKind};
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

/// One value of each variant, with the kinds it fits besides `Any`.
fn samples() -> Vec<(Value, &'static str, Vec<ValueKind>)> {
    vec![
        (Value::Bool(true), "bool", vec![ValueKind::Bool]),
        (Value::I64(-3), "i64", vec![ValueKind::I64]),
        (Value::U64(3), "u64", vec![ValueKind::U64]),
        (Value::F64(0.5), "f64", vec![ValueKind::F64]),
        (Value::from("s"), "string", vec![ValueKind::Str]),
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
        (Value::List(vec![]), "list", vec![ValueKind::List]),
        (
            Value::Map(BTreeMap::new()),
            "map",
            vec![ValueKind::Map, ValueKind::Message],
        ),
    ]
}

#[test]
fn every_value_fits_exactly_its_kinds_and_any() {
    for (value, name, fits) in samples() {
        assert_eq!(value.kind_name(), name);
        assert!(!value.is_null(), "{name}");
        for kind in KINDS {
            let want = kind == ValueKind::Any || fits.contains(&kind);
            assert_eq!(value.fits(kind), want, "{name} in {}", kind.name());
        }
    }
    assert_eq!(Value::Null.kind_name(), "null");
    assert!(Value::Null.is_null());
    for kind in KINDS {
        assert!(Value::Null.fits(kind), "null fits {}", kind.name());
    }
}

#[test]
fn every_kind_has_its_own_name() {
    let names: Vec<&str> = KINDS.iter().map(|k| k.name()).collect();
    assert_eq!(
        names,
        [
            "bool", "i64", "u64", "f64", "string", "bytes", "address", "time", "list", "map",
            "message", "any"
        ]
    );
}

#[test]
fn accessors_answer_only_for_their_own_variants() {
    let addr = a("h7://you/laptop/thread/1");
    for (value, _, _) in samples() {
        let name = value.kind_name();
        assert_eq!(value.as_bool().is_some(), name == "bool", "{name}");
        assert_eq!(value.as_f64().is_some(), name == "f64", "{name}");
        assert_eq!(value.as_str().is_some(), name == "string", "{name}");
        assert_eq!(value.as_addr().is_some(), name == "address", "{name}");
        assert_eq!(
            value.as_i64().is_some(),
            matches!(name, "i64" | "u64" | "time"),
            "{name}"
        );
        assert_eq!(
            value.as_u64().is_some(),
            matches!(name, "u64" | "time"),
            "{name}: -3 is no u64"
        );
    }
    assert_eq!(Value::Bool(false).as_bool(), Some(false));
    assert_eq!(Value::from("x").as_str(), Some("x"));
    assert_eq!(Value::Addr(addr.clone()).as_addr(), Some(&addr));
    assert_eq!(Value::I64(4).as_u64(), Some(4));
    assert_eq!(Value::I64(i64::MAX).as_u64(), Some(i64::MAX.unsigned_abs()));
    assert_eq!(Value::U64(i64::MAX.unsigned_abs()).as_i64(), Some(i64::MAX));
    for nothing in [Value::Null, Value::List(vec![Value::U64(1)])] {
        assert_eq!(nothing.as_bool(), None);
        assert_eq!(nothing.as_i64(), None);
        assert_eq!(nothing.as_u64(), None);
        assert_eq!(nothing.as_f64(), None);
        assert_eq!(nothing.as_str(), None);
        assert_eq!(nothing.as_addr(), None);
    }
}

#[test]
fn conversions_pick_the_matching_variant() {
    let addr = a("h7://you/laptop/thread/1");
    assert_eq!(Value::from(true), Value::Bool(true));
    assert_eq!(Value::from(-1_i64), Value::I64(-1));
    assert_eq!(Value::from(1_u64), Value::U64(1));
    assert_eq!(Value::from(1.5_f64), Value::F64(1.5));
    assert_eq!(Value::from("a"), Value::Str("a".into()));
    assert_eq!(Value::from(String::from("b")), Value::Str("b".into()));
    assert_eq!(Value::from(addr.clone()), Value::Addr(addr));
    assert_eq!(
        Value::from(Bytes::from_static(b"x")),
        Value::Bytes(Bytes::from_static(b"x"))
    );
    assert_eq!(
        Value::from(vec![Value::Null, Value::from(2_u64)]),
        Value::List(vec![Value::Null, Value::U64(2)])
    );
    // A list or map is not checked inside: its own kind is all `fits` sees.
    let mixed = Value::from(vec![Value::from("a"), Value::from(1_u64)]);
    assert!(mixed.fits(ValueKind::List));
    // Floats compare as floats: NaN is not equal to itself.
    assert_ne!(Value::F64(f64::NAN), Value::F64(f64::NAN));
}

static TWIN_PROPS: [PropDef; 0] = [];
/// Another type that reuses the thread's address kind.
static TWIN: NodeType = NodeType {
    name: "ThreadTwin",
    kind: "thread",
    visibility: Visibility::Replicated,
    lifetime: Lifetime::Derived,
    props: &TWIN_PROPS,
};

#[test]
fn a_reused_address_kind_is_tree_duplicate_kind() {
    for types in [
        &[&THREAD, &TWIN][..],
        &[&AGENT, &VAULT, &TWIN, &PRESENCE, &THREAD][..],
    ] {
        let err = NodeTypes::new(types).unwrap_err();
        assert_eq!(err, TreeError::DuplicateKind("thread".into()));
        assert_eq!(err.code(), "h7/tree_duplicate_kind");
        assert_eq!(
            err.next_step(),
            "give every node type in the schema its own path kind"
        );
        assert_eq!(
            err.to_string(),
            "two node types use the address kind thread"
        );
    }
}

#[test]
fn an_empty_schema_knows_no_type() {
    let none = NodeTypes::new(&[]).unwrap();
    assert_eq!(none.iter().count(), 0);
    assert!(none.for_kind("thread").is_none());
    assert!(none.for_name("Thread").is_none());
    assert!(none.for_addr(&a("h7://you/laptop/thread/1")).is_none());
    let default = NodeTypes::default();
    assert!(default.for_kind("thread").is_none());
}

#[test]
fn lookups_by_kind_name_and_address_agree() {
    let t = types();
    for ty in t.iter() {
        assert_eq!(t.for_kind(ty.kind), Some(ty));
        assert_eq!(t.for_name(ty.name), Some(ty));
        for prop in ty.props {
            assert_eq!(ty.prop(prop.name), Some(prop));
        }
    }
    // Names and kinds are matched exactly.
    assert!(t.for_kind("Thread").is_none());
    assert!(t.for_name("thread").is_none());
    assert!(t.for_kind("").is_none());
    // An address whose last kind is a known one finds it at any depth.
    let deep = a("h7://you/laptop/svc/x/client/c1");
    assert_eq!(t.for_addr(&deep).map(|ty| ty.name), Some("Presence"));
    assert_eq!(PRESENCE.lifetime, Lifetime::Ephemeral);
}

#[test]
fn a_property_shows_only_when_it_and_its_node_are_replicated() {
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
    for (node, prop, shows) in [
        (&THREAD, &OPEN, true),
        (&THREAD, &HIDDEN, false),
        (&VAULT, &OPEN, false),
        (&VAULT, &HIDDEN, false),
    ] {
        assert_eq!(node.shows(prop), shows, "{} {}", node.name, prop.name);
    }
}

#[test]
fn marks_sources_and_images_compare_by_value() {
    let t1 = a("h7://you/laptop/thread/1");
    let genesis = Mark::genesis(&t1);
    assert_eq!(genesis.seq, 0);
    assert_eq!(genesis, Mark::genesis(&t1));
    let later = Mark { seq: 1, ..genesis };
    assert_ne!(later, genesis);
    let src = Src {
        thread: t1.clone(),
        seq: 4,
    };
    assert_eq!(src.clone(), src);
    let node = NodeImage {
        addr: t1.clone(),
        ty: "Thread".into(),
        props: vec![PropImage {
            name: "status".into(),
            value: Value::from("idle"),
            src: Some(src.clone()),
        }],
    };
    let image = Image {
        rules: 2,
        positions: vec![(t1.clone(), later)],
        floors: vec![(t1.clone(), 3)],
        nodes: vec![node.clone()],
    };
    assert_eq!(image.clone(), image);
    assert_ne!(image, Image::default());
    let mut other = image.clone();
    other.nodes[0].props[0].src = None;
    assert_ne!(other, image);
    assert!(Image::default().nodes.is_empty());
    assert_eq!(Image::default().rules, 0);
}
