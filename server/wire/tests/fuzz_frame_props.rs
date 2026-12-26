//! Proptest mirror of the framing fuzz targets (`wire_frame_codec`,
//! `wire_frame_read` in devtools/fuzz), running the same checks
//! (`fuzz/frame.rs`) on random input.
//!
//! Layer 1 runs, at `cases(32)`, the checks no other test covers: the
//! codec and `read_frame` agree with prost on hostile streams (bad and
//! huge prefixes, arbitrary chunk splits, bounded buffer growth), and any
//! prefix width decodes to its value. The fixed framing rules (inclusive
//! limit, bad varints, truncation, prefix allocation) live in
//! `tests/frame.rs`, the envelope round trip in `tests/codec_props.rs`.
//!
//! Nightly (`#[ignore = "nightly"]`, `PROPTEST_CASES=20000`): the reader
//! with short reads and failures, the encoder round trip, the replay of
//! the fuzz corpus (`devtools/fuzz/corpus/wire_frame_*`, kept in the
//! nightly cache) and of the crash reproducers
//! (`devtools/fuzz/regressions/wire_frame_*`), and `write_fuzz_seeds`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../fuzz/frame.rs"]
mod frame;

use std::path::Path;

use h7_wire::frame::peek_varint;
use proptest::prelude::*;

type Check = fn(&[u8]);

/// Every check, by its cargo-fuzz target.
const TARGETS: [(&str, Check); 2] = [
    ("wire_frame_codec", frame::codec),
    ("wire_frame_read", frame::read),
];

/// `PROPTEST_CASES` when set (the nightly sets 20000), else `n`.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(n)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases(32)))]

    #[test]
    fn codec_agrees_with_prost(data in prop::collection::vec(any::<u8>(), 0..2048)) {
        frame::codec(&data);
    }

    /// Short reads, interruptions and a failing reader; the interrupted
    /// read rule itself is `frame::read_frame_retries_interrupted_reads`.
    #[test]
    #[ignore = "nightly"]
    fn read_frame_agrees_with_prost(data in prop::collection::vec(any::<u8>(), 0..2048)) {
        frame::read(&data);
    }

    /// The encoders and decoders agree on frames around the limit; layer 1
    /// guards this with `codec_props` and the limit table in `frame.rs`.
    #[test]
    #[ignore = "nightly"]
    fn round_trips(
        frames in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..300), 0..12),
        max in 0usize..320,
    ) {
        frame::round_trip(&frames, max);
    }

    /// Any prefix width decodes to its value, minimal or not (prost does
    /// the same), so one frame has up to ten encodings.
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

// ---- corpus and regressions ------------------------------------------------

fn replay(dir: &Path, check: Check) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_file() && path.file_name().is_some_and(|f| f != ".gitkeep") {
            check(&std::fs::read(&path).unwrap());
        }
    }
}

#[test]
#[ignore = "nightly"]
fn corpus_and_regressions_replay() {
    let fuzz = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../devtools/fuzz");
    for (target, check) in TARGETS {
        replay(&fuzz.join("corpus").join(target), check);
        replay(&fuzz.join("regressions").join(target), check);
    }
}

/// Writes starting inputs for the cargo-fuzz targets to
/// `devtools/fuzz/seeds/` (ignored by git).
#[test]
#[ignore = "nightly"]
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
