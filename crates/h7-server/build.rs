//! Embeds the default plugins: every `plugin-registry/<name>/` whose
//! `plugin.toml` says `default = true`, with all its files. `src/seed.rs`
//! seeds them from `$OUT_DIR/defaults.rs`, so the manifests are the one
//! list of defaults.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let registry = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("plugin-registry");
    println!("cargo:rerun-if-changed={}", registry.display());

    let mut code = String::from("pub const DEFAULTS: &[Default] = &[\n");
    for dir in sorted(&registry).into_iter().filter(|p| p.is_dir()) {
        let manifest_path = dir.join("plugin.toml");
        let Ok(text) = fs::read_to_string(&manifest_path) else {
            continue;
        };
        let manifest: toml::Table =
            toml::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", manifest_path.display()));
        if manifest.get("default").and_then(|v| v.as_bool()) != Some(true) {
            continue;
        }
        let text_of = |key: &str| {
            manifest
                .get(key)
                .and_then(|v| v.as_str())
                .unwrap_or_else(|| panic!("{}: no {key}", manifest_path.display()))
                .to_string()
        };
        let requires: Vec<String> = manifest
            .get("requires")
            .and_then(|v| v.as_array())
            .map(|list| {
                list.iter()
                    .filter_map(|v| v.as_str())
                    .map(|s| format!("{s:?}"))
                    .collect()
            })
            .unwrap_or_default();
        let mut files = Vec::new();
        collect(&dir, "", &mut files);
        files.sort();
        let _ = writeln!(
            code,
            "    Default {{\n        name: {:?},\n        version: {:?},\n        requires: &[{}],\n        files: &[",
            text_of("name"),
            text_of("version"),
            requires.join(", "),
        );
        for (rel, path) in files {
            let _ = writeln!(
                code,
                "            ({rel:?}, include_bytes!({:?})),",
                path.display().to_string()
            );
        }
        code.push_str("        ],\n    },\n");
    }
    code.push_str("];\n");

    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_else(|e| panic!("OUT_DIR: {e}")));
    fs::write(out.join("defaults.rs"), code).unwrap_or_else(|e| panic!("defaults.rs: {e}"));
}

fn sorted(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    paths.sort();
    paths
}

/// Every file under `dir`, by its `/`-separated path relative to it.
fn collect(dir: &Path, prefix: &str, files: &mut Vec<(String, PathBuf)>) {
    for path in sorted(dir) {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let rel = format!("{prefix}{name}");
        if path.is_dir() {
            collect(&path, &format!("{rel}/"), files);
        } else if path.is_file() {
            files.push((rel, path));
        }
    }
}
