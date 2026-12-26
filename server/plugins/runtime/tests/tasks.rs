#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `Tasks` in the VM: the frozen v2 surface (apis/tasks/Tasks.d.luau,
//! milliseconds), timers as `Outgoing::Timer` that the host wakes with
//! `tasks::fire`.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use h7_plugins_runtime::bridge::{self, LocalFn};
use h7_plugins_runtime::outbox::{CallId, Outbox, Outgoing};
use h7_plugins_runtime::rt::{Budgets, Entry, Fault, Vm, VmConfig};
use h7_plugins_runtime::{future, tasks};

const TASKS_D_LUAU: &str = include_str!("../types/Tasks.d.luau");

fn vm() -> (Vm, tokio::sync::mpsc::Receiver<Outgoing>) {
    vm_with(Budgets::default(), None)
}

fn vm_with(
    budgets: Budgets,
    clock: Option<tasks::Clock>,
) -> (Vm, tokio::sync::mpsc::Receiver<Outgoing>) {
    let locals: Vec<(&'static str, LocalFn)> = vec![("Tasks", Arc::new(tasks::tasks_table))];
    let config =
        VmConfig::new(budgets).with_get_service(bridge::get_service(Default::default(), locals));
    let mut vm = Vm::new("p", config).unwrap();
    let (outbox, rx) = Outbox::channel(64);
    vm.run(Entry::Load, |lua| {
        outbox.install(lua);
        if let Some(clock) = clock {
            tasks::set_clock(lua, clock);
        }
        future::install(lua)
    })
    .unwrap();
    (vm, rx)
}

/// Delivers until nothing is queued; returns every fault.
fn deliver_all(vm: &mut Vm) -> Vec<Fault> {
    let mut faults = Vec::new();
    for _ in 0..64 {
        faults.extend(vm.deliver());
        if !vm.has_work() {
            return faults;
        }
    }
    panic!("still work after 64 deliveries");
}

fn exec(vm: &mut Vm, source: &str) {
    vm.run(Entry::Event, |lua| lua.load(source).exec()).unwrap();
}

fn eval<T: mlua::FromLuaMulti>(vm: &mut Vm, source: &str) -> T {
    vm.run(Entry::Event, |lua| lua.load(source).eval::<T>())
        .unwrap()
}

/// Runs what firings queued; the plugin raised nothing.
fn deliver_clean(vm: &mut Vm) {
    let faults = vm.deliver();
    assert!(faults.is_empty(), "unexpected faults: {faults:?}");
}

fn next_timer(rx: &mut tokio::sync::mpsc::Receiver<Outgoing>) -> (CallId, Duration) {
    match rx.try_recv().unwrap() {
        Outgoing::Timer { id, after } => (id, after),
        other => panic!("expected a timer, got {other:?}"),
    }
}

fn fire(vm: &mut Vm, id: CallId) {
    vm.run(Entry::Event, |lua| tasks::fire(lua, id)).unwrap();
}

fn error_text(fault: Fault) -> String {
    match fault {
        Fault::Error(text) => text,
        other => panic!("expected an error, got {other:?}"),
    }
}

#[test]
fn delay_posts_a_timer_and_fire_runs_the_function_once() {
    let (mut vm, mut rx) = vm();
    exec(
        &mut vm,
        "N = 0; h7:GetService('Tasks'):Delay(500, function() N += 1 end)",
    );
    let (id, after) = next_timer(&mut rx);
    assert_eq!(after, Duration::from_millis(500));
    fire(&mut vm, id);
    deliver_clean(&mut vm);
    fire(&mut vm, id);
    deliver_clean(&mut vm);
    assert_eq!(eval::<i64>(&mut vm, "return N"), 1);
}

#[test]
fn every_repeats_until_removed() {
    let (mut vm, mut rx) = vm();
    exec(
        &mut vm,
        "N = 0; H = h7:GetService('Tasks'):Every(1, function() N += 1 end)",
    );
    let (id, after) = next_timer(&mut rx);
    assert_eq!(after, tasks::MIN_EVERY, "a shorter Every is raised");
    fire(&mut vm, id);
    deliver_clean(&mut vm);
    let (again, after) = next_timer(&mut rx);
    assert_ne!(again, id);
    assert_eq!(after, tasks::MIN_EVERY);
    exec(&mut vm, "H:Remove()");
    fire(&mut vm, again);
    deliver_clean(&mut vm);
    assert_eq!(eval::<i64>(&mut vm, "return N"), 1);
    assert!(rx.try_recv().is_err(), "a removed Every posts nothing");
}

#[test]
fn a_remove_inside_the_every_callback_stops_it() {
    let (mut vm, mut rx) = vm();
    exec(
        &mut vm,
        "N = 0; H = h7:GetService('Tasks'):Every(1000, function() N += 1; H:Remove() end)",
    );
    let (id, _) = next_timer(&mut rx);
    fire(&mut vm, id);
    deliver_clean(&mut vm);
    let (again, _) = next_timer(&mut rx);
    fire(&mut vm, again);
    deliver_clean(&mut vm);
    assert_eq!(eval::<i64>(&mut vm, "return N"), 1);
    assert!(eval::<bool>(&mut vm, "return H:Next() == nil"));
}

#[test]
fn now_and_next_read_the_fake_clock() {
    let t = Rc::new(Cell::new(5_000.0));
    let clock: tasks::Clock = {
        let t = Rc::clone(&t);
        Rc::new(move || t.get())
    };
    let (mut vm, _rx) = vm_with(Budgets::default(), Some(clock));
    assert_eq!(
        eval::<f64>(&mut vm, "return h7:GetService('Tasks'):Now()"),
        5_000.0
    );
    t.set(7_000.0);
    let next: f64 = eval(
        &mut vm,
        "return h7:GetService('Tasks'):Delay(500, function() end):Next()",
    );
    assert_eq!(next, 7_500.0);
}

#[test]
fn now_is_wall_clock_ms() {
    let (mut vm, _rx) = vm();
    let now: f64 = eval(&mut vm, "return h7:GetService('Tasks'):Now()");
    assert!(now > 1.7e12);
    assert_eq!(now.fract(), 0.0, "whole milliseconds");
}

#[test]
fn waits_clamp_and_a_nan_is_a_bad_argument() {
    let (mut vm, mut rx) = vm();
    exec(&mut vm, "h7:GetService('Tasks'):Delay(-5, function() end)");
    assert_eq!(next_timer(&mut rx).1, Duration::ZERO);
    exec(&mut vm, "h7:GetService('Tasks'):Sleep(1e15)");
    assert_eq!(next_timer(&mut rx).1, tasks::MAX_DELAY);
    exec(
        &mut vm,
        "h7:GetService('Tasks'):Every(1e15, function() end)",
    );
    assert_eq!(next_timer(&mut rx).1, tasks::MAX_DELAY);
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("h7:GetService('Tasks'):Delay(0/0, function() end)")
                .exec()
        })
        .unwrap_err();
    assert!(error_text(err).contains("h7/bad_argument"));
    assert!(rx.try_recv().is_err(), "a refused Delay posts nothing");
}

#[test]
fn a_dot_call_is_a_bad_argument() {
    let (mut vm, _rx) = vm();
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("h7:GetService('Tasks').Delay(10, function() end)")
                .exec()
        })
        .unwrap_err();
    let text = error_text(err);
    assert!(text.contains("h7/bad_argument"), "{text}");
    assert!(text.contains("Tasks:Delay"), "{text}");
}

#[test]
fn remove_stops_a_delay_and_next_reports_the_due_time() {
    let (mut vm, mut rx) = vm();
    exec(
        &mut vm,
        "N = 0; T = h7:GetService('Tasks'):Delay(500, function() N += 1 end)",
    );
    let (id, _) = next_timer(&mut rx);
    let (next, now): (f64, f64) = eval(&mut vm, "return T:Next(), h7:GetService('Tasks'):Now()");
    assert!(next > now + 400.0 && next <= now + 500.0, "{next} vs {now}");
    exec(&mut vm, "T:Remove(); T:Remove()");
    assert!(eval::<bool>(&mut vm, "return T:Next() == nil"));
    fire(&mut vm, id);
    deliver_clean(&mut vm);
    assert_eq!(eval::<i64>(&mut vm, "return N"), 0);
}

#[test]
fn a_fired_delay_has_no_next() {
    let (mut vm, mut rx) = vm();
    exec(
        &mut vm,
        "T = h7:GetService('Tasks'):Delay(10, function() end)",
    );
    let (id, _) = next_timer(&mut rx);
    fire(&mut vm, id);
    deliver_clean(&mut vm);
    assert!(eval::<bool>(&mut vm, "return T:Next() == nil"));
}

#[test]
fn fire_without_tasks_or_for_an_unknown_id_does_nothing() {
    let (mut vm, _rx) = vm();
    fire(&mut vm, 12345);
    deliver_clean(&mut vm);
    exec(&mut vm, "h7:GetService('Tasks')");
    fire(&mut vm, 12345);
    deliver_clean(&mut vm);
}

#[test]
fn sleep_settles_when_its_timer_fires() {
    let (mut vm, mut rx) = vm();
    exec(
        &mut vm,
        "local T = h7:GetService('Tasks')
         T:Spawn(function() T:Sleep(100):Await(); Done = true end)",
    );
    deliver_clean(&mut vm);
    let (id, after) = next_timer(&mut rx);
    assert_eq!(after, Duration::from_millis(100));
    assert!(eval::<bool>(&mut vm, "return Done == nil"), "it waits");
    // What the actor does for every timer letter.
    vm.run(Entry::Event, |lua| {
        tasks::fire(lua, id)?;
        future::settle(lua, id, Ok(mlua::Value::Nil))
    })
    .unwrap();
    deliver_clean(&mut vm);
    assert!(eval::<bool>(&mut vm, "return Done == true"));
}

#[test]
fn spawn_runs_after_the_entry_and_its_future_has_the_result() {
    let (mut vm, _rx) = vm();
    exec(
        &mut vm,
        "local T = h7:GetService('Tasks')
         Ran = false
         F = T:Spawn(function(a, b) Ran = true; return a + b end, 3, 4)
         F:Then(function(v, e) Got = v end)
         RanAtOnce = Ran",
    );
    assert!(!eval::<bool>(&mut vm, "return RanAtOnce"));
    deliver_clean(&mut vm);
    assert_eq!(eval::<String>(&mut vm, "return F:State()"), "done");
    assert_eq!(eval::<i64>(&mut vm, "return Got"), 7);
}

#[test]
fn a_spawn_that_returns_nothing_is_done_with_nil() {
    let (mut vm, _rx) = vm();
    exec(&mut vm, "F = h7:GetService('Tasks'):Spawn(function() end)");
    deliver_clean(&mut vm);
    assert_eq!(eval::<String>(&mut vm, "return F:State()"), "done");
}

#[test]
fn an_awaited_spawn_failure_fails_the_future_and_is_not_a_fault() {
    let (mut vm, _rx) = vm();
    exec(
        &mut vm,
        "local T = h7:GetService('Tasks')
         local F
         T:Spawn(function()
             local _, e = F:Await()
             Code, Message = e.code, e.message
         end)
         F = T:Spawn(function() error('demo/broke: it broke') end)",
    );
    deliver_clean(&mut vm);
    assert_eq!(eval::<String>(&mut vm, "return Code"), "demo/broke");
    assert_eq!(eval::<String>(&mut vm, "return Message"), "it broke");
}

#[test]
fn a_spawn_failure_taken_with_then_is_not_a_fault() {
    let (mut vm, _rx) = vm();
    exec(
        &mut vm,
        "F = h7:GetService('Tasks'):Spawn(function() error({ code = 'demo/table', message = 'as a table' }) end)
         F:Then(function(_, e) Code, Message = e.code, e.message end)",
    );
    deliver_clean(&mut vm);
    assert_eq!(eval::<String>(&mut vm, "return F:State()"), "failed");
    assert_eq!(eval::<String>(&mut vm, "return Code"), "demo/table");
    assert_eq!(eval::<String>(&mut vm, "return Message"), "as a table");
}

#[test]
fn an_unobserved_spawn_failure_is_a_fault() {
    let (mut vm, _rx) = vm();
    exec(
        &mut vm,
        "F = h7:GetService('Tasks'):Spawn(function() error('plain') end)",
    );
    let faults = vm.deliver();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(faults[0].counts());
    let text = faults[0].to_string();
    assert!(text.contains("h7/task_failed"), "{text}");
    assert!(text.contains("plain"), "{text}");
    assert_eq!(eval::<String>(&mut vm, "return F:State()"), "failed");
    // A late Then still sees the failure, and is not a fault.
    exec(&mut vm, "F:Then(function(_, e) Code = e.code end)");
    deliver_clean(&mut vm);
    assert_eq!(eval::<String>(&mut vm, "return Code"), "h7/task_failed");
}

#[test]
fn a_rust_error_inside_a_spawn_keeps_its_code() {
    let (mut vm, _rx) = vm();
    exec(
        &mut vm,
        "local T = h7:GetService('Tasks')
         F = T:Spawn(function() T:Delay(0/0, function() end) end)
         F:Then(function(_, e) Code = e.code end)",
    );
    deliver_clean(&mut vm);
    assert_eq!(eval::<String>(&mut vm, "return Code"), "h7/bad_argument");
}

#[test]
fn a_timer_callback_error_is_a_fault() {
    let (mut vm, mut rx) = vm();
    exec(
        &mut vm,
        "h7:GetService('Tasks'):Delay(10, function() error('demo/boom: timer') end)",
    );
    let (id, _) = next_timer(&mut rx);
    fire(&mut vm, id);
    let faults = vm.deliver();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(faults[0].to_string().contains("demo/boom"));
}

#[test]
fn debounce_fires_once_after_a_burst() {
    let (mut vm, mut rx) = vm();
    exec(
        &mut vm,
        "N = 0
         D = h7:GetService('Tasks'):Debounce(200, function() N += 1 end)
         D(); D(); D()",
    );
    let (a, after) = next_timer(&mut rx);
    assert_eq!(after, Duration::from_millis(200));
    let (b, _) = next_timer(&mut rx);
    let (c, _) = next_timer(&mut rx);
    fire(&mut vm, a);
    fire(&mut vm, b);
    deliver_clean(&mut vm);
    assert_eq!(eval::<i64>(&mut vm, "return N"), 0);
    fire(&mut vm, c);
    deliver_clean(&mut vm);
    assert_eq!(eval::<i64>(&mut vm, "return N"), 1);
    exec(&mut vm, "D()");
    let (d, _) = next_timer(&mut rx);
    fire(&mut vm, d);
    deliver_clean(&mut vm);
    assert_eq!(eval::<i64>(&mut vm, "return N"), 2);
}

#[test]
fn too_many_timers_throws_too_many() {
    let (mut vm, _rx) = vm();
    let src = format!(
        "local T = h7:GetService('Tasks')
         for i = 1, {} do T:Delay(1000, function() end) end",
        tasks::MAX_TIMERS
    );
    exec(&mut vm, &src);
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("h7:GetService('Tasks'):Delay(1000, function() end)")
                .exec()
        })
        .unwrap_err();
    let text = error_text(err);
    assert!(text.contains("h7/too_many"), "{text}");
    // A pending Debounce counts as a timer too.
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("h7:GetService('Tasks'):Debounce(10, function() end)()")
                .exec()
        })
        .unwrap_err();
    assert!(error_text(err).contains("h7/too_many"));
}

#[test]
fn a_removed_timer_frees_its_place() {
    let (mut vm, _rx) = vm();
    let src = format!(
        "local T = h7:GetService('Tasks')
         for i = 1, {} do Last = T:Delay(1000, function() end) end
         Last:Remove()
         Again = T:Delay(1000, function() end)",
        tasks::MAX_TIMERS
    );
    exec(&mut vm, &src);
    assert!(eval::<bool>(&mut vm, "return Again:Next() ~= nil"));
}

#[test]
fn too_many_sleeps_throws_too_many() {
    let (mut vm, _rx) = vm();
    let src = format!(
        "local T = h7:GetService('Tasks')
         for i = 1, {} do T:Sleep(1000) end",
        tasks::MAX_SLEEPS
    );
    exec(&mut vm, &src);
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("h7:GetService('Tasks'):Sleep(1000)").exec()
        })
        .unwrap_err();
    assert!(error_text(err).contains("h7/too_many"));
}

#[test]
fn too_many_spawns_throws_too_many_until_they_finish() {
    let (mut vm, _rx) = vm();
    let src = format!(
        "local T = h7:GetService('Tasks')
         for i = 1, {} do T:Spawn(function() end) end",
        tasks::MAX_TASKS
    );
    exec(&mut vm, &src);
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("h7:GetService('Tasks'):Spawn(function() end)")
                .exec()
        })
        .unwrap_err();
    assert!(error_text(err).contains("h7/too_many"));
    deliver_clean(&mut vm);
    exec(&mut vm, "h7:GetService('Tasks'):Spawn(function() end)");
    deliver_clean(&mut vm);
}

/// Source that spawns as many tasks as a plugin may hold, then one more
/// that must succeed only if every earlier place was freed.
fn spawn_max(extra: &str) -> String {
    format!(
        "local T = h7:GetService('Tasks')
         for i = 1, {} do T:Spawn(function() end) end
         {extra}",
        tasks::MAX_TASKS
    )
}

#[test]
fn an_overrun_in_a_spawn_fails_its_future_and_frees_its_place() {
    let (mut vm, _rx) = vm_with(Budgets::scaled(50), None);
    exec(
        &mut vm,
        "local T = h7:GetService('Tasks')
         F = T:Spawn(function() while true do end end)
         T:Spawn(function() local _, e = F:Await(); Code = e.code end)",
    );
    let faults = deliver_all(&mut vm);
    assert!(
        faults.iter().any(|f| matches!(f, Fault::Timeout { .. })),
        "the overrun is still a fault: {faults:?}"
    );
    assert_eq!(eval::<String>(&mut vm, "return F:State()"), "failed");
    assert_eq!(eval::<String>(&mut vm, "return Code"), "h7/task_failed");
    // Its place is free: a full set of spawns fits again.
    exec(&mut vm, &spawn_max(""));
    deliver_clean(&mut vm);
}

#[test]
fn a_bad_yield_in_a_spawn_fails_its_future_and_frees_its_place() {
    let (mut vm, _rx) = vm();
    exec(
        &mut vm,
        "local T = h7:GetService('Tasks')
         F = T:Spawn(function() coroutine.yield() end)
         F:Then(function(_, e) Code = e.code end)",
    );
    let faults = deliver_all(&mut vm);
    assert_eq!(faults.len(), 1, "the bad yield is a fault: {faults:?}");
    assert!(faults[0].to_string().contains("h7/not_async"), "{faults:?}");
    assert_eq!(eval::<String>(&mut vm, "return F:State()"), "failed");
    assert_eq!(eval::<String>(&mut vm, "return Code"), "h7/not_async");
    exec(&mut vm, &spawn_max(""));
    deliver_clean(&mut vm);
}

#[test]
fn a_failure_awaited_after_another_future_is_not_a_fault() {
    let (mut vm, _rx) = vm();
    exec(
        &mut vm,
        "local T = h7:GetService('Tasks')
         T:Spawn(function()
             local a = T:Spawn(function() return 1 end)
             local b = T:Spawn(function() error('demo/later: handled') end)
             a:Await()
             local _, e = b:Await()
             Code = e.code
         end)",
    );
    deliver_clean(&mut vm);
    assert_eq!(eval::<String>(&mut vm, "return Code"), "demo/later");
}

#[test]
fn each_unobserved_failure_counts_once() {
    let (mut vm, _rx) = vm();
    exec(
        &mut vm,
        "local T = h7:GetService('Tasks')
         T:Spawn(function() error('demo/one: a') end)
         T:Spawn(function() error('demo/two: b') end)",
    );
    let faults = deliver_all(&mut vm);
    assert_eq!(faults.len(), 2, "{faults:?}");
    let text = format!("{faults:?}");
    assert!(
        text.contains("demo/one") && text.contains("demo/two"),
        "{text}"
    );
    deliver_clean(&mut vm);
}

#[test]
fn a_cancelled_spawn_never_runs_and_frees_its_place() {
    let (mut vm, _rx) = vm();
    let src = format!(
        "local T = h7:GetService('Tasks')
         for i = 1, {} do T:Spawn(function() end) end
         Ran = false
         F = T:Spawn(function() Ran = true end)",
        tasks::MAX_TASKS - 1
    );
    exec(&mut vm, &src);
    exec(&mut vm, "F:Cancel()");
    // The cancelled one gives its place back before it would have run.
    exec(&mut vm, "G = h7:GetService('Tasks'):Spawn(function() end)");
    deliver_clean(&mut vm);
    assert!(!eval::<bool>(&mut vm, "return Ran"));
    assert_eq!(eval::<String>(&mut vm, "return F:State()"), "cancelled");
    assert_eq!(eval::<String>(&mut vm, "return G:State()"), "done");
    exec(&mut vm, &spawn_max(""));
    deliver_clean(&mut vm);
}

#[test]
fn a_cancelled_running_spawn_stops_at_its_next_await() {
    let (mut vm, mut rx) = vm();
    exec(
        &mut vm,
        "local T = h7:GetService('Tasks')
         Steps = 0
         F = T:Spawn(function()
             Steps += 1
             T:Sleep(100):Await()
             Steps += 1
         end)",
    );
    deliver_clean(&mut vm);
    let (id, _) = next_timer(&mut rx);
    exec(&mut vm, "F:Cancel()");
    vm.run(Entry::Event, |lua| {
        tasks::fire(lua, id)?;
        future::settle(lua, id, Ok(mlua::Value::Nil))
    })
    .unwrap();
    deliver_clean(&mut vm);
    assert_eq!(eval::<i64>(&mut vm, "return Steps"), 1);
    assert_eq!(eval::<String>(&mut vm, "return F:State()"), "cancelled");
    exec(&mut vm, &spawn_max(""));
    deliver_clean(&mut vm);
}

#[test]
fn cancelled_sleeps_give_their_places_back() {
    let (mut vm, _rx) = vm();
    let src = format!(
        "local T = h7:GetService('Tasks')
         for i = 1, {} do T:Sleep(1000):Cancel() end
         Last = T:Sleep(1000)",
        tasks::MAX_SLEEPS
    );
    exec(&mut vm, &src);
    assert_eq!(eval::<String>(&mut vm, "return Last:State()"), "pending");
}

#[test]
fn the_tasks_table_is_read_only() {
    let (mut vm, _rx) = vm();
    assert!(
        vm.run(Entry::Event, |lua| {
            lua.load("h7:GetService('Tasks').Delay = nil").exec()
        })
        .is_err()
    );
}

#[test]
fn the_new_codes_are_registered() {
    for code in [tasks::TOO_MANY, tasks::TASK_FAILED] {
        assert!(
            h7_errors::BUILTIN.iter().any(|spec| spec.code == code),
            "{code} is not in h7_errors::BUILTIN"
        );
    }
}

#[test]
fn tasks_d_luau_declares_the_v2_methods() {
    for needle in [
        "declare extern type Tasks with",
        "function Delay(self, ms: number, fn: () -> ()): Timer",
        "function Every(self, ms: number, fn: () -> ()): Timer",
        "Spawn: (<T>(self: Tasks, fn: () -> T) -> Future<T>)",
        "function Sleep(self, ms: number): Future<nil>",
        "function Debounce(self, ms: number, fn: () -> ()): () -> ()",
        "function Now(self): number",
        "h7/too_many",
    ] {
        assert!(
            TASKS_D_LUAU.contains(needle),
            "Tasks.d.luau lacks {needle:?}"
        );
    }
    assert!(
        !TASKS_D_LUAU.contains("h7/deadline_exceeded"),
        "the wall cap is not built in 0.6.0"
    );
}
