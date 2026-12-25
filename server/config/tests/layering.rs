#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Decision 9: this crate is an L0 foundation crate. Its Cargo.toml names
//! no other h7 crate and no path dependency, except those in ALLOWED.

const CRATE: &str = "h7-config";
const ALLOWED: &[&str] = &["h7-errors"];

/// Lines of `manifest` that name an h7 crate not in ALLOWED (as a key, a
/// table header or a `package = "..."` value) or a path dependency.
fn violations(manifest: &str) -> Vec<String> {
    let mut bad = Vec::new();
    for line in manifest.lines().map(str::trim) {
        let key = line.split(['=', '.', ' ']).next().unwrap_or("");
        if key == "name" || key == "description" {
            continue;
        }
        let names_other_h7 = line
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .any(|word| word.starts_with("h7-") && !ALLOWED.contains(&word));
        if names_other_h7 || line.contains("path =") || line.contains("path=") {
            bad.push(line.to_string());
        }
    }
    bad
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

#[test]
fn the_check_catches_every_spelling() {
    for line in [
        "h7-kernel.workspace = true",
        "h7-kernel = { workspace = true }",
        "[dependencies.h7-kernel]",
        "kernel = { package = \"h7-kernel\", workspace = true }",
        "foo = { path = \"../foo\" }",
    ] {
        assert_eq!(violations(line), vec![line.to_string()], "{line}");
    }
    for line in [
        "name = \"h7-config\"",
        "h7-errors.workspace = true",
        "[dependencies.h7-errors]",
        "serde.workspace = true",
    ] {
        assert!(violations(line).is_empty(), "{line}");
    }
}
