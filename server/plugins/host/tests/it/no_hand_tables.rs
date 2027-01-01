//! The hand tables that `GRANTS` replaced (contract spec 7.2) stay gone:
//! no source under `server/plugins/host` or `server/services/host` names
//! one, and the hand-kept service table file is not back.

use std::path::{Path, PathBuf};

/// The deleted names. Each is split so this file does not name it.
const GONE: &[[&str; 2]] = &[
    ["NEVER_", "GRANTED"],
    ["FORCED_", "EAGER"],
    ["LOCAL_", "KEYS"],
    ["PLUGIN_", "WRITES"],
    ["MEM", "BERS"],
    ["SIG", "NALS"],
    ["I1_WITH_", "CONSENT"],
];

fn server() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Every `.rs` file under `dir`.
fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Whether `text` has `name` as a whole word.
fn names(text: &str, name: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    text.match_indices(name).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + name.len()..].chars().next();
        !before.is_some_and(word) && !after.is_some_and(word)
    })
}

#[test]
fn no_source_names_a_deleted_hand_table() {
    let mut files = Vec::new();
    for dir in ["plugins/host", "services/host"] {
        sources(&server().join(dir), &mut files);
    }
    assert!(files.len() > 20, "found only {} files", files.len());
    let mut found = Vec::new();
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        for [a, b] in GONE {
            let name = format!("{a}{b}");
            if names(&text, &name) {
                found.push(format!("{}: {name}", file.display()));
            }
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
fn the_hand_kept_service_table_is_gone() {
    let gone = server().join("plugins/host/src/manifest/gen/services.rs");
    assert!(!gone.exists(), "{}", gone.display());
}
