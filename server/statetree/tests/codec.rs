#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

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

#[test]
fn too_deep_a_value_is_a_bad_checkpoint_not_a_panic() {
    let mut deep = Value::Null;
    for _ in 0..150 {
        deep = Value::List(vec![deep]);
    }
    let image = Image {
        nodes: vec![NodeImage {
            addr: a("h7://you/laptop/thread/1"),
            ty: "Thread".into(),
            props: vec![PropImage {
                name: "deep".into(),
                value: deep,
                src: None,
            }],
        }],
        ..Image::default()
    };
    assert!(matches!(
        decode_image(&encode_image(&image)),
        Err(TreeError::BadCheckpoint(_))
    ));
}
