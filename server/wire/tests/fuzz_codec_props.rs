//! Proptest runs of the wire fuzz checks (`fuzz/codec.rs`): the codec's
//! error mapping and round trip, frame limits on oversized grant tokens,
//! the control envelopes, and the `h7 wire dump` / `undump` streams.
//!
//! Layer 1 runs, at `cases(32)`, the two stream checks no other test
//! covers: `dump` and `undump` match their models on any input. The rest
//! is nightly (`#[ignore = "nightly"]`, run with `PROPTEST_CASES=20000`):
//! the codec checks (layer 1 has `codec_props`), the structured envelope
//! check (it builds tokens up to 16 MiB), the edited-line twin of
//! `undump_text`, the big-token round trip, the
//! replay of the fuzz corpora (`devtools/fuzz/corpus/wire_<name>/`, kept
//! in the nightly cache) and crash regressions
//! (`devtools/fuzz/regressions/wire_<name>/`), and `write_fuzz_seeds`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../fuzz/codec.rs"]
mod checks;

use std::path::{Path, PathBuf};

use bytes::Bytes;
use h7_kernel::{Address, Envelope, Grant, Kind};
use h7_wire::codec;
use h7_wire::frame::write_frame;
use proptest::prelude::*;

fn raw() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(any::<u8>(), 0..1024)
}

/// A valid encoding, then up to four byte edits (flip, cut, insert).
fn mutated_encoding() -> impl Strategy<Value = Vec<u8>> {
    (
        prop::collection::vec(any::<u8>(), 0..256),
        prop::collection::vec((any::<u16>(), any::<u8>(), 0u8..3), 0..4),
    )
        .prop_map(|(choices, edits)| {
            let env = checks::small_envelope(&mut checks::Src::new(&choices));
            let mut bytes = codec::encode(&env).to_vec();
            for (at, b, op) in edits {
                let i = usize::from(at) % (bytes.len() + 1);
                match op {
                    0 if i < bytes.len() => bytes[i] ^= b | 1,
                    1 => bytes.truncate(i),
                    _ => bytes.insert(i, b),
                }
            }
            bytes
        })
}

/// `PROPTEST_CASES` when set (the nightly sets 20000), else `n`.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(n)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases(32)))]

    /// Same rule as `codec_mutated_encodings`, from raw bytes.
    #[test]
    #[ignore = "nightly"]
    fn codec_raw_bytes(data in raw()) {
        checks::codec_raw(&data);
    }

    /// Layer 1 guards the codec with `codec_props` (round trip under any
    /// chunking, arbitrary bytes give only coded errors).
    #[test]
    #[ignore = "nightly"]
    fn codec_mutated_encodings(data in mutated_encoding()) {
        checks::codec_raw(&data);
    }

    /// Tokens up to 16 MiB: too slow for the PR gate.
    #[test]
    #[ignore = "nightly"]
    fn codec_struct(data in raw()) {
        checks::codec_struct(&data);
    }

    #[test]
    fn dump_streams(data in raw()) {
        checks::dump(&data);
    }

    #[test]
    fn undump_text(data in raw()) {
        checks::undump(&data);
    }

    /// Same rule as `undump_text`, from one edited canonical line.
    #[test]
    #[ignore = "nightly"]
    fn undump_mutated_json(choices in prop::collection::vec(any::<u8>(), 0..128), at in any::<u16>(), b in any::<u8>()) {
        let env = checks::small_envelope(&mut checks::Src::new(&choices));
        let mut text = format!("{}\r\n", env.to_canonical_json()).into_bytes();
        let i = usize::from(at) % text.len();
        text[i] = b;
        checks::undump(&text);
    }
}

// ---- fixed cases ---------------------------------------------------------------

fn addr(s: &str) -> Address {
    s.parse().unwrap()
}

fn env_with(grant: Grant, payload: Bytes) -> Envelope {
    Envelope::new(
        Kind::Call,
        addr("h7://o/a/thread/1"),
        addr("h7://o/b/svc/files"),
        payload,
    )
    .with_grant(grant)
}

fn token(len: usize) -> Grant {
    Grant::Token(Bytes::from(vec![0x5a; len]))
}

/// Allocates up to 16 MiB per case. The frame limit itself is guarded in
/// layer 1 by `frame::a_grant_token_over_the_frame_limit_is_refused_without_writing`.
#[test]
#[ignore = "nightly"]
fn tokens_from_1_to_16_mib_round_trip() {
    for len in [1 << 20, 4 << 20, (16 << 20) - 64] {
        let env = env_with(token(len), Bytes::from_static(b"p"));
        let enc = codec::encode(&env);
        assert_eq!(codec::decode(&enc).unwrap(), env);
        let mut s = checks::Src::new(&[]);
        checks::frame_limit(&enc, checks::default_max_frame(), &mut s);
        checks::debug_hides_token(&env);
    }
}

// ---- corpora, regressions and seeds -------------------------------------------

fn files(dir: &Path) -> Vec<PathBuf> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = read
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file() && p.file_name().is_some_and(|n| n != ".gitkeep"))
        .collect();
    out.sort();
    out
}

fn replay(root: &Path) -> usize {
    let mut n = 0;
    for (name, check) in checks::TARGETS {
        for file in files(&root.join(format!("wire_{name}"))) {
            let data = std::fs::read(&file).unwrap();
            let caught = std::panic::catch_unwind(|| check(&data));
            assert!(caught.is_ok(), "wire_{name} fails on {}", file.display());
            n += 1;
        }
    }
    n
}

#[test]
#[ignore = "nightly"]
fn replays_crash_regressions() {
    replay(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../devtools/fuzz/regressions"));
}

/// The corpora live in the nightly fuzz job's cache, not in git.
#[test]
#[ignore = "nightly"]
fn replays_the_fuzz_corpora() {
    replay(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../devtools/fuzz/corpus"));
}

/// SplitMix64, for repeatable seed bytes.
fn seed_bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed;
    (0..len)
        .map(|_| {
            x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = x;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            (z ^ (z >> 31)) as u8
        })
        .collect()
}

/// Writes starting inputs for each target to devtools/fuzz/seeds/wire_<name>/.
#[test]
#[ignore = "nightly"]
fn write_fuzz_seeds() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../devtools/fuzz/seeds");
    let mut seeds: Vec<(&str, Vec<u8>)> = Vec::new();
    for i in 0..48u64 {
        let choices = seed_bytes(i, 32 + (i as usize * 7) % 200);
        let env = checks::small_envelope(&mut checks::Src::new(&choices));
        seeds.push(("codec", codec::encode(&env).to_vec()));
        seeds.push(("codec_struct", choices.clone()));
        let mut frames = Vec::new();
        for k in 0..(i % 4) {
            let e = checks::small_envelope(&mut checks::Src::new(&seed_bytes(i * 31 + k, 96)));
            write_frame(&mut frames, &codec::encode(&e)).unwrap();
        }
        seeds.push(("dump", [choices.clone(), frames].concat()));
        let text = format!(
            "{}{}\r\n\n  {}\n",
            if i.is_multiple_of(2) { "\u{feff}" } else { "" },
            env.to_canonical_json(),
            env.to_canonical_json()
        );
        seeds.push(("undump", text.into_bytes()));
        seeds.push(("undump", choices));
    }
    for (i, (name, data)) in seeds.iter().enumerate() {
        let dir = root.join(format!("wire_{name}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("seed-{i:04}")), data).unwrap();
    }
}
