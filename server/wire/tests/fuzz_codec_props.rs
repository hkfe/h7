//! Proptest runs of the wire fuzz checks (`fuzz/codec.rs`): the codec's
//! error mapping and round trip, frame limits on oversized grant tokens,
//! the control envelopes, and the `h7 wire dump` / `undump` streams. Also
//! replays the committed corpora (`fuzz/corpus/wire_<name>/`) and crash
//! regressions (`devtools/fuzz/regressions/wire_<name>/`), and writes the
//! cargo-fuzz seeds (`write_fuzz_seeds`, ignored). The nightly runs
//! `*_props` binaries with many more cases.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../fuzz/codec.rs"]
mod checks;

use std::path::{Path, PathBuf};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use h7_kernel::{Address, Envelope, Grant, Kind, MsgId};
use h7_wire::frame::{FrameCodec, write_frame};
use h7_wire::{WireError, codec, json};
use proptest::prelude::*;
use prost::Message;
use tokio_util::codec::Encoder;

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

proptest! {
    #[test]
    fn codec_raw_bytes(data in raw()) {
        checks::codec_raw(&data);
    }

    #[test]
    fn codec_mutated_encodings(data in mutated_encoding()) {
        checks::codec_raw(&data);
    }

    #[test]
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

    #[test]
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

#[test]
fn a_grant_token_over_the_frame_limit_is_refused_without_writing() {
    let max = checks::default_max_frame();
    let base = codec::encode(&env_with(token(0), Bytes::new())).len();
    // A 16 MiB token's length varint is 4 bytes; the empty one's is 1.
    let fit = max - base - 3;
    let at_limit = codec::encode(&env_with(token(fit), Bytes::new()));
    assert_eq!(at_limit.len(), max);
    let mut dst = BytesMut::from(&b"keep"[..]);
    FrameCodec::new(max).encode(at_limit, &mut dst).unwrap();
    assert_eq!(dst.len(), 4 + 4 + max);

    for len in [fit + 1, max, max + 1] {
        let env = env_with(token(len), Bytes::new());
        let enc = codec::encode(&env);
        assert!(enc.len() > max);
        assert_eq!(codec::decode(&enc).unwrap(), env);
        let mut dst = BytesMut::from(&b"keep"[..]);
        let err = FrameCodec::new(max)
            .encode(enc.clone(), &mut dst)
            .unwrap_err();
        assert_eq!(err.code(), "h7/wire_frame_too_large");
        assert!(
            matches!(err, WireError::FrameTooLarge { len, max: m } if len == enc.len() as u64 && m == max)
        );
        assert_eq!(&dst[..], b"keep", "a refused frame wrote bytes");
    }
}

#[test]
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

#[test]
fn debug_never_prints_token_bytes() {
    let secret = b"secret-biscuit-0123456789";
    let env = env_with(Grant::Token(Bytes::from_static(secret)), Bytes::new());
    let dbg = format!("{env:?}");
    assert!(!dbg.contains("secret"), "{dbg}");
    assert!(!dbg.contains("736563726574"), "{dbg}");
    assert!(dbg.contains("Token(25 bytes, blake3 "), "{dbg}");
    checks::debug_hides_token(&env);
}

#[test]
fn busy_for_duration_max_round_trips_to_u64_max_ms() {
    let env = env_with(token(3), Bytes::new());
    let busy = codec::busy_for(&env, Duration::MAX);
    assert_eq!(busy.from, env.to);
    assert_eq!(busy.to, env.from);
    assert_eq!(busy.cause, Some(env.id));
    assert_eq!(busy.grant, Grant::None);
    let back = codec::decode(&codec::encode(&busy)).unwrap();
    assert_eq!(
        codec::busy_retry_after(&back).unwrap(),
        Duration::from_millis(u64::MAX)
    );
}

#[test]
fn busy_retry_after_refuses_other_kinds_and_bad_protobuf() {
    let body = Bytes::from(
        h7_wire::pb::Busy {
            retry_after_ms: u64::MAX,
        }
        .encode_to_vec(),
    );
    for kind in Kind::ALL {
        let mut env = env_with(Grant::None, body.clone());
        env.kind = kind;
        match codec::busy_retry_after(&env) {
            Ok(d) => {
                assert_eq!(kind, Kind::Busy);
                assert_eq!(d, Duration::from_millis(u64::MAX));
            }
            Err(e) => {
                assert_ne!(kind, Kind::Busy);
                assert_eq!(e.code(), "h7/wire_protocol");
            }
        }
    }
    let mut env = env_with(Grant::None, Bytes::from_static(&[0x08, 0xff]));
    env.kind = Kind::Busy;
    assert_eq!(
        codec::busy_retry_after(&env).unwrap_err().code(),
        "h7/wire_bad_frame"
    );
}

#[test]
fn dump_stops_at_the_first_bad_frame() {
    let a = env_with(Grant::Ref(1), Bytes::from_static(b"a"));
    let b = env_with(Grant::None, Bytes::from_static(b"b")).caused_by(MsgId::generate());
    let mut input = Vec::new();
    write_frame(&mut input, &codec::encode(&a)).unwrap();
    write_frame(&mut input, &codec::encode(&b)).unwrap();
    input.push(0); // an empty frame: kind 0
    write_frame(&mut input, &codec::encode(&a)).unwrap();
    let mut out = Vec::new();
    let err = json::dump(&input[..], &mut out, 1 << 20).unwrap_err();
    assert_eq!(err.code(), "h7/wire_bad_envelope");
    assert_eq!(
        String::from_utf8(out).unwrap(),
        format!("{}\n{}\n", a.to_canonical_json(), b.to_canonical_json())
    );
}

#[test]
fn undump_takes_bom_crlf_blank_and_space_lines_and_stops_at_bad_utf8() {
    let a = env_with(Grant::Ref(7), Bytes::from_static(b"a"));
    let b = env_with(token(5), Bytes::new());
    let text = format!(
        "\u{feff}\r\n  \t\r\n{}\r\n\n \u{a0}{} \n",
        a.to_canonical_json(),
        b.to_canonical_json()
    );
    let mut frames = Vec::new();
    assert_eq!(json::undump(text.as_bytes(), &mut frames).unwrap(), 2);
    let mut want = Vec::new();
    write_frame(&mut want, &codec::encode(&a)).unwrap();
    write_frame(&mut want, &codec::encode(&b)).unwrap();
    assert_eq!(frames, want);

    let mut bad = format!("{}\n", a.to_canonical_json()).into_bytes();
    bad.extend(b"{\"ver\":\xff}\n");
    bad.extend(format!("{}\n", b.to_canonical_json()).as_bytes());
    let mut frames = Vec::new();
    let err = json::undump(&bad[..], &mut frames).unwrap_err();
    assert_eq!(err.code(), "h7/wire_io");
    let mut want = Vec::new();
    write_frame(&mut want, &codec::encode(&a)).unwrap();
    assert_eq!(frames, want, "the frame before the bad line stays written");
    checks::undump(&bad);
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
fn replays_crash_regressions() {
    replay(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../devtools/fuzz/regressions"));
}

#[test]
fn replays_the_committed_corpora() {
    let n = replay(&Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/corpus"));
    assert!(n > 0, "no corpus files under fuzz/corpus");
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
#[ignore = "writes fuzz seeds; run before cargo fuzz"]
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
