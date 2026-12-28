//! Reactive values (design spec 4.3): Value, Computed, ForValues,
//! ForPairs, Observer and Scope; batching per entry; core-owned values
//! with a proxy in each VM. Random graphs check that every value stays
//! consistent with a plain recomputation, and that nothing is left after
//! Destroy.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::{HashMap, HashSet};

use h7_plugins_runtime::rt::reactive::ReadValue;
use h7_plugins_runtime::rt::{Budgets, CoreValue, Entry, Fault, Vm, VmConfig, reactive, signal};
use mlua::Function;
use proptest::prelude::*;
use serde_json::json;

/// Every entry 2 s and a 32 MiB heap: no test here is about time but
/// the overrun ones, and on a loaded runner 100 ms runs out before a deep
/// chain or a full heap does.
const ROOMY_MS: u64 = 2000;

/// The event budget of [`tight`].
const TIGHT_MS: u64 = 100;

fn vm() -> Vm {
    let mut budgets = Budgets::scaled(ROOMY_MS);
    budgets.heap = 32 << 20;
    Vm::new("p", VmConfig::new(budgets)).unwrap()
}

/// [`vm`] with a 100 ms event budget, for the tests that overrun one
/// entry on purpose: only the [`exec`] that must time out runs as an
/// event; setup and the entries after it go through [`exec_long`].
fn tight() -> Vm {
    let mut budgets = Budgets::scaled(ROOMY_MS);
    budgets.event = std::time::Duration::from_millis(TIGHT_MS);
    budgets.heap = 32 << 20;
    Vm::new("p", VmConfig::new(budgets)).unwrap()
}

fn exec(vm: &mut Vm, source: &str) -> Result<(), Fault> {
    vm.exec(Entry::Event, "init.luau", source)
}

/// [`exec`] as a key entry, which keeps the roomy budget in a [`tight`]
/// VM. It begins and flushes like any entry.
fn exec_long(vm: &mut Vm, source: &str) -> Result<(), Fault> {
    vm.exec(Entry::Key, "init.luau", source)
}

fn eval<T: mlua::FromLuaMulti + 'static>(vm: &mut Vm, source: &str) -> T {
    let source = source.to_string();
    vm.run(Entry::Call, move |lua| lua.load(source).eval::<T>())
        .unwrap()
}

#[test]
fn an_entry_flushes_its_changes_when_it_returns() {
    let mut vm = vm();
    exec(
        &mut vm,
        r#"
        runs = 0
        a = h7.Root:Value(1)
        c = h7.Root:Computed(function(use) runs += 1 return use(a) * 2 end)
        "#,
    )
    .unwrap();
    exec(&mut vm, "a:Set(2) a:Set(3) inside = runs").unwrap();
    assert_eq!(eval::<i64>(&mut vm, "return inside"), 1);
    assert_eq!(eval::<i64>(&mut vm, "return runs"), 2);
    assert_eq!(eval::<i64>(&mut vm, "return c:Get()"), 6);
}

#[test]
fn changed_handlers_run_as_tasks_after_the_entry() {
    let mut vm = vm();
    exec(
        &mut vm,
        r#"
        seen = {}
        a = h7.Root:Value(1)
        a.Changed:Connect(function(x) table.insert(seen, x) end)
        "#,
    )
    .unwrap();
    exec(&mut vm, "a:Set(5)").unwrap();
    assert_eq!(vm.pending(), 1);
    assert!(vm.deliver().is_empty());
    assert_eq!(eval::<Vec<i64>>(&mut vm, "return seen"), vec![5]);
}

#[test]
fn a_value_set_back_in_one_entry_does_not_fire() {
    let mut vm = vm();
    exec(
        &mut vm,
        r#"
        seen = {}
        a = h7.Root:Value(1)
        t = h7.Root:Value({ x = 1 })
        a.Changed:Connect(function(x) table.insert(seen, x) end)
        t.Changed:Connect(function(v) table.insert(seen, v.x * 10) end)
        "#,
    )
    .unwrap();
    exec(
        &mut vm,
        "a:Set(2) a:Set(1) t:Set({ x = 2 }) t:Set({ x = 1 })",
    )
    .unwrap();
    vm.deliver();
    assert!(eval::<Vec<i64>>(&mut vm, "return seen").is_empty());
    exec(&mut vm, "a:Set(3) a:Set(4)").unwrap();
    vm.deliver();
    exec(&mut vm, "a:Set(1) a:Set(4)").unwrap();
    vm.deliver();
    assert_eq!(eval::<Vec<i64>>(&mut vm, "return seen"), vec![4]);
}

#[test]
fn destroying_a_deep_chain_of_scopes_does_not_overflow_the_stack() {
    // Budgets that a debug build stays within; 50,000 scopes in all, so a
    // recursive destroy would overflow.
    let mut budgets = Budgets::scaled(10_000);
    budgets.heap = 32 << 20;
    let mut vm = Vm::new("p", VmConfig::new(budgets)).unwrap();
    exec(&mut vm, "cleaned = 0 top = h7.Root:Inner() s = top").unwrap();
    for _ in 0..50 {
        exec(&mut vm, "for _ = 1, 1000 do s = s:Inner() end").unwrap();
    }
    exec(&mut vm, "s:Cleanup(function() cleaned += 1 end)").unwrap();
    exec(&mut vm, "top:Destroy()").unwrap();
    assert_eq!(eval::<i64>(&mut vm, "return cleaned"), 1);
}

#[test]
fn an_error_while_flushing_is_the_entry_fault() {
    let mut vm = vm();
    exec(
        &mut vm,
        r#"
        a = h7.Root:Value(1)
        c = h7.Root:Computed(function(use) if use(a) == 2 then error("bad two") end return use(a) end)
        "#,
    )
    .unwrap();
    let fault = exec(&mut vm, "a:Set(2)").unwrap_err();
    assert!(
        matches!(&fault, Fault::Error(text) if text.contains("bad two")),
        "{fault:?}"
    );
    assert_eq!(eval::<i64>(&mut vm, "return c:Get()"), 1);
    exec(&mut vm, "a:Set(3)").unwrap();
    assert_eq!(eval::<i64>(&mut vm, "return c:Get()"), 3);
}

#[test]
fn an_overrun_before_the_flush_leaves_the_marks_for_the_next_entry() {
    let mut vm = tight();
    exec_long(
        &mut vm,
        r#"
        a = h7.Root:Value(1)
        c = h7.Root:Computed(function(use) return use(a) * 2 end)
        "#,
    )
    .unwrap();
    let fault = exec(&mut vm, "a:Set(2) while true do end").unwrap_err();
    assert!(matches!(fault, Fault::Timeout { .. }), "{fault:?}");
    assert_eq!(eval::<i64>(&mut vm, "return c:Get()"), 4);
}

#[test]
fn an_overrun_while_flushing_leaves_no_value_stale() {
    let mut vm = tight();
    exec_long(
        &mut vm,
        r#"
        spin = false
        fired = 0
        a = h7.Root:Value(1)
        slow = h7.Root:Computed(function(use)
            local x = use(a)
            while spin do end
            return x
        end)
        after = h7.Root:Computed(function(use) return use(a) * 10 end)
        after.Changed:Connect(function() fired += 1 end)
        "#,
    )
    .unwrap();
    let fault = exec(&mut vm, "spin = true a:Set(2)").unwrap_err();
    assert!(matches!(fault, Fault::Timeout { .. }), "{fault:?}");
    // The next entry's flush brings both up to date and fires Changed.
    exec_long(&mut vm, "spin = false").unwrap();
    assert!(vm.deliver().is_empty());
    assert_eq!(eval::<i64>(&mut vm, "return slow:Get()"), 2);
    assert_eq!(eval::<i64>(&mut vm, "return after:Get()"), 20);
    assert_eq!(eval::<i64>(&mut vm, "return fired"), 1);
}

#[test]
fn cleanups_a_run_left_in_an_overrun_run_at_the_next_entry() {
    let mut vm = tight();
    exec_long(
        &mut vm,
        r#"
        spin = false
        cleaned = 0
        hits = 0
        tick = h7.Root:Value(1)
        -- r reads b only once b exists, so r runs first and pulls b.
        r = h7.Root:Computed(function(use)
            use(tick)
            local v = use(b)
            while spin do end
            return v
        end)
        b = h7.Root:Computed(function(use, inner)
            inner:Cleanup(function() cleaned += 1 end)
            inner:Cleanup(tick.Changed:Connect(function() hits += 1 end))
            return use(tick)
        end)
        "#,
    )
    .unwrap();
    // b runs again inside r's run, then r overruns.
    let fault = exec(&mut vm, "spin = true tick:Set(2)").unwrap_err();
    assert!(matches!(fault, Fault::Timeout { .. }), "{fault:?}");
    exec_long(&mut vm, "spin = false").unwrap();
    assert!(vm.deliver().is_empty());
    assert_eq!(eval::<i64>(&mut vm, "return cleaned"), 1);
    // Only the connection of b's new run is left.
    assert_eq!(eval::<i64>(&mut vm, "return hits"), 1);
    assert_eq!(eval::<i64>(&mut vm, "return r:Get()"), 2);
}

#[test]
fn a_computed_made_while_a_dependency_fails_is_kept() {
    let mut vm = vm();
    exec(
        &mut vm,
        r#"
        a = h7.Root:Value(1)
        b = h7.Root:Computed(function(use)
            if use(a) == 2 then error("b failed") end
            return use(a)
        end)
        "#,
    )
    .unwrap();
    // c pulls the marked b, which fails: c uses b's last value, and the
    // entry reports b's error.
    let fault = exec(
        &mut vm,
        "a:Set(2) c = h7.Root:Computed(function(use) return use(b) + 10 end)",
    )
    .unwrap_err();
    assert!(fault.to_string().contains("b failed"), "{fault}");
    assert_eq!(eval::<i64>(&mut vm, "return c:Get()"), 11);
}

#[test]
fn a_late_error_cut_off_by_an_overrun_does_not_fail_the_next_entry() {
    let mut vm = tight();
    exec_long(
        &mut vm,
        r#"
        a = h7.Root:Value(1)
        b = h7.Root:Computed(function(use)
            if use(a) == 2 then error("b failed") end
            return use(a)
        end)
        "#,
    )
    .unwrap();
    let fault = exec(
        &mut vm,
        "a:Set(2) c = h7.Root:Computed(function(use) return use(b) + 10 end) while true do end",
    )
    .unwrap_err();
    assert!(matches!(fault, Fault::Timeout { .. }), "{fault:?}");
    let out = vm.run(Entry::Call, |lua| lua.load("return 42").eval::<i64>());
    assert_eq!(out.unwrap(), 42);
}

#[test]
fn a_leftover_cleanup_does_not_change_the_next_entry_result() {
    let mut vm = tight();
    exec_long(
        &mut vm,
        r#"
        spin = true
        s = h7.Root:Inner()
        s:Cleanup(function() error("cleanup failed") end)
        -- Newest first: this one overruns and leaves the one above.
        s:Cleanup(function() while spin do end end)
        "#,
    )
    .unwrap();
    let fault = exec(&mut vm, "s:Destroy()").unwrap_err();
    assert!(matches!(fault, Fault::Timeout { .. }), "{fault:?}");
    let out = vm.run(Entry::Call, |lua| lua.load("return 42").eval::<i64>());
    assert_eq!(out, Ok(42));
    let faults = vm.deliver();
    assert!(
        matches!(&faults[..], [Fault::Error(text)] if text.contains("cleanup failed")),
        "{faults:?}"
    );
}

#[test]
fn cleanups_left_by_an_overrun_in_a_destroy_run_at_the_next_entry() {
    let mut vm = tight();
    exec_long(
        &mut vm,
        r#"
        spin = true
        hits = 0
        tick = h7.Root:Value(1)
        s = h7.Root:Inner()
        s:Cleanup(tick.Changed:Connect(function() hits += 1 end))
        -- Newest first: this one overruns before the disconnect.
        s:Cleanup(function() while spin do end end)
        "#,
    )
    .unwrap();
    let fault = exec(&mut vm, "s:Destroy()").unwrap_err();
    assert!(matches!(fault, Fault::Timeout { .. }), "{fault:?}");
    exec_long(&mut vm, "spin = false tick:Set(2)").unwrap();
    assert!(vm.deliver().is_empty());
    assert_eq!(eval::<i64>(&mut vm, "return hits"), 0);
}

#[test]
fn cleanups_left_by_an_overrun_in_a_dropped_inner_scope_run_at_the_next_entry() {
    let mut vm = tight();
    exec_long(
        &mut vm,
        r#"
        spin = false
        hits = 0
        tick = h7.Root:Value(1)
        b = h7.Root:Computed(function(use, inner)
            inner:Cleanup(tick.Changed:Connect(function() hits += 1 end))
            -- Newest first: this one overruns before the disconnect.
            inner:Cleanup(function() while spin do end end)
            return use(tick)
        end)
        "#,
    )
    .unwrap();
    // b runs again; cleaning its old inner scope overruns.
    let fault = exec(&mut vm, "spin = true tick:Set(2)").unwrap_err();
    assert!(matches!(fault, Fault::Timeout { .. }), "{fault:?}");
    exec_long(&mut vm, "spin = false").unwrap();
    assert!(vm.deliver().is_empty());
    // Only the connection of b's new run is left.
    assert_eq!(eval::<i64>(&mut vm, "return hits"), 1);
    assert_eq!(eval::<i64>(&mut vm, "return b:Get()"), 2);
}

#[test]
fn an_overrun_in_a_for_values_item_leaves_no_output_stale() {
    let mut vm = tight();
    exec_long(
        &mut vm,
        r#"
        spin = false
        fired = 0
        list = h7.Root:Value({ 1, 2 })
        f = h7.Root:ForValues(list, function(_, _, x)
            while spin and x == 3 do end
            return x
        end)
        f.Changed:Connect(function() fired += 1 end)
        "#,
    )
    .unwrap();
    let fault = exec(&mut vm, "spin = true list:Set({ 1, 2, 3 })").unwrap_err();
    assert!(matches!(fault, Fault::Timeout { .. }), "{fault:?}");
    exec_long(&mut vm, "spin = false").unwrap();
    assert!(vm.deliver().is_empty());
    assert_eq!(eval::<Vec<i64>>(&mut vm, "return f:Get()"), vec![1, 2, 3]);
    assert_eq!(eval::<i64>(&mut vm, "return fired"), 1);
}

#[test]
fn an_overrun_in_a_for_pairs_item_leaves_no_output_stale() {
    let mut vm = tight();
    exec_long(
        &mut vm,
        r#"
        spin = false
        fired = 0
        map = h7.Root:Value({ a = 1 })
        f = h7.Root:ForPairs(map, function(_, _, k, v)
            while spin and k == "b" do end
            return k, v * 10
        end)
        f.Changed:Connect(function() fired += 1 end)
        "#,
    )
    .unwrap();
    let fault = exec(&mut vm, "spin = true map:Set({ a = 1, b = 2 })").unwrap_err();
    assert!(matches!(fault, Fault::Timeout { .. }), "{fault:?}");
    exec_long(&mut vm, "spin = false").unwrap();
    assert!(vm.deliver().is_empty());
    assert_eq!(eval::<i64>(&mut vm, "return f:Get().b"), 20);
    assert_eq!(eval::<i64>(&mut vm, "return fired"), 1);
}

#[test]
fn an_overrun_while_flushing_returns_soon_after_the_budget() {
    let mut vm = tight();
    exec_long(
        &mut vm,
        r#"
        spin = false
        list = h7.Root:Value({})
        f = h7.Root:ForValues(list, function(_, _, x)
            while spin do end
            return x
        end)
        slow = {}
        for i = 1, 50 do
            slow[i] = h7.Root:Computed(function(use)
                local n = #use(list)
                while spin do end
                return n
            end)
        end
        "#,
    )
    .unwrap();
    let start = std::time::Instant::now();
    let fault = exec(
        &mut vm,
        "spin = true local t = {} for i = 1, 2000 do t[i] = i end list:Set(t)",
    )
    .unwrap_err();
    let took = start.elapsed();
    assert!(matches!(fault, Fault::Timeout { .. }), "{fault:?}");
    // The budget is 100 ms; going round the flush again would take
    // seconds. 20 budgets leave room for a loaded runner.
    assert!(
        took < std::time::Duration::from_millis(TIGHT_MS * 20),
        "took {took:?}"
    );
    exec_long(&mut vm, "spin = false").unwrap();
    assert_eq!(eval::<i64>(&mut vm, "return #f:Get()"), 2000);
    assert_eq!(eval::<i64>(&mut vm, "return slow[50]:Get()"), 2000);
}

/// One allocation over the 32 MB heap: it fails and leaves room to go on.
const GROW: &str = "local _ = string.rep('x', 64 * 1024 * 1024)";

#[test]
fn out_of_memory_behind_an_earlier_error_in_the_flush_kills_the_vm() {
    let mut vm = vm();
    exec(
        &mut vm,
        &format!(
            r#"
            a = h7.Root:Value(0)
            plain = h7.Root:Computed(function(use) if use(a) > 0 then error("plain") end return 0 end)
            big = h7.Root:Computed(function(use) if use(a) > 0 then {GROW} end return 0 end)
            "#
        ),
    )
    .unwrap();
    assert_eq!(exec(&mut vm, "a:Set(1)").unwrap_err(), Fault::OutOfMemory);
    assert!(!vm.alive());
    assert_eq!(exec(&mut vm, "x = 1").unwrap_err(), Fault::Dead);
}

#[test]
fn out_of_memory_in_a_dependency_behind_the_reader_error_kills_the_vm() {
    let mut vm = vm();
    exec(
        &mut vm,
        &format!(
            r#"
            a = h7.Root:Value(0)
            big = h7.Root:Computed(function(use) if use(a) > 0 then {GROW} end return 0 end)
            reader = h7.Root:Computed(function(use)
                local x = use(big)
                if use(a) > 0 then error("plain") end
                return x
            end)
            "#
        ),
    )
    .unwrap();
    let fault = exec(
        &mut vm,
        "a:Set(1) pcall(function() return reader:Get() end)",
    )
    .unwrap_err();
    assert_eq!(fault, Fault::OutOfMemory);
    assert!(!vm.alive());
}

#[test]
fn out_of_memory_in_a_cleanup_behind_an_earlier_error_kills_the_vm() {
    let mut vm = vm();
    exec(
        &mut vm,
        &format!(
            r#"
            s = h7.Root:Inner()
            s:Cleanup(function() {GROW} end)
            s:Cleanup(function() error("plain") end)
            "#
        ),
    )
    .unwrap();
    let fault = exec(&mut vm, "pcall(function() s:Destroy() end)").unwrap_err();
    assert_eq!(fault, Fault::OutOfMemory);
    assert!(!vm.alive());
}

#[test]
fn out_of_memory_in_a_leftover_cleanup_is_the_next_entry_fault() {
    let mut vm = tight();
    exec_long(
        &mut vm,
        &format!(
            r#"
            spin = true
            s = h7.Root:Inner()
            s:Cleanup(function() {GROW} end)
            -- Newest first: this one overruns and leaves the one above.
            s:Cleanup(function() while spin do end end)
            "#
        ),
    )
    .unwrap();
    let fault = exec(&mut vm, "s:Destroy()").unwrap_err();
    assert!(matches!(fault, Fault::Timeout { .. }), "{fault:?}");
    let out = vm.run(Entry::Call, |lua| lua.load("return 42").eval::<i64>());
    assert_eq!(out, Err(Fault::OutOfMemory));
    assert!(!vm.alive());
    assert!(vm.deliver().is_empty());
}

#[test]
fn a_core_value_is_shared_by_every_vm_through_a_proxy() {
    let core = CoreValue::new(json!({"state": "idle", "n": 1}));
    let mut vms = [vm(), vm()];
    for vm in &mut vms {
        let proxy = core.clone();
        vm.run(Entry::Load, move |lua| {
            let one = reactive::proxy(lua, &proxy)?;
            let two = reactive::proxy(lua, &proxy)?;
            lua.load(
                r#"
                local one, two = ...
                same = rawequal(one, two)
                live = one
                state = h7.Root:Computed(function(use) return use(one).state end)
                "#,
            )
            .call::<()>((one, two))
        })
        .unwrap();
        assert!(eval::<bool>(vm, "return same"));
        assert_eq!(eval::<String>(vm, "return state:Get()"), "idle");
    }

    assert!(core.set(json!({"state": "busy", "n": 1})));
    assert!(!core.set(json!({"state": "busy", "n": 1})));
    assert_eq!(core.get(), json!({"state": "busy", "n": 1}));
    for vm in &mut vms {
        // H7 pushes the change by running an entry on the VM.
        vm.run(Entry::Event, |_| Ok(())).unwrap();
        assert_eq!(eval::<String>(vm, "return state:Get()"), "busy");
        let fault = exec(vm, "live:Set({})").unwrap_err();
        assert!(
            matches!(&fault, Fault::Error(text) if text.contains("read-only")),
            "{fault:?}"
        );
    }
}

#[test]
fn the_entry_that_delivers_a_core_change_reads_the_new_value() {
    let core = CoreValue::new(json!(1));
    let mut vm = vm();
    let proxy = core.clone();
    vm.run(Entry::Load, move |lua| {
        let live = reactive::proxy(lua, &proxy)?;
        lua.globals().set("live", live)
    })
    .unwrap();
    assert!(core.set(json!(2)));
    // The event handler for the change runs in the entry that delivers it.
    assert_eq!(eval::<i64>(&mut vm, "return live:Get()"), 2);
}

#[test]
fn a_core_null_reads_as_nil() {
    let core = CoreValue::new(json!({"a": null, "list": [1, 2]}));
    let mut vm = vm();
    let shared = core.clone();
    vm.run(Entry::Load, move |lua| {
        let proxy = reactive::proxy(lua, &shared)?;
        lua.globals().set("live", proxy)
    })
    .unwrap();
    assert!(eval::<bool>(&mut vm, "return live:Get().a == nil"));
    assert!(eval::<bool>(
        &mut vm,
        "return getmetatable(live:Get().list) == nil"
    ));
}

#[test]
fn dropping_a_core_value_drops_its_proxy() {
    let core = CoreValue::new(json!(1));
    let mut vm = vm();
    let shared = core.clone();
    vm.run(Entry::Load, move |lua| {
        let proxy = reactive::proxy(lua, &shared)?;
        lua.globals().set("live", proxy)?;
        lua.load("seen = h7.Root:Computed(function(use) return use(live) end)")
            .exec()
    })
    .unwrap();
    let stats = |vm: &mut Vm| vm.run(Entry::Call, |lua| Ok(reactive::stats(lua))).unwrap();
    let before = stats(&mut vm);
    assert_eq!(before.proxies, 1);
    drop(core);
    let after = stats(&mut vm);
    assert_eq!((after.proxies, after.nodes), (0, before.nodes - 1));
    // A reader keeps the last value; the proxy itself is gone.
    assert_eq!(eval::<i64>(&mut vm, "return seen:Get()"), 1);
    let fault = exec(&mut vm, "live:Get()").unwrap_err();
    assert!(
        matches!(&fault, Fault::Error(text) if text.contains("destroyed")),
        "{fault:?}"
    );
}

/// Past the depth cap (64): a read fails, the VM lives on, and the flush
/// brings the chain up to date.
const DEEP: usize = 200;

#[test]
fn a_deep_chain_of_computeds_fails_the_read_and_the_vm_lives_on() {
    let mut vm = vm();
    exec(
        &mut vm,
        &format!(
            r#"
            a = h7.Root:Value(0)
            chain = {{ a }}
            for i = 1, {DEEP} do
                local prev = chain[i]
                chain[i + 1] = h7.Root:Computed(function(use) return use(prev) + 1 end)
            end
            "#
        ),
    )
    .unwrap();
    // Checking the last one recurses through the whole chain in Rust.
    let read = format!("a:Set(1) local _ = chain[{}]:Get()", DEEP + 1);
    let fault = exec(&mut vm, &read).unwrap_err();
    assert!(
        matches!(&fault, Fault::Error(text) if text.contains("deep")),
        "{fault:?}"
    );
    assert!(vm.alive());
    // The flush brought them up to date in order, one level at a time.
    let last = format!("return chain[{}]:Get()", DEEP + 1);
    assert_eq!(eval::<i64>(&mut vm, &last), DEEP as i64 + 1);
}

/// Every level reads `a` too, so a change marks the whole chain to run
/// again, and a read runs it through Lua and `use` at every level.
fn a_chain_that_runs_again(len: usize) {
    let mut vm = vm();
    exec(
        &mut vm,
        &format!(
            r#"
            a = h7.Root:Value(0)
            chain = {{ a }}
            for i = 1, {len} do
                local prev = chain[i]
                chain[i + 1] = h7.Root:Computed(function(use) return use(prev) + use(a) end)
            end
            "#
        ),
    )
    .unwrap();
    let read = format!("a:Set(1) local _ = chain[{}]:Get()", len + 1);
    let fault = exec(&mut vm, &read).unwrap_err();
    assert!(
        matches!(&fault, Fault::Error(text) if text.contains("deep")),
        "{fault:?}"
    );
    assert!(vm.alive());
    // The levels the read cut off stayed marked, so none is stale.
    let last = format!("return chain[{}]:Get()", len + 1);
    assert_eq!(eval::<i64>(&mut vm, &last), len as i64 + 1);
    let mid = format!("return chain[{}]:Get()", len / 2);
    assert_eq!(eval::<i64>(&mut vm, &mid), (len / 2) as i64);
}

#[test]
fn a_chain_just_past_the_cap_that_runs_again_fails_the_read_not_the_stack() {
    // 64 + 10 levels, on the default 2 MiB test thread stack.
    a_chain_that_runs_again(74);
}

#[test]
fn a_deep_chain_that_runs_again_is_up_to_date_after_the_flush() {
    a_chain_that_runs_again(DEEP);
}

/// A ForValues whose item the depth cuts off commits nothing: it stays
/// marked, so the flush finishes it and its readers.
#[test]
fn a_for_values_item_cut_off_by_the_depth_leaves_no_output_stale() {
    // Which level the cap falls on depends on the chain length: try a few
    // around it.
    for len in 58..=66 {
        let mut vm = vm();
        exec(
            &mut vm,
            &format!(
                r#"
                w = h7.Root:Value(0)
                list = h7.Root:Value({{ 1 }})
                f = h7.Root:ForValues(list, function(use, _, v) return v + use(w) end)
                chain = {{ h7.Root:Computed(function(use) return #use(f) end) }}
                for i = 1, {len} do
                    local prev = chain[i]
                    chain[i + 1] = h7.Root:Computed(function(use) return use(prev) end)
                end
                "#
            ),
        )
        .unwrap();
        let read = format!(
            "list:Set({{ 1, 2 }}) pcall(function() return chain[{}]:Get() end)",
            len + 1
        );
        exec(&mut vm, &read).unwrap();
        assert_eq!(eval::<i64>(&mut vm, "return #f:Get()"), 2, "len {len}");
        let last = format!("return chain[{}]:Get()", len + 1);
        assert_eq!(eval::<i64>(&mut vm, &last), 2, "len {len}");
    }
}

/// A ForValues cut off by a cycle in a new item links to that item, so
/// it runs again once the cycle goes away.
#[test]
fn a_for_values_cut_off_by_a_cycle_in_a_new_item_runs_again_when_it_goes_away() {
    let mut vm = vm();
    exec(
        &mut vm,
        r#"
        flag = h7.Root:Value(true)
        list = h7.Root:Value({ 1 })
        f = h7.Root:ForValues(list, function(use, _, v)
            if v == 2 and use(flag) then use(f) end
            return v
        end)
        "#,
    )
    .unwrap();
    assert_eq!(eval::<i64>(&mut vm, "return #f:Get()"), 1);
    let _ = exec(
        &mut vm,
        "list:Set({ 1, 2 }) pcall(function() return f:Get() end)",
    );
    exec(&mut vm, "flag:Set(false)").unwrap();
    assert_eq!(eval::<i64>(&mut vm, "return #f:Get()"), 2);
}

#[test]
fn reactive_values_count_against_the_heap() {
    // Up to a million nodes: a roomy budget, so the heap runs out first.
    let mut budgets = Budgets::scaled(ROOMY_MS);
    budgets.heap = 2 << 20;
    let mut vm = Vm::new("p", VmConfig::new(budgets)).unwrap();
    // The Lua side is collected; only the host nodes add up. A pcall
    // cannot keep the VM alive.
    let fault = exec(
        &mut vm,
        "pcall(function() for i = 1, 1000000 do h7.Root:Value(i) end end)",
    )
    .unwrap_err();
    assert_eq!(fault, Fault::OutOfMemory);
    assert!(!vm.alive());
}

#[test]
fn values_of_one_vm_do_not_work_in_another() {
    let mut one = vm();
    let mut other = vm();
    exec(&mut one, "a = h7.Root:Value(1)").unwrap();
    // The host moves the value itself across, as it could by mistake.
    let a: ReadValue = one
        .run(Entry::Call, |lua| {
            lua.globals().get::<mlua::AnyUserData>("a")?.take()
        })
        .unwrap();
    let fault = other
        .run(Entry::Call, move |lua| {
            lua.load("local a = ... return a:Get()").call::<i64>(a)
        })
        .unwrap_err();
    assert!(
        matches!(&fault, Fault::Error(text) if text.contains("another VM")),
        "{fault:?}"
    );
}

#[test]
fn unloading_leaves_nothing() {
    let mut vm = vm();
    exec(
        &mut vm,
        r#"
        local s = h7.Root:Inner()
        local a = s:Value(1)
        s:Computed(function(use) return use(a) end)
        s:ForValues({ 1, 2 }, function(use, _, x) return x + use(a) end)
        "#,
    )
    .unwrap();
    vm.run(Entry::Call, |lua| {
        assert!(reactive::stats(lua).nodes > 0);
        reactive::unload(lua);
        let stats = reactive::stats(lua);
        assert_eq!((stats.nodes, stats.scopes), (0, 0));
        Ok(())
    })
    .unwrap();
    assert!(exec(&mut vm, "h7.Root:Value(1)").is_err());
}

#[test]
fn setting_large_shared_tables_returns_within_budget() {
    let mut vm = vm();
    exec(
        &mut vm,
        r#"
        function dag(leaf)
            local t = { leaf }
            for _ = 1, 30 do t = { t, t } end
            return t
        end
        function flat(n)
            local t = {}
            for i = 1, n do t[i] = i end
            return t
        end
        changes = 0
        a = h7.Root:Value(dag(1))
        a.Changed:Connect(function() changes += 1 end)
        "#,
    )
    .unwrap();
    let start = std::time::Instant::now();
    // Equal DAGs: 2^30 paths, but each table pair is compared once.
    exec(&mut vm, "a:Set(dag(1))").unwrap();
    // Different leaves: found without walking every path.
    exec(&mut vm, "a:Set(dag(2))").unwrap();
    // Equal but past the entry cap: counts as changed.
    exec(&mut vm, "a:Set(flat(10000))").unwrap();
    exec(&mut vm, "a:Set(flat(10000))").unwrap();
    // Small and equal: still no change.
    exec(&mut vm, "a:Set(flat(10))").unwrap();
    exec(&mut vm, "a:Set(flat(10))").unwrap();
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
    assert!(vm.deliver().is_empty());
    assert_eq!(eval::<i64>(&mut vm, "return changes"), 4);
}

#[test]
fn creating_and_destroying_scopes_does_not_grow_the_heap() {
    let mut vm = vm();
    exec(
        &mut vm,
        r#"
        function cycle()
            local s = h7.Root:Inner()
            local a = s:Value({ 1, 2, 3 })
            local f = s:Value(2)
            local m = s:ForValues(a, function(use, inner, x)
                inner:Cleanup(function() end)
                return x * use(f)
            end)
            local p = s:ForPairs({ x = 1 }, function(use, _, k, v) return k, v + use(f) end)
            local c = s:Computed(function(use, inner)
                inner:Value(0)
                return #use(m) + use(p).x
            end)
            s:Observer(c):OnChange(function() end)
            c.Changed:Connect(function() end)
            a:Set({ 3, 4 })
            f:Set(5)
            assert(c:Get() == 8)
            s:Destroy()
        end
        "#,
    )
    .unwrap();
    let base = vm.run(Entry::Call, |lua| Ok(reactive::stats(lua))).unwrap();
    let mut heap = Vec::new();
    for round in 0..300 {
        exec(&mut vm, "cycle()").unwrap();
        vm.deliver();
        if round == 50 || round == 299 {
            heap.push(
                vm.run(Entry::Call, |lua| {
                    lua.gc_collect()?;
                    lua.gc_collect()?;
                    Ok(lua.used_memory())
                })
                .unwrap(),
            );
        }
    }
    let after = vm.run(Entry::Call, |lua| Ok(reactive::stats(lua))).unwrap();
    assert_eq!(after, base);
    assert!(
        heap[1] <= heap[0] + 16 * 1024,
        "the heap grew from {} to {}",
        heap[0],
        heap[1]
    );
}

/// describe, it and expect for the spec; `idle()` flushes the batch and
/// runs the handlers it queued, as the end of an entry would.
const HARNESS: &str = r#"
local flush_fn = ...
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
    for k, item in v do table.insert(parts, tostring(k) .. "=" .. show(item)) end
    table.sort(parts)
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
idle = flush_fn
"#;

#[test]
fn the_luau_spec_passes() {
    let source = include_str!("../specs/reactive.spec.luau");
    let mut vm = Vm::new("spec", VmConfig::default()).unwrap();
    vm.run(Entry::Load, |lua| {
        let idle: Function = lua.create_function(|lua, ()| {
            reactive::flush(lua)?;
            signal::drain(lua)
        })?;
        lua.load(HARNESS).set_name("=harness").call::<()>(idle)
    })
    .unwrap();
    vm.exec(Entry::Load, "reactive.spec.luau", source).unwrap();
    let failures: Vec<String> = vm
        .run(Entry::Call, |lua| lua.load("return failures").eval())
        .unwrap();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    let ran: usize = vm
        .run(Entry::Call, |lua| lua.load("return ran").eval())
        .unwrap();
    assert_eq!(ran, source.matches("\tit(\"").count());
}

// Random graphs. Each node is a Value holding a number, a Value holding a
// list, a Computed summing earlier numbers, a ForValues over a list, or a
// Computed that fails for some inputs, an echo of a Computed, or a watch
// on how many ForValues items were cleaned. Each Computed's cleanup sets
// its mirror Value to what the Computed holds then, and an echo uses that
// mirror; each ForValues item's cleanup counts up the `cleaned` Value,
// which a watch uses. A node may use only nodes of its own
// scope or an outer one, so destroying a scope takes every node that uses
// its nodes with it. After each step, every live node must read what a
// plain recomputation of the model gives, no Computed may have run more
// than once in one entry, and an entry fails exactly when it made a
// Computed fail and no pcall'd Get in the entry got the error first. A
// batch of sets may end with such a Get of a random node, so a reader
// may bring a failing Computed up to date before the flush does. Such a
// Get may run a Computed again when a cleanup sets what it uses, so the
// once-per-entry check skips those entries. Cleanups run only after the
// outermost update, and one that sets a mirror starts another round of
// the flush (rt/reactive.rs), so a node that uses an echo may run once
// more per round: the check allows one run per round the model sees.

#[derive(Clone, Debug)]
enum Def {
    Num(i64),
    List(Vec<i64>),
    /// k + the sum of these number nodes.
    Sum(i64, Vec<usize>),
    /// Each item x of the list node, mapped to x * 2 + the number node.
    Map(usize, usize),
    /// 0 while the gate Value is not positive, else the x Value; fails
    /// when x is negative, and then keeps the last value it had.
    Cond {
        gate: usize,
        x: usize,
        last: i64,
    },
    /// The mirror of this Sum or Cond, so the same number.
    Echo(usize),
    /// A Computed (false) or a ForValues item (true) giving `cleaned`.
    Watch(bool),
}

impl Def {
    fn is_num(&self) -> bool {
        matches!(
            self,
            Def::Num(_) | Def::Sum(..) | Def::Echo(_) | Def::Cond { .. }
        )
    }
}

/// Sets the mirror of node `id` to what it holds, if it is still there.
fn mirror_cleanup(id: usize) -> String {
    format!(
        "inner:Cleanup(function() local ok, v = pcall(nodes[{id}].Get, nodes[{id}]) \
         if ok then mirrors[{id}]:Set(v) end end)"
    )
}

/// Makes the mirror of node `id`.
fn mirror(id: usize) -> String {
    format!(" mirrors[{id}] = sinks:Value(nodes[{id}]:Get())")
}

#[derive(Clone, Debug)]
enum Read {
    Num(i64),
    List(Vec<i64>),
}

struct Model {
    defs: Vec<Def>,
    scope_of: Vec<usize>,
    /// Each scope's parent; scope 0 is the test's own.
    parents: Vec<Option<usize>>,
    alive: Vec<bool>,
    /// The Values the last step changed.
    touched: Vec<usize>,
    /// The node the last step read with a pcall'd Get after its sets.
    probe: Option<usize>,
}

impl Model {
    fn new() -> Model {
        Model {
            defs: Vec::new(),
            scope_of: Vec::new(),
            parents: vec![None],
            alive: vec![true],
            touched: Vec::new(),
            probe: None,
        }
    }

    /// What a Cond gives now; `None` when it fails.
    fn cond(&self, gate: usize, x: usize) -> Option<i64> {
        if self.num(gate) <= 0 {
            return Some(0);
        }
        let x = self.num(x);
        (x >= 0).then_some(x)
    }

    /// Whether the last step made a live Cond run and fail, with the error
    /// left for the end of the entry: a Cond the probe uses, maybe through
    /// others, gives its error to the probe's pcall instead.
    fn fails(&self) -> bool {
        let caught = self.probe.map(|p| self.uses(p)).unwrap_or_default();
        (0..self.defs.len()).any(|n| match self.defs[n] {
            Def::Cond { gate, x, .. } => {
                self.node_alive(n)
                    && !caught.contains(&n)
                    && (self.touched.contains(&gate) || self.touched.contains(&x))
                    && self.cond(gate, x).is_none()
            }
            _ => false,
        })
    }

    /// `node` and what it uses, maybe through others.
    fn uses(&self, node: usize) -> HashSet<usize> {
        let mut seen = HashSet::new();
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            if !seen.insert(n) {
                continue;
            }
            match &self.defs[n] {
                Def::Sum(_, deps) => stack.extend(deps),
                Def::Map(list, by) => stack.extend([*list, *by]),
                Def::Cond { gate, x, .. } => stack.extend([*gate, *x]),
                // An echo uses the mirror, a Value.
                _ => {}
            }
        }
        seen
    }

    /// After a step: each Cond that succeeds keeps its new value.
    fn settle(&mut self) {
        for n in 0..self.defs.len() {
            if let Def::Cond { gate, x, .. } = self.defs[n]
                && self.node_alive(n)
                && let Some(value) = self.cond(gate, x)
            {
                self.defs[n] = Def::Cond {
                    gate,
                    x,
                    last: value,
                };
            }
        }
    }

    fn scope_alive(&self, mut scope: usize) -> bool {
        loop {
            if !self.alive[scope] {
                return false;
            }
            match self.parents[scope] {
                Some(parent) => scope = parent,
                None => return true,
            }
        }
    }

    fn node_alive(&self, node: usize) -> bool {
        self.scope_alive(self.scope_of[node])
    }

    /// Whether `node` lives in `scope` or a scope around it.
    fn visible(&self, scope: usize, node: usize) -> bool {
        let mut at = Some(scope);
        while let Some(s) = at {
            if self.scope_of[node] == s {
                return true;
            }
            at = self.parents[s];
        }
        false
    }

    fn read(&self, node: usize) -> Read {
        match &self.defs[node] {
            Def::Num(n) => Read::Num(*n),
            Def::List(list) => Read::List(list.clone()),
            Def::Sum(k, deps) => Read::Num(k + deps.iter().map(|&d| self.num(d)).sum::<i64>()),
            Def::Map(list, by) => {
                let Read::List(list) = self.read(*list) else {
                    unreachable!()
                };
                let by = self.num(*by);
                Read::List(list.iter().map(|x| x * 2 + by).collect())
            }
            Def::Cond { last, .. } => Read::Num(*last),
            Def::Echo(of) => Read::Num(self.num(*of)),
            Def::Watch(_) => unreachable!("a watch is checked against `cleaned`"),
        }
    }

    fn num(&self, node: usize) -> i64 {
        match self.read(node) {
            Read::Num(n) => n,
            Read::List(_) => unreachable!(),
        }
    }

    fn live_scopes(&self) -> Vec<usize> {
        (0..self.parents.len())
            .filter(|&s| self.scope_alive(s))
            .collect()
    }

    fn live_nodes(&self, scope: usize, want: impl Fn(&Def) -> bool) -> Vec<usize> {
        (0..self.defs.len())
            .filter(|&n| self.node_alive(n) && self.visible(scope, n) && want(&self.defs[n]))
            .collect()
    }

    /// How many rounds of the last step's flush may run each node, at
    /// most. Round one runs what uses a changed Value; each Sum or Cond
    /// that ran sets its mirror in its cleanup, so the next round runs
    /// what uses an echo of it. Node ids only grow along `use`, so the
    /// rounds end.
    fn rounds(&self) -> HashMap<usize, i64> {
        let mut counts = HashMap::new();
        let mut changed: HashSet<usize> = self.touched.iter().copied().collect();
        while !changed.is_empty() {
            let ran: HashSet<usize> = (0..self.defs.len())
                .filter(|&n| {
                    self.node_alive(n)
                        && !matches!(self.defs[n], Def::Num(_) | Def::List(_))
                        && !self.uses(n).is_disjoint(&changed)
                })
                .collect();
            for &n in &ran {
                *counts.entry(n).or_insert(0) += 1;
            }
            changed = (0..self.defs.len())
                .filter(|&e| {
                    self.node_alive(e) && matches!(self.defs[e], Def::Echo(of) if ran.contains(&of))
                })
                .collect();
        }
        counts
    }
}

fn list_lua(list: &[i64]) -> String {
    let items: Vec<String> = list.iter().map(i64::to_string).collect();
    format!("{{ {} }}", items.join(", "))
}

/// One random step, from raw numbers picked by proptest.
type Step = (u8, u32, u32, i64, Vec<i64>);

/// Turns a step into Luau for one entry, and applies it to the model.
/// `None` when the step does not apply to the graph as it is.
fn plan(model: &mut Model, (kind, a, b, k, list): &Step) -> Option<String> {
    let (a, b) = (*a as usize, *b as usize);
    let scopes = model.live_scopes();
    let scope = scopes[a % scopes.len()];
    let id = model.defs.len();
    model.touched.clear();
    model.probe = None;
    match kind % 11 {
        0 => {
            model.defs.push(Def::Num(*k));
            model.scope_of.push(scope);
            Some(format!("nodes[{id}] = scopes[{scope}]:Value({k})"))
        }
        1 => {
            model.defs.push(Def::List(list.clone()));
            model.scope_of.push(scope);
            Some(format!(
                "nodes[{id}] = scopes[{scope}]:Value({})",
                list_lua(list)
            ))
        }
        2 => {
            let nums = model.live_nodes(scope, Def::is_num);
            let deps: Vec<usize> = match nums.len() {
                0 => Vec::new(),
                n => vec![nums[b % n], nums[(b / 7) % n]],
            };
            let uses: String = deps.iter().map(|d| format!(" + use(nodes[{d}])")).collect();
            model.defs.push(Def::Sum(*k, deps));
            model.scope_of.push(scope);
            Some(format!(
                "nodes[{id}] = scopes[{scope}]:Computed(function(use, inner) \
                 runs[{id}] = (runs[{id}] or 0) + 1 {} return {k}{uses} end){}",
                mirror_cleanup(id),
                mirror(id),
            ))
        }
        3 => {
            let lists = model.live_nodes(scope, |d| matches!(d, Def::List(_) | Def::Map(..)));
            let nums = model.live_nodes(scope, Def::is_num);
            if lists.is_empty() || nums.is_empty() {
                return None;
            }
            let (from, by) = (lists[b % lists.len()], nums[(b / 3) % nums.len()]);
            model.defs.push(Def::Map(from, by));
            model.scope_of.push(scope);
            Some(format!(
                "nodes[{id}] = scopes[{scope}]:ForValues(nodes[{from}], function(use, inner, x) \
                 runs[{id}] = (runs[{id}] or 0) + 1 \
                 inner:Cleanup(function() cleaned:Set(cleaned:Get() + 1) end) \
                 return x * 2 + use(nodes[{by}]) end)"
            ))
        }
        4 => {
            let child = model.parents.len();
            model.parents.push(Some(scope));
            model.alive.push(true);
            Some(format!("scopes[{child}] = scopes[{scope}]:Inner()"))
        }
        5 if scope != 0 => {
            model.alive[scope] = false;
            Some(format!("scopes[{scope}]:Destroy()"))
        }
        6 => {
            let nums: Vec<usize> = (0..model.defs.len())
                .filter(|&n| model.node_alive(n) && matches!(model.defs[n], Def::Num(_)))
                .collect();
            if nums.is_empty() {
                return None;
            }
            // A batch: up to three numbers set in one entry.
            let mut lua = String::new();
            for i in 0..3 {
                let node = nums[(b + i * 13) % nums.len()];
                let value = k + i as i64;
                if model.num(node) != value {
                    model.touched.push(node);
                }
                model.defs[node] = Def::Num(value);
                lua.push_str(&format!("nodes[{node}]:Set({value}) "));
            }
            if b % 2 == 0 {
                let readable: Vec<usize> = (0..model.defs.len())
                    .filter(|&n| model.node_alive(n) && !matches!(model.defs[n], Def::Watch(_)))
                    .collect();
                let probe = readable[(b / 101) % readable.len()];
                model.probe = Some(probe);
                lua.push_str(&format!("pcall(nodes[{probe}].Get, nodes[{probe}])"));
            }
            Some(lua)
        }
        8 => {
            let nums = model.live_nodes(scope, |d| matches!(d, Def::Num(_)));
            if nums.is_empty() {
                return None;
            }
            // Two different Values when there are two, so it can fail.
            let n = nums.len();
            let skip = if n > 1 { 1 + (b / 5) % (n - 1) } else { 0 };
            let (gate, x) = (nums[b % n], nums[(b % n + skip) % n]);
            // A Computed whose first run fails is not made.
            let last = model.cond(gate, x)?;
            model.defs.push(Def::Cond { gate, x, last });
            model.scope_of.push(scope);
            Some(format!(
                "nodes[{id}] = scopes[{scope}]:Computed(function(use, inner) \
                 {} \
                 if use(nodes[{gate}]) <= 0 then return 0 end \
                 local x = use(nodes[{x}]) \
                 if x < 0 then error(\"negative\") end \
                 return x end){}",
                mirror_cleanup(id),
                mirror(id),
            ))
        }
        9 => {
            let of = model.live_nodes(scope, |d| matches!(d, Def::Sum(..) | Def::Cond { .. }));
            if of.is_empty() {
                return None;
            }
            let of = of[b % of.len()];
            model.defs.push(Def::Echo(of));
            model.scope_of.push(scope);
            Some(format!(
                "nodes[{id}] = scopes[{scope}]:Computed(function(use) return use(mirrors[{of}]) end)"
            ))
        }
        10 => {
            let items = b % 2 == 1;
            model.defs.push(Def::Watch(items));
            model.scope_of.push(scope);
            Some(if items {
                format!(
                    "nodes[{id}] = scopes[{scope}]:ForValues({{ 0 }}, function(use, _, x) \
                     return x + use(cleaned) end)"
                )
            } else {
                format!(
                    "nodes[{id}] = scopes[{scope}]:Computed(function(use) return use(cleaned) end)"
                )
            })
        }
        _ => {
            let lists: Vec<usize> = (0..model.defs.len())
                .filter(|&n| model.node_alive(n) && matches!(model.defs[n], Def::List(_)))
                .collect();
            if lists.is_empty() {
                return None;
            }
            let node = lists[b % lists.len()];
            model.defs[node] = Def::List(list.clone());
            Some(format!("nodes[{node}]:Set({})", list_lua(list)))
        }
    }
}

fn runs(vm: &mut Vm) -> HashMap<usize, i64> {
    eval::<HashMap<usize, i64>>(vm, "return runs")
}

fn check(vm: &mut Vm, model: &Model) -> Result<(), TestCaseError> {
    for node in 0..model.defs.len() {
        if !model.node_alive(node) {
            continue;
        }
        if let Def::Watch(items) = model.defs[node] {
            let get = if items { "[1]" } else { "" };
            let source = format!("return nodes[{node}]:Get(){get}, cleaned:Get()");
            let (got, want) = eval::<(i64, i64)>(vm, &source);
            prop_assert_eq!(got, want, "node {}", node);
            continue;
        }
        let source = format!("return nodes[{node}]:Get()");
        match model.read(node) {
            Read::Num(want) => prop_assert_eq!(eval::<i64>(vm, &source), want, "node {}", node),
            Read::List(want) => {
                prop_assert_eq!(eval::<Vec<i64>>(vm, &source), want, "node {}", node)
            }
        }
    }
    Ok(())
}

fn step() -> impl Strategy<Value = Step> {
    (
        any::<u8>(),
        any::<u32>(),
        any::<u32>(),
        -4i64..4,
        prop::collection::vec(-3i64..3, 0..5),
    )
}

/// Runs `steps` on a fresh VM and checks the graph against the model
/// after each one, then that destroying it all leaves nothing.
fn random_graph(steps: &[Step]) -> Result<(), TestCaseError> {
    let mut vm = vm();
    let base = vm.run(Entry::Call, |lua| Ok(reactive::stats(lua))).unwrap();
    exec(
        &mut vm,
        "nodes, runs, scopes = {}, {}, { [0] = h7.Root:Inner() } \
         sinks, mirrors = h7.Root:Inner(), {} cleaned = sinks:Value(0)",
    )
    .unwrap();
    let mut model = Model::new();
    for step in steps {
        let Some(lua) = plan(&mut model, step) else {
            continue;
        };
        let before = runs(&mut vm);
        let creates = matches!(step.0 % 11, 2 | 3);
        let out = exec(&mut vm, &lua);
        if model.fails() {
            let fault = out.err();
            prop_assert!(
                matches!(&fault, Some(Fault::Error(text)) if text.contains("negative")),
                "{}: {:?}",
                lua,
                fault
            );
        } else {
            out.map_err(|f| TestCaseError::fail(format!("{lua}: {f}")))?;
        }
        model.settle();
        let rounds = model.rounds();
        let after = runs(&mut vm);
        let created = model.defs.len().wrapping_sub(1);
        for (node, n) in &after {
            let was = before.get(node).copied().unwrap_or(0);
            let new = creates && *node == created;
            if model.probe.is_some() {
                continue;
            }
            // Once per entry, or once per round of the flush.
            let once = rounds.get(node).copied().unwrap_or(0).max(1);
            if matches!(model.defs[*node], Def::Sum(..)) {
                prop_assert!(
                    n - was <= once,
                    "node {} ran {} times in one entry: {}",
                    node,
                    n - was,
                    lua
                );
            } else if !new {
                // A ForValues item runs at most once per entry too.
                let Read::List(items) = model.read(*node) else {
                    unreachable!()
                };
                prop_assert!(
                    n - was <= items.len() as i64 * once,
                    "node {}: {}",
                    node,
                    lua
                );
            }
        }
        check(&mut vm, &model)?;
    }
    exec(
        &mut vm,
        "scopes[0]:Destroy() sinks:Destroy() nodes, scopes, mirrors, cleaned = {}, {}, {}, nil",
    )
    .unwrap();
    vm.deliver();
    let after = vm.run(Entry::Call, |lua| Ok(reactive::stats(lua))).unwrap();
    prop_assert_eq!(after, base);
    Ok(())
}

/// A Sum that uses a changed Value and an echo of a Computed that the
/// same change runs again: the echo changes only in the cleanup round,
/// so the Sum runs once per round, and every value is still right.
#[test]
fn a_sum_that_uses_an_echo_runs_once_per_round() {
    let steps: Vec<Step> = vec![
        (77, 0, 0, 0, vec![]),
        (165, 0, 0, 0, vec![]),
        (211, 0, 0, 0, vec![]),
        (56, 0, 0, 0, vec![]),
        (163, 0, 0, 0, vec![]),
        (167, 0, 7271347, 0, vec![]),
        (141, 0, 30132319, 0, vec![]),
        (35, 0, 2616810246, 0, vec![]),
        (105, 0, 853777567, 0, vec![]),
    ];
    random_graph(&steps).unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn random_graphs_stay_consistent_and_leave_nothing(steps in prop::collection::vec(step(), 1..40)) {
        random_graph(&steps)?;
    }

    #[test]
    fn for_values_re_runs_only_new_items(old in prop::collection::vec(-3i64..3, 0..6), new in prop::collection::vec(-3i64..3, 0..6)) {
        let mut vm = vm();
        exec(&mut vm, &format!(
            "runs = 0 list = h7.Root:Value({}) out = h7.Root:ForValues(list, function(_, _, x) runs += 1 return x end)",
            list_lua(&old),
        )).unwrap();
        exec(&mut vm, &format!("list:Set({})", list_lua(&new))).unwrap();
        // Items are matched by value, a duplicate to a duplicate.
        let mut left: HashMap<i64, usize> = HashMap::new();
        for x in &old {
            *left.entry(*x).or_default() += 1;
        }
        let mut fresh = 0;
        for x in &new {
            match left.get_mut(x) {
                Some(n) if *n > 0 => *n -= 1,
                _ => fresh += 1,
            }
        }
        let want = if old == new { old.len() } else { old.len() + fresh };
        prop_assert_eq!(eval::<usize>(&mut vm, "return runs"), want);
        prop_assert_eq!(eval::<Vec<i64>>(&mut vm, "return out:Get()"), new);
    }
}
