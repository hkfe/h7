//! Rules about where in the crate's sources certain calls may appear. They
//! keep the sandbox, the threads and the registry discipline in one place each.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

fn sources() -> Vec<(String, String)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    walk(&src, &mut files);
    files
        .into_iter()
        .filter(|p| p.file_name().is_some_and(|n| n != "test_util.rs"))
        .map(|p| {
            let rel = p
                .strip_prefix(&src)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            (rel, std::fs::read_to_string(&p).unwrap())
        })
        .collect()
}

/// The files (relative to `src`) in which any of `needles` appears.
fn files_with(needles: &[&str]) -> Vec<String> {
    let mut found: Vec<String> = sources()
        .into_iter()
        .filter(|(_, text)| needles.iter().any(|n| text.contains(n)))
        .map(|(name, _)| name)
        .collect();
    found.sort();
    found
}

fn only_in(needles: &[&str], allowed: &[&str]) {
    let found = files_with(needles);
    assert!(
        found.iter().all(|f| allowed.contains(&f.as_str())),
        "{needles:?} appears in {found:?}; allowed only in {allowed:?}"
    );
}

#[test]
fn the_scan_sees_the_sources() {
    let names: Vec<String> = sources().into_iter().map(|(n, _)| n).collect();
    for expected in ["sandbox.rs", "thread.rs", "gate.rs", "api/mod.rs"] {
        assert!(
            names.iter().any(|n| n == expected),
            "{expected} in {names:?}"
        );
    }
    assert!(!names.iter().any(|n| n == "test_util.rs"));
}

#[test]
fn no_registry_keys() {
    only_in(&["RegistryKey", "create_registry_value"], &[]);
}

#[test]
fn host_functions_are_made_in_one_place() {
    only_in(
        &["create_function", "create_async_function"],
        &["api/mod.rs"],
    );
}

#[test]
fn the_sandbox_mode_is_set_in_one_place() {
    only_in(&[".set_mode("], &["sandbox.rs"]);
}

#[test]
fn states_are_made_in_one_place() {
    only_in(&["Lua::new(", "Lua::new_with("], &["sandbox.rs"]);
}

#[test]
fn threads_are_spawned_in_two_places() {
    only_in(
        &["std::thread::spawn", "thread::Builder"],
        &["thread.rs", "gate.rs"],
    );
}

#[test]
fn no_closure_holds_a_strong_lua() {
    only_in(&["lua.clone()"], &[]);
}
