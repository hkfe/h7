//! The generator's file contracts: runs leave no temporary files, the build
//! entry writes services.rs alone, and file modes are kept. The two
//! real-thread stress tests (a reader never sees half a file, many threads
//! generate the same bytes) run nightly; layer 1 keeps the single-thread
//! determinism check in generate.rs.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use h7_services_gen::emit::rust::RustOptions;
use h7_services_gen::generate::{self, Options, Outcome};

fn sample_opts(out: PathBuf, luau: bool) -> Options {
    let schema = common::fixtures().join("sample");
    Options {
        lock: schema.join("fields.lock"),
        schema,
        out,
        write_lock: false,
        check: false,
        rust: RustOptions { luau, codes: false },
        errors_page: None,
    }
}

fn services_rs(luau: bool) -> String {
    let schema = common::fixtures().join("sample");
    let ir = h7_services_gen::build::load_checked(&schema, &schema.join("fields.lock")).unwrap();
    generate::outputs(&ir, &RustOptions { luau, codes: false })
        .unwrap()
        .into_iter()
        .find(|f| f.path == "rust/services.rs")
        .unwrap()
        .contents
}

/// A copy of the sample schema without its lock.
fn schema_copy(dir: &Path) -> PathBuf {
    let schema = dir.join("schema");
    std::fs::create_dir_all(&schema).unwrap();
    for f in ["sample.toml", "other.toml", "shared.toml"] {
        std::fs::copy(common::fixtures().join("sample").join(f), schema.join(f)).unwrap();
    }
    schema
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
#[ignore = "nightly"]
fn a_reader_never_sees_a_half_written_output() {
    let with = services_rs(true);
    let without = services_rs(false);
    assert_ne!(with, without);
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().to_path_buf();
    generate::run(&sample_opts(out.clone(), true)).unwrap();
    let path = out.join("rust/services.rs");
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        let reader = s.spawn(|| {
            let mut reads = 0u32;
            while !done.load(Ordering::Acquire) {
                match std::fs::read_to_string(&path) {
                    Ok(text) => {
                        let text = text.replace("\r\n", "\n");
                        assert!(
                            text == with || text == without,
                            "read a partial services.rs ({} bytes, whole ones are {} and {})",
                            text.len(),
                            with.len(),
                            without.len()
                        );
                        reads += 1;
                    }
                    // Windows can refuse to open a name for the instant a
                    // rename replaces it; that is not a torn read.
                    Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {}
                    Err(e) => panic!("{}: {e}", path.display()),
                }
            }
            reads
        });
        // Each run flips the Luau bridge, so services.rs is rewritten every time.
        for i in 0..20 {
            let r = generate::run(&sample_opts(out.clone(), i % 2 == 1));
            if r.is_err() {
                done.store(true, Ordering::Release);
            }
            assert!(matches!(r, Ok(Outcome::Written(18))), "{r:?}");
        }
        done.store(true, Ordering::Release);
        assert!(reader.join().unwrap() > 0, "the reader never read the file");
    });
    // `--check` also fails on any file the generator does not own, so a
    // temporary file left in an output folder would show here.
    let mut check = sample_opts(out, true);
    check.check = true;
    assert!(matches!(generate::run(&check), Ok(Outcome::Current(18))));
}

#[test]
fn writing_the_lock_and_outputs_leaves_no_temporary_files() {
    let dir = tempfile::tempdir().unwrap();
    let schema = schema_copy(dir.path());
    let before = names(&schema);
    let o = Options {
        lock: schema.join("fields.lock"),
        schema: schema.clone(),
        out: dir.path().join("out"),
        write_lock: true,
        check: false,
        rust: RustOptions {
            luau: true,
            codes: false,
        },
        errors_page: None,
    };
    assert!(matches!(generate::run(&o), Ok(Outcome::Written(18))));
    let mut expected = before;
    expected.push("errors.lock".to_string());
    expected.push("fields.lock".to_string());
    expected.sort();
    assert_eq!(names(&schema), expected);
    assert_eq!(names(dir.path()), ["out", "schema"]);
    let check = Options {
        write_lock: false,
        check: true,
        ..o
    };
    assert!(matches!(generate::run(&check), Ok(Outcome::Current(18))));
}

#[test]
fn the_build_entry_writes_services_rs_whole_and_alone() {
    let out = tempfile::tempdir().unwrap();
    let schema = common::fixtures().join("sample");
    h7_services_gen::build::rust(
        &schema,
        &schema.join("fields.lock"),
        out.path(),
        &RustOptions {
            luau: true,
            codes: false,
        },
    )
    .unwrap();
    assert_eq!(names(out.path()), ["services.rs"]);
    assert_eq!(
        std::fs::read_to_string(out.path().join("services.rs")).unwrap(),
        services_rs(true)
    );
}

#[test]
#[ignore = "nightly"]
fn generating_on_many_threads_at_once_is_deterministic() {
    let expected = services_rs(true);
    let schema = common::fixtures().join("sample");
    let all: Vec<Vec<(String, String)>> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let schema = &schema;
                s.spawn(move || {
                    let ir =
                        h7_services_gen::build::load_checked(schema, &schema.join("fields.lock"))
                            .unwrap();
                    generate::outputs(
                        &ir,
                        &RustOptions {
                            luau: i % 2 == 0,
                            codes: false,
                        },
                    )
                    .unwrap()
                    .into_iter()
                    .map(|f| (f.path, f.contents))
                    .collect()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    for (i, files) in all.iter().enumerate() {
        assert_eq!(files.len(), 18);
        assert_eq!(files, &all[i % 2], "thread {i} generated different output");
    }
    let rust = all[0]
        .iter()
        .find(|(p, _)| p == "rust/services.rs")
        .unwrap();
    assert_eq!(rust.1, expected);
}

#[cfg(unix)]
#[test]
fn new_files_are_world_readable_and_existing_ones_keep_their_mode() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().to_path_buf();
    generate::run(&sample_opts(out.clone(), true)).unwrap();
    let path = out.join("rust/services.rs");
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o644);
    assert_eq!(mode(&out.join("docs/sample.md")), 0o644);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    generate::run(&sample_opts(out.clone(), false)).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), services_rs(false));
    assert_eq!(mode(&path), 0o640);
}
