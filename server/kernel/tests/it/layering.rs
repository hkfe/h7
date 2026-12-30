//! Spec section 15: `kernel` imports nothing above it.

#![allow(clippy::expect_used)]

use toml::{Table, Value};

/// The h7 crates below the kernel (Foundation), which it may use.
const FOUNDATION: [&str; 1] = ["h7-errors"];

/// Every dependency in `manifest` that is another h7 crate or a path
/// dependency, as `table: name`. The exceptions are the kernel itself as
/// a dev-dependency (`h7-kernel = { path = "." }`), which turns its own
/// `testing` feature on for its tests, and the [`FOUNDATION`] crates.
/// Covers `[dependencies]`, `[dev-dependencies]`, `[build-dependencies]`,
/// their `[target.*]` variants, dotted `[dependencies.foo]` headers and
/// renamed deps (`foo = { package = "h7-bar" }`).
fn h7_dependencies(manifest: &str) -> Vec<String> {
    let manifest: Table = toml::from_str(manifest).expect("Cargo.toml parses");
    fn collect<'a>(prefix: &str, root: &'a Table, tables: &mut Vec<(String, &'a Table)>) {
        for key in ["dependencies", "dev-dependencies", "build-dependencies"] {
            if let Some(Value::Table(deps)) = root.get(key) {
                tables.push((format!("{prefix}{key}"), deps));
            }
        }
    }
    let mut tables: Vec<(String, &Table)> = Vec::new();
    collect("", &manifest, &mut tables);
    if let Some(Value::Table(targets)) = manifest.get("target") {
        for (cfg, target) in targets {
            if let Value::Table(target) = target {
                collect(&format!("target.{cfg}."), target, &mut tables);
            }
        }
    }
    let mut bad = Vec::new();
    for (table, deps) in tables {
        for (name, spec) in deps {
            let package = spec.get("package").and_then(Value::as_str).unwrap_or(name);
            let path = spec.get("path").and_then(Value::as_str);
            let is_self =
                table == "dev-dependencies" && package == "h7-kernel" && path == Some(".");
            if is_self || FOUNDATION.iter().any(|f| *f == package) {
                continue;
            }
            if package.starts_with("h7-") || name.starts_with("h7-") || path.is_some() {
                bad.push(format!("{table}: {name}"));
            }
        }
    }
    bad
}

#[test]
fn kernel_depends_on_no_other_h7_crate() {
    let bad = h7_dependencies(include_str!("../../Cargo.toml"));
    assert!(bad.is_empty(), "h7-kernel must not depend on: {bad:?}");
}

#[test]
fn layering_check_catches_every_dependency_form() {
    let cases = [
        "[dependencies]\nh7-wire.workspace = true\n",
        "[dependencies.h7-wire]\nworkspace = true\n",
        "[dev-dependencies]\nwire = { package = \"h7-wire\", workspace = true }\n",
        "[build-dependencies]\nfoo = { path=\"../foo\" }\n",
        "[target.'cfg(windows)'.dependencies]\nh7-wire = \"0.6\"\n",
        "[dependencies]\nh7-kernel = { path = \".\" }\n",
        "[dev-dependencies]\nh7-kernel = { path = \"../kernel\" }\n",
    ];
    for case in cases {
        assert_eq!(h7_dependencies(case).len(), 1, "missed: {case}");
    }
    assert!(h7_dependencies("[dependencies]\nblake3 = \"1\"\n").is_empty());
    assert!(
        h7_dependencies(
            "[dev-dependencies]\nh7-kernel = { path = \".\", features = [\"testing\"] }\n"
        )
        .is_empty(),
        "the kernel's own testing feature is allowed"
    );
    assert!(
        h7_dependencies("[dependencies]\nh7-errors.workspace = true\n").is_empty(),
        "the Foundation crates are allowed"
    );
}
