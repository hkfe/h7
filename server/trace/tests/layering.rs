#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Decision 9: this crate is an L0 foundation crate. Its Cargo.toml names
//! no other h7 crate and no path dependency, except those in ALLOWED.

const CRATE: &str = "h7-trace";
const ALLOWED: &[&str] = &["h7-errors", "h7-config"];

#[test]
fn depends_on_no_other_h7_crate() {
    let manifest =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap();
    for line in manifest.lines().map(str::trim) {
        let key = line.split(['=', '.', ' ']).next().unwrap_or("");
        if key == "name" || ALLOWED.contains(&key) {
            continue;
        }
        assert!(
            !key.starts_with("h7-") && !line.contains("path ="),
            "{CRATE} must stay an L0 crate (plan 11a Decision 9): {line}"
        );
    }
}
