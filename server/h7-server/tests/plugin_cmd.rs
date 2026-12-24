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

        // No tools in this home, and `--no-fetch` installs none: types,
        // style and lint are skipped with a warning; the rest passes.
        let checked = server(&plugin, &["plugin", "check", "--no-fetch"]);
        let out = text(&checked);
        assert!(checked.status.success(), "{with}: {out}");
        assert!(!out.contains("error"), "{with}: {out}");
        assert!(out.contains("warn h7/types: skipped"), "{with}: {out}");
        assert!(
            !dir.path().join("home").exists(),
            "new and check --no-fetch create no home"
        );

        // A second `new` refuses the folder it made.
        let again = server(dir.path(), &args);
        assert_eq!(again.status.code(), Some(1), "{}", text(&again));
        assert!(text(&again).contains("is not empty"), "{}", text(&again));
    }
}

/// Every `--with` combination `h7 plugin new` takes.
const WITH: [&str; 4] = ["", "ui", "storage", "ui,storage"];

// `plugin new` says to run `plugin test` next, and on 0.5.0 that failed on
// every new plugin: its spec expected the log line without its level.
#[test]
fn new_then_test_passes() {
    for with in WITH {
        let dir = tempfile::tempdir().unwrap();
        let mut args = vec!["plugin", "new", "hello"];
        if !with.is_empty() {
            args.extend(["--with", with]);
        }
        let made = server(dir.path(), &args);
        assert!(made.status.success(), "{with}: {}", text(&made));
        let plugin = dir.path().join("hello");
        let tested = server(dir.path(), &["plugin-test", &plugin.to_string_lossy()]);
        let out = text(&tested);
        assert!(tested.status.success(), "{with}: {out}");
        assert!(out.contains("3 passed"), "{with}: {out}");
        assert!(!out.contains("not ok"), "{with}: {out}");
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
            .args(["plugin", "check", "--no-fetch"])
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
        &["plugin-check", "--no-fetch"],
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
    // `--no-fetch` installs no tools, so it downloads nothing.
    let home = tempfile::tempdir().unwrap();
    for (case, _) in TOOL_FIXTURES {
        let done = Command::new(env!("CARGO_BIN_EXE_h7-server"))
            .args(["plugin", "check", "--no-fetch"])
            .arg(fixtures("plugin-tools").join(case))
            .env("H7_HOME", home.path())
            .output()
            .unwrap();
        let out = text(&done);
        assert_eq!(done.status.code(), Some(0), "{case}: {out}");
        assert!(!out.contains("error"), "{case}: {out}");
        assert!(out.contains("warn h7/style: skipped"), "{case}: {out}");
    }
    assert!(!home.path().join("tools").exists());
}

/// `h7 plugin check` installs the pinned tools itself when they are
/// missing (spec 13.3): a fresh home gets them and every stage runs. It
/// downloads them, so it runs only where H7_TEST_FETCH is set (CI's
/// `luau` job, the devbox).
#[test]
fn a_check_installs_the_missing_tools_itself() {
    if std::env::var_os("H7_TEST_FETCH").is_none() {
        eprintln!("skipped: set H7_TEST_FETCH to let it download the Luau tools");
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let (case, stage) = TOOL_FIXTURES[1];
    let done = check_with_home(&fixtures("plugin-tools").join(case), home.path());
    let out = text(&done);
    assert_eq!(done.status.code(), Some(1), "{out}");
    assert!(out.contains(&format!("error {stage}")), "{out}");
    assert!(!out.contains("skipped"), "a stage was skipped: {out}");
    assert!(out.contains("installing stylua"), "{out}");
    // Installed once: the next check downloads nothing.
    let again = text(&check_with_home(
        &fixtures("plugin-tools").join(case),
        home.path(),
    ));
    assert!(!again.contains("installing"), "{again}");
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

/// A home whose `tools` is a copy of `H7_TEST_TOOLS` (a folder `h7 plugin
/// tools` filled), and no `types`: the check installs the binary's type
/// bundles, as on a fresh machine or in registry CI. `None` (the test is
/// skipped) when `H7_TEST_TOOLS` is not set; CI's `luau` job sets it.
fn real_tools_home() -> Option<tempfile::TempDir> {
    let Some(tools) = std::env::var_os("H7_TEST_TOOLS").map(PathBuf::from) else {
        eprintln!("skipped: set H7_TEST_TOOLS to a folder `h7 plugin tools` filled");
        return None;
    };
    let home = tempfile::tempdir().unwrap();
    copy_tree(&tools, &home.path().join("tools"));
    Some(home)
}

/// With the real tools, each tool fixture fails its own stage and no
/// other: so each tool runs, takes H7's arguments and catches its case.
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

/// With the real tools, a new plugin passes every stage, with each feature
/// set and the longest name: on 0.5.0 the types stage failed on all of
/// them (the v1 bundle was installed, `require("./greet")` in
/// `src/init.luau` was read as the plugin folder's `greet`, and a store
/// typed as `Record<unknown>`).
#[test]
fn a_new_plugin_passes_the_real_tools() {
    let Some(home) = real_tools_home() else {
        return;
    };
    let long = format!("a{}c", "-b".repeat(19));
    assert_eq!(long.len(), 40);
    for with in WITH {
        let dir = tempfile::tempdir().unwrap();
        let name = if with == "ui,storage" {
            long.as_str()
        } else {
            "hello"
        };
        let mut args = vec!["plugin", "new", name];
        if !with.is_empty() {
            args.extend(["--with", with]);
        }
        let made = Command::new(env!("CARGO_BIN_EXE_h7-server"))
            .args(&args)
            .current_dir(dir.path())
            .env("H7_HOME", home.path())
            .output()
            .unwrap();
        assert!(made.status.success(), "{with}: {}", text(&made));
        let done = check_with_home(&dir.path().join(name), home.path());
        let out = text(&done);
        assert_eq!(done.status.code(), Some(0), "{with}: {out}");
        assert!(
            !out.contains("skipped"),
            "{with}: a stage was skipped: {out}"
        );
        assert!(!out.contains("error"), "{with}: {out}");
    }
    // The check installed the server's v2 bundles.
    for bundle in ["h7.d.luau", "h7-test.d.luau"] {
        let text = fs::read_to_string(home.path().join("types").join(bundle)).unwrap();
        assert!(text.contains("@generated by devtools/apigen"), "{bundle}");
    }
}

/// `h7-server plugin install` and `update` (`h7 plugin install` and
/// `update`) read only the signed index, with the keys H7 ships: the test
/// fixture's keys are not trusted, and a folder with no index installs
/// nothing.
#[test]
fn install_refuses_an_index_h7_does_not_trust_or_cannot_read() {
    let dir = tempfile::tempdir().unwrap();
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../qa/fixtures/signed-index/published");
    let fixture = fixture.to_str().unwrap();
    let out = server(
        dir.path(),
        &["plugin", "install", "hello", "--yes", "--registry", fixture],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        text(&out).contains(
            "error: h7/signature: the plugin index is refused: key ci-test is not trusted"
        ),
        "{}",
        text(&out)
    );
    assert!(!dir.path().join("home/scripts/hello").exists());

    let empty = dir.path().join("empty");
    fs::create_dir(&empty).unwrap();
    let out = server(
        dir.path(),
        &["plugin", "update", "--registry", empty.to_str().unwrap()],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        text(&out).contains("error: the signed plugin index is not available"),
        "{}",
        text(&out)
    );

    let out = server(dir.path(), &["plugin", "install", "x", "--force"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(
        text(&out).contains("--force is not for install or update"),
        "{}",
        text(&out)
    );
}
