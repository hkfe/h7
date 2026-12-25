#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Decision 9: this crate is an L0 foundation crate. Its Cargo.toml names
//! no other h7 crate and no path dependency, except those in ALLOWED.

const CRATE: &str = "h7-trace";
const ALLOWED: &[&str] = &["h7-errors", "h7-config"];

/// Every dependency table: `[dependencies]`, `[dev-dependencies]`,
/// `[build-dependencies]` and their `[target.'cfg(..)'.*]` forms.
fn dependency_tables(manifest: &toml::Table) -> Vec<&toml::Table> {
    const KINDS: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];
    let mut tables: Vec<&toml::Table> = KINDS
        .iter()
        .filter_map(|kind| manifest.get(*kind).and_then(toml::Value::as_table))
        .collect();
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        for target in targets.values().filter_map(toml::Value::as_table) {
            tables.extend(
                KINDS
                    .iter()
                    .filter_map(|kind| target.get(*kind).and_then(toml::Value::as_table)),
            );
        }
    }
    tables
}

/// The crate a dependency entry pulls in, and whether it is a path one.
/// `package = "..."` renames count as the crate they name.
fn crate_of<'a>(key: &'a str, value: &'a toml::Value) -> (&'a str, bool) {
    let table = value.as_table();
    let name = table
        .and_then(|t| t.get("package"))
        .and_then(toml::Value::as_str)
        .unwrap_or(key);
    let path = table.is_some_and(|t| t.contains_key("path"));
    (name, path)
}

fn violations(manifest: &str) -> Vec<String> {
    let manifest: toml::Table = toml::from_str(manifest).unwrap();
    let mut out = Vec::new();
    for table in dependency_tables(&manifest) {
        for (key, value) in table {
            let (name, path) = crate_of(key, value);
            if ALLOWED.contains(&name) {
                continue;
            }
            if name.starts_with("h7-") || path {
                out.push(format!("{key} ({name})"));
            }
        }
    }
    out
}

#[test]
fn depends_on_no_other_h7_crate() {
    let manifest =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap();
    let bad = violations(&manifest);
    assert!(
        bad.is_empty(),
        "{CRATE} must stay an L0 crate (plan 11a Decision 9): {bad:?}"
    );
}

// The check sees every way to spell a dependency, not only `h7-x = ...`.
#[test]
fn the_check_sees_renames_tables_and_paths() {
    let manifest = r#"
[package]
name = "h7-trace"

[dependencies]
h7-errors = { path = "../errors" }
k = { workspace = true, package = "h7-kernel" }

[dependencies.h7-wire]
workspace = true

[dev-dependencies]
local = { path = "../local" }

[target.'cfg(unix)'.build-dependencies]
h7-store = "0.6"
"#;
    let mut bad = violations(manifest);
    bad.sort();
    assert_eq!(
        bad,
        [
            "h7-store (h7-store)",
            "h7-wire (h7-wire)",
            "k (h7-kernel)",
            "local (local)"
        ]
    );
}
