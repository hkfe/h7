#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Spec 15: "`services/impl` never imports a backend crate; only `backends/`
//! names an agent; nothing but `gateway` speaks to clients". Checked for
//! the host and every crate under server/services/impl.

use std::path::Path;

const FORBIDDEN: &[&str] = &[
    "h7-backend",
    "h7-claude",
    "h7-codex",
    "h7-acp",
    "h7-gateway",
    "h7-wire",
    "h7-history",
    "h7-core",
    "h7-server",
    "h7-lua",
    "h7-api",
];

fn check(manifest: &Path) {
    let doc: toml::Table = std::fs::read_to_string(manifest).unwrap().parse().unwrap();
    for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
        let Some(deps) = doc.get(section).and_then(|d| d.as_table()) else {
            continue;
        };
        for (key, spec) in deps {
            // A renamed dependency (`x = { package = "h7-backend-claude" }`) is judged by its package.
            let name = spec.get("package").and_then(|p| p.as_str()).unwrap_or(key);
            assert!(
                !FORBIDDEN
                    .iter()
                    .any(|f| name == *f || name.starts_with(&format!("{f}-"))),
                "{} depends on {name} ({section})",
                manifest.display()
            );
        }
    }
}

#[test]
fn service_crates_never_import_backends_wire_or_gateway() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    check(&here.join("Cargo.toml"));
    // server/services/impl appears with the first service (Wave 3); from
    // then on every crate in it is checked.
    let Ok(dirs) = std::fs::read_dir(here.join("../impl")) else {
        return;
    };
    for dir in dirs {
        let manifest = dir.unwrap().path().join("Cargo.toml");
        if manifest.exists() {
            check(&manifest);
        }
    }
}
