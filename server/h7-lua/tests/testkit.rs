//! Plugin specs, through the same runner as `h7-server plugin-test`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;

use h7_lua::{About, MAX_TASKS, Scripts, Setup, TestResult};

fn try_run(name: &str, code: &str) -> Result<Vec<TestResult>, String> {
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
    scripts.run_spec(name, code)
}

fn run(name: &str, code: &str) -> Vec<TestResult> {
    try_run(name, code).unwrap()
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
fn setup_finishes_before_collecting_cases() {
    let tests = run(
        "async.spec.luau",
        r#"
h7.spawn(function()
  h7test.it("registered later", function() end)
end)"#,
    );
    assert_eq!(tests.len(), 1);
    assert_eq!(tests[0].name, "registered later");
    assert!(tests[0].ok, "{tests:?}");

    for case in ["", r#"h7test.it("unrelated", function() end)"#] {
        let code = format!(r#"h7.spawn(function() error("setup failed") end) {case}"#);
        let error = try_run("broken.spec.luau", &code).unwrap_err();
        assert!(error.contains("setup failed"), "{error}");
    }
    assert!(try_run("empty.spec.luau", "").is_err());
}

#[test]
fn queued_work_finishes_before_deciding_success_or_deadlock() {
    let tests = run(
        "queue.spec.luau",
        r#"
h7test.it("late failure", function()
  local f = h7.spawn(function() end)
  for i = 1, 1000 do f:on_done(function() end) end
  f:on_done(function() error("late boom") end)
end)
h7test.it("queued resume", function()
  for i = 1, 500 do
    local value = h7.spawn(function() return i end):await()
    assert(value == i)
  end
end)
h7.command("burst", "", function(_, ctx)
  local f = h7.spawn(function() end)
  for i = 1, 2000 do f:on_done(function() end) end
  f:on_done(function() ctx.notify("last") end)
end)
h7test.it("all command output", function()
  h7test.expect(h7test.command("burst")):to_equal({"last"})
end)"#,
    );
    assert!(!tests[0].ok);
    assert!(
        tests[0].message.as_deref().unwrap().contains("late boom"),
        "{tests:?}"
    );
    assert!(tests[1].ok, "{tests:?}");
    assert!(tests[2].ok, "{tests:?}");
}

#[test]
fn requests_share_a_work_limit_and_the_next_case_starts_fresh() {
    let tests = run(
        "limit.spec.luau",
        r#"
local function noop() end
h7test.it("too much work", function()
  local f = h7.spawn(noop)
  f:await()
  for i = 1, 20 do
    for j = 1, 500 do f:on_done(noop) end
    if i == 20 then f:on_done(function() error("leaked callback") end) end
    h7test.ui()
  end
end)
h7test.it("no leftover callbacks", function() h7test.ui() end)"#,
    );
    assert!(!tests[0].ok);
    assert!(
        tests[0].message.as_deref().unwrap().contains("limit"),
        "{tests:?}"
    );
    assert!(tests[1].ok, "{tests:?}");
}

#[test]
fn a_parked_child_fails_its_case_and_is_cancelled() {
    let tests = run(
        "parked.spec.luau",
        r#"
local f, child
h7test.it("deadlock", function()
  f = h7.spawn(function()
    f:await()
    error("never reached")
  end)
  f:on_done(function()
    child = h7.spawn(function() child:await() end)
  end)
end)
h7test.it("no leftover timeout", function()
  assert(f:done() and child:done())
  local _, err = f:await()
  h7test.expect(err.code):to_equal("h7/cancelled")
  h7test.clock:advance(90000)
end)"#,
    );
    assert!(!tests[0].ok);
    assert!(tests[1].ok, "{tests:?}");
}

#[test]
fn parked_timer_callbacks_can_finish_in_a_later_case() {
    let tests = run(
        "background.spec.luau",
        r#"
local pending
pending = h7.spawn(function() pending:await() end)
local finished = 0
local function wait()
  pending:await()
  finished += 1
end
h7test.it("start timers", function()
  h7.after(1000, wait)
  h7.every(1000, wait)
  h7test.clock:advance(1000)
  assert(finished == 0)
end)
h7test.it("wake both", function()
  pending:cancel()
  h7test.clock:advance(0)
  h7test.expect(finished):to_equal(2)
end)"#,
    );
    assert!(tests[0].ok && tests[1].ok, "{tests:?}");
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
for i = 1, 5 do
  h7test.it("fault " .. i, function() h7test.command("broken") end)
end
h7test.it("turn off within one case", function()
  for i = 1, 5 do h7test.command("broken") end
end)
h7test.it("notice", function()
  h7test.expect(h7test.command("notice")):to_equal({"invalid name"})
end)"#,
    );
    for test in &tests[..6] {
        assert!(!test.ok);
        assert!(
            test.message.as_deref().unwrap().contains("command broke"),
            "{test:?}"
        );
    }
    assert!(tests[6].ok, "{tests:?}");
}

#[test]
fn the_driver_leaves_the_plugin_its_full_task_limit() {
    let tests = run(
        "slots.spec.luau",
        &format!(
            r#"
local function fill(slots)
  for i = 1, slots + 1 do
    local f = h7.spawn(function() end)
    -- Only the refused spawn has a result immediately.
    assert(f:done() == (i > slots))
  end
end
h7.command("many", "", function() fill({MAX_TASKS} - 1) end)
h7test.it("full driver and command", function()
  fill({MAX_TASKS})
  h7test.command("many")
end)"#
        ),
    );
    assert!(tests[0].ok, "{tests:?}");
}

#[test]
fn the_clock_visits_each_deadline_in_order() {
    let tests = run(
        "clock.spec.luau",
        r#"
h7test.it("earliest first", function()
  local order = ""
  h7.after(2000, function() order ..= "B" end)
  h7.after(1000, function() order ..= "A" end)
  h7test.clock:advance(2000)
  h7test.expect(order):to_equal("AB")
end)
h7test.it("repeat keeps its phase", function()
  local ticks = 0
  h7.every(1000, function() ticks += 1 end)
  h7test.clock:advance(1500)
  h7test.expect(ticks):to_equal(1)
  h7test.clock:advance(500)
  h7test.expect(ticks):to_equal(2)
end)
h7test.it("nested timer", function()
  local fired = false
  h7.after(1000, function()
    h7.after(1000, function() fired = true end)
  end)
  h7test.clock:advance(2000)
  assert(fired)
end)"#,
    );
    assert_eq!(tests.len(), 3);
    for test in tests {
        assert!(test.ok, "{test:?}");
    }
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
end)
h7test.it("cancel before the deadline", function()
  local waiting
  waiting = h7.spawn(function() waiting:await() end)
  h7.after(1000, function() waiting:cancel() end)
  h7test.clock:advance(90000)
  local _, err = waiting:await()
  h7test.expect(err.code):to_equal("h7/cancelled")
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
    assert!(tests[2].ok, "{tests:?}");
}

#[test]
fn ordinary_plugins_have_no_test_kit() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("probe.luau"), "assert(h7test == nil)").unwrap();
    let mut scripts = Scripts::load(vec![dir.path().into()]);
    assert!(scripts.loaded().contains("probe.luau"));
    assert!(scripts.run_spec("probe.spec.luau", "").is_err());
}
