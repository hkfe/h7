#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::Path;

use h7_services_gen::{ir, load, validate};

fn schema_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../schema")
}

#[test]
fn the_json_schema_is_current() {
    let schema = schemars::schema_for!(h7_services_gen::model::SchemaFile);
    let value = sorted(serde_json::to_value(&schema).unwrap());
    let text = serde_json::to_string_pretty(&value).unwrap() + "\n";
    common::golden("../../schema/schema.json", &text);
}

/// `value` with every object's keys sorted. A build that has serde_json's
/// `preserve_order` (the `anthropic` crate turns it on) keeps insertion
/// order otherwise, so the golden file would depend on the build.
fn sorted(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut entries: Vec<_> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            serde_json::Value::Object(entries.into_iter().map(|(k, v)| (k, sorted(v))).collect())
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(sorted).collect())
        }
        other => other,
    }
}

#[test]
fn the_readme_examples_parse_lower_and_validate() {
    let readme = std::fs::read_to_string(schema_dir().join("README.md"))
        .unwrap()
        .replace("\r\n", "\n");
    let blocks: Vec<&str> = readme
        .split("```toml\n")
        .skip(1)
        .map(|b| b.split("\n```").next().unwrap())
        .collect();
    assert_eq!(
        blocks.len(),
        2,
        "the README has one service example and one shared-errors example"
    );
    let files: Vec<_> = blocks
        .iter()
        .enumerate()
        .map(|(i, b)| load::parse_str(&format!("readme-{i}.toml"), b).unwrap())
        .collect();
    let ir = ir::lower(&files).unwrap();
    let notes = ir.service("notes").unwrap();
    assert_eq!(notes.calls.len(), 2);
    assert!(ir.error("h7/conflict").is_some());
    assert_eq!(validate::validate(&ir), vec![]);
}

/// The committed lock parses and matches the committed schema: no drift, so
/// `--write-lock` would leave it unchanged.
#[test]
fn the_real_lock_matches_the_real_schema() {
    let path = schema_dir().join("fields.lock");
    let ir = h7_services_gen::build::load_valid(&schema_dir()).unwrap();
    let old = h7_services_gen::lock::read(&path).unwrap();
    let new = h7_services_gen::lock::check(&ir, &old).unwrap();
    assert!(new == old, "fields.lock is out of date: rerun --write-lock");
    h7_services_gen::build::load_checked(&schema_dir(), &path).unwrap();
}
