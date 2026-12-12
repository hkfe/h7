//! H7 ships no plugins (owner decision, M5). Nothing outside the tests may name the test plugins
//! or embed plugin sources.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[test]
fn no_plugin_source_is_embedded_or_installed() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    for crate_dir in [
        "crates/h7/src",
        "crates/h7-server/src",
        "crates/h7-plugin/src",
        "crates/h7-protocol/src",
        "crates/h7-client/src",
    ] {
        for file in rust_files(&std::path::Path::new(root).join(crate_dir)) {
            let text = std::fs::read_to_string(&file).unwrap();
            // Backends embed their recorded JSON fixtures in tests; only Luau sources matter here.
            // The sandbox's prelude is the one embedded Luau file.
            let luau = text
                .match_indices("include_str!(")
                .filter(|(at, _)| {
                    text[*at..]
                        .lines()
                        .next()
                        .is_some_and(|line| line.contains(".luau\")"))
                })
                .count();
            let allowed =
                file.ends_with("prelude.rs") && text.contains("include_str!(\"prelude.luau\")");
            assert!(
                luau == 0 || (allowed && luau == 1),
                "{}: embeds Luau source",
                file.display()
            );
            for needle in ["tests/plugins", "examples/plugins"] {
                assert!(!text.contains(needle), "{}: names {needle}", file.display());
            }
        }
    }
    assert!(
        !std::path::Path::new(root).join("examples/plugins").exists(),
        "examples/plugins must not exist: H7 ships no plugins"
    );
}

fn rust_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(rust_files(&path));
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
    out
}
