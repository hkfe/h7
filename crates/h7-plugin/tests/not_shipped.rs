//! H7 ships no plugins (owner decision, M5). First-party plugins are optional installs whose
//! sources live in `h7-plugins/plugins-source/`. Nothing outside the tests may name the test plugins
//! or embed plugin sources. The embedded Luau files are library code: the prelude, the API glue
//! chunks of the M10 modules and the standard library.

#![allow(clippy::unwrap_used, clippy::expect_used)]

const STD_MODULES: usize = 2;
/// `api/glue.rs`: one glue chunk per module (watch, process, http, input, peers, os, tunnel, text).
const GLUE_MODULES: usize = 8;
/// `types.rs`: one Luau definitions part per module (`types/*.d.luau`), not code.
const TYPE_PARTS: usize = 10;
/// `testkit/mod.rs`: the `t` table of `h7 plugin test`, library code.
const TESTKIT_CHUNKS: usize = 1;

#[test]
fn no_plugin_source_is_embedded_or_installed() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    for crate_dir in [
        "crates/h7/src",
        "crates/h7-server/src",
        "crates/h7-plugin/src",
        "crates/h7-profile/src",
        "crates/h7-protocol/src",
        "crates/h7-client/src",
    ] {
        for file in rust_files(&std::path::Path::new(root).join(crate_dir)) {
            let text = std::fs::read_to_string(&file).unwrap();
            // Backends embed recorded JSON fixtures in tests; only Luau sources matter here.
            let luau = text
                .match_indices("include_str!(")
                .filter(|(at, _)| {
                    text[*at..]
                        .lines()
                        .next()
                        .is_some_and(|line| line.contains(".luau\")"))
                })
                .count();
            // The prelude, the API glue and the standard library are the embedded Luau files, each in
            // its one place; the editor definitions are type declarations only.
            let allowed = (file.ends_with("prelude.rs")
                && text.contains("include_str!(\"prelude.luau\")")
                && luau == 1)
                || (file.ends_with("stdlib.rs") && luau <= STD_MODULES)
                || (file.ends_with("glue.rs") && luau <= GLUE_MODULES)
                || (file.ends_with("types.rs") && luau <= TYPE_PARTS)
                || (file.ends_with("mod.rs")
                    && file.parent().is_some_and(|p| p.ends_with("testkit"))
                    && luau <= TESTKIT_CHUNKS);
            assert!(
                luau == 0 || allowed,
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

#[test]
fn the_standard_library_is_library_code() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src/std");
    let stdlib =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/stdlib.rs")).unwrap();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let source = std::fs::read_to_string(&path).unwrap();
        for call in [
            "h7.on(",
            "h7.command(",
            "h7.tool(",
            "h7.status(",
            "h7.key(",
            "h7.setting(",
        ] {
            assert!(
                !source.contains(call),
                "{}: library code registers nothing",
                path.display()
            );
        }
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        assert!(
            stdlib.contains(&format!("include_str!(\"std/{name}\")")),
            "{name} is not loaded by stdlib.rs"
        );
    }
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

/// The default registry's folder holds index files only, except `plugins-source/`, where
/// first-party plugins keep their sources. Those are optional installs: no crate embeds any of
/// the folder and no code names it, so nothing is installed unless the user asks.
#[test]
fn the_default_registry_folder_holds_no_plugin_code() {
    let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let registry = root.join("h7-plugins");
    let sources = registry.join("plugins-source");
    assert!(registry.join("registry.toml").is_file());
    let mut stack = vec![registry.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if path.starts_with(&sources) {
                // A plugin folder: code, manifest, docs and test data, nothing executable.
                assert!(
                    path.parent() != Some(sources.as_path()),
                    "{}: plugin files go in plugins-source/<name>/",
                    path.display()
                );
                assert!(
                    matches!(ext, "luau" | "toml" | "md" | "txt" | "json"),
                    "{}: not a plugin source file",
                    path.display()
                );
            } else {
                assert!(
                    matches!(ext, "toml" | "md"),
                    "{}: not an index file",
                    path.display()
                );
            }
        }
    }
    for crate_dir in [
        "crates/h7/src",
        "crates/h7-client/src",
        "crates/h7-profile/src",
        "crates/h7-protocol/src",
        "crates/h7-server/src",
        "crates/h7-server/examples",
        "crates/h7-plugin/src",
    ] {
        for file in rust_files(&root.join(crate_dir)) {
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(
                !text.contains("plugins-source"),
                "{}: names the first-party plugin sources",
                file.display()
            );
            for line in text
                .lines()
                .filter(|l| l.contains("include_str!(") || l.contains("include_bytes!("))
            {
                assert!(
                    !line.contains("h7-plugins"),
                    "{}: embeds the registry",
                    file.display()
                );
            }
        }
    }
}
