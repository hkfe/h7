//! Seed corpora for the h7-wire fuzz targets (`wire_<check>`), built from
//! valid frames, envelopes and dump lines.
//!
//! Nightly only: the rules these inputs exercise are h7-wire's own tests
//! (`server/wire/tests/fuzz_frame_props.rs` and `fuzz_codec_props.rs` run
//! the same checks under proptest). The nightly fuzz job runs this file
//! with `--ignored` to write `devtools/fuzz/seeds/wire_<check>` before
//! fuzzing.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[allow(dead_code)]
#[path = "../../../server/wire/fuzz/frame.rs"]
mod frame;

#[allow(dead_code)]
#[path = "../../../server/wire/fuzz/codec.rs"]
mod codec_checks;

use std::fs;
use std::io;
use std::path::Path;

use h7_wire::codec;
use h7_wire::frame::write_frame;

fn seed_and_replay(
    name: &str,
    target: fn(&[u8]),
    inputs: impl IntoIterator<Item = impl AsRef<[u8]>>,
) -> io::Result<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fuzz/seeds")
        .join(format!("wire_{name}"));
    fs::create_dir_all(&dir)?;
    // Only count and replay what this run wrote. A local fuzz run can add
    // thousands of other files to the same directory.
    let mut seeds = Vec::new();
    for (i, input) in inputs.into_iter().enumerate() {
        let path = dir.join(format!("seed-{i:04}"));
        fs::write(&path, input)?;
        seeds.push(path);
    }
    assert!(!seeds.is_empty(), "no seeds in {}", dir.display());
    for path in seeds {
        target(&fs::read(path)?);
    }
    Ok(())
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

#[test]
#[ignore = "nightly"]
fn wire_framing() -> io::Result<()> {
    // `frame::codec` and `frame::read` read their input through
    // `arbitrary`: a frame limit, chunk sizes, then the stream.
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
    seed_and_replay("frame_codec", frame::codec, seeds)?;
    seed_and_replay("frame_read", frame::read, seeds)
}

#[test]
#[ignore = "nightly"]
fn wire_codec_and_dump() -> io::Result<()> {
    let mut encoded = Vec::new();
    let mut choices = Vec::new();
    let mut dumps = Vec::new();
    let mut undumps = Vec::new();
    for i in 0..48u64 {
        let c = seed_bytes(i, 32 + (i as usize * 7) % 200);
        let env = codec_checks::small_envelope(&mut codec_checks::Src::new(&c));
        encoded.push(codec::encode(&env).to_vec());
        let mut frames = Vec::new();
        for k in 0..(i % 4) {
            let e = codec_checks::small_envelope(&mut codec_checks::Src::new(&seed_bytes(
                i * 31 + k,
                96,
            )));
            write_frame(&mut frames, &codec::encode(&e)).unwrap();
        }
        dumps.push([c.clone(), frames].concat());
        let text = format!(
            "{}{}\r\n\n  {}\n",
            if i.is_multiple_of(2) { "\u{feff}" } else { "" },
            env.to_canonical_json(),
            env.to_canonical_json()
        );
        undumps.push(text.into_bytes());
        undumps.push(c.clone());
        choices.push(c);
    }
    seed_and_replay("codec", codec_checks::codec_raw, &encoded)?;
    seed_and_replay("codec_struct", codec_checks::codec_struct, &choices)?;
    seed_and_replay("dump", codec_checks::dump, &dumps)?;
    seed_and_replay("undump", codec_checks::undump, &undumps)
}
