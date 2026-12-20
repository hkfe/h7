//! `h7-server plugin new` and `h7-server plugin check` (`h7 plugin new`,
//! `h7 plugin check`), end to end: a new plugin passes the check, and each
//! check fixture fails exactly when it has an error.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn server(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .args(args)
        .current_dir(cwd)
        .env("H7_HOME", cwd.join("home"))
        .output()
        .unwrap()
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn new_then_check_passes() {
    for with in ["", "ui,tools,storage"] {
        let dir = tempfile::tempdir().unwrap();
        let mut args = vec!["plugin", "new", "hello", "--dir", "plugins"];
        if !with.is_empty() {
            args.extend(["--with", with]);
        }
        fs::create_dir_all(dir.path().join("plugins")).unwrap();
        let made = server(dir.path(), &args);
        assert!(made.status.success(), "{}", text(&made));
        assert!(text(&made).contains("created "), "{}", text(&made));
        let plugin = dir.path().join("plugins").join("hello");
        assert!(plugin.join("src").join("init.luau").is_file());

        // No tools in this home: types, style and lint are skipped with a
        // warning; the rest passes.
        let checked = server(&plugin, &["plugin", "check"]);
        let out = text(&checked);
        assert!(checked.status.success(), "{with}: {out}");
        assert!(!out.contains("error"), "{with}: {out}");
        assert!(out.contains("warn h7/types: skipped"), "{with}: {out}");
        assert!(
            !dir.path().join("home").exists(),
            "new and check create no home"
        );

        // A second `new` refuses the folder it made.
        let again = server(dir.path(), &args);
        assert_eq!(again.status.code(), Some(1), "{}", text(&again));
        assert!(text(&again).contains("is not empty"), "{}", text(&again));
    }
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|p| p.join("qa").join("fixtures").is_dir())
        .expect("the repo root")
        .join("qa")
        .join("fixtures")
        .join("plugin-check")
}

#[test]
fn each_check_fixture_fails_when_it_has_an_error() {
    let root = fixtures();
    let mut cases = 0;
    for entry in fs::read_dir(&root).unwrap() {
        let path = entry.unwrap().path();
        let Some(case) = path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .strip_suffix(".expected.json")
            .map(str::to_string)
        else {
            continue;
        };
        cases += 1;
        let expected: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let want: Vec<String> = expected["problems"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w.as_str().unwrap().to_string())
            .collect();
        let home = tempfile::tempdir().unwrap();
        let done = Command::new(env!("CARGO_BIN_EXE_h7-server"))
            .args(["plugin", "check"])
            .arg(root.join(&case))
            .env("H7_HOME", home.path().join("home"))
            .output()
            .unwrap();
        let out = text(&done);
        let errors = want.iter().any(|w| w.starts_with("error "));
        let code = if errors { 1 } else { 0 };
        assert_eq!(done.status.code(), Some(code), "{case}: {out}");
        for w in &want {
            let mut parts = w.splitn(3, ' ');
            let shown = format!("{} {}", parts.next().unwrap(), parts.next().unwrap());
            assert!(out.contains(&shown), "{case}: no {shown} in {out}");
        }
    }
    assert!(cases >= 20, "only {cases} cases");
}

#[test]
fn bad_arguments_are_usage_errors() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        &["plugin", "new"][..],
        &["plugin", "new", "a", "b"],
        &["plugin", "new", "a", "--with"],
        &["plugin", "new", "a", "--with", "net"],
        &["plugin", "check", "--strict"],
        &["plugin-check", "--fix"],
    ] {
        let done = server(dir.path(), args);
        assert_eq!(done.status.code(), Some(2), "{args:?}: {}", text(&done));
    }
}
