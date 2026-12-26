#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::{Path, PathBuf};

use h7_services_gen::GenError;
use h7_services_gen::emit::rust::RustOptions;
use h7_services_gen::generate::{self, Options, Outcome, parse_args};

fn sample_opts(out: PathBuf, check: bool) -> Options {
    let schema = common::fixtures().join("sample");
    Options {
        lock: schema.join("fields.lock"),
        schema,
        out,
        write_lock: false,
        check,
        rust: RustOptions { luau: true },
    }
}

#[test]
fn every_output_matches_golden() {
    let schema = common::fixtures().join("sample");
    let ir = h7_services_gen::build::load_checked(&schema, &schema.join("fields.lock")).unwrap();
    for f in generate::outputs(&ir, &RustOptions { luau: true }).unwrap() {
        common::golden(&format!("golden/{}", f.path), &f.contents);
    }
}

#[test]
fn check_mode_passes_on_the_golden_tree() {
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    match generate::run(&sample_opts(golden, true)) {
        Ok(Outcome::Current(n)) => assert_eq!(n, 17),
        other => panic!("{other:?}"),
    }
}

#[test]
fn check_mode_names_stale_missing_and_extra_files() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        generate::run(&sample_opts(dir.path().to_path_buf(), false)),
        Ok(Outcome::Written(_))
    ));
    std::fs::write(dir.path().join("docs/sample.md"), "old").unwrap();
    std::fs::remove_file(dir.path().join("ts/index.ts")).unwrap();
    std::fs::write(dir.path().join("luau/Gone.d.luau"), "").unwrap();
    let err = generate::run(&sample_opts(dir.path().to_path_buf(), true)).unwrap_err();
    let GenError::Stale(list) = err else {
        panic!("{err}")
    };
    assert!(
        list.contains(&"docs/sample.md differs".to_string()),
        "{list:?}"
    );
    assert!(
        list.contains(&"ts/index.ts is missing".to_string()),
        "{list:?}"
    );
    assert!(
        list.contains(&"luau/Gone.d.luau is not generated any more".to_string()),
        "{list:?}"
    );
}

#[test]
fn an_out_of_date_lock_fails_unless_written() {
    let dir = tempfile::tempdir().unwrap();
    let schema = dir.path().join("schema");
    std::fs::create_dir_all(&schema).unwrap();
    for f in ["sample.toml", "other.toml", "shared.toml"] {
        std::fs::copy(common::fixtures().join("sample").join(f), schema.join(f)).unwrap();
    }
    let lock = schema.join("fields.lock");
    let mut o = Options {
        schema: schema.clone(),
        lock: lock.clone(),
        out: dir.path().join("out"),
        write_lock: false,
        check: false,
        rust: RustOptions { luau: false },
    };
    assert!(matches!(generate::run(&o), Err(GenError::Lock(_))));
    assert!(!o.out.exists(), "a failing run must write nothing");
    o.write_lock = true;
    assert!(matches!(generate::run(&o), Ok(Outcome::Written(_))));
    let expected = std::fs::read_to_string(common::fixtures().join("sample/fields.lock"))
        .unwrap()
        .replace("\r\n", "\n");
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), expected);
}

#[test]
fn invalid_schemas_list_every_problem() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("bad.toml"),
        "[service]\nname = \"bad\"\nkey = \"Bad\"\nversion = \"x\"\ndoc = \"\"\n",
    )
    .unwrap();
    let o = Options {
        schema: dir.path().to_path_buf(),
        lock: dir.path().join("fields.lock"),
        out: dir.path().join("out"),
        write_lock: true,
        check: false,
        rust: RustOptions { luau: false },
    };
    let Err(GenError::Schema(d)) = generate::run(&o) else {
        panic!("expected schema problems")
    };
    assert_eq!(d.len(), 3, "{d:?}");
    assert!(!o.lock.exists(), "a broken schema must not write the lock");
    assert!(!o.out.exists(), "a broken schema must write no outputs");
}

#[test]
fn the_readme_examples_are_valid() {
    let readme =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../schema/README.md"))
            .unwrap()
            .replace("\r\n", "\n");
    let files: Vec<_> = readme
        .split("```toml\n")
        .skip(1)
        .enumerate()
        .map(|(i, b)| {
            h7_services_gen::load::parse_str(
                &format!("readme-{i}.toml"),
                b.split("\n```").next().unwrap(),
            )
            .unwrap()
        })
        .collect();
    let ir = h7_services_gen::ir::lower(&files).unwrap();
    assert_eq!(h7_services_gen::validate::validate(&ir), vec![]);
}

#[test]
fn arguments() {
    let o = parse_args(
        [
            "--schema",
            "s",
            "--lock",
            "l",
            "--out",
            "o",
            "--check",
            "--no-luau",
        ]
        .map(String::from),
    )
    .unwrap();
    assert_eq!(
        (o.schema, o.lock, o.out),
        (PathBuf::from("s"), PathBuf::from("l"), PathBuf::from("o"))
    );
    assert!(o.check && !o.write_lock && !o.rust.luau);
    assert!(
        parse_args(["--bogus".to_string()])
            .unwrap_err()
            .to_string()
            .contains("unknown argument")
    );
    assert!(
        parse_args(Vec::<String>::new())
            .unwrap_err()
            .to_string()
            .contains("usage")
    );
    let w = parse_args(
        ["--schema", "s", "--lock", "l", "--out", "o", "--write-lock"].map(String::from),
    )
    .unwrap();
    assert!(w.write_lock && !w.check && w.rust.luau);
    assert!(
        parse_args(["--help".to_string()])
            .unwrap_err()
            .to_string()
            .starts_with("usage")
    );
    assert!(
        parse_args(["-h".to_string()])
            .unwrap_err()
            .to_string()
            .starts_with("usage")
    );
}

#[test]
fn a_flag_is_not_taken_as_a_missing_value() {
    let err = parse_args(["--schema", "--check", "--lock", "l", "--out", "o"].map(String::from))
        .unwrap_err()
        .to_string();
    assert!(err.contains("`--schema` needs a value"), "{err}");
    let err = parse_args(["--schema", "s", "--lock", "l", "--out"].map(String::from))
        .unwrap_err()
        .to_string();
    assert!(err.contains("`--out` needs a value"), "{err}");
}

#[test]
fn write_lock_and_check_cannot_be_combined() {
    let err = parse_args(
        [
            "--schema",
            "s",
            "--lock",
            "l",
            "--out",
            "o",
            "--write-lock",
            "--check",
        ]
        .map(String::from),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("cannot be combined"), "{err}");
}

#[test]
fn errors_render_as_a_diagnostic_with_line_breaks() {
    let dir = tempfile::tempdir().unwrap();
    let err = generate::run(&sample_opts(dir.path().to_path_buf(), true)).unwrap_err();
    let text = generate::render_error(&err);
    assert!(
        text.starts_with("error[h7::gen::stale]: generated files are stale:\n"),
        "{text}"
    );
    assert!(text.contains("\n  docs/sample.md is missing\n"), "{text}");
    assert!(
        text.ends_with("\nhelp: rerun h7-services-gen without --check and commit the result"),
        "{text}"
    );
    assert!(
        !text.contains("Diagnostic {") && !text.contains("\\n"),
        "{text}"
    );
}

#[test]
fn an_unreadable_output_is_not_called_missing() {
    let dir = tempfile::tempdir().unwrap();
    generate::run(&sample_opts(dir.path().to_path_buf(), false)).unwrap();
    std::fs::remove_file(dir.path().join("docs/sample.md")).unwrap();
    std::fs::create_dir(dir.path().join("docs/sample.md")).unwrap();
    let Err(GenError::Stale(list)) = generate::run(&sample_opts(dir.path().to_path_buf(), true))
    else {
        panic!("expected stale")
    };
    assert!(
        list.iter()
            .any(|s| s.starts_with("docs/sample.md cannot be read: ")),
        "{list:?}"
    );
    assert!(!list.iter().any(|s| s.contains("is missing")), "{list:?}");
}

#[cfg(unix)]
#[test]
fn check_mode_does_not_follow_a_symlink_loop() {
    let dir = tempfile::tempdir().unwrap();
    generate::run(&sample_opts(dir.path().to_path_buf(), false)).unwrap();
    std::os::unix::fs::symlink("..", dir.path().join("luau/loop")).unwrap();
    let Err(GenError::Stale(list)) = generate::run(&sample_opts(dir.path().to_path_buf(), true))
    else {
        panic!("expected stale")
    };
    assert_eq!(
        list,
        vec!["luau/loop is not generated any more".to_string()]
    );
}

#[test]
fn rerunning_leaves_unchanged_files_alone() {
    let dir = tempfile::tempdir().unwrap();
    generate::run(&sample_opts(dir.path().to_path_buf(), false)).unwrap();
    let path = dir.path().join("docs/sample.md");
    let crlf = std::fs::read_to_string(&path)
        .unwrap()
        .replace('\n', "\r\n");
    std::fs::write(&path, &crlf).unwrap();
    std::fs::write(dir.path().join("ts/index.ts"), "old").unwrap();
    generate::run(&sample_opts(dir.path().to_path_buf(), false)).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        crlf,
        "unchanged file was rewritten"
    );
    assert_ne!(
        std::fs::read_to_string(dir.path().join("ts/index.ts")).unwrap(),
        "old"
    );
    assert!(matches!(
        generate::run(&sample_opts(dir.path().to_path_buf(), true)),
        Ok(Outcome::Current(17))
    ));
}
