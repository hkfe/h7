//! One VM per plugin (design spec 7.1): an infinite loop, an
//! out-of-memory or an error in one plugin stops only that entry, and
//! every other plugin keeps running, even on the same worker.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{Fake, grant_all, registry};
use h7_api::rt::{Budgets, Entry, Fault, Pool, Vm, VmConfig, VmHandle};

/// Budgets short enough for a test: every entry 100 ms, a 16 MiB heap.
fn quick() -> VmConfig {
    let mut budgets = Budgets::scaled(100);
    budgets.heap = 16 << 20;
    VmConfig::new(budgets)
}

/// [`quick`] with a 2 s budget, for tests that fill the heap: on a slow
/// runner 100 ms can run out before 16 MiB does.
fn roomy() -> VmConfig {
    let mut budgets = Budgets::scaled(2000);
    budgets.heap = 16 << 20;
    VmConfig::new(budgets)
}

fn exec(vm: &VmHandle, source: &str) -> Result<(), Fault> {
    vm.exec(Entry::Event, "init.luau", source)
        .recv_timeout(Duration::from_secs(20))
        .expect("the worker answers")
}

fn number(vm: &VmHandle, source: &str) -> Result<f64, Fault> {
    let source = source.to_string();
    vm.run(Entry::Call, move |lua| lua.load(source).eval::<f64>())
        .recv_timeout(Duration::from_secs(20))
        .expect("the worker answers")
}

#[test]
fn an_infinite_loop_in_a_leaves_b_running_on_the_same_worker() {
    let pool = Pool::new(1);
    let a = pool.spawn("a", quick()).unwrap();
    let b = pool.spawn("b", quick()).unwrap();
    assert_eq!(a.worker(), b.worker());
    exec(&b, "count = 1").unwrap();

    let started = Instant::now();
    let fault = exec(&a, "while true do end").unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(5), "{fault:?}");
    match &fault {
        Fault::Timeout { budget, file } => {
            assert_eq!(*budget, Duration::from_millis(100));
            assert_eq!(file.as_deref(), Some("init.luau"));
        }
        other => panic!("expected a timeout, got {other:?}"),
    }

    assert_eq!(number(&b, "count = count + 1 return count").unwrap(), 2.0);
    // A itself is not dead: its next entry runs.
    assert_eq!(number(&a, "return 7").unwrap(), 7.0);
}

#[test]
fn pcall_cannot_swallow_an_overrun() {
    let pool = Pool::new(1);
    let a = pool.spawn("a", quick()).unwrap();
    let fault = exec(&a, "pcall(function() while true do end end) after = true").unwrap_err();
    assert!(matches!(fault, Fault::Timeout { .. }), "{fault:?}");
    assert_eq!(number(&a, "return after == nil and 1 or 0").unwrap(), 1.0);
}

#[test]
fn out_of_memory_in_a_kills_only_a() {
    let pool = Pool::new(1);
    let a = pool.spawn("a", roomy()).unwrap();
    let b = pool.spawn("b", quick()).unwrap();
    exec(&b, "kept = {} for i = 1, 1000 do kept[i] = i end").unwrap();

    let fault = exec(
        &a,
        "local t = {} for i = 1, 1e9 do t[i] = string.rep('x', 1024) .. i end",
    )
    .unwrap_err();
    assert_eq!(fault, Fault::OutOfMemory);
    // OOM kills the VM: its next entries are refused.
    assert_eq!(exec(&a, "x = 1").unwrap_err(), Fault::Dead);
    assert!(!a.alive().recv().unwrap());

    assert_eq!(number(&b, "return #kept").unwrap(), 1000.0);
    assert!(b.alive().recv().unwrap());
}

// What made the budget tests flaky on loaded runners: an entry the machine
// stopped (here, a host call that sleeps) for longer than its budget was
// timed out with almost none of it used. Only the CPU time it used counts.
#[test]
fn time_the_worker_is_stopped_does_not_count_against_the_budget() {
    let pool = Pool::new(1);
    let a = pool.spawn("a", quick()).unwrap();
    let ran = a
        .run(Entry::Event, |lua| {
            let pause = lua.create_function(|_, ms: u64| {
                std::thread::sleep(Duration::from_millis(ms));
                Ok(())
            })?;
            let chunk = "local pause = ... pause(300) local n = 0 for i = 1, 1000 do n += i end pause(150) return n";
            lua.load(chunk).call::<f64>(pause)
        })
        .recv_timeout(Duration::from_secs(20))
        .expect("the worker answers");
    assert_eq!(ran, Ok(500_500.0));
    // A loop after a pause is still stopped, by the CPU time it used.
    let fault = a
        .run(Entry::Event, |lua| {
            let pause = lua.create_function(|_, ms: u64| {
                std::thread::sleep(Duration::from_millis(ms));
                Ok(())
            })?;
            lua.load("local pause = ... pause(300) while true do end")
                .call::<()>(pause)
        })
        .recv_timeout(Duration::from_secs(20))
        .expect("the worker answers")
        .unwrap_err();
    assert!(matches!(fault, Fault::Timeout { .. }), "{fault:?}");
}

// Time off the CPU is free only up to the wall-clock ceiling (2 s on the
// 100 ms budget): an entry blocked for longer is still stopped.
#[test]
fn an_entry_blocked_past_the_ceiling_is_stopped() {
    let pool = Pool::new(1);
    let a = pool.spawn("a", quick()).unwrap();
    let fault = a
        .run(Entry::Event, |lua| {
            let pause = lua.create_function(|_, ms: u64| {
                std::thread::sleep(Duration::from_millis(ms));
                Ok(())
            })?;
            let chunk = "local pause = ... pause(2100) for i = 1, 10 do end return 1";
            lua.load(chunk).call::<f64>(pause)
        })
        .recv_timeout(Duration::from_secs(20))
        .expect("the worker answers")
        .unwrap_err();
    assert!(matches!(fault, Fault::Timeout { .. }), "{fault:?}");
}

#[test]
fn out_of_memory_caught_by_pcall_still_kills_the_vm() {
    let pool = Pool::new(1);
    let a = pool.spawn("a", roomy()).unwrap();
    let fault = exec(
        &a,
        "pcall(function() local t = {} for i = 1, 1e9 do t[i] = string.rep('x', 1024) .. i end end)",
    )
    .unwrap_err();
    assert_eq!(fault, Fault::OutOfMemory);
    assert_eq!(exec(&a, "x = 1").unwrap_err(), Fault::Dead);
}

#[test]
fn out_of_memory_through_coroutine_wrap_still_kills_the_vm() {
    let pool = Pool::new(1);
    let a = pool.spawn("a", roomy()).unwrap();
    // One allocation over the heap: it fails and leaves room to go on,
    // so only the guard can stop the entry.
    let fault = exec(
        &a,
        "local grow = coroutine.wrap(function() return string.rep('x', 64 * 1024 * 1024) end)
         pcall(function() grow() end)",
    )
    .unwrap_err();
    assert_eq!(fault, Fault::OutOfMemory);
    assert_eq!(exec(&a, "x = 1").unwrap_err(), Fault::Dead);
}

#[test]
fn uncaught_out_of_memory_in_coroutine_wrap_kills_the_vm() {
    let pool = Pool::new(1);
    let a = pool.spawn("a", roomy()).unwrap();
    let fault = exec(
        &a,
        "coroutine.wrap(function() return string.rep('x', 64 * 1024 * 1024) end)()",
    )
    .unwrap_err();
    assert_eq!(fault, Fault::OutOfMemory);
    assert_eq!(exec(&a, "x = 1").unwrap_err(), Fault::Dead);
}

#[test]
fn out_of_memory_in_an_xpcall_handler_kills_the_vm() {
    let pool = Pool::new(1);
    let a = pool.spawn("a", roomy()).unwrap();
    // A plain error, then the handler runs out of memory.
    let fault = exec(
        &a,
        "xpcall(function() error('x') end, function() return string.rep('x', 64 * 1024 * 1024) end)",
    )
    .unwrap_err();
    assert_eq!(fault, Fault::OutOfMemory);
    assert_eq!(exec(&a, "x = 1").unwrap_err(), Fault::Dead);
}

#[test]
fn out_of_memory_kills_the_vm_when_the_host_drops_the_error() {
    let pool = Pool::new(1);
    let a = pool.spawn("a", roomy()).unwrap();
    let result = a
        .run(Entry::Call, |lua| {
            let _ = lua.load("pcall(string.rep, 'x', 64 * 1024 * 1024)").exec();
            Ok(1)
        })
        .recv_timeout(Duration::from_secs(20))
        .unwrap();
    assert_eq!(result.unwrap_err(), Fault::OutOfMemory);
    assert!(!a.alive().recv().unwrap());
}

#[test]
fn out_of_memory_kills_the_vm_when_checked_host_code_drops_it() {
    let pool = Pool::new(1);
    let a = pool.spawn("a", roomy()).unwrap();
    let result = a
        .run(Entry::Call, |lua| {
            let direct = lua.load("string.rep('x', 64 * 1024 * 1024)").exec();
            let _ = Vm::checked(lua, direct);
            Ok(1)
        })
        .recv_timeout(Duration::from_secs(20))
        .unwrap();
    assert_eq!(result.unwrap_err(), Fault::OutOfMemory);
    assert!(!a.alive().recv().unwrap());
}

#[test]
fn debug_info_cannot_reach_the_raw_pcall() {
    let pool = Pool::new(1);
    // It fills the heap: roomy, or a loaded runner times out first.
    let a = pool.spawn("a", roomy()).unwrap();
    // With `debug`, the guarded `pcall` calls the raw one at level 2, and
    // the raw one would swallow out-of-memory.
    let fault = exec(
        &a,
        "local raw = pcall
         pcall(function() raw = debug.info(2, 'f') end)
         raw(function() local t = {} for i = 1, 1e9 do t[i] = string.rep('x', 1024) .. i end end)
         survived = true",
    )
    .unwrap_err();
    assert_eq!(fault, Fault::OutOfMemory);
    assert_eq!(exec(&a, "x = 1").unwrap_err(), Fault::Dead);
}

#[test]
fn a_plugin_error_about_memory_is_only_an_error() {
    let pool = Pool::new(1);
    let a = pool.spawn("a", quick()).unwrap();
    for chunk in [
        "error('not enough memory')",
        "error('not enough memory', 0)",
        "pcall(error, 'x: not enough memory') error('not enough memory')",
        "coroutine.wrap(function() error('not enough memory') end)()",
    ] {
        match exec(&a, chunk).unwrap_err() {
            Fault::Error(text) => assert!(text.contains("not enough memory"), "{chunk}: {text}"),
            other => panic!("{chunk}: expected an error, got {other:?}"),
        }
    }
    assert!(a.alive().recv().unwrap());
    assert_eq!(number(&a, "return 3").unwrap(), 3.0);
}

/// Runs `chunk` with `boom`, a host function that panics, as its argument.
fn panic_in(vm: &VmHandle, chunk: &'static str) -> Fault {
    vm.run(Entry::Call, move |lua| {
        let boom = lua.create_function(|_, ()| -> mlua::Result<()> { panic!("host bug") })?;
        lua.load(chunk).call::<()>(boom)
    })
    .recv_timeout(Duration::from_secs(20))
    .unwrap()
    .unwrap_err()
}

#[test]
fn a_host_panic_cannot_be_caught_by_the_plugin() {
    let pool = Pool::new(1);
    let chunks = [
        "local boom = ... pcall(boom)",
        "local boom = ... xpcall(boom, function(e) return e end)",
        "local boom = ... coroutine.resume(coroutine.create(boom))",
        "local boom = ... pcall(coroutine.wrap(boom))",
        "local boom = ... pcall(function() coroutine.wrap(boom)() end)",
        "local boom = ... xpcall(boom, function() error('handler') end)",
        "local boom = ... xpcall(error, function() boom() end)",
        "local boom = ... local _ = select(2, xpcall(boom, function(e) return tostring(e) end))",
        "local boom = ... pcall(function() pcall(boom) end)",
    ];
    for chunk in chunks {
        let a = pool.spawn("a", quick()).unwrap();
        let fault = panic_in(&a, chunk);
        assert!(
            matches!(fault, Fault::Panic(ref text) if text.contains("host bug")),
            "{chunk}: {fault:?}"
        );
        assert_eq!(exec(&a, "x = 1").unwrap_err(), Fault::Dead, "{chunk}");
    }
}

#[test]
fn a_coroutine_yields_across_the_guarded_pcall_and_xpcall() {
    // A task's Await is a yield: under mlua's C `pcall` it could never
    // run, so a plugin's `pcall(function() x:Await() end)` always failed.
    let pool = Pool::new(1);
    let a = pool.spawn("a", quick()).unwrap();
    let total = number(
        &a,
        "local function step(catch)
             local co = coroutine.create(function()
                 return catch(function() return coroutine.yield(1) + 1 end)
             end)
             local _, first = coroutine.resume(co)
             local ok, caught, value = coroutine.resume(co, 41)
             assert(first == 1 and ok and caught, tostring(caught) .. ' ' .. tostring(value))
             return value
         end
         local viax = step(function(f) return xpcall(f, function(e) return e end) end)
         local viap = step(pcall)
         -- An error after the yield is still caught, with the handler's value.
         local co = coroutine.create(function()
             return xpcall(function() coroutine.yield() error('late', 0) end,
                 function(e) return 'handled ' .. e end)
         end)
         coroutine.resume(co)
         local resumed, ok, out = coroutine.resume(co)
         assert(resumed and ok == false and out == 'handled late', tostring(out))
         return viap + viax",
    )
    .unwrap();
    assert_eq!(total, 84.0);
}

#[test]
fn an_error_in_a_stops_only_that_entry() {
    let pool = Pool::new(1);
    let a = pool.spawn("a", quick()).unwrap();
    let b = pool.spawn("b", quick()).unwrap();
    match exec(&a, "before = 1 error('boom') after = 1").unwrap_err() {
        Fault::Error(text) => assert!(text.contains("boom"), "{text}"),
        other => panic!("expected an error, got {other:?}"),
    }
    assert_eq!(number(&a, "return before + (after or 10)").unwrap(), 11.0);
    assert_eq!(number(&b, "return 3").unwrap(), 3.0);
}

#[test]
fn a_panic_in_host_code_kills_only_that_vm() {
    let pool = Pool::new(1);
    let a = pool.spawn("a", quick()).unwrap();
    let b = pool.spawn("b", quick()).unwrap();
    let fault = a
        .run(Entry::Call, |_| -> mlua::Result<()> { panic!("host bug") })
        .recv_timeout(Duration::from_secs(20))
        .unwrap()
        .unwrap_err();
    assert!(
        matches!(fault, Fault::Panic(ref text) if text.contains("host bug")),
        "{fault:?}"
    );
    assert_eq!(exec(&a, "x = 1").unwrap_err(), Fault::Dead);
    assert_eq!(number(&b, "return 4").unwrap(), 4.0);
}

#[test]
fn globals_are_per_vm_and_the_base_is_frozen() {
    let pool = Pool::new(1);
    let a = pool.spawn("a", quick()).unwrap();
    let b = pool.spawn("b", quick()).unwrap();
    exec(&a, "shared = 5").unwrap();
    assert_eq!(number(&b, "return shared == nil and 1 or 0").unwrap(), 1.0);

    // The safe standard library and h7 are read-only.
    for chunk in ["string.len = nil", "math.pi = 3", "h7.GetService = nil"] {
        match exec(&a, chunk).unwrap_err() {
            Fault::Error(text) => assert!(text.contains("readonly"), "{chunk}: {text}"),
            other => panic!("{chunk}: expected an error, got {other:?}"),
        }
    }
    // The escape hatches are absent.
    assert_eq!(
        number(
            &a,
            "return (getfenv == nil and setfenv == nil and loadstring == nil and require == nil and debug == nil) and 1 or 0"
        )
        .unwrap(),
        1.0
    );
}

#[test]
fn vms_are_pinned_to_their_worker() {
    let pool = Pool::new(2);
    assert_eq!(pool.workers(), 2);
    let vms: Vec<_> = ["a", "b", "c", "d"]
        .iter()
        .map(|name| pool.spawn(name, quick()).unwrap())
        .collect();
    // Spread over both workers.
    let used: std::collections::BTreeSet<_> = vms.iter().map(VmHandle::worker).collect();
    assert_eq!(used.len(), 2);
    for vm in &vms {
        let threads: std::collections::BTreeSet<_> = (0..5)
            .map(|_| {
                vm.run(Entry::Call, |_| {
                    Ok(format!("{:?}", std::thread::current().id()))
                })
                .recv()
                .unwrap()
                .unwrap()
            })
            .collect();
        assert_eq!(threads.len(), 1, "{} moved between workers", vm.name());
    }
}

#[test]
fn an_infinite_loop_on_one_worker_does_not_block_the_other() {
    let pool = Pool::new(2);
    let mut slow = None;
    let mut fast = None;
    let mut n = 0;
    while slow.is_none() || fast.is_none() {
        let mut config = quick();
        config.budgets.event = Duration::from_secs(3);
        let vm = pool.spawn(&format!("vm{n}"), config).unwrap();
        n += 1;
        match vm.worker() {
            0 if slow.is_none() => slow = Some(vm),
            1 if fast.is_none() => fast = Some(vm),
            _ => {}
        }
    }
    let (slow, fast) = (slow.unwrap(), fast.unwrap());
    let looping = slow.exec(Entry::Event, "init.luau", "while true do end");
    let started = Instant::now();
    assert_eq!(number(&fast, "return 1").unwrap(), 1.0);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(matches!(
        looping.recv_timeout(Duration::from_secs(20)).unwrap(),
        Err(Fault::Timeout { .. })
    ));
}

#[test]
fn the_pool_has_two_workers_by_default_and_at_most_four() {
    assert_eq!(Pool::default().workers(), 2);
    assert_eq!(Pool::new(9).workers(), 4);
    assert_eq!(Pool::new(0).workers(), 1);
}

#[test]
fn a_vm_gets_its_plugins_services() {
    let fake = Arc::new(Fake::default());
    let pool = Pool::new(1);
    let config = quick().with_services(registry(&fake), grant_all("clock"));
    let a = pool.spawn("clock", config).unwrap();
    assert_eq!(
        number(&a, r#"return h7:GetService("Tasks"):Now()"#).unwrap(),
        42.0
    );
    assert_eq!(fake.calls(), ["clock Tasks.Now"]);
}

#[test]
fn a_dropped_vm_is_gone() {
    let pool = Pool::new(1);
    let a = pool.spawn("a", quick()).unwrap();
    exec(&a, "x = 1").unwrap();
    pool.remove(&a);
    assert_eq!(exec(&a, "x = 2").unwrap_err(), Fault::Dead);
    // The name can be used again, by a fresh VM.
    let again = pool.spawn("a", quick()).unwrap();
    assert_eq!(number(&again, "return x == nil and 1 or 0").unwrap(), 1.0);
}

#[test]
fn removing_a_vm_twice_counts_it_once() {
    let pool = Pool::new(2);
    let a = pool.spawn("a", quick()).unwrap();
    let b = pool.spawn("b", quick()).unwrap();
    let c = pool.spawn("c", quick()).unwrap();
    assert_eq!(a.worker(), c.worker());
    assert_ne!(a.worker(), b.worker());
    pool.remove(&a);
    pool.remove(&a.clone());
    // Each worker holds one VM now, so the next two go one on each.
    let d = pool.spawn("d", quick()).unwrap();
    let e = pool.spawn("e", quick()).unwrap();
    assert_ne!(d.worker(), e.worker());
}

#[test]
fn a_heap_over_the_maximum_is_refused() {
    let pool = Pool::new(1);
    let mut config = quick();
    config.budgets.heap = 512 << 20;
    assert!(pool.spawn("big", config).is_err());
}

#[test]
fn the_language_hook_fills_h7_before_it_is_frozen() {
    let pool = Pool::new(1);
    use mlua::LuaSerdeExt as _;
    let language: h7_api::rt::Language = Arc::new(|lua, h7| {
        h7.raw_set("null", lua.null())?;
        h7.raw_set("Answer", 42)
    });
    let a = pool.spawn("a", quick().with_language(language)).unwrap();
    assert_eq!(number(&a, "return h7.Answer").unwrap(), 42.0);
    assert_eq!(
        number(&a, "return type(h7.null) == 'userdata' and 1 or 0").unwrap(),
        1.0
    );
    match exec(&a, "h7.Answer = 1").unwrap_err() {
        Fault::Error(text) => assert!(text.contains("readonly"), "{text}"),
        other => panic!("expected an error, got {other:?}"),
    }
    // Without it the helpers are absent.
    let b = pool.spawn("b", quick()).unwrap();
    assert_eq!(
        number(&b, "return h7.Answer == nil and 1 or 0").unwrap(),
        1.0
    );
}

/// A plugin file is source text, never bytecode: Luau does not verify
/// bytecode, so a file that starts like a binary chunk is refused before
/// `luau_load` sees it. A version byte of 0 would otherwise make Luau
/// raise the rest of the file as its error message.
#[test]
fn a_file_that_looks_like_bytecode_is_refused_as_text() {
    let pool = Pool::new(1);
    let vm = pool.spawn("a", quick()).unwrap();
    for chunk in [
        "\u{0}message from a fake chunk",
        "\u{6}\u{3}message from a fake chunk",
        "\u{1}x",
    ] {
        let fault = vm
            .exec(Entry::Load, "init.luau", chunk)
            .recv_timeout(Duration::from_secs(20))
            .expect("the worker answers")
            .unwrap_err();
        match &fault {
            Fault::Error(text) => {
                assert!(text.contains("binary chunk"), "{chunk:?}: {text}");
                assert!(
                    !text.contains("message from a fake chunk"),
                    "{chunk:?}: {text}"
                );
            }
            other => panic!("{chunk:?}: expected an error, got {other:?}"),
        }
    }
    // The VM goes on, and text still loads.
    exec(&vm, "count = 1").unwrap();
}
