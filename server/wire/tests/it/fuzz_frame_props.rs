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
//! with short reads and failures, the encoder round trip, and the replay
//! of the committed crash reproducers (`devtools/fuzz/regressions/wire_frame_*`).
//! The fuzz job itself runs the corpus, and its seeds come from
//! `devtools/h7-fuzz-targets/tests/seeds_wire.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../../fuzz/frame.rs"]
mod frame;

use std::path::Path;

use h7_test_support::cases;
use h7_wire::frame::peek_varint;
use proptest::prelude::*;

type Check = fn(&[u8]);

/// Every check, by its cargo-fuzz target.
const TARGETS: [(&str, Check); 2] = [
    ("wire_frame_codec", frame::codec),
    ("wire_frame_read", frame::read),
];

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

// ---- regressions -----------------------------------------------------------

/// Replays every committed reproducer in `dir`. A missing folder fails,
/// so a wrong path cannot pass with nothing replayed.
fn replay(dir: &Path, check: Check) {
    assert!(dir.is_dir(), "no regressions folder {}", dir.display());
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() && path.file_name().is_some_and(|f| f != ".gitkeep") {
            check(&std::fs::read(&path).unwrap());
        }
    }
}

#[test]
#[ignore = "nightly"]
fn regressions_replay() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../devtools/fuzz/regressions");
    for (target, check) in TARGETS {
        replay(&root.join(target), check);
    }
}
