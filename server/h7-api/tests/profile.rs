//! Profiling per VM (design spec 7.1 and 15.6): the time a VM took to
//! make and to load, what loaded it, every entry's count, p95 and max,
//! its heap and its recomputes per second.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::time::Duration;

use h7_api::rt::lazy::{Cause, Trigger};
use h7_api::rt::{Budgets, Entry, Pool, Signal, Vm, VmConfig};
use mlua::MultiValue;

fn config() -> VmConfig {
    VmConfig::new(Budgets::scaled(2000))
}

/// Luau that runs for at least `ms` milliseconds.
fn busy(ms: u64) -> String {
    format!("local t = os.clock() while os.clock() - t < {ms} / 1000 do end")
}

#[test]
fn a_fresh_vm_reports_its_making_and_nothing_else() {
    let vm = Vm::new("a", config()).unwrap();
    let report = vm.profile();
    assert_eq!(report.plugin, "a");
    assert!(report.created > Duration::ZERO);
    assert_eq!(report.load, Duration::ZERO);
    assert_eq!(report.trigger, None);
    assert_eq!(report.calls, 0);
    assert!(report.entries.is_empty());
    assert_eq!(report.heap, vm.heap());
    assert!(report.heap > 0);
}

#[test]
fn load_time_and_the_trigger_that_loaded_it() {
    let mut vm = Vm::new("usage", config()).unwrap();
    vm.loaded_by(&Cause::Trigger(Trigger::parse("command:usage").unwrap()));
    vm.exec(Entry::Load, "init.luau", &busy(5)).unwrap();
    vm.exec(Entry::Load, "util.luau", "x = 1").unwrap();
    let report = vm.profile();
    assert!(report.load >= Duration::from_millis(5), "{:?}", report.load);
    assert_eq!(report.trigger.as_deref(), Some("command:/usage"));
    // Loading is not a call.
    assert_eq!(report.calls, 0);

    vm.loaded_by(&Cause::Start);
    assert_eq!(vm.profile().trigger.as_deref(), Some("start (eager)"));
    vm.loaded_by(&Cause::Get {
        by: "agents".into(),
    });
    assert_eq!(vm.profile().trigger.as_deref(), Some("get by agents"));
}

#[test]
fn each_entry_counts_with_its_p95_and_max_slowest_first() {
    let mut vm = Vm::new("a", config()).unwrap();
    for _ in 0..3 {
        vm.run_as(Entry::Key, "command:/usage", |lua| lua.load("x = 1").exec())
            .unwrap();
    }
    let slow = busy(20);
    vm.run_as(Entry::Key, "command:/usage", |lua| lua.load(&slow).exec())
        .unwrap();
    vm.run(Entry::Event, |lua| lua.load("y = 1").exec())
        .unwrap();
    // A failed entry still counts.
    vm.run(Entry::Event, |lua| lua.load("error('no')").exec())
        .unwrap_err();

    let report = vm.profile();
    assert_eq!(report.calls, 6);
    let names: Vec<&str> = report.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["command:/usage", "event"]);
    let usage = &report.entries[0];
    assert_eq!(usage.count, 4);
    assert!(usage.max >= Duration::from_millis(20), "{:?}", usage.max);
    assert_eq!(usage.p95, usage.max);
    assert_eq!(report.entries[1].count, 2);
    assert_eq!(report.max, usage.max);
    assert!(report.p95 <= report.max);
}

/// Loads `signal(name)` and `later(name, ...)`, which fires the host
/// signal `name`. Loads are not calls, so the profile stays empty.
fn hosted(vm: &mut Vm) {
    vm.run(Entry::Load, |lua| {
        let signal_fn = lua.create_function(|lua, name: String| Signal::named(lua, &name))?;
        let later = lua.create_function(|lua, (name, args): (String, MultiValue)| {
            Signal::named(lua, &name)?.fire(lua, args)
        })?;
        lua.load("signal, later = ...")
            .call::<()>((signal_fn, later))
    })
    .unwrap();
}

#[test]
fn delivering_nothing_records_nothing() {
    let mut vm = Vm::new("a", config()).unwrap();
    assert!(vm.deliver().is_empty());
    assert!(vm.deliver().is_empty());
    let report = vm.profile();
    assert_eq!(report.calls, 0);
    assert!(report.entries.is_empty());
}

#[test]
fn delivered_slices_are_named_by_their_signal_and_stale_ones_are_not_kept() {
    let mut vm = Vm::new("a", config()).unwrap();
    hosted(&mut vm);
    vm.exec(
        Entry::Load,
        "init.luau",
        r#"
        signal("Sessions.TurnEnded"):Connect(function() end)
        gone = signal("Sessions.TurnEnded"):Connect(function() end)
        n = h7.Root:Value(0)
        n.Changed:Connect(function() end)
        later("Sessions.TurnEnded")
        n:Set(1)
        "#,
    )
    .unwrap();
    // Disconnected after the firing: its slice is dropped unrun.
    vm.exec(Entry::Load, "init.luau", "gone:Disconnect()")
        .unwrap();
    assert_eq!(vm.pending(), 3);
    assert!(vm.deliver().is_empty());

    let report = vm.profile();
    let mut seen: Vec<(&str, u64)> = (report.entries.iter())
        .map(|e| (e.name.as_str(), e.count))
        .collect();
    seen.sort_unstable();
    // An unnamed signal (`Changed`) keeps the slice's kind.
    assert_eq!(seen, [("Sessions.TurnEnded", 1), ("event", 1)]);
    assert_eq!(report.calls, 2);
}

#[test]
fn recomputes_are_counted_per_second() {
    let mut vm = Vm::new("a", config()).unwrap();
    vm.run(Entry::Load, |lua| {
        lua.load(
            "n = h7.Root:Value(0)
             doubled = h7.Root:Computed(function(use) return use(n) * 2 end)",
        )
        .exec()
    })
    .unwrap();
    let before = vm.profile().recomputes;
    for i in 1..=3 {
        vm.run(Entry::Event, move |lua| {
            lua.load(format!("n:Set({i})")).exec()
        })
        .unwrap();
    }
    let report = vm.profile();
    assert_eq!(report.recomputes - before, 3);
    assert!(report.per_second >= 3, "{}", report.per_second);
}

#[test]
fn the_pool_hands_out_a_report_while_the_vm_lives() {
    let pool = Pool::new(1);
    let vm = pool.spawn("a", config()).unwrap();
    vm.loaded_by(Cause::Start);
    vm.exec(Entry::Load, "init.luau", "x = 1")
        .recv_timeout(Duration::from_secs(20))
        .unwrap()
        .unwrap();
    let report = vm
        .profile()
        .recv_timeout(Duration::from_secs(20))
        .unwrap()
        .expect("a live VM reports");
    assert_eq!(report.trigger.as_deref(), Some("start (eager)"));
    assert!(report.load > Duration::ZERO);
    vm.run_as(Entry::Key, "command:/usage", |lua| lua.load("y = 2").exec())
        .recv_timeout(Duration::from_secs(20))
        .unwrap()
        .unwrap();
    let report = vm
        .profile()
        .recv_timeout(Duration::from_secs(20))
        .unwrap()
        .expect("a live VM reports");
    let names: Vec<(&str, u64)> = (report.entries.iter())
        .map(|e| (e.name.as_str(), e.count))
        .collect();
    assert_eq!(names, [("command:/usage", 1)]);
    pool.remove(&vm);
    assert!(
        vm.profile()
            .recv_timeout(Duration::from_secs(20))
            .unwrap()
            .is_none()
    );
}
