//! Embeds the default plugins: every `plugins/<name>/` that
//! `plugins/registry.toml` marks `default = true`, with all its files.
//! `src/seed.rs` seeds them from `$OUT_DIR/defaults.rs`, so registry.toml
//! is the one list of defaults (`devtools/registry/build_index.py check`
//! keeps each manifest's own `default` key in step with it).
//!
//! Also lists, as `OFFICIAL_V1`, the Official plugins of `plugins/` that
//! are still plugin API v1 code (no schema 3 manifest with `src/init.luau`):
//! the v1 runtime still loads those until their ports land (see
//! `crate::plugins::v1_allowed`).
//!
//! Also sets `H7_REGISTRY_REF`: the branch this binary is built from,
//! where the plugin installer looks for the registry by default
//! (`H7_BUILD_REF` overrides it: release builds set it to their tag;
//! `master`, which has the registry since v0.2.0, when there is no branch).

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where the registry is when nothing says otherwise.
const FALLBACK_REF: &str = "master";

fn main() {
    println!("cargo:rustc-env=H7_REGISTRY_REF={}", build_ref());
    let plugins = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("plugins");
    println!("cargo:rerun-if-changed={}", plugins.display());
    let defaults = registry_defaults(&plugins.join("registry.toml"));

    let mut code = String::from("pub const DEFAULTS: &[Default] = &[\n");
    for dir in sorted(&plugins).into_iter().filter(|p| p.is_dir()) {
        let name = dir.file_name().map(|n| n.to_string_lossy().into_owned());
        if !name.is_some_and(|n| defaults.contains(&n)) {
            continue;
        }
        let manifest_path = dir.join("plugin.toml");
        let text = fs::read_to_string(&manifest_path)
            .unwrap_or_else(|e| panic!("{}: {e}", manifest_path.display()));
        let manifest: toml::Table =
            toml::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", manifest_path.display()));
        let text_of = |key: &str| {
            manifest
                .get(key)
                .and_then(|v| v.as_str())
                .unwrap_or_else(|| panic!("{}: no {key}", manifest_path.display()))
                .to_string()
        };
        // Schema 1 lists them in `requires`; schema 2 names them in
        // `[dependencies]` (with a version range each).
        let mut requires: Vec<String> = manifest
            .get("requires")
            .and_then(|v| v.as_array())
            .map(|list| {
                list.iter()
                    .filter_map(|v| v.as_str())
                    .map(|s| format!("{s:?}"))
                    .collect()
            })
            .unwrap_or_default();
        // An optional one (`{ optional = true }`) is not required.
        if let Some(deps) = manifest.get("dependencies").and_then(|v| v.as_table()) {
            let optional =
                |v: &toml::Value| v.get("optional").and_then(|o| o.as_bool()) == Some(true);
            requires.extend(
                deps.iter()
                    .filter(|(_, v)| !optional(v))
                    .map(|(k, _)| format!("{k:?}")),
            );
        }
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

    let _ = writeln!(code, "\npub const OFFICIAL_V1: &[&str] = &[");
    for name in registry_official(&plugins.join("registry.toml")) {
        let dir = plugins.join(&name);
        if dir.is_dir() && !is_v2(&dir) {
            let _ = writeln!(code, "    {name:?},");
        }
    }
    code.push_str("];\n");

    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_else(|e| panic!("OUT_DIR: {e}")));
    fs::write(out.join("defaults.rs"), code).unwrap_or_else(|e| panic!("defaults.rs: {e}"));
}

/// The plugins `registry.toml` marks `default = true`.
fn registry_defaults(path: &Path) -> Vec<String> {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let table: toml::Table =
        toml::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let plugins = table
        .get("plugins")
        .and_then(|v| v.as_table())
        .unwrap_or_else(|| panic!("{}: no [plugins] table", path.display()));
    plugins
        .iter()
        .filter(|(_, entry)| entry.get("default").and_then(|v| v.as_bool()) == Some(true))
        .map(|(name, _)| name.clone())
        .collect()
}

/// The plugins `registry.toml` marks `tier = "official"`, by name.
fn registry_official(path: &Path) -> Vec<String> {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let table: toml::Table =
        toml::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let plugins = table
        .get("plugins")
        .and_then(|v| v.as_table())
        .unwrap_or_else(|| panic!("{}: no [plugins] table", path.display()));
    plugins
        .iter()
        .filter(|(_, entry)| entry.get("tier").and_then(|v| v.as_str()) == Some("official"))
        .map(|(name, _)| name.clone())
        .collect()
}

/// A plugin folder in plugin API v2's layout: a schema 3 (or later)
/// `plugin.toml` and `src/init.luau`.
fn is_v2(dir: &Path) -> bool {
    let schema = fs::read_to_string(dir.join("plugin.toml"))
        .ok()
        .and_then(|text| toml::from_str::<toml::Table>(&text).ok())
        .and_then(|t| t.get("schema").and_then(|v| v.as_integer()));
    schema.is_some_and(|n| n >= 3) && dir.join("src").join("init.luau").is_file()
}

fn sorted(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    paths.sort();
    paths
}

/// The branch being built: `H7_BUILD_REF`, else git's current branch,
/// else the branch CI builds (`GITHUB_HEAD_REF`, `GITHUB_REF_NAME`), else
/// [`FALLBACK_REF`].
fn build_ref() -> String {
    for var in ["H7_BUILD_REF", "GITHUB_HEAD_REF", "GITHUB_REF_NAME"] {
        println!("cargo:rerun-if-env-changed={var}");
    }
    let dir = env!("CARGO_MANIFEST_DIR");
    let git = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
    };
    // A checkout or commit changes HEAD: build again.
    if let Some(head) = git(&["rev-parse", "--path-format=absolute", "--git-path", "HEAD"]) {
        println!("cargo:rerun-if-changed={head}");
    }
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    let branch = git(&["rev-parse", "--abbrev-ref", "HEAD"]).filter(|b| b != "HEAD");
    let chosen = var("H7_BUILD_REF")
        .or(branch)
        .or_else(|| var("GITHUB_HEAD_REF"))
        .or_else(|| var("GITHUB_REF_NAME"))
        .unwrap_or_else(|| FALLBACK_REF.to_string());
    let chosen = chosen.trim();
    // A ref is one plain token; anything odd falls back.
    let plain = chosen
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c));
    if plain && !chosen.is_empty() {
        chosen.to_string()
    } else {
        FALLBACK_REF.to_string()
    }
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
