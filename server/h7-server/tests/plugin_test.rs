//! Run plugin-test in its own process because it changes working directories.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::process::Command;

fn plugin_test(cwd: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_h7-server"));
    cmd.arg("plugin-test").current_dir(cwd).env("H7_HOME", cwd);
    cmd
}

#[test]
fn only_the_requested_plugin_runs_and_each_spec_starts_fresh() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("hello");
    let tests = plugin.join("tests");
    fs::create_dir_all(&tests).unwrap();
    fs::write(dir.path().join("hello.luau"), "error('shadow')").unwrap();
    fs::write(plugin.join("name.luau"), "return 'world'").unwrap();
    fs::write(
        plugin.join("init.luau"),
        r#"
local count = 0
local name = h7.require("hello/name")
h7.command("hello", "", function(_, ctx)
  count += 1
  ctx.notify(name .. count)
end)"#,
    )
    .unwrap();
    for name in ["b", "a"] {
        fs::write(
            tests.join(format!("{name}.spec.luau")),
            format!(
                r#"
h7test.it("{name}", function()
  h7test.expect(h7test.command("hello")[1]):to_equal("world1")
end)"#
            ),
        )
        .unwrap();
    }
    let mut cmd = plugin_test(dir.path());
    cmd.arg("hello");
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim(),
        "ok 1 - a\nok 2 - b\n2 passed, 0 failed"
    );
    fs::write(plugin.join("init.luau"), "error('broken')").unwrap();
    assert_eq!(cmd.output().unwrap().status.code(), Some(101));
}

#[test]
fn a_loose_file_uses_the_tests_beside_it_and_a_temporary_home() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("solo.luau");
    fs::write(dir.path().join("config.toml"), "# caller").unwrap();
    fs::write(
        &plugin,
        r#"
assert(h7.fs.read("config.toml") == nil)
assert(h7.fs.read("scripts/solo.luau") ~= nil)
return h7.about().home"#,
    )
    .unwrap();
    fs::write(dir.path().join("other.luau"), "error('unrelated')").unwrap();
    let tests = dir.path().join("tests");
    fs::create_dir(&tests).unwrap();
    let spec = tests.join("home.spec.luau");
    fs::write(&spec, r#"h7test.it(h7.require("solo"), function() end)"#).unwrap();
    let mut cmd = plugin_test(dir.path());
    cmd.arg(plugin).arg("--json");
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let home = Path::new(report["tests"][0]["name"].as_str().unwrap());
    assert_eq!(home.parent().unwrap(), std::env::temp_dir());
    assert!(!home.exists());
    fs::write(spec, "not a valid spec").unwrap();
    assert_eq!(cmd.output().unwrap().status.code(), Some(101));
}

#[cfg(unix)]
#[test]
fn a_link_uses_its_own_name_and_tests_and_a_broken_spec_fails_discovery() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let tests = dir.path().join("tests");
    fs::create_dir(&tests).unwrap();
    let target = dir.path().join("other");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("bar.luau"), "return 'linked'").unwrap();
    symlink("other/bar.luau", dir.path().join("foo.luau")).unwrap();
    fs::write(
        tests.join("link.spec.luau"),
        r#"h7test.it("link", function() assert(h7.require("foo") == "linked") end)"#,
    )
    .unwrap();

    let mut cmd = plugin_test(dir.path());
    cmd.arg("foo.luau");
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{out:?}");

    symlink("missing", tests.join("broken.spec.luau")).unwrap();
    let out = cmd.output().unwrap();
    assert_eq!(out.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&out.stderr).contains("broken.spec.luau"));
}

#[cfg(target_os = "linux")]
#[test]
fn a_non_unicode_parent_path_is_preserved() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join(OsStr::from_bytes(b"\xff")).join("foo");
    fs::create_dir_all(plugin.join("tests")).unwrap();
    fs::write(plugin.join("init.luau"), "return true").unwrap();
    fs::write(
        plugin.join("tests/path.spec.luau"),
        r#"h7test.it("path", function() assert(h7.require("foo")) end)"#,
    )
    .unwrap();
    let out = plugin_test(dir.path()).arg(plugin).output().unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn a_schema_3_plugin_runs_in_the_v2_harness() {
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../h7-lua/tests/h7test/git");
    let dir = tempfile::tempdir().unwrap();
    let out = plugin_test(dir.path()).arg(&sample).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert!(stdout.ends_with("9 passed, 0 failed\n"), "{stdout}");
    assert!(stdout.contains("ok 7 - segment.spec.luau > the top bar > follows"));

    let out = plugin_test(dir.path())
        .arg(&sample)
        .args(["-k", "top bar", "--json"])
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["passed"], 3);

    let out = plugin_test(dir.path())
        .arg(&sample)
        .args(["-k", "nothing like this"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(101));
}
