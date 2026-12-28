#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::support;

use std::collections::BTreeMap;

use bytes::Bytes;
use h7_kernel::Hash;
use h7_statetree::codec::{MAGIC, VERSION, decode_image, encode_image, value_from_pb, value_to_pb};
use h7_statetree::image::{Image, Mark, NodeImage, PropImage, Src};
use h7_statetree::{TreeError, Value};
use support::a;

fn every_value() -> Vec<Value> {
    let mut map = BTreeMap::new();
    map.insert(
        "k".to_owned(),
        Value::List(vec![Value::U64(1), Value::Null]),
    );
    vec![
        Value::Null,
        Value::Bool(true),
        Value::I64(-5),
        Value::U64(u64::MAX),
        Value::F64(1.5),
        Value::Str("héllo".into()),
        Value::Bytes(Bytes::from_static(&[0, 1, 2])),
        Value::Addr(a("h7://you/laptop/thread/1")),
        Value::Time(1_700_000_000_000),
        Value::List(vec![Value::Str("a".into()), Value::Map(map.clone())]),
        Value::Map(map),
    ]
}

#[test]
fn every_value_round_trips() {
    for v in every_value() {
        assert_eq!(value_from_pb(&value_to_pb(&v)).unwrap(), v);
    }
}

fn sample() -> Image {
    Image {
        rules: 42,
        positions: vec![(
            a("h7://you/laptop/thread/1"),
            Mark {
                seq: 9,
                hash: Hash([9; 32]),
            },
        )],
        floors: vec![(a("h7://you/laptop/thread/1"), 3)],
        nodes: vec![NodeImage {
            addr: a("h7://you/laptop/thread/1"),
            ty: "Thread".into(),
            props: every_value()
                .into_iter()
                .enumerate()
                .map(|(i, value)| PropImage {
                    name: format!("p{i}"),
                    value,
                    src: (i % 2 == 0).then(|| Src {
                        thread: a("h7://you/laptop/thread/1"),
                        seq: i as u64,
                    }),
                })
                .collect(),
        }],
    }
}

#[test]
fn images_round_trip() {
    let bytes = encode_image(&sample());
    assert_eq!(&bytes[..4], &MAGIC);
    assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), VERSION);
    assert_eq!(decode_image(&bytes).unwrap(), sample());
    assert_eq!(
        decode_image(&encode_image(&Image::default())).unwrap(),
        Image::default()
    );
}

#[test]
fn encoding_is_deterministic() {
    assert_eq!(encode_image(&sample()), encode_image(&sample()));
}

#[test]
fn damage_is_a_typed_error() {
    let good = encode_image(&sample());
    assert!(matches!(
        decode_image(&good[..3]),
        Err(TreeError::BadCheckpoint(_))
    ));
    let mut magic = good.clone();
    magic[0] = b'X';
    assert!(matches!(
        decode_image(&magic),
        Err(TreeError::BadCheckpoint(_))
    ));
    let mut ver = good.clone();
    ver[4..8].copy_from_slice(&7u32.to_le_bytes());
    assert_eq!(decode_image(&ver), Err(TreeError::CheckpointVersion(7)));
    let cut = &good[..good.len() - 5];
    assert!(matches!(
        decode_image(cut),
        Err(TreeError::BadCheckpoint(_))
    ));
}

fn holding(value: Value) -> Image {
    Image {
        nodes: vec![NodeImage {
            addr: a("h7://you/laptop/thread/1"),
            ty: "Thread".into(),
            props: vec![PropImage {
                name: "deep".into(),
                value,
                src: None,
            }],
        }],
        ..Image::default()
    }
}

/// Review I1: the old nested format lost any list deeper than 48 or UI-shaped
/// value deeper than 19 inside an image. The flat format has no depth limit.
#[test]
fn deep_values_round_trip_inside_an_image() {
    let mut list = Value::Null;
    for _ in 0..1_000 {
        list = Value::List(vec![list]);
    }
    let image = holding(list);
    assert_eq!(decode_image(&encode_image(&image)).unwrap(), image);

    // A plugin view: {kind, children: [{kind, children: [...]}, leaf]}.
    let mut ui = Value::Map(BTreeMap::new());
    for i in 0..300u64 {
        let mut m = BTreeMap::new();
        m.insert("kind".to_owned(), Value::Str("box".into()));
        m.insert("children".to_owned(), Value::List(vec![ui, Value::U64(i)]));
        ui = Value::Map(m);
    }
    let image = holding(ui);
    assert_eq!(decode_image(&encode_image(&image)).unwrap(), image);
}

/// Review M1: encoding and decoding use an explicit stack, so depth that
/// would overflow a recursive codec on a small thread stack is fine.
#[test]
fn deep_values_do_not_use_the_thread_stack() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            const DEPTH: usize = 20_000;
            let mut v = Value::Null;
            for _ in 0..DEPTH {
                v = Value::List(vec![v]);
            }
            let image = holding(v);
            let bytes = encode_image(&image);
            let back = decode_image(&bytes).unwrap();
            // Unwind both by hand: Value's own Drop and PartialEq recurse.
            for mut v in [image, back].map(|mut i| i.nodes.remove(0).props.remove(0).value) {
                let mut depth = 0;
                while let Value::List(mut items) = v {
                    v = items.pop().unwrap_or(Value::Null);
                    depth += 1;
                }
                assert_eq!(depth, DEPTH);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
