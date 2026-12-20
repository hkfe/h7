//! A new field in the line parser needs a path in the drift check.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;

const PARSER: &str = include_str!("../src/parse.rs");
const READS: &str = include_str!("../../../devtools/drift/reads.toml");

#[test]
fn parser_fields_have_paths_in_reads() {
    // Just the quoted array entries, skipping comments and line keys.
    let segments: BTreeSet<_> = READS
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .map(|line| line.split_once(" = ").map_or(line, |(_, paths)| paths))
        .flat_map(|line| line.split('"').skip(1).step_by(2))
        .flat_map(|path| path.split('.'))
        .map(|part| part.trim_end_matches("[]"))
        .collect();

    let mut missing = BTreeSet::new();
    for (start, end) in [("[\"", "]"), (".get(\"", ")")] {
        for rest in PARSER.split(start).skip(1) {
            if let Some((name, tail)) = rest.split_once('"')
                && tail.starts_with(end)
                && !segments.contains(name)
            {
                missing.insert(name);
            }
        }
    }
    assert!(missing.is_empty(), "missing from reads.toml: {missing:?}");
}
