#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::path::Path;

use h7_services_gen::{errlock, ir, load, lock, validate};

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
        3,
        "the README has one service example, one shared-errors example and one area file"
    );
    // The area file is read as the loader names it.
    let names = ["readme-0.toml", "readme-1.toml", "errors/wire.toml"];
    let files: Vec<_> = blocks
        .iter()
        .zip(names)
        .map(|(b, name)| load::parse_str(name, b).unwrap())
        .collect();
    let ir = ir::lower(&files).unwrap();
    let notes = ir.service("notes").unwrap();
    assert_eq!(notes.calls.len(), 2);
    assert!(ir.error("h7/conflict").is_some());
    assert!(ir.error("h7/note_too_long").unwrap().class.is_some());
    assert_eq!(
        ir.code("h7/wire_busy").unwrap().area.as_deref(),
        Some("wire")
    );
    assert_eq!(validate::validate(&ir), vec![]);
}

#[test]
fn the_real_schema_validates_and_its_lock_is_current() {
    let dir = schema_dir();
    let ir = ir::lower(&load::load_dir(&dir).unwrap()).unwrap();
    assert_eq!(validate::validate(&ir), vec![]);
    let lock = lock::read(&dir.join("fields.lock")).unwrap();
    assert_eq!(
        lock::check(&ir, &lock).unwrap(),
        lock,
        "fields.lock is stale: rerun h7-services-gen with --write-lock"
    );
    // The schema has no errors.lock until its codes carry their class keys.
    if let Some(codes) = errlock::read(&dir.join(errlock::FILE)).unwrap() {
        assert_eq!(
            errlock::check(&ir, &codes, &errlock::release()).unwrap(),
            codes,
            "errors.lock is stale: rerun h7-services-gen with --write-lock"
        );
    }
}
