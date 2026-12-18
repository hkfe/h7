//! Plugin specs, through the same runner as `h7-server plugin-test`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;

use h7_lua::{About, Scripts, Setup, TestResult};

fn run(name: &str, code: &str) -> Vec<TestResult> {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("scripts");
    let plugin = dir.join("greet");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(plugin.join("init.luau"), include_str!("testkit/init.luau")).unwrap();
    let mut scripts = Scripts::load_with(Setup {
        testkit: true,
        dirs: vec![dir],
        about: Some(About {
            home: home.path().into(),
            ..About::default()
        }),
        ..Setup::default()
    });
    scripts.run_spec(name, code).unwrap()
}

#[test]
fn specs_run_in_order_and_can_wait_for_a_future() {
    let tests = run("pass.spec.luau", include_str!("testkit/pass.spec.luau"));
    let names: Vec<_> = tests.iter().map(|test| test.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "greet > shows messages",
            "greet > tasks > waits",
            "greet > runs timers"
        ]
    );
    for test in tests {
        assert!(test.ok, "{}: {:?}", test.name, test.message);
        assert!(test.message.is_none());
    }
}

#[test]
fn failures_have_messages_and_do_not_turn_off_later_tests() {
    let tests = run("fail.spec.luau", include_str!("testkit/fail.spec.luau"));
    assert_eq!(tests.len(), 7);
    assert_eq!(tests.iter().filter(|test| !test.ok).count(), 6);
    for test in &tests[..5] {
        let message = test.message.as_deref().unwrap();
        assert!(
            message.contains("expected") && message.contains("got"),
            "{message}"
        );
    }
    let first = tests[0].message.as_deref().unwrap();
    assert!(first.contains("42") && first.contains("17"), "{first}");
    assert!(tests[5].message.as_deref().unwrap().contains("boom"));
    assert!(tests[6].ok);
}

#[test]
fn callback_faults_fail_a_case_but_error_notices_are_output() {
    let tests = run(
        "callbacks.spec.luau",
        r#"
h7.command("broken", "", function() error("command broke") end)
h7.command("notice", "", function(_, ctx) ctx.notify("invalid name", "error") end)
h7test.it("fault", function() h7test.command("broken") end)
h7test.it("notice", function()
  h7test.expect(h7test.command("notice")):to_equal({"invalid name"})
end)"#,
    );
    assert!(!tests[0].ok);
    assert!(
        tests[0]
            .message
            .as_deref()
            .unwrap()
            .contains("command broke")
    );
    assert!(tests[1].ok);
}

#[test]
fn the_clock_expires_parked_tasks_but_not_its_driver() {
    let tests = run(
        "wall.spec.luau",
        r#"
h7test.it("long jump", function()
  h7.after(90000, function(ctx) ctx.notify("later") end)
  h7test.clock:advance(90000)
  h7test.expect(h7test.ui()[1].text):to_equal("later")
end)
h7test.it("deadline", function()
  local waiting
  waiting = h7.spawn(function() waiting:await() end)
  h7test.clock:advance(90000)
end)"#,
    );
    assert!(tests[0].ok, "{tests:?}");
    assert!(!tests[1].ok);
    assert!(
        tests[1]
            .message
            .as_deref()
            .unwrap()
            .contains("waited longer")
    );
}

#[test]
fn ordinary_plugins_have_no_test_kit() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("probe.luau"), "assert(h7test == nil)").unwrap();
    let mut scripts = Scripts::load(vec![dir.path().into()]);
    assert!(scripts.loaded().contains("probe.luau"));
    assert!(scripts.run_spec("probe.spec.luau", "").is_err());
}
