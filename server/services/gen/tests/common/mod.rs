//! Shared test helpers: the sample schema and golden files.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use h7_services_gen::ir::{self, Ir};
use h7_services_gen::load;

/// `server/services/gen/tests/fixtures`.
pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// The sample schema, loaded and lowered (no lock applied).
pub fn sample_ir() -> Ir {
    let files = load::load_dir(&fixtures().join("sample")).unwrap_or_else(|e| panic!("{e}"));
    ir::lower(&files).unwrap_or_else(|d| panic!("{d:?}"))
}

/// Compares `actual` with the file at `tests/<rel>`. With `H7_BLESS=1` it
/// writes the file instead. Line endings are compared as LF.
pub fn golden(rel: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join(rel);
    if std::env::var_os("H7_BLESS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}; run with H7_BLESS=1 to create it", path.display()))
        .replace("\r\n", "\n");
    assert!(
        expected == actual,
        "{rel} differs from its golden file; if the change is right, rerun with H7_BLESS=1 and review the diff\n--- actual ---\n{actual}"
    );
}
