//! Signals (design spec 4.2): `Connect`, `Once`, `Wait` and
//! `Disconnect`; handlers run as tasks after the firing code returns, each
//! under the event budget; unloading drops every connection.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::time::Duration;

use h7_api::rt::{
    Budgets, DELIVER_BUDGETS, Entry, Fault, MAX_DELIVERIES, Signal, Vm, VmConfig, signal,
};
use mlua::{Function, Lua, MultiValue, Value};

/// Budgets short enough for a test: every entry 100 ms.
fn vm() -> Vm {
    let mut budgets = Budgets::scaled(100);
    budgets.heap = 16 << 20;
    Vm::new("p", VmConfig::new(budgets)).unwrap()
}

/// The globals the chunks use: `signal(name)`, and `later(name, ...)`,
/// which fires the host signal `name` (handlers only queue).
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

fn exec(vm: &mut Vm, source: &str) -> Result<(), Fault> {
    vm.exec(Entry::Event, "init.luau", source)
}

fn eval<T: mlua::FromLuaMulti + 'static>(vm: &mut Vm, source: &str) -> T {
    let source = source.to_string();
    vm.run(Entry::Call, move |lua| lua.load(source).eval::<T>())
        .unwrap()
}

#[test]
fn handlers_run_after_the_firing_code_returns() {
    let mut vm = vm();
    hosted(&mut vm);
    exec(
        &mut vm,
        r#"
        seen = {}
        signal("A"):Connect(function(x) table.insert(seen, x) end)
        later("A", "one")
        inside = #seen
        "#,
    )
    .unwrap();
    assert_eq!(eval::<i64>(&mut vm, "return inside"), 0);
    assert_eq!(vm.pending(), 1);
    assert!(vm.deliver().is_empty());
    assert_eq!(vm.pending(), 0);
    assert_eq!(
        eval::<String>(&mut vm, "return table.concat(seen, ',')"),
        "one"
    );
}

#[test]
fn an_error_in_one_handler_is_a_fault_and_the_next_still_runs() {
    let mut vm = vm();
    hosted(&mut vm);
    exec(
        &mut vm,
        r#"
        ran = false
        signal("A"):Connect(function() error("boom") end)
        signal("A"):Connect(function() ran = true end)
        later("A")
        "#,
    )
    .unwrap();
    let faults = vm.deliver();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(matches!(&faults[0], Fault::Error(text) if text.contains("boom")));
    assert!(eval::<bool>(&mut vm, "return ran"));
}

#[test]
fn each_handler_has_its_own_event_budget() {
    let mut vm = vm();
    hosted(&mut vm);
    exec(
        &mut vm,
        r#"
        ran = false
        signal("A"):Connect(function() while true do end end)
        signal("A"):Connect(function() ran = true end)
        later("A")
        "#,
    )
    .unwrap();
    // The loop uses its 100 ms of CPU time, which a loaded machine can
    // stretch past the delivery's total on the wall clock: the second
    // handler then stays queued for the next delivery, as it should.
    let mut faults = vm.deliver();
    for _ in 0..10 {
        if vm.pending() == 0 {
            break;
        }
        faults.extend(vm.deliver());
    }
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(
        matches!(&faults[0], Fault::Timeout { budget, .. } if *budget == Duration::from_millis(100))
    );
    assert!(eval::<bool>(&mut vm, "return ran"));
}

#[test]
fn a_waiting_task_resumes_as_a_new_slice_with_its_own_budget() {
    let mut vm = vm();
    hosted(&mut vm);
    exec(
        &mut vm,
        r#"
        signal("A"):Connect(function()
            local n = signal("B"):Wait()
            result = n * 2
        end)
        later("A")
        "#,
    )
    .unwrap();
    assert!(vm.deliver().is_empty());
    assert_eq!(eval::<Value>(&mut vm, "return result"), Value::Nil);
    exec(&mut vm, r#"later("B", 21)"#).unwrap();
    assert!(vm.deliver().is_empty());
    assert_eq!(eval::<i64>(&mut vm, "return result"), 42);
}

#[test]
fn wait_outside_a_task_fails() {
    let mut vm = vm();
    hosted(&mut vm);
    let fault = exec(&mut vm, r#"signal("A"):Wait()"#).unwrap_err();
    assert!(
        matches!(&fault, Fault::Error(text) if text.contains("h7/not_async")),
        "{fault:?}"
    );
}

#[test]
fn wait_inside_a_coroutine_of_the_task_fails() {
    let mut vm = vm();
    hosted(&mut vm);
    exec(
        &mut vm,
        r#"
        signal("A"):Connect(function()
            coroutine.wrap(function() signal("B"):Wait() end)()
        end)
        later("A")
        "#,
    )
    .unwrap();
    let faults = vm.deliver();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(matches!(&faults[0], Fault::Error(text) if text.contains("h7/not_async")));
}

#[test]
fn a_task_cannot_yield_except_by_waiting() {
    let mut vm = vm();
    hosted(&mut vm);
    exec(
        &mut vm,
        r#"
        signal("A"):Connect(function() coroutine.yield("sneaky") end)
        later("A")
        "#,
    )
    .unwrap();
    let faults = vm.deliver();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(matches!(&faults[0], Fault::Error(text) if text.contains("h7/not_async")));
}

#[test]
fn only_h7_resumes_a_waiting_task() {
    let mut vm = vm();
    hosted(&mut vm);
    exec(
        &mut vm,
        r#"
        signal("A"):Connect(function()
            parked = coroutine.running()
            signal("B"):Wait()
            woke = true
        end)
        later("A")
        "#,
    )
    .unwrap();
    assert!(vm.deliver().is_empty());
    // The plugin resumes its own parked task: that slice fails, and the
    // task does not go on.
    let ok = eval::<bool>(&mut vm, "return (coroutine.resume(parked, 'fake'))");
    assert!(!ok);
    exec(&mut vm, r#"later("B")"#).unwrap();
    vm.deliver();
    assert_eq!(eval::<Value>(&mut vm, "return woke"), Value::Nil);
}

#[test]
fn a_pcall_around_wait_does_not_get_past_the_check() {
    let mut vm = vm();
    hosted(&mut vm);
    exec(
        &mut vm,
        r#"
        signal("A"):Connect(function()
            parked = coroutine.running()
            caught = select(2, pcall(function() signal("B"):Wait() end))
            stolen = coroutine.yield("plain")
            woke = true
        end)
        signal("C"):Connect(function()
            coroutine.resume(parked, "fake")
        end)
        later("A")
        "#,
    )
    .unwrap();
    assert!(vm.deliver().is_empty());
    // Another task resumes the parked one: its Wait fails inside its own
    // pcall, and it is no longer parked.
    exec(&mut vm, r#"later("C")"#).unwrap();
    assert!(vm.deliver().is_empty());
    let caught: String = eval(&mut vm, "return tostring(caught)");
    assert!(caught.contains("h7/not_async"), "{caught}");
    // A firing of B does not resume it at its bare yield.
    exec(&mut vm, r#"later("B", "real")"#).unwrap();
    assert!(vm.deliver().is_empty());
    assert_eq!(eval::<Value>(&mut vm, "return stolen"), Value::Nil);
    assert_eq!(eval::<Value>(&mut vm, "return woke"), Value::Nil);
}

#[test]
fn a_handler_that_holds_its_own_connection_is_freed_after_disconnect() {
    // Budgets that a debug build stays within.
    let mut budgets = Budgets::scaled(10_000);
    budgets.heap = 64 << 20;
    let mut vm = Vm::new("p", VmConfig::new(budgets)).unwrap();
    hosted(&mut vm);
    let grow = |vm: &mut Vm, capture: bool| -> usize {
        let (body, once) = if capture {
            ("c:Disconnect() local _ = t", "local _ = t o = o")
        } else {
            ("local _ = t", "local _ = t")
        };
        let source = format!(
            r#"
            for i = 1, 4000 do
                local t = table.create(10, i)
                local c
                c = signal("A"):Connect(function() {body} end)
                c:Disconnect()
                if i % 8 == 0 then
                    local o
                    o = signal("A"):Once(function() {once} end)
                end
            end
            later("A")
            "#
        );
        let collect = |vm: &mut Vm| {
            vm.run(Entry::Call, |lua| {
                lua.gc_collect().and_then(|()| lua.gc_collect())
            })
            .unwrap();
        };
        collect(vm);
        let before = vm.heap();
        exec(vm, &source).unwrap();
        assert!(vm.deliver().is_empty());
        assert_eq!(vm.pending(), 0);
        collect(vm);
        vm.heap().saturating_sub(before)
    };
    let plain = grow(&mut vm, false);
    let captured = grow(&mut vm, true);
    assert!(
        captured < plain + (256 << 10),
        "capturing grew the heap by {captured} bytes, not capturing by {plain}"
    );
}

#[test]
fn one_delivery_stops_after_a_total_time() {
    let mut vm = vm();
    hosted(&mut vm);
    exec(
        &mut vm,
        r#"
        count = 0
        signal("A"):Connect(function()
            count += 1
            local start = os.clock()
            while os.clock() - start < 0.03 do end
            later("A")
        end)
        later("A")
        "#,
    )
    .unwrap();
    let start = std::time::Instant::now();
    assert!(vm.deliver().is_empty());
    let took = start.elapsed();
    // Five event budgets of 100 ms, and the slice that ran past them.
    assert!(
        took < Duration::from_millis(100 * DELIVER_BUDGETS as u64 + 400),
        "{took:?}"
    );
    let count: i64 = eval(&mut vm, "return count");
    assert!(count < MAX_DELIVERIES as i64, "{count}");
    assert_eq!(vm.pending(), 1);
}

#[test]
fn a_handler_that_fires_its_own_signal_does_not_hold_the_worker() {
    let mut vm = vm();
    hosted(&mut vm);
    exec(
        &mut vm,
        r#"
        count = 0
        signal("A"):Connect(function() count += 1 later("A") end)
        later("A")
        "#,
    )
    .unwrap();
    assert!(vm.deliver().is_empty());
    assert_eq!(eval::<i64>(&mut vm, "return count"), MAX_DELIVERIES as i64);
    // The rest waits for the next delivery.
    assert_eq!(vm.pending(), 1);
}

#[test]
fn unloading_drops_every_connection_and_queued_task() {
    let mut vm = vm();
    hosted(&mut vm);
    exec(
        &mut vm,
        r#"
        conn = signal("A"):Connect(function() end)
        signal("A"):Connect(function() signal("B"):Wait() end)
        later("A")
        "#,
    )
    .unwrap();
    let held: Signal = vm.run(Entry::Call, |lua| Signal::named(lua, "A")).unwrap();
    assert_eq!(held.connections(), 2);
    vm.run(Entry::Call, |lua| {
        signal::unload(lua);
        Ok(())
    })
    .unwrap();
    assert_eq!(held.connections(), 0);
    assert_eq!(vm.pending(), 0);
    assert!(!eval::<bool>(&mut vm, "return conn.Connected"));
    // Firing after unload queues nothing.
    exec(&mut vm, r#"later("A")"#).unwrap();
    assert_eq!(vm.pending(), 0);
}

#[test]
fn dropping_the_vm_drops_its_connections() {
    let mut vm = vm();
    hosted(&mut vm);
    exec(&mut vm, r#"signal("A"):Connect(function() end)"#).unwrap();
    let held: Signal = vm.run(Entry::Call, |lua| Signal::named(lua, "A")).unwrap();
    assert_eq!(held.connections(), 1);
    drop(vm);
    assert_eq!(held.connections(), 0);
}

#[test]
fn a_vm_killed_by_out_of_memory_drops_its_connections() {
    // Filling the heap can take longer than 100 ms on a slow runner.
    let mut budgets = Budgets::scaled(100);
    budgets.heap = 16 << 20;
    budgets.event = Duration::from_secs(5);
    let mut vm = Vm::new("p", VmConfig::new(budgets)).unwrap();
    hosted(&mut vm);
    exec(&mut vm, r#"signal("A"):Connect(function() end)"#).unwrap();
    let held: Signal = vm.run(Entry::Call, |lua| Signal::named(lua, "A")).unwrap();
    let fault = exec(
        &mut vm,
        "local t = {} for i = 1, 1e9 do t[i] = string.rep('x', 1024) .. i end",
    )
    .unwrap_err();
    assert_eq!(fault, Fault::OutOfMemory);
    assert_eq!(held.connections(), 0);

    // The VM loaded again: the old signal's VM is gone, so firing it
    // there queues nothing.
    let mut fresh = self::vm();
    hosted(&mut fresh);
    exec(&mut fresh, r#"signal("A"):Connect(function() end)"#).unwrap();
    fresh.run(Entry::Call, |lua| held.fire(lua, ())).unwrap();
    assert_eq!(fresh.pending(), 0);
    assert!(fresh.deliver().is_empty());
    assert!(fresh.alive());
}

/// describe, it and expect, enough for the spec: failures are collected
/// in `failures`, and `ran` counts the `it` blocks.
const HARNESS: &str = r#"
local signal_fn, later_fn, idle_fn = ...
failures = {}
ran = 0
local prefix = ""
function describe(name, body)
    local outer = prefix
    prefix = outer .. name .. " "
    body()
    prefix = outer
end
function it(name, body)
    ran += 1
    local ok, err = pcall(body)
    if not ok then
        table.insert(failures, prefix .. name .. ": " .. tostring(err))
    end
end
local function same(a, b)
    if type(a) ~= "table" or type(b) ~= "table" then
        return a == b
    end
    for k, v in a do
        if not same(v, b[k]) then return false end
    end
    for k in b do
        if a[k] == nil then return false end
    end
    return true
end
local function show(v)
    if type(v) ~= "table" then return tostring(v) end
    local parts = {}
    for _, item in v do table.insert(parts, show(item)) end
    return "{" .. table.concat(parts, ", ") .. "}"
end
function expect(actual)
    return {
        toBe = function(want)
            if actual ~= want then
                error("expected " .. show(want) .. ", got " .. show(actual), 2)
            end
        end,
        toEqual = function(want)
            if not same(actual, want) then
                error("expected " .. show(want) .. ", got " .. show(actual), 2)
            end
        end,
        toThrow = function(text)
            local ok, err = pcall(actual)
            if ok then error("expected an error", 2) end
            if text and not string.find(tostring(err), text, 1, true) then
                error("expected an error with " .. text .. ", got " .. tostring(err), 2)
            end
        end,
    }
end
signal, later, idle = signal_fn, later_fn, idle_fn
function fire(name, ...)
    later(name, ...)
    idle()
end
"#;

fn harness(lua: &Lua) -> mlua::Result<()> {
    let signal_fn = lua.create_function(|lua, name: String| Signal::named(lua, &name))?;
    let later = lua.create_function(|lua, (name, args): (String, MultiValue)| {
        Signal::named(lua, &name)?.fire(lua, args)
    })?;
    let idle: Function = lua.create_function(|lua, ()| signal::drain(lua))?;
    lua.load(HARNESS)
        .set_name("=harness")
        .call::<()>((signal_fn, later, idle))
}

#[test]
fn the_luau_spec_passes() {
    let source = include_str!("specs/signal.spec.luau");
    let mut vm = Vm::new("spec", VmConfig::default()).unwrap();
    vm.run(Entry::Load, harness).unwrap();
    vm.exec(Entry::Load, "signal.spec.luau", source).unwrap();
    let failures: Vec<String> = vm
        .run(Entry::Call, |lua| lua.load("return failures").eval())
        .unwrap();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    let ran: usize = vm
        .run(Entry::Call, |lua| lua.load("return ran").eval())
        .unwrap();
    assert_eq!(ran, source.matches("\tit(\"").count());
}
