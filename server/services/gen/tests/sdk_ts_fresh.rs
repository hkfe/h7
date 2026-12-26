//! The committed TS SDK sources (sdk/ts/src/gen/*.ts) must be what the
//! generator writes for today's schema (spec 2.3: one schema generates the
//! TS SDK). H7_BLESS=1 rewrites them; then run sdk/ts/scripts/gen.sh on the
//! devbox for the pb/ half.
//!
//! Without cargo at hand: when the lock or the TS is stale and
//! `H7_ARTIFACTS` is set (GitHub ci sets it and uploads it from a failed
//! run as `evidence-rust-<os>`), the test first writes every fresh output
//! there, under `services-gen/`: the generator's whole tree (`ts/`,
//! `proto/`, ...) and, when the lock is stale, the fresh `fields.lock`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use h7_services_gen::emit::rust::RustOptions;
use h7_services_gen::emit::ts;
use h7_services_gen::ir::Ir;
use h7_services_gen::lock::{self, Lock};
use h7_services_gen::{build, generate};

#[test]
fn sdk_ts_gen_is_fresh() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let schema = root.join("server/services/schema");
    let lock_path = schema.join("fields.lock");
    let artifacts = std::env::var_os("H7_ARTIFACTS")
        .filter(|d| !d.is_empty())
        .map(|d| PathBuf::from(d).join("services-gen"));
    // A stale lock fails in load_checked below; leave the fresh outputs
    // behind first.
    if let Some(dir) = &artifacts
        && let Ok(mut ir) = build::load_valid(&schema)
        && let Ok(old) = lock::read(&lock_path)
        && let Ok(new) = lock::check(&ir, &old)
        && new != old
    {
        lock::apply(&mut ir, &new);
        write_artifacts(dir, &ir, Some(&new));
    }
    // Load, lower, validate and the fields.lock check, as the CLI and
    // build.rs do: a stale lock fails here too.
    let ir = build::load_checked(&schema, &lock_path).unwrap_or_else(|e| panic!("{e}"));
    let gen_dir = root.join("sdk/ts/src/gen");
    let bless = std::env::var_os("H7_BLESS").is_some();
    let mut want = BTreeSet::new();
    let mut stale = Vec::new();
    for f in ts::emit(&ir) {
        let name = f.path.strip_prefix("ts/").unwrap().to_string();
        let path = gen_dir.join(&name);
        if bless {
            std::fs::create_dir_all(&gen_dir).unwrap();
            std::fs::write(&path, &f.contents).unwrap();
        } else {
            let have = std::fs::read_to_string(&path)
                .unwrap_or_default()
                .replace("\r\n", "\n");
            if have != f.contents {
                stale.push(name.clone());
            }
        }
        want.insert(name);
    }
    let extra: Vec<String> = std::fs::read_dir(&gen_dir)
        .unwrap_or_else(|e| panic!("{}: {e}", gen_dir.display()))
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".ts") && !want.contains(n))
        .collect();
    if bless {
        for n in &extra {
            std::fs::remove_file(gen_dir.join(n)).unwrap();
        }
        return;
    }
    if let Some(dir) = &artifacts
        && !(stale.is_empty() && extra.is_empty())
    {
        write_artifacts(dir, &ir, None);
    }
    assert!(
        stale.is_empty() && extra.is_empty(),
        "sdk/ts/src/gen is stale (changed: {stale:?}, no longer generated: {extra:?}): run `bash sdk/ts/scripts/gen.sh` on the devbox (or `H7_BLESS=1 cargo test -p h7-services-gen --test sdk_ts_fresh` for the .ts half) and commit sdk/ts/src/gen"
    );
}

/// Every generated file under `dir`, plus the fresh `fields.lock` when given.
fn write_artifacts(dir: &Path, ir: &Ir, lock: Option<&Lock>) {
    for f in generate::outputs(ir, &RustOptions { luau: true }).unwrap() {
        let path = dir.join(&f.path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &f.contents).unwrap();
    }
    if let Some(lock) = lock {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("fields.lock"), lock::render(lock).unwrap()).unwrap();
    }
    eprintln!("fresh generator output written to {}", dir.display());
}
