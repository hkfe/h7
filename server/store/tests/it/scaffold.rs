#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_store::StoreConfig;

/// The on-disk layout under H7_HOME (spec 6): logs, index and search under
/// `store/`, blobs beside it.
#[test]
fn config_layout_puts_each_part_in_its_place() {
    let c = StoreConfig::new("/h");
    let h = Path::new("/h");
    assert_eq!(c.store_dir(), h.join("store"));
    assert_eq!(c.logs_dir(), h.join("store").join("logs"));
    assert_eq!(c.index_path(), h.join("store").join("index.redb"));
    assert_eq!(c.search_dir(), h.join("store").join("search"));
    assert_eq!(c.blobs_dir(), h.join("blobs"));
}

/// Every `h7-*` crate a manifest depends on, in any spelling: `h7-x = ...`,
/// `[dependencies.h7-x]` tables, and renames via `package = "h7-x"`.
fn h7_deps(toml: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in toml.lines().map(str::trim) {
        if line.starts_with("h7-") {
            if let Some(name) = line.split([' ', '=']).next() {
                out.push(name.to_string());
            }
        } else if line.starts_with('[') {
            let header = line.trim_matches(['[', ']']);
            if let Some(name) = header.split('.').find(|s| s.starts_with("h7-")) {
                out.push(name.to_string());
            }
        }
        if let Some(rest) = line.split("package").nth(1) {
            let rest = rest.trim_start_matches([' ', '=']).trim_start_matches('"');
            if rest.starts_with("h7-") {
                let name = rest.split('"').next().unwrap_or(rest);
                out.push(name.to_string());
            }
        }
    }
    out
}

#[test]
fn h7_deps_sees_tables_and_renames() {
    let toml = "[package]\nname = \"x\"\n[dependencies]\nh7-kernel = { path = \"k\" }\n\
        core = { package = \"h7-core\", path = \"c\" }\n\
        [dependencies.h7-history]\npath = \"h\"\n\
        [target.'cfg(unix)'.dependencies.h7-lua]\npath = \"l\"\n";
    assert_eq!(
        h7_deps(toml),
        ["h7-kernel", "h7-core", "h7-history", "h7-lua"]
    );
}

#[test]
fn store_depends_on_no_h7_crate_but_the_kernel() {
    let toml = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap();
    // The self dev-dependency that turns on `testing` is not a layering
    // edge, and the kernel shows up twice: a dependency, and a
    // dev-dependency for its `testing` fakes. `h7-errors` sits below the
    // kernel (a Foundation crate), so any crate may use it.
    let mut deps: Vec<String> = h7_deps(&toml)
        .into_iter()
        .filter(|d| d != env!("CARGO_PKG_NAME"))
        .collect();
    deps.dedup();
    assert_eq!(deps, ["h7-errors", "h7-kernel"]);
}
