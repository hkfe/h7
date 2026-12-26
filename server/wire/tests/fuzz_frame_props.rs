//! Proptest mirror of the framing fuzz targets (`wire_frame_codec`,
//! `wire_frame_read` in devtools/fuzz), running the same checks
//! (`fuzz/frame.rs`) on random input, plus the malformed and huge prefixes
//! by hand. It replays the committed corpus (`fuzz/corpus/wire_frame_*`) and
//! the crash reproducers (`devtools/fuzz/regressions/wire_frame_*`). The
//! nightly runs `*_props` binaries with many more cases.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../fuzz/frame.rs"]
mod frame;

use std::io::Cursor;
use std::path::Path;

use bytes::{Bytes, BytesMut};
use frame::{End, Outcome, reference, via_codec, via_read};
use h7_wire::WireError;
use h7_wire::frame::{FrameCodec, peek_varint, read_frame};
use proptest::prelude::*;
use tokio_util::codec::{Decoder, Encoder};

type Check = fn(&[u8]);

/// Every check, by its cargo-fuzz target.
const TARGETS: [(&str, Check); 2] = [
    ("wire_frame_codec", frame::codec),
    ("wire_frame_read", frame::read),
];

proptest! {
    #[test]
    fn codec_agrees_with_prost(data in prop::collection::vec(any::<u8>(), 0..2048)) {
        frame::codec(&data);
    }

    #[test]
    fn read_frame_agrees_with_prost(data in prop::collection::vec(any::<u8>(), 0..2048)) {
        frame::read(&data);
    }

    #[test]
    fn round_trips(
        frames in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..300), 0..12),
        max in 0usize..320,
    ) {
        frame::round_trip(&frames, max);
    }

    /// Any prefix width decodes to its value, minimal or not.
    #[test]
    fn non_minimal_varints_decode(value in any::<u64>(), width in 0usize..=10) {
        let mut out = Vec::new();
        frame::varint(value, width, &mut out);
        let got = peek_varint(&out).unwrap().unwrap();
        prop_assert_eq!(got, (value, out.len()));
        let mut cur = &out[..];
        prop_assert_eq!(prost::encoding::decode_length_delimiter(&mut cur).unwrap() as u64, value);
    }
}

/// All three decoders on one stream; returns the shared outcome.
fn all(stream: &[u8], max: usize) -> Outcome {
    let want = reference(stream, max);
    for chunks in [&[][..], &[1][..], &[2, 5, 1][..]] {
        assert_eq!(
            via_codec(stream, max, chunks),
            want,
            "codec, chunks {chunks:?}"
        );
    }
    assert_eq!(via_read(Cursor::new(stream), max), want, "read_frame");
    want
}

fn ends(stream: &[u8], max: usize, end: End) {
    assert_eq!(all(stream, max).end, end, "{stream:02x?} max {max}");
}

fn prefix(value: u64, width: usize) -> Vec<u8> {
    let mut out = Vec::new();
    frame::varint(value, width, &mut out);
    out
}

#[test]
fn ten_continuation_bytes_are_a_bad_varint() {
    for n in 10..14 {
        ends(&vec![0x80; n], 1024, End::BadVarint);
        ends(&vec![0xff; n], usize::MAX, End::BadVarint);
    }
    // Nine continuation bytes at EOF are only short.
    ends(&[0x80; 9], 1024, End::Truncated);
}

#[test]
fn a_tenth_byte_over_one_is_a_bad_varint() {
    for last in [0x02, 0x03, 0x7f, 0x80, 0x81, 0xff] {
        let mut p = vec![0x80; 9];
        p.push(last);
        ends(&p, usize::MAX, End::BadVarint);
    }
    // 0x01 is bit 63: u64::MAX, over every limit.
    let mut p = vec![0xff; 9];
    p.push(0x01);
    assert_eq!(peek_varint(&p).unwrap(), Some((u64::MAX, 10)));
    ends(&p, usize::MAX, End::TooLarge);
}

/// Recorded behaviour: non-minimal prefixes are accepted and decode to
/// their value (prost does the same), so one frame has up to ten encodings.
#[test]
fn non_minimal_prefixes_are_accepted() {
    ends(&[0x80, 0x00], 16, End::Clean);
    assert_eq!(all(&[0x80, 0x00], 16).frames, vec![Vec::<u8>::new()]);
    let mut s = prefix(3, 10);
    s.extend_from_slice(b"abc");
    assert_eq!(s.len(), 13);
    assert_eq!(all(&s, 16).frames, vec![b"abc".to_vec()]);
}

#[test]
fn the_limit_is_inclusive() {
    for max in [0usize, 1, 127, 128, 300, 16 * 1024] {
        let mut s = prefix(max as u64, 0);
        s.extend(std::iter::repeat_n(7u8, max));
        assert_eq!(all(&s, max).frames, vec![vec![7u8; max]]);
        let mut over = prefix(max as u64 + 1, 0);
        over.extend(std::iter::repeat_n(7u8, max + 1));
        ends(&over, max, End::TooLarge);
        // Over the limit fails on the prefix alone.
        ends(&prefix(max as u64 + 1, 0), max, End::TooLarge);
    }
}

#[test]
fn huge_and_overflowing_lengths_are_too_large() {
    for max in frame::LARGE_MAXES {
        ends(&prefix(u64::MAX, 0), max, End::TooLarge);
    }
    // With no limit, head + len overflows usize: still too large, and
    // nothing tries to allocate it.
    for len in [usize::MAX, usize::MAX - 1, usize::MAX - 9] {
        let mut s = prefix(len as u64, 0);
        s.extend_from_slice(b"some bytes");
        ends(&s, usize::MAX, End::TooLarge);
    }
}

#[test]
fn a_short_prefix_or_body_at_eof_is_truncated() {
    ends(&[0xac], 1024, End::Truncated);
    ends(&[0x05, 1, 2], 1024, End::Truncated);
    ends(&[0x02, 1, 2, 0x81], 1024, End::Truncated);
    let r = read_frame(&mut Cursor::new(&[0xac][..]), 1024).unwrap_err();
    assert!(matches!(r, WireError::Io(e) if e.kind() == std::io::ErrorKind::UnexpectedEof));
}

/// A prefix-only input never makes a reader allocate more than its frame
/// needs: one claiming `max` bytes reserves at most `max + 10`.
///
/// Amplification note for the owner: before the handshake a peer's
/// prefix alone is trusted up to `max_frame` (16 MiB by default).
#[test]
fn a_prefix_alone_reserves_at_most_the_frame() {
    for max in [1024usize, 64 * 1024, 16 * 1024 * 1024] {
        let p = prefix(max as u64, 0);
        let mut src = BytesMut::from(&p[..]);
        assert_eq!(FrameCodec::new(max).decode(&mut src).unwrap(), None);
        assert!(
            src.capacity() <= max + 10,
            "reserved {} for {max}",
            src.capacity()
        );
        let r = read_frame(&mut Cursor::new(p.as_slice()), max).unwrap_err();
        assert!(matches!(r, WireError::Io(e) if e.kind() == std::io::ErrorKind::UnexpectedEof));
    }
}

/// The 4 GiB and larger limits: a prefix claiming the whole limit is only
/// waited on, never allocated.
#[test]
fn a_prefix_under_a_huge_limit_is_not_allocated() {
    for max in &frame::LARGE_MAXES[1..] {
        for len in [*max as u64, u64::from(u32::MAX), 1 << 40] {
            let len = len.min(*max as u64 - 10);
            let p = prefix(len, 0);
            let mut src = BytesMut::from(&p[..]);
            assert_eq!(FrameCodec::new(*max).decode(&mut src).unwrap(), None);
            assert!(
                src.capacity() <= 1 << 20,
                "reserved {} for {len}",
                src.capacity()
            );
            ends(&p, *max, End::Truncated);
        }
    }
}

#[test]
fn encoding_over_the_limit_writes_nothing() {
    let mut dst = BytesMut::from(&b"keep"[..]);
    let e = FrameCodec::new(3)
        .encode(Bytes::from_static(b"four"), &mut dst)
        .unwrap_err();
    assert!(matches!(e, WireError::FrameTooLarge { len: 4, max: 3 }));
    assert_eq!(&dst[..], b"keep");
}

// ---- corpus and regressions ------------------------------------------------

fn replay(dir: &Path, check: Check) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut n = 0;
    for entry in entries {
        let path = entry.unwrap().path();
        if path.file_name().is_some_and(|f| f == ".gitkeep") {
            continue;
        }
        check(&std::fs::read(&path).unwrap());
        n += 1;
    }
    n
}

#[test]
fn corpus_and_regressions_replay() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for (target, check) in TARGETS {
        replay(&root.join("fuzz/corpus").join(target), check);
        replay(
            &root.join("../../devtools/fuzz/regressions").join(target),
            check,
        );
    }
}

/// Writes starting inputs for the cargo-fuzz targets.
#[test]
#[ignore = "writes devtools/fuzz/seeds"]
fn write_fuzz_seeds() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../devtools/fuzz/seeds");
    let seeds: [&[u8]; 6] = [
        b"",
        &[0, 0, 0, 0, 1, 1, 3, b'a', b'b', b'c'],
        &[
            0xff, 0, 0, 0, 2, 0, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80,
        ],
        &[
            0x40, 0, 0, 0, 0, 0, 2, 6, 0xff, 0xff, 0xff, 0xff, 0x0f, 1, 2, 3,
        ],
        &[
            0, 1, 2, 3, 4, 5, 6, 7, 1, 2, 0x05, 1, 2, 3, 4, 5, 0x80, 0x00,
        ],
        &[0x10; 64],
    ];
    for (target, _) in TARGETS {
        let dir = root.join(target);
        std::fs::create_dir_all(&dir).unwrap();
        for (i, seed) in seeds.iter().enumerate() {
            std::fs::write(dir.join(format!("seed-{i}")), seed).unwrap();
        }
    }
}
