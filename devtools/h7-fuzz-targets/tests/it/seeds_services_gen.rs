//! Seed corpora for the h7-services-gen fuzz targets (`services_gen_*`),
//! built from the generator's sample schema and its `fields.lock`.
//!
//! Nightly only: the rules these inputs exercise are h7-services-gen's
//! own layer-1 tests (`server/services/gen/tests/gen_props.rs` runs the
//! same checks under proptest). The nightly fuzz job runs this file with
//! `--ignored` to write `devtools/fuzz/seeds/services_gen_<name>` before
//! fuzzing, so the schema target starts from TOML that parses.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[allow(dead_code)]
#[path = "../../../../server/services/gen/fuzz/checks.rs"]
mod checks;

use std::fs;
use std::io;
use std::path::Path;

fn seed_and_replay(
    name: &str,
    target: fn(&[u8]),
    inputs: impl IntoIterator<Item = impl AsRef<[u8]>>,
) -> io::Result<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fuzz/seeds")
        .join(format!("services_gen_{name}"));
    fs::create_dir_all(&dir)?;
    // Only count and replay what this run wrote. A local fuzz run can add
    // thousands of other files to the same directory.
    let mut seeds = Vec::new();
    for (i, input) in inputs.into_iter().enumerate() {
        let path = dir.join(format!("seed-{i}"));
        fs::write(&path, input)?;
        seeds.push(path);
    }
    assert!(!seeds.is_empty(), "no seeds in {}", dir.display());
    for path in seeds {
        target(&fs::read(path)?);
    }
    Ok(())
}

#[test]
#[ignore = "nightly"]
fn schema_seeds() -> io::Result<()> {
    // Each sample file parses on its own, so fuzzing starts past the TOML.
    seed_and_replay(
        "schema",
        checks::schema_text,
        [checks::SAMPLE, checks::OTHER, checks::SHARED],
    )
}

#[test]
#[ignore = "nightly"]
fn lock_seeds() -> io::Result<()> {
    seed_and_replay("lock", checks::lock_text, [checks::SAMPLE_LOCK])
}

#[test]
#[ignore = "nightly"]
fn grammar_seeds() -> io::Result<()> {
    seed_and_replay(
        "grammar",
        checks::grammar,
        [
            "string",
            "u64?",
            "list<Item>",
            "map<string, other.Blob>?",
            "list<list<bytes>>",
            "5/s",
            "100/m",
            "no item {id}",
            "{a} and {b_c}",
        ],
    )
}
