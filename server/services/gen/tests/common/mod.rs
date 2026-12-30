//! Shared test helpers: the sample schema, small inline schemas and the
//! drift check for committed product artifacts.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use h7_services_gen::emit::rust::RustOptions;
use h7_services_gen::generate::{self, Options, Outcome};
use h7_services_gen::ir::{self, Ir};
use h7_services_gen::{load, validate};

/// `server/services/gen/tests/fixtures`.
pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// The sample schema, loaded and lowered (no lock applied).
pub fn sample_ir() -> Ir {
    let files = load::load_dir(&fixtures().join("sample")).unwrap_or_else(|e| panic!("{e}"));
    ir::lower(&files).unwrap_or_else(|d| panic!("{d:?}"))
}

/// The `[service]` table of a one-line-doc service at version 1.0.0.
pub fn service_head(name: &str, key: &str) -> String {
    format!(
        "[service]\nname = \"{name}\"\nkey = \"{key}\"\nversion = \"1.0.0\"\ndoc = \"{name}.\"\n"
    )
}

/// Parses, lowers and validates `(file name, text)` pairs. A valid schema is
/// what every emitter gets, so a test schema must pass validation too.
pub fn valid_ir<N: AsRef<str>>(files: &[(N, String)]) -> Ir {
    let parsed: Vec<_> = files
        .iter()
        .map(|(n, t)| load::parse_str(n.as_ref(), t).unwrap())
        .collect();
    let ir = ir::lower(&parsed).unwrap_or_else(|d| panic!("{d:?}"));
    assert_eq!(validate::validate(&ir), vec![]);
    ir
}

/// Generates every output of the sample schema (with its lock and the Luau
/// bridge) under `out`, as `h7-services-gen --out <out>` does.
pub fn generate_sample(out: &Path) {
    let schema = fixtures().join("sample");
    let opts = Options {
        lock: schema.join("fields.lock"),
        schema,
        out: out.to_path_buf(),
        write_lock: false,
        check: false,
        rust: RustOptions {
            luau: true,
            codes: false,
        },
        errors_page: None,
    };
    assert!(matches!(generate::run(&opts), Ok(Outcome::Written(18))));
}

/// Drift check for a committed product artifact (the format's JSON Schema,
/// the sample lock): compares `actual` with the file at `tests/<rel>`. Only
/// for files the product ships or reads, never for snapshots of test
/// expectations. With `H7_BLESS=1` it writes the file instead. Line endings
/// are compared as LF.
pub fn golden(rel: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join(rel);
    // test-rules: allow(snapshot): drift check of files the product ships: schema.json, fixture fields.lock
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
        "{rel} differs from the committed file; if the change is right, rerun with H7_BLESS=1 and review the diff\n--- actual ---\n{actual}"
    );
}
