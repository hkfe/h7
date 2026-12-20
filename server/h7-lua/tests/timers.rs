//! `h7.after` and `h7.every`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use h7_lua::{MAX_TIMERS, MIN_EVERY, Scripts, Setup, Ui, UiPiece};

fn notices(ui: &[Ui]) -> Vec<String> {
    (ui.iter())
        .filter_map(|ui| match &ui.piece {
            UiPiece::Notice { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn write(dir: &Path, name: &str, code: &str) {
    fs::write(dir.join(name), code).unwrap();
}

/// Runs due timers until `until` holds of what they showed, or 5 s pass.
fn run_until(scripts: &mut Scripts, until: impl Fn(&[String]) -> bool) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut said = Vec::new();
    while !until(&said) {
        assert!(Instant::now() < deadline, "timed out: {said:?}");
        if let Some(due) = scripts.next_timer() {
            sleep(due.saturating_duration_since(Instant::now()));
        }
        scripts.run_timers();
        said.extend(notices(&scripts.take_output()));
    }
    said
}

#[test]
fn after_runs_once_with_no_session() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "later.luau",
        r#"h7.after(20, function(ctx) ctx.notify("later " .. tostring(ctx.session)) end)"#,
    );
    let mut scripts = Scripts::load(vec![dir.path().into()]);
    assert!(scripts.next_timer().is_some());
    assert!(!scripts.run_timers(), "not due yet");
    let said = run_until(&mut scripts, |s| !s.is_empty());
    assert_eq!(said, ["later nil"]);
    assert_eq!(scripts.next_timer(), None);
}

#[test]
fn timers_set_by_a_library_use_the_callers_store() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "lib.luau",
        r#"assert(h7.store.set("who", "library"))
h7.command("lib", "", function(_, ctx) ctx.notify(h7.store.get("who")) end)
return {start = function()
  h7.after(0, function(ctx)
    ctx.notify(h7.store.get("who"))
    assert(h7.store.set("who", "changed"))
  end)
  local t
  t = h7.every(1, function(ctx)
    ctx.notify(h7.store.get("who"))
    t:cancel()
  end)
end}"#,
    );
    write(
        dir.path(),
        "p.luau",
        r#"local lib = h7.require("lib")
assert(h7.store.set("who", "caller"))
lib.start()"#,
    );
    let mut scripts = Scripts::load(vec![dir.path().into()]);
    let said = run_until(&mut scripts, |s| s.len() >= 2);
    assert_eq!(said, ["caller", "changed"]);
    assert!(scripts.run_command("lib", "", None));
    assert_eq!(notices(&scripts.take_output()), ["library"]);
}

#[test]
fn a_failed_load_only_drops_timers_owned_by_the_caller() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "lib.luau",
        r#"h7.after(0, function(ctx) ctx.notify("library") end)
return {start = function()
  h7.after(0, function(ctx)
    assert(h7.store.set("who", "changed"))
    ctx.notify("caller")
  end)
  h7.every(1, function() end)
end}"#,
    );
    let plugin = dir.path().join("p");
    fs::create_dir(&plugin).unwrap();
    write(&plugin, "extra.luau", "h7.after(60000, function() end)");
    write(
        &plugin,
        "init.luau",
        r#"local lib = h7.require("lib")
h7.require("p/extra")
lib.start()
error("load failed")"#,
    );
    let mut scripts = Scripts::load(vec![dir.path().into()]);
    let said = notices(&scripts.take_output());
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("load failed"), "{said:?}");
    assert!(scripts.run_timers());
    assert_eq!(notices(&scripts.take_output()), ["library"]);
    assert_eq!(scripts.next_timer(), None);
}

#[test]
fn a_failed_library_load_drops_its_timers_even_when_the_folder_caller_recovers() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(".h7/scripts");
    fs::create_dir_all(&dir).unwrap();
    let lib = home.path().join("lib");
    fs::create_dir(&lib).unwrap();
    write(&lib, "extra.luau", "h7.after(60000, function() end)");
    write(
        &lib,
        "init.luau",
        r#"h7.require("lib/extra")
h7.after(0, function(ctx) ctx.notify("library") end)
error("library failed")"#,
    );
    write(
        &dir,
        "p.luau",
        r#"h7.after(0, function(ctx) ctx.notify("caller") end)
assert(not pcall(h7.require, "lib"))"#,
    );
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![home.path().into()],
        folder: Some(project.path().into()),
        folder_only: true,
        ..Setup::default()
    });
    let said = notices(&scripts.take_output());
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("library failed"), "{said:?}");
    assert!(scripts.run_timers());
    assert_eq!(notices(&scripts.take_output()), ["caller"]);
    assert_eq!(scripts.next_timer(), None);
}

#[test]
fn a_failed_library_load_keeps_another_callers_earlier_submodule_timer() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join(".h7/scripts");
    fs::create_dir_all(&dir).unwrap();
    let lib = home.path().join("lib");
    fs::create_dir(&lib).unwrap();
    write(
        &lib,
        "extra.luau",
        r#"h7.after(0, function(ctx) ctx.notify("extra") end)"#,
    );
    write(
        &lib,
        "init.luau",
        r#"h7.require("lib/extra")
error("library failed")"#,
    );
    write(&dir, "a.luau", r#"h7.require("lib/extra")"#);
    write(&dir, "b.luau", r#"assert(not pcall(h7.require, "lib"))"#);
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![home.path().into()],
        folder: Some(project.path().into()),
        folder_only: true,
        ..Setup::default()
    });
    let said = notices(&scripts.take_output());
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("library failed"), "{said:?}");
    assert!(scripts.run_timers());
    assert_eq!(notices(&scripts.take_output()), ["extra"]);
}

#[test]
fn a_failed_load_drops_queued_and_pending_callbacks() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "bad.luau",
        r#"local function later()
  h7.after(0, function(ctx) ctx.notify("failed plugin") end)
end
h7.store.flush():on_done(later)
h7.require("good"):on_done(later)
error("load failed")"#,
    );
    write(
        dir.path(),
        "good.luau",
        r#"local f = h7.spawn(function() return true end)
f:on_done(function() h7.after(0, function(ctx) ctx.notify("good") end) end)
return f"#,
    );
    let mut scripts = Scripts::load(vec![dir.path().into()]);
    let said = notices(&scripts.take_output());
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("load failed"), "{said:?}");
    assert!(scripts.run_timers());
    assert_eq!(notices(&scripts.take_output()), ["good"]);
    assert_eq!(scripts.next_timer(), None);
}

#[test]
fn a_failed_load_cancels_the_future_a_cached_submodule_returned() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("p");
    fs::create_dir(&plugin).unwrap();
    write(
        &plugin,
        "extra.luau",
        "return h7.spawn(function() return true end)",
    );
    write(
        &plugin,
        "bad.luau",
        r#"h7.require("p/extra"):on_done(function() error("rolled back callback") end)
error("load failed")"#,
    );
    write(
        &plugin,
        "init.luau",
        r#"assert(not pcall(h7.require, "p/bad"))
local f = h7.require("p/extra")
f:on_done(function(_, err)
  h7.after(0, function(ctx)
    local _, awaited = f:await()
    ctx.notify(err.code .. " " .. awaited.code)
  end)
end)"#,
    );
    let mut scripts = Scripts::load(vec![dir.path().into()]);
    let said = notices(&scripts.take_output());
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("load failed"), "{said:?}");
    assert!(scripts.run_timers());
    assert_eq!(
        notices(&scripts.take_output()),
        ["h7/cancelled h7/cancelled"]
    );
}

#[test]
fn every_repeats_no_faster_than_the_minimum_until_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "tick.luau",
        r#"local n = 0
local t
t = h7.every(1, function(ctx)
  n += 1
  ctx.notify("tick " .. n)
  if n == 3 then t:cancel() end
end)"#,
    );
    let mut scripts = Scripts::load(vec![dir.path().into()]);
    let started = Instant::now();
    let said = run_until(&mut scripts, |s| s.len() == 3);
    assert_eq!(said, ["tick 1", "tick 2", "tick 3"]);
    assert!(
        started.elapsed() >= MIN_EVERY * 3,
        "{:?}",
        started.elapsed()
    );
    assert_eq!(scripts.next_timer(), None);
}

#[test]
fn a_cancelled_after_never_runs_and_ms_is_clamped() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "cancel.luau",
        r#"local t = h7.after(10, function(ctx) ctx.notify("ran") end)
t:cancel()
t:cancel()
h7.after(-5, function(ctx) ctx.notify("at once") end)
h7.after(1e12, function(ctx) ctx.notify("tomorrow") end)"#,
    );
    let mut scripts = Scripts::load(vec![dir.path().into()]);
    let day = scripts.next_timer();
    assert!(scripts.run_timers());
    assert_eq!(notices(&scripts.take_output()), ["at once"]);
    let next = scripts.next_timer().unwrap();
    assert!(next <= Instant::now() + Duration::from_secs(86_400));
    assert!(next > Instant::now() + Duration::from_secs(86_000));
    assert!(day.is_some());
}

#[test]
fn a_plugin_holds_at_most_max_timers() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "many.luau",
        &format!(
            r#"for i = 1, {MAX_TIMERS} do h7.after(60000, function() end) end
local ok, err = pcall(h7.after, 60000, function() end)
h7.command("err", "Err", function(_, ctx) ctx.notify(tostring(err)) end)"#
        ),
    );
    let mut scripts = Scripts::load(vec![dir.path().into()]);
    assert!(scripts.run_command("err", "", None));
    let said = notices(&scripts.take_output());
    assert!(
        said[0].contains("timers already; cancel one first"),
        "{said:?}"
    );
}

#[test]
fn a_reload_ends_the_timers() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "a.luau",
        r#"h7.every(300, function(ctx) ctx.notify("old") end)"#,
    );
    let mut scripts = Scripts::load(vec![dir.path().into()]);
    assert!(scripts.next_timer().is_some());
    // A new modification time, even on a coarse clock.
    sleep(Duration::from_millis(50));
    write(dir.path(), "a.luau", "-- no timers now\n");
    let file = fs::File::options()
        .write(true)
        .open(dir.path().join("a.luau"))
        .unwrap();
    file.set_modified(std::time::SystemTime::now() + Duration::from_secs(5))
        .unwrap();
    assert!(scripts.reload_if_changed());
    assert_eq!(scripts.next_timer(), None);
}

#[test]
fn a_failing_timer_turns_its_plugin_off_and_its_timers_go() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "bad.luau",
        r#"h7.every(1, function() error("boom") end)
h7.after(60000, function() end)"#,
    );
    write(
        dir.path(),
        "good.luau",
        r#"h7.after(60000, function() end)"#,
    );
    let mut scripts = Scripts::load(vec![dir.path().into()]);
    let said = run_until(&mut scripts, |s| {
        s.iter()
            .any(|t| t.contains("the bad plugin was turned off"))
    });
    assert!(said.iter().any(|t| t.contains("boom")), "{said:?}");
    // Only the good plugin's timer is left.
    let next = scripts.next_timer().unwrap();
    assert!(next > Instant::now() + Duration::from_secs(50));
}
