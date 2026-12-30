//! For `build.rs`: generate `services.rs` into `OUT_DIR`. Exactly one crate
//! does this, `h7-services-api` (Task 15); every other crate depends on it,
//! because each generated copy has its own incompatible `pb`, `rt` and
//! `registry` types. The test-only sample crate is the one other caller.
//!
//! ```ignore
//! // build.rs
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let schema = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../schema");
//!     let out = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
//!     let opts = h7_services_gen::emit::rust::RustOptions { luau: std::env::var_os("CARGO_FEATURE_LUAU").is_some(), codes: true };
//!     h7_services_gen::build::rust(&schema, &schema.join("fields.lock"), &out, &opts)?;
//!     Ok(())
//! }
//! // src/lib.rs
//! include!(concat!(env!("OUT_DIR"), "/services.rs"));
//! ```
//!
//! The crate needs `prost`, `futures-core`, `thiserror` and `miette` with
//! its `derive` feature, and `mlua` when `luau` is on. A build never writes
//! `fields.lock` or `errors.lock`: it fails when either is out of date, and
//! the CLI's `--write-lock` updates them. A schema without an `errors.lock`
//! is not checked against one; its first `--write-lock` grandfathers every
//! code.

use std::path::Path;

use crate::emit::rust::{self, RustOptions};
use crate::error::GenError;
use crate::ir::{self, Ir};
use crate::{errlock, load, lock, validate};

pub fn load_valid(schema_dir: &Path) -> Result<Ir, GenError> {
    let files = load::load_dir(schema_dir)?;
    let ir = ir::lower(&files).map_err(GenError::Schema)?;
    let problems = validate::validate(&ir);
    if !problems.is_empty() {
        return Err(GenError::Schema(problems));
    }
    Ok(ir)
}

pub fn load_checked(schema_dir: &Path, lock_path: &Path) -> Result<Ir, GenError> {
    let mut ir = load_valid(schema_dir)?;
    let old = lock::read(lock_path)?;
    let new = lock::check(&ir, &old).map_err(GenError::Schema)?;
    if new != old {
        return Err(GenError::Lock(format!(
            "{} is out of date: run `cargo run -p h7-services-gen -- --schema {} --lock {} --out <dir> --write-lock` and commit it with the schema",
            lock_path.display(),
            schema_dir.display(),
            lock_path.display()
        )));
    }
    lock::apply(&mut ir, &new);
    let errors_path = errlock::beside(lock_path);
    if let Some(old) = errlock::read(&errors_path)? {
        let new = errlock::check(&ir, &old, &errlock::release()).map_err(GenError::Schema)?;
        if new != old {
            return Err(GenError::Lock(format!(
                "{} is out of date: run `cargo run -p h7-services-gen -- --schema {} --lock {} --out <dir> --write-lock` and commit it with the schema",
                errors_path.display(),
                schema_dir.display(),
                lock_path.display()
            )));
        }
        errlock::apply(&mut ir, &new);
    }
    Ok(ir)
}

pub fn rust(
    schema_dir: &Path,
    lock_path: &Path,
    out_dir: &Path,
    opts: &RustOptions,
) -> Result<(), GenError> {
    println!("cargo:rerun-if-changed={}", schema_dir.display());
    println!("cargo:rerun-if-changed={}", lock_path.display());
    // A path that does not exist would rerun every build. The real lock
    // sits in `schema_dir`, which the first line already watches.
    let errors_path = errlock::beside(lock_path);
    if errors_path.exists() {
        println!("cargo:rerun-if-changed={}", errors_path.display());
    }
    let ir = load_checked(schema_dir, lock_path)?;
    let src = rust::emit(&ir, opts)?;
    crate::generate::write(&out_dir.join("services.rs"), &src)
}
