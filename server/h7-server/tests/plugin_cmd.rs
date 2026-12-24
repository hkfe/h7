//! `h7-server plugin new` and `h7-server plugin check` (`h7 plugin new`,
//! `h7 plugin check`), end to end: a new plugin passes the check, each
//! check fixture fails exactly when it has an error, and each Luau tool
//! fixture fails its own stage when the real tools are there.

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
    for with in ["", "ui,storage"] {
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

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|p| p.join("qa").join("fixtures").is_dir())
        .expect("the repo root")
        .to_path_buf()
}

fn fixtures(set: &str) -> PathBuf {
    repo().join("qa").join("fixtures").join(set)
}

#[test]
fn each_check_fixture_fails_when_it_has_an_error() {
    let root = fixtures("plugin-check");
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
        // H7 does not serve the Tools service in this version.
        &["plugin", "new", "a", "--with", "tools"],
        &["plugin", "check", "--strict"],
        &["plugin-check", "--fix"],
    ] {
        let done = server(dir.path(), args);
        assert_eq!(done.status.code(), Some(2), "{args:?}: {}", text(&done));
    }
}

const TOOL_FIXTURES: [(&str, &str); 3] = [
    ("bad-types", "h7/types"),
    ("bad-style", "h7/style"),
    ("bad-lint", "h7/lint"),
];

fn check_with_home(dir: &Path, home: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .args(["plugin", "check"])
        .arg(dir)
        .env("H7_HOME", home)
        .output()
        .unwrap()
}

#[test]
fn each_tool_fixture_passes_without_the_tools() {
    // Only the Luau tools can fail these: everything else passes.
    let home = tempfile::tempdir().unwrap();
    for (case, _) in TOOL_FIXTURES {
        let done = check_with_home(&fixtures("plugin-tools").join(case), home.path());
        let out = text(&done);
        assert_eq!(done.status.code(), Some(0), "{case}: {out}");
        assert!(!out.contains("error"), "{case}: {out}");
    }
}

/// Copies `from` into `to`, linking files where it can.
fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else if fs::hard_link(entry.path(), &target).is_err() {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// With the real tools (`H7_TEST_TOOLS` names a `<home>/tools` that `h7
/// plugin tools` filled), each tool fixture fails its own stage and no
/// other: so each tool runs, takes H7's arguments and catches its case.
/// Skipped when `H7_TEST_TOOLS` is not set.
/// A home whose `tools` is a copy of `H7_TEST_TOOLS`, with the server's
/// type bundle; `None` (the test is skipped) when it is not set. luau-lsp
/// cannot load the server's v1 bundle, so until the v2 bundles are
/// installed (M1.3) set `H7_TEST_TYPES` to a folder holding them
/// (`h7.d.luau`, `h7-test.d.luau`, as M1.1's apigen writes them).
fn real_tools_home() -> Option<tempfile::TempDir> {
    let Some(tools) = std::env::var_os("H7_TEST_TOOLS").map(PathBuf::from) else {
        eprintln!("skipped: set H7_TEST_TOOLS to a folder `h7 plugin tools` filled");
        return None;
    };
    let home = tempfile::tempdir().unwrap();
    copy_tree(&tools, &home.path().join("tools"));
    let types = home.path().join("types");
    fs::create_dir_all(&types).unwrap();
    let bundle = repo().join("server").join("h7-lua").join("types");
    fs::copy(bundle.join("h7.d.luau"), types.join("h7.d.luau")).unwrap();
    // The test bundle is not installed yet (M1.3); the fixtures' specs
    // use nothing from it.
    fs::write(types.join("h7-test.d.luau"), "").unwrap();
    if let Some(v2) = std::env::var_os("H7_TEST_TYPES").map(PathBuf::from) {
        for bundle in ["h7.d.luau", "h7-test.d.luau"] {
            fs::copy(v2.join(bundle), types.join(bundle)).unwrap();
        }
    }
    Some(home)
}

#[test]
fn each_tool_fixture_fails_its_stage_with_the_real_tools() {
    let Some(home) = real_tools_home() else {
        return;
    };
    for (case, stage) in TOOL_FIXTURES {
        let done = check_with_home(&fixtures("plugin-tools").join(case), home.path());
        let out = text(&done);
        assert_eq!(done.status.code(), Some(1), "{case}: {out}");
        assert!(!out.contains("skipped"), "{case}: a tool is missing: {out}");
        for (_, other) in TOOL_FIXTURES {
            let failed = out.contains(&format!("error {other}"));
            assert_eq!(failed, other == stage, "{case}: {other}: {out}");
        }
    }
}

/// With the real tools, a new plugin with the longest name and every
/// feature passes style and lint, and no stage is skipped. Types may still
/// fail: the server's bundle is v1 (M1.3), a store's record type comes from
/// M2.3, and luau-lsp reads `require("./greet")` in `src/init.luau` as the
/// plugin folder's `greet` (Luau's rule for init files).
#[test]
fn a_new_plugin_passes_the_real_tools() {
    let Some(home) = real_tools_home() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let name = format!("a{}c", "-b".repeat(19));
    assert_eq!(name.len(), 40);
    let made = Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .args(["plugin", "new", &name, "--with", "ui,storage"])
        .current_dir(dir.path())
        .env("H7_HOME", home.path())
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", text(&made));
    let done = check_with_home(&dir.path().join(&name), home.path());
    let out = text(&done);
    assert!(!out.contains("skipped"), "a stage was skipped: {out}");
    for line in out.lines().filter(|l| l.contains("error ")) {
        assert!(line.contains("error h7/types"), "{line}\n{out}");
    }
}
