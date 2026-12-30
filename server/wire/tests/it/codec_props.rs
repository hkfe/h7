//! Properties of the envelope codec over the frame codec: framed envelopes
//! survive any chunking, and arbitrary bytes only ever give coded errors.
//! Layer 1 runs few cases; the nightly job sets PROPTEST_CASES.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use bytes::{Bytes, BytesMut};
use h7_kernel::{Address, Envelope, Grant, Kind, MsgId};
use h7_wire::frame::{FrameCodec, read_frame};
use h7_wire::{WireError, codec};
use proptest::prelude::*;
use proptest::sample::Index;
use tokio_util::codec::{Decoder, Encoder};

/// PROPTEST_CASES when set, else `n`. Inlined until the shared test-support
/// helper lands.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(n)
}

const MAX_FRAME: usize = 1 << 20;

fn address() -> impl Strategy<Value = Address> {
    (
        "[a-z0-9]{1,8}",
        "[a-z0-9]{1,8}",
        prop::collection::vec("[0-9]{1,6}", 0..3),
    )
        .prop_map(|(owner, node, ids)| {
            ids.iter()
                .fold(Address::new(&owner, &node).unwrap(), |a, id| {
                    a.child("thread", id).unwrap()
                })
        })
}

fn grant() -> impl Strategy<Value = Grant> {
    prop_oneof![
        Just(Grant::None),
        any::<u64>().prop_map(Grant::Ref),
        prop::collection::vec(any::<u8>(), 0..64).prop_map(|t| Grant::Token(Bytes::from(t))),
    ]
}

fn envelope() -> impl Strategy<Value = Envelope> {
    (
        any::<u32>(),
        0..Kind::ALL.len(),
        any::<u128>(),
        address(),
        address(),
        grant(),
        prop::option::of(any::<u128>()),
        prop::collection::vec(any::<u8>(), 0..=4096),
    )
        .prop_map(
            |(ver, kind, id, from, to, grant, cause, payload)| Envelope {
                ver,
                kind: Kind::ALL[kind],
                id: MsgId::from_u128(id),
                from,
                to,
                grant,
                cause: cause.map(MsgId::from_u128),
                payload: Bytes::from(payload),
            },
        )
}

/// The codes the framing and the envelope decoder may return.
fn assert_coded(err: &WireError) {
    let code = err.code().as_str();
    assert!(
        matches!(
            code,
            "h7/wire_frame_too_large" | "h7/wire_bad_frame" | "h7/wire_bad_envelope" | "h7/wire_io"
        ),
        "unexpected {code}: {err:?}"
    );
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::with_cases(cases(32))
    })]

    /// encode, frame, cut the stream anywhere, unframe, decode: the same
    /// envelopes in the same order, and nothing left over.
    #[test]
    fn framed_envelopes_survive_any_chunking(
        envs in prop::collection::vec(envelope(), 1..6),
        cuts in prop::collection::vec(any::<Index>(), 0..16),
    ) {
        let mut framing = FrameCodec::new(MAX_FRAME);
        let mut wire = BytesMut::new();
        for e in &envs {
            framing.encode(codec::encode(e), &mut wire).unwrap();
        }
        let mut points: Vec<usize> = cuts.iter().map(|i| i.index(wire.len() + 1)).collect();
        points.push(wire.len());
        points.sort_unstable();
        points.dedup();

        let mut src = BytesMut::new();
        let mut got = Vec::new();
        let mut at = 0;
        for point in points {
            src.extend_from_slice(&wire[at..point]);
            at = point;
            while let Some(frame) = framing.decode(&mut src).unwrap() {
                got.push(codec::decode(&frame).unwrap());
            }
        }
        prop_assert!(src.is_empty(), "{} bytes left over", src.len());
        prop_assert_eq!(got, envs);
    }

    /// Arbitrary bytes into the codec and into `read_frame` never panic and
    /// only fail with a wire error code.
    #[test]
    fn arbitrary_bytes_only_give_coded_errors(
        data in prop::collection::vec(any::<u8>(), 0..512),
        max in prop_oneof![0usize..1024, Just(MAX_FRAME), Just(usize::MAX)],
    ) {
        let mut framing = FrameCodec::new(max);
        let mut src = BytesMut::from(&data[..]);
        loop {
            match framing.decode(&mut src) {
                Ok(Some(frame)) => {
                    if let Err(e) = codec::decode(&frame) {
                        assert_coded(&e);
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    assert_coded(&e);
                    break;
                }
            }
        }

        let mut r = &data[..];
        loop {
            match read_frame(&mut r, max) {
                Ok(Some(frame)) => {
                    if let Err(e) = codec::decode(&frame) {
                        assert_coded(&e);
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    assert_coded(&e);
                    break;
                }
            }
        }
    }
}
