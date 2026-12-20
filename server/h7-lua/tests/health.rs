//! A plugin's health: H7's checks of it, then what its `health()` says.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use h7_lua::{Budgets, Check, Level, Scripts, Setup};

fn load(dir: &Path) -> Scripts {
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![dir.to_path_buf()],
        budgets: Budgets::scaled(200),
        ..Setup::default()
    });
    scripts.take_output();
    scripts
}

fn lines(checks: &[Check]) -> Vec<String> {
    checks.iter().map(Check::line).collect()
}

#[test]
fn h7_checks_a_plugin_then_asks_it() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("pipe");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(
        plugin.join("plugin.toml"),
        "schema = 2\nname = \"pipe\"\nversion = \"1.2.0\"\ndescription = \"x\"\n\n[h7]\napi = \"^1\"\n\n[permissions]\nrun = { programs = [\"surely-not-a-program-h7\"] }\n",
    )
    .unwrap();
    fs::write(
        plugin.join("init.luau"),
        r#"local M = {}
function M.health(check)
  check.ok("the pipe is open")
  check.warn("the pipe is slow", "pipe/slow")
end
return M"#,
    )
    .unwrap();
    let mut scripts = load(dir.path());
    let checks = lines(&scripts.health("pipe").unwrap());
    assert_eq!(checks[0], "ok    plugin.toml: schema 2, version 1.2.0");
    assert!(checks.contains(&"ok    loaded".to_string()), "{checks:?}");
    assert!(
        checks.contains(&"ok    permissions: run".to_string()),
        "{checks:?}"
    );
    assert!(
        checks.contains(&"warn  runs surely-not-a-program-h7: not found on PATH".to_string()),
        "{checks:?}"
    );
    assert!(
        checks.iter().any(|l| l.starts_with("ok    loads in ")),
        "{checks:?}"
    );
    let n = checks.len();
    assert_eq!(checks[n - 2], "ok    the pipe is open");
    assert_eq!(checks[n - 1], "warn  the pipe is slow (pipe/slow)");
    assert!(scripts.health("nothing").is_none());
}

#[test]
fn a_health_that_fails_or_overruns_is_a_failed_check() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("bad.luau"),
        "return { health = function(check) check.info('before') error('no luck') end }",
    )
    .unwrap();
    fs::write(
        dir.path().join("slow.luau"),
        "return { health = function(check) while true do end end }",
    )
    .unwrap();
    let mut scripts = load(dir.path());
    let bad = scripts.health("bad").unwrap();
    // What it raised is in its answer, not in the output.
    assert!(scripts.take_output().is_empty());
    let n = bad.len();
    assert_eq!(bad[n - 2].line(), "info  before");
    assert_eq!(bad[n - 1].level, Some(Level::Error));
    assert!(bad[n - 1].text.contains("no luck"), "{bad:?}");
    let slow = scripts.health("slow").unwrap();
    let last = slow.last().unwrap();
    assert_eq!(last.level, Some(Level::Error));
    assert!(
        last.text.starts_with("health() took longer than"),
        "{slow:?}"
    );
}

#[test]
fn a_plugin_that_did_not_load_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("future");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(
        plugin.join("plugin.toml"),
        "schema = 2\nname = \"future\"\nversion = \"1.0.0\"\ndescription = \"x\"\n\n[h7]\napi = \"^9\"\n",
    )
    .unwrap();
    fs::write(plugin.join("init.luau"), "return nil").unwrap();
    fs::write(dir.path().join("broken.luau"), "error('at load')").unwrap();
    let mut scripts = load(dir.path());
    let future = lines(&scripts.health("future").unwrap());
    assert!(
        future.iter().any(|l| l.starts_with("error not loaded:")),
        "{future:?}"
    );
    let broken = lines(&scripts.health("broken").unwrap());
    assert!(
        broken.contains(&"error it did not load (see its notices)".to_string()),
        "{broken:?}"
    );
}

/// What `health()` leaves to run later never runs: health only answers.
#[test]
fn a_health_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("late.luau"),
        r#"h7.after(10000, function() end)
return { health = function(check)
  h7.after(0, function(ctx) ctx.notify("late") end)
  check.ok("fine")
end }"#,
    )
    .unwrap();
    let mut scripts = load(dir.path());
    let due = scripts.next_timer();
    assert!(scripts.health("late").is_some());
    assert_eq!(scripts.next_timer(), due);
    std::thread::sleep(std::time::Duration::from_millis(20));
    scripts.run_timers();
    assert!(scripts.take_output().is_empty());
}
