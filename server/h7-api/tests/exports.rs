//! Exports between plugins (design spec 8.1): a call runs in the
//! provider's VM and gives a Future; arguments and results are deep
//! copies; exported values are mirrored read-only; calls that nest too
//! deep fail with `h7/export_cycle`; semver is checked.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use h7_api::rt::exports::{COPY_BYTES, COPY_DEPTH, MAX_IN_FLIGHT};
use h7_api::rt::{Budgets, Entry, Exports, Fault, MAX_NESTING, Pool, Signal, VmConfig, VmHandle};
use mlua::MultiValue;
use semver::{Version, VersionReq};

const WAIT: Duration = Duration::from_secs(20);

struct World {
    pool: Pool,
    exports: Arc<Exports>,
    vms: Vec<VmHandle>,
}

fn deps(list: &[(&str, &str)]) -> HashMap<String, VersionReq> {
    (list.iter())
        .map(|(name, req)| (name.to_string(), VersionReq::parse(req).unwrap()))
        .collect()
}

impl World {
    fn new() -> World {
        World {
            pool: Pool::new(2),
            exports: Exports::new(),
            vms: Vec::new(),
        }
    }

    /// A plugin with the globals `Plugins` (Export and Get), `signal(name)`
    /// and `later(name, ...)`, which fires the signal `name`.
    fn plugin(&mut self, name: &str, version: Option<&str>, needs: &[(&str, &str)]) -> VmHandle {
        self.plugin_with(name, version, needs, Budgets::scaled(500))
    }

    /// [`World::plugin`] with its own budgets (the heap is 16 MiB).
    fn plugin_with(
        &mut self,
        name: &str,
        version: Option<&str>,
        needs: &[(&str, &str)],
        mut budgets: Budgets,
    ) -> VmHandle {
        budgets.heap = 16 << 20;
        let vm = self.pool.spawn(name, VmConfig::new(budgets)).unwrap();
        let (exports, me) = (Arc::clone(&self.exports), vm.clone());
        let version = version.map(|v| Version::parse(v).unwrap());
        let needs = deps(needs);
        vm.run(Entry::Load, move |lua| {
            let plugins = exports.link(lua, me, version, needs)?;
            let signal = lua.create_function(|lua, name: String| Signal::named(lua, &name))?;
            let later = lua.create_function(|lua, (name, args): (String, MultiValue)| {
                Signal::named(lua, &name)?.fire(lua, args)
            })?;
            lua.load("Plugins, signal, later = ...")
                .call::<()>((plugins, signal, later))
        })
        .recv_timeout(WAIT)
        .unwrap()
        .unwrap();
        self.vms.push(vm.clone());
        vm
    }

    /// Delivers on every VM until `check` holds in `vm`.
    fn settle(&self, vm: &VmHandle, check: &str) {
        let deadline = Instant::now() + WAIT;
        loop {
            for each in &self.vms {
                let faults = each.deliver().recv_timeout(WAIT).unwrap();
                assert!(faults.is_empty(), "{}: {faults:?}", each.name());
            }
            if eval::<bool>(vm, check) {
                return;
            }
            assert!(Instant::now() < deadline, "never: {check}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn exec(vm: &VmHandle, source: &str) -> Result<(), Fault> {
    vm.exec(Entry::Event, "init.luau", source)
        .recv_timeout(WAIT)
        .unwrap()
}

fn eval<T: mlua::FromLuaMulti + Send + 'static>(vm: &VmHandle, source: &str) -> T {
    let source = source.to_string();
    vm.run(Entry::Call, move |lua| lua.load(source).eval::<T>())
        .recv_timeout(WAIT)
        .unwrap()
        .unwrap()
}

fn text(vm: &VmHandle, source: &str) -> String {
    eval::<String>(vm, source)
}

/// A provider `p` 1.2.0 with a few functions, and a consumer `c`.
fn pair(world: &mut World) -> (VmHandle, VmHandle) {
    let p = world.plugin("p", Some("1.2.0"), &[]);
    exec(
        &p,
        r#"
        calls = 0
        Plugins:Export({
            Double = function(n) calls += 1 return n * 2 end,
            Grow = function(t) t.n += 1 table.insert(t.list, "p") return t end,
            Boom = function() error("it broke") end,
            Give = function() return function() end end,
            Slow = function() signal("Release"):Wait() return "late" end,
            Spin = function() while true do end end,
            Hold = function() held = h7.Root:Inner() held:Value(0).Changed:Wait() end,
            Drop = function() held:Destroy() end,
            Big = function(n) return string.rep("x", n) end,
        })
        "#,
    )
    .unwrap();
    let c = world.plugin("c", None, &[("p", "^1.2")]);
    exec(&c, r#"p = Plugins:Get("p")"#).unwrap();
    (p, c)
}

#[test]
fn a_call_runs_in_the_provider_and_its_future_gives_the_result() {
    let mut world = World::new();
    let (p, c) = pair(&mut world);
    exec(
        &c,
        r#"
        signal("Go"):Connect(function()
            got, failed = p.Double(21):Await()
            done = true
        end)
        later("Go")
        "#,
    )
    .unwrap();
    world.settle(&c, "return done == true");
    assert_eq!(eval::<i64>(&c, "return got"), 42);
    assert!(eval::<bool>(&c, "return failed == nil"));
    assert_eq!(eval::<i64>(&p, "return calls"), 1);
}

#[test]
fn then_runs_once_done_and_state_follows() {
    let mut world = World::new();
    let (_p, c) = pair(&mut world);
    exec(
        &c,
        r#"
        f = p.Double(4)
        before = f:State()
        same = rawequal(f:Then(function(v, err) first = v end), f)
        "#,
    )
    .unwrap();
    world.settle(&c, "return first ~= nil");
    assert_eq!(text(&c, "return before"), "pending");
    assert!(eval::<bool>(&c, "return same"));
    assert_eq!(text(&c, "return f:State()"), "done");
    assert_eq!(eval::<i64>(&c, "return first"), 8);
    // Then on a Future that is already done still runs, as a task.
    exec(&c, "f:Then(function(v) again = v end)").unwrap();
    world.settle(&c, "return again ~= nil");
    assert_eq!(eval::<i64>(&c, "return again"), 8);
}

#[test]
fn arguments_and_results_are_deep_copies() {
    let mut world = World::new();
    let (_p, c) = pair(&mut world);
    exec(
        &c,
        r#"
        t = { n = 1, list = { "c" } }
        p.Grow(t):Then(function(r) result = r end)
        "#,
    )
    .unwrap();
    world.settle(&c, "return result ~= nil");
    assert_eq!(eval::<i64>(&c, "return t.n"), 1);
    assert_eq!(eval::<i64>(&c, "return #t.list"), 1);
    assert_eq!(eval::<i64>(&c, "return result.n"), 2);
    assert_eq!(text(&c, "return result.list[2]"), "p");
    assert!(!eval::<bool>(&c, "return rawequal(result, t)"));
}

#[test]
fn functions_and_tables_that_hold_themselves_are_refused() {
    let mut world = World::new();
    let (p, c) = pair(&mut world);
    let err = text(
        &c,
        "local ok, err = pcall(p.Double, function() end) return tostring(err)",
    );
    assert!(
        err.contains("h7/bad_argument") && err.contains("function"),
        "{err}"
    );
    let err = text(
        &c,
        "local t = {} t.me = { up = t } local ok, err = pcall(p.Double, t) return tostring(err)",
    );
    assert!(
        err.contains("h7/bad_argument") && err.contains("itself"),
        "{err}"
    );
    let err = text(
        &c,
        "local ok, err = pcall(p.Double, h7.Root:Value(1)) return tostring(err)",
    );
    assert!(err.contains("h7/bad_argument"), "{err}");
    // Nothing was sent.
    assert_eq!(eval::<i64>(&p, "return calls"), 0);
    // A result that is a function fails the Future.
    exec(&c, "p.Give():Then(function(v, err) gave = err end)").unwrap();
    world.settle(&c, "return gave ~= nil");
    assert_eq!(text(&c, "return gave.code"), "h7/call_failed");
    assert!(text(&c, "return gave.message").contains("function"));
}

#[test]
fn arguments_that_are_not_json_data_are_refused() {
    let mut world = World::new();
    let (p, c) = pair(&mut world);
    exec(
        &c,
        r#"
        function nest(n) local t = {} for _ = 2, n do t = { t } end return t end
        function many(n) local t = {} for i = 1, n do t[i] = i end return t end
        function sent(arg) local ok, err = pcall(p.Double, arg) return ok, tostring(err) end
        "#,
    )
    .unwrap();
    let deep = format!("nested more than {COPY_DEPTH} deep");
    // A list of n values is n + 1 values with the list itself.
    let refused = [
        (format!("nest({})", COPY_DEPTH + 1), deep.as_str()),
        ("{ 1, nil, 3 }".to_string(), "a list with holes"),
        ("{ 1, x = 2 }".to_string(), "both list items and named keys"),
        ("many(65536)".to_string(), "too many to copy"),
        (
            format!(r#"string.rep("x", {})"#, COPY_BYTES + 1),
            "too much to copy",
        ),
        (
            format!(r#"{{ string.rep("x", {}), "yz" }}"#, COPY_BYTES - 1),
            "too much to copy",
        ),
        (
            format!(r#"{{ [string.rep("k", {})] = "v" }}"#, COPY_BYTES),
            "too much to copy",
        ),
    ];
    for (arg, why) in &refused {
        let (ok, err) = eval::<(bool, String)>(&c, &format!("return sent({arg})"));
        assert!(
            !ok && err.contains("h7/bad_argument") && err.contains(why),
            "{arg}: {err}"
        );
    }
    assert_eq!(eval::<i64>(&p, "return calls"), 0);
    // Right at the limits, it is sent.
    for arg in [
        format!("nest({COPY_DEPTH})"),
        "many(65535)".to_string(),
        format!(r#"string.rep("x", {COPY_BYTES})"#),
    ] {
        let (ok, err) = eval::<(bool, String)>(&c, &format!("return sent({arg})"));
        assert!(ok, "{arg}: {err}");
    }
}

#[test]
fn a_call_whose_task_is_dropped_while_waiting_fails() {
    let mut world = World::new();
    let (_p, c) = pair(&mut world);
    exec(&c, "p.Hold():Then(function(v, err) dropped = err end)").unwrap();
    for vm in &world.vms {
        vm.deliver().recv_timeout(WAIT).unwrap();
    }
    assert!(eval::<bool>(&c, "return dropped == nil"));
    // Destroying what it waits on drops the task, and the call fails.
    exec(&c, "p.Drop()").unwrap();
    world.settle(&c, "return dropped ~= nil");
    assert_eq!(text(&c, "return dropped.code"), "h7/call_failed");
    assert!(text(&c, "return dropped.message").contains("dropped"));
}

#[test]
fn an_error_in_the_provider_fails_the_future() {
    let mut world = World::new();
    let (p, c) = pair(&mut world);
    exec(&c, "p.Boom():Then(function(v, err) failed = err end)").unwrap();
    // It is the call's error: logged, not counted against the provider.
    let faults = p.deliver().recv_timeout(WAIT).unwrap();
    assert!(
        matches!(faults.as_slice(), [Fault::CallError(e)] if e.contains("it broke")),
        "{faults:?}"
    );
    assert!(!faults[0].counts());
    world.settle(&c, "return failed ~= nil");
    assert_eq!(text(&c, "return failed.code"), "h7/call_failed");
    assert!(text(&c, "return failed.message").contains("it broke"));
    // The provider goes on.
    assert_eq!(eval::<i64>(&p, "return 1 + 1"), 2);
}

#[test]
fn a_call_has_the_call_budget() {
    let mut world = World::new();
    let (p, c) = pair(&mut world);
    exec(&c, "p.Spin():Then(function(v, err) failed = err end)").unwrap();
    // The overrun counts against the provider, as one in a later slice.
    let faults = p.deliver().recv_timeout(WAIT).unwrap();
    assert!(
        matches!(faults.as_slice(), [Fault::Timeout { .. }]),
        "{faults:?}"
    );
    assert!(faults[0].counts());
    world.settle(&c, "return failed ~= nil");
    assert_eq!(text(&c, "return failed.code"), "h7/call_failed");
    assert!(text(&c, "return failed.message").contains("took longer"));
    assert!(p.alive().recv_timeout(WAIT).unwrap());
}

#[test]
fn a_result_with_too_much_text_fails_the_call() {
    let mut world = World::new();
    let (p, c) = pair(&mut world);
    let n = COPY_BYTES + 1;
    exec(
        &c,
        &format!("p.Big({n}):Then(function(v, err) big = err end)"),
    )
    .unwrap();
    world.settle(&c, "return big ~= nil");
    assert_eq!(text(&c, "return big.code"), "h7/call_failed");
    assert!(text(&c, "return big.message").contains("too much to copy"));
    assert!(p.alive().recv_timeout(WAIT).unwrap());
}

#[test]
fn an_error_after_a_wait_counts_as_one_before_it() {
    let mut world = World::new();
    let p = world.plugin("p", Some("1.0.0"), &[]);
    exec(
        &p,
        r#"
        Plugins:Export({
            Now = function() error("now") end,
            Later = function() signal("Go"):Wait() error("later") end,
        })
        "#,
    )
    .unwrap();
    let c = world.plugin("c", None, &[("p", "^1")]);
    exec(&c, r#"p = Plugins:Get("p") p.Now() p.Later()"#).unwrap();
    exec(&p, r#"later("Go")"#).unwrap();
    let faults = p.deliver().recv_timeout(WAIT).unwrap();
    let errors: Vec<bool> = (faults.iter())
        .map(|fault| matches!(fault, Fault::CallError(_)) && !fault.counts())
        .collect();
    assert_eq!(errors, [true, true], "{faults:?}");
}

#[test]
fn failing_calls_do_not_count_against_the_provider() {
    let mut world = World::new();
    let (p, c) = pair(&mut world);
    // Five calls with input the provider throws on, the fault book's limit.
    exec(
        &c,
        r#"
        failed = 0
        for _ = 1, 5 do
            p.Boom():Then(function(v, err) failed += 1 end)
            p.Double("x"):Then(function(v, err) failed += 1 end)
        end
        "#,
    )
    .unwrap();
    let faults = p.deliver().recv_timeout(WAIT).unwrap();
    assert_eq!(faults.len(), 10, "{faults:?}");
    let counted: Vec<&Fault> = faults.iter().filter(|fault| fault.counts()).collect();
    assert!(counted.is_empty(), "{counted:?}");
    world.settle(&c, "return failed == 10");
    // An error of the provider's own still counts.
    let fault = exec(&p, r#"error("its own")"#).unwrap_err();
    assert!(
        matches!(&fault, Fault::Error(_)) && fault.counts(),
        "{fault:?}"
    );
}

#[test]
fn a_call_keeps_the_call_budget_after_it_waits() {
    let mut world = World::new();
    // 200 ms of work: past the event budget, inside the call budget.
    let mut budgets = Budgets::scaled(5000);
    budgets.event = Duration::from_millis(50);
    let p = world.plugin_with("p", Some("1.0.0"), &[], budgets);
    exec(
        &p,
        r#"
        Plugins:Export({
            Work = function()
                signal("Go"):Wait()
                local start = os.clock()
                while os.clock() - start < 0.2 do end
                return "worked"
            end,
        })
        "#,
    )
    .unwrap();
    let c = world.plugin("c", None, &[("p", "^1")]);
    exec(
        &c,
        r#"p = Plugins:Get("p") p.Work():Then(function(v, err) got, failed = v, err end)"#,
    )
    .unwrap();
    exec(&p, r#"later("Go")"#).unwrap();
    let faults = p.deliver().recv_timeout(WAIT).unwrap();
    assert!(faults.is_empty(), "{faults:?}");
    world.settle(&c, "return got ~= nil or failed ~= nil");
    assert_eq!(text(&c, "return tostring(got)"), "worked");
    // Both slices of the call are kept under the function's name.
    let report = p.profile().recv_timeout(WAIT).unwrap().unwrap();
    let work = (report.entries.iter()).find(|e| e.name == "p.Work");
    assert_eq!(work.map(|e| e.count), Some(2), "{report:?}");
    assert!(
        report.entries.iter().all(|e| e.name != "call"),
        "{report:?}"
    );
}

/// Runs `source` in `vm` as an entry the profile keeps as `test`.
fn named<T: mlua::FromLuaMulti + Send + 'static>(vm: &VmHandle, source: &str) -> T {
    let source = source.to_string();
    vm.run_as(Entry::Event, "test", move |lua| {
        lua.load(source).eval::<T>()
    })
    .recv_timeout(WAIT)
    .unwrap()
    .unwrap()
}

#[test]
fn mirror_updates_and_replies_are_not_profiled_as_events() {
    let mut world = World::new();
    let p = world.plugin("p", Some("1.0.0"), &[]);
    named::<()>(
        &p,
        r#"
        count = h7.Root:Value(0)
        Plugins:Export({
            Count = count,
            Bump = function() count:Set(count:Get() + 1) return true end,
        })
        "#,
    );
    let c = world.plugin("c", None, &[("p", "^1")]);
    named::<()>(
        &c,
        r#"
        m = Plugins:Get("p")
        futures = {}
        for i = 1, 5 do table.insert(futures, m.Bump()) end
        "#,
    );
    let deadline = Instant::now() + WAIT;
    let all_done = r#"
        for _, f in futures do if f:State() ~= "done" then return false end end
        return m.Count:Get() == 5
    "#;
    while !named::<bool>(&c, all_done) {
        assert!(Instant::now() < deadline, "the calls never answered");
        std::thread::sleep(Duration::from_millis(5));
    }
    let report = c.profile().recv_timeout(WAIT).unwrap().unwrap();
    let count = |name: &str| {
        (report.entries.iter())
            .find(|e| e.name == name)
            .map(|e| e.count)
    };
    assert_eq!(count("event"), None, "{report:?}");
    assert_eq!(count("reply"), Some(5), "{report:?}");
    assert_eq!(count("mirror"), Some(5), "{report:?}");
    // Replies are host work: they keep their row but are not calls.
    let own: u64 = (report.entries.iter())
        .filter(|e| e.name != "reply")
        .map(|e| e.count)
        .sum();
    assert_eq!(report.calls, own, "{report:?}");
    // Run the provider's queued `Changed` handlers, which push each
    // change of `Count` to its mirror.
    for _ in 0..3 {
        let faults = p.deliver().recv_timeout(WAIT).unwrap();
        assert!(faults.is_empty(), "{faults:?}");
    }
    // The provider keeps each call under the function's name, and each
    // push as host work named `export`, not as an event.
    let report = p.profile().recv_timeout(WAIT).unwrap().unwrap();
    let count = |name: &str| {
        (report.entries.iter())
            .find(|e| e.name == name)
            .map(|e| e.count)
    };
    assert_eq!(count("p.Bump"), Some(5), "{report:?}");
    assert_eq!(count("event"), None, "{report:?}");
    assert!(count("export").is_some_and(|n| n > 0), "{report:?}");
    assert_eq!(count("call"), None, "{report:?}");
    let own: u64 = (report.entries.iter())
        .filter(|e| e.name != "export")
        .map(|e| e.count)
        .sum();
    assert_eq!(report.calls, own, "{report:?}");
}

#[test]
fn a_provider_that_waits_answers_later() {
    let mut world = World::new();
    let (p, c) = pair(&mut world);
    exec(&c, "slow = p.Slow() slow:Then(function(v) late = v end)").unwrap();
    // The provider waits: the Future stays pending.
    for _ in 0..3 {
        for vm in &world.vms {
            vm.deliver().recv_timeout(WAIT).unwrap();
        }
    }
    assert_eq!(text(&c, "return slow:State()"), "pending");
    exec(&p, r#"later("Release")"#).unwrap();
    world.settle(&c, "return late ~= nil");
    assert_eq!(text(&c, "return late"), "late");
}

#[test]
fn await_works_only_inside_a_task() {
    let mut world = World::new();
    let (_p, c) = pair(&mut world);
    let err = text(
        &c,
        "local ok, err = pcall(function() return p.Slow():Await() end) return tostring(err)",
    );
    assert!(err.contains("h7/not_async"), "{err}");
}

#[test]
fn cancel_makes_await_give_cancelled() {
    let mut world = World::new();
    let (_p, c) = pair(&mut world);
    exec(
        &c,
        r#"
        signal("Go"):Connect(function()
            local f = p.Slow()
            waiting = f
            got, failed = f:Await()
            done = true
        end)
        later("Go")
        "#,
    )
    .unwrap();
    world.settle(&c, "return waiting ~= nil");
    exec(&c, "waiting:Cancel()").unwrap();
    world.settle(&c, "return done == true");
    assert!(eval::<bool>(&c, "return got == nil"));
    assert_eq!(text(&c, "return failed.code"), "h7/cancelled");
    assert_eq!(text(&c, "return waiting:State()"), "cancelled");
}

#[test]
fn calls_past_the_in_flight_cap_fail_until_replies_come_back() {
    let mut world = World::new();
    let (p, c) = pair(&mut world);
    // Cancelled calls still count: their tasks run in the provider.
    exec(
        &c,
        &format!(
            r#"
            for _ = 1, {MAX_IN_FLIGHT} do p.Slow():Cancel() end
            over = p.Double(1)
            over:Then(function(v, err) after = err end)
            "#
        ),
    )
    .unwrap();
    world.settle(&c, "return after ~= nil");
    assert_eq!(text(&c, "return over:State()"), "failed");
    assert_eq!(text(&c, "return after.code"), "h7/call_failed");
    // The provider never saw the call past the cap.
    assert_eq!(eval::<i64>(&p, "return calls"), 0);
    // The replies come back, cancelled or not, and lower the count.
    exec(&p, r#"later("Release")"#).unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        exec(&c, "p.Double(2):Then(function(v) doubled = v end)").unwrap();
        world.settle(&c, "return true");
        if eval::<bool>(&c, "return doubled == 4") {
            break;
        }
        assert!(Instant::now() < deadline, "the cap never came down");
    }
}

#[test]
fn nested_calls_count_against_the_plugin_whose_call_they_serve() {
    let mut world = World::new();
    let c = world.plugin("c", Some("1.0.0"), &[]);
    exec(
        &c,
        r#"
        entered = 0
        Plugins:Export({
            Slow = function() entered += 1 signal("Release"):Wait() return "late" end,
            Double = function(n) return n * 2 end,
        })
        "#,
    )
    .unwrap();
    let b = world.plugin("b", Some("1.0.0"), &[("c", "^1")]);
    exec(
        &b,
        r#"
        c = Plugins:Get("c")
        Plugins:Export({
            Wait = function() return c.Slow():Await() end,
            Double = function(n)
                local v, err = c.Double(n):Await()
                if err then error(err.code) end
                return v
            end,
        })
        "#,
    )
    .unwrap();
    // One consumer fills its own cap with calls that wait inside `c`:
    // the nested calls get through though its own calls fill the count.
    let a = world.plugin("a", None, &[("b", "^1")]);
    exec(
        &a,
        &format!(
            r#"
            b = Plugins:Get("b")
            waiting = {{}}
            for i = 1, {MAX_IN_FLIGHT} do waiting[i] = b.Wait() end
            "#
        ),
    )
    .unwrap();
    world.settle(&c, &format!("return entered == {MAX_IN_FLIGHT}"));
    let pending =
        "for _, f in waiting do if f:State() ~= 'pending' then return false end end return true";
    assert!(eval::<bool>(&a, pending));
    // `b` still serves another consumer, nested call included.
    let d = world.plugin("d", None, &[("b", "^1")]);
    exec(
        &d,
        r#"
        b = Plugins:Get("b")
        b.Double(3):Then(function(v, err) got, failed = v, err end)
        "#,
    )
    .unwrap();
    world.settle(&d, "return got ~= nil or failed ~= nil");
    assert!(
        eval::<bool>(&d, "return failed == nil"),
        "{}",
        text(&d, "return tostring(failed and failed.message)")
    );
    assert_eq!(eval::<i64>(&d, "return got"), 6);
    assert!(eval::<bool>(&a, pending));
}

#[test]
fn calls_that_nest_too_deep_fail_with_export_cycle() {
    // The second time, each call is made from a coroutine of the task.
    for wrapped in [false, true] {
        let mut world = World::new();
        let ping = |other: &str| {
            let call = format!(r#"function() return Plugins:Get("{other}").Ping(n + 1) end"#);
            let future = if wrapped {
                format!("coroutine.wrap({call})()")
            } else {
                format!("({call})()")
            };
            format!(
                r#"
                Plugins:Export({{
                    Ping = function(n)
                        local v, err = {future}:Await()
                        if err then return {{ at = n, code = err.code }} end
                        return v
                    end,
                }})
                "#
            )
        };
        let a = world.plugin("a", Some("1.0.0"), &[("b", "^1")]);
        let b = world.plugin("b", Some("1.0.0"), &[("a", "^1")]);
        exec(&a, &ping("b")).unwrap();
        exec(&b, &ping("a")).unwrap();
        exec(
            &a,
            r#"
            signal("Go"):Connect(function() result = Plugins:Get("b").Ping(1):Await() end)
            later("Go")
            "#,
        )
        .unwrap();
        world.settle(&a, "return result ~= nil");
        assert_eq!(text(&a, "return result.code"), "h7/export_cycle");
        // Call k is Ping(k); the call at depth MAX_NESTING fails, inside
        // the one before it.
        assert_eq!(eval::<usize>(&a, "return result.at"), MAX_NESTING - 1);
    }
}

#[test]
fn exported_values_are_mirrored_read_only() {
    let mut world = World::new();
    let p = world.plugin("p", Some("1.0.0"), &[]);
    exec(
        &p,
        r#"
        count = h7.Root:Value(1)
        Plugins:Export({ Count = count, Name = "p", Tags = { "x", "y" } })
        "#,
    )
    .unwrap();
    let c = world.plugin("c", None, &[("p", "^1")]);
    exec(
        &c,
        r#"
        m = Plugins:Get("p")
        first = m.Count:Get()
        doubled = h7.Root:Computed(function(use) return use(m.Count) * 2 end)
        seen = 0
        m.Count.Changed:Connect(function() seen += 1 end)
        "#,
    )
    .unwrap();
    assert_eq!(eval::<i64>(&c, "return first"), 1);
    assert_eq!(text(&c, "return m.Name"), "p");
    assert_eq!(eval::<i64>(&c, "return #m.Tags"), 2);
    let err = text(
        &c,
        "local ok, err = pcall(function() m.Count:Set(3) end) return tostring(err)",
    );
    assert!(err.contains("read-only"), "{err}");
    exec(&p, "count:Set(5)").unwrap();
    world.settle(&c, "return seen > 0");
    assert_eq!(eval::<i64>(&c, "return m.Count:Get()"), 5);
    assert_eq!(eval::<i64>(&c, "return doubled:Get()"), 10);
    assert_eq!(eval::<i64>(&c, "return seen"), 1);
    // The provider's own value is unchanged by any of this.
    assert_eq!(eval::<i64>(&p, "return count:Get()"), 5);
}

#[test]
fn a_reply_comes_after_the_mirror_update_its_call_caused() {
    let mut world = World::new();
    let p = world.plugin("p", Some("1.0.0"), &[]);
    exec(
        &p,
        r#"
        count = h7.Root:Value(1)
        Plugins:Export({
            Count = count,
            Bump = function() count:Set(count:Get() + 1) return true end,
        })
        "#,
    )
    .unwrap();
    let c = world.plugin("c", None, &[("p", "^1")]);
    exec(
        &c,
        r#"
        m = Plugins:Get("p")
        signal("Go"):Connect(function()
            m.Bump():Await()
            seen = m.Count:Get()
        end)
        later("Go")
        "#,
    )
    .unwrap();
    // Only the consumer delivers: the provider's `Changed` handlers never
    // run, so the reply alone must bring the update.
    let deadline = Instant::now() + WAIT;
    while !eval::<bool>(&c, "return seen ~= nil") {
        assert!(c.deliver().recv_timeout(WAIT).unwrap().is_empty());
        assert!(Instant::now() < deadline, "the call never answered");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(eval::<i64>(&c, "return seen"), 2);
}

#[test]
fn a_failed_reply_comes_after_the_mirror_update_its_call_caused() {
    let mut world = World::new();
    let p = world.plugin("p", Some("1.0.0"), &[]);
    exec(
        &p,
        r#"
        count = h7.Root:Value(1)
        Plugins:Export({
            Count = count,
            Bump = function() count:Set(count:Get() + 1) error("after the set") end,
        })
        "#,
    )
    .unwrap();
    let c = world.plugin("c", None, &[("p", "^1")]);
    exec(
        &c,
        r#"
        m = Plugins:Get("p")
        signal("Go"):Connect(function()
            local _, err = m.Bump():Await()
            failed, seen = err, m.Count:Get()
        end)
        later("Go")
        "#,
    )
    .unwrap();
    // Only the consumer delivers, as above: the reply goes out through
    // the call's `on_error`.
    let deadline = Instant::now() + WAIT;
    while !eval::<bool>(&c, "return seen ~= nil") {
        assert!(c.deliver().recv_timeout(WAIT).unwrap().is_empty());
        assert!(Instant::now() < deadline, "the call never answered");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(text(&c, "return failed.code"), "h7/call_failed");
    assert_eq!(eval::<i64>(&c, "return seen"), 2);
}

#[test]
fn semver_is_checked() {
    let mut world = World::new();
    let p = world.plugin("p", Some("1.2.0"), &[]);
    exec(&p, "Plugins:Export({ One = function() return 1 end })").unwrap();
    let c = world.plugin("c", None, &[("p", "^2"), ("q", "^1")]);
    let err = text(
        &c,
        r#"local ok, err = pcall(function() return Plugins:Get("p") end) return tostring(err)"#,
    );
    assert!(err.contains("h7/dep_version"), "{err}");
    let err = text(
        &c,
        r#"local ok, err = pcall(function() return Plugins:Get("q") end) return tostring(err)"#,
    );
    assert!(err.contains("h7/dep_missing"), "{err}");
    let err = text(
        &c,
        r#"local ok, err = pcall(function() return Plugins:Get("z") end) return tostring(err)"#,
    );
    assert!(err.contains("[dependencies]"), "{err}");
    // The same check for the loader.
    assert!(world.exports.check(&deps(&[("p", "^1.1")])).is_ok());
    let err = world.exports.check(&deps(&[("p", "^2")])).unwrap_err();
    assert!(err.contains("h7/dep_version"), "{err}");
    let err = world.exports.check(&deps(&[("q", "^1")])).unwrap_err();
    assert!(err.contains("h7/dep_missing"), "{err}");
}

#[test]
fn export_is_declared_and_once() {
    let mut world = World::new();
    let none = world.plugin("none", None, &[]);
    let err = exec(&none, "Plugins:Export({ One = function() end })").unwrap_err();
    assert!(err.to_string().contains("[exports]"), "{err}");
    let p = world.plugin("p", Some("1.0.0"), &[]);
    exec(&p, "Plugins:Export({ One = function() end })").unwrap();
    let err = exec(&p, "Plugins:Export({ Two = function() end })").unwrap_err();
    assert!(err.to_string().contains("once"), "{err}");
    let q = world.plugin("q", Some("1.0.0"), &[]);
    let err = exec(&q, "Plugins:Export({ [1] = function() end })").unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument"), "{err}");
}

#[test]
fn a_provider_that_goes_away_fails_its_calls() {
    let mut world = World::new();
    let (p, c) = pair(&mut world);
    exec(
        &c,
        "slow = p.Slow() slow:Then(function(v, err) gone = err end)",
    )
    .unwrap();
    for vm in &world.vms {
        vm.deliver().recv_timeout(WAIT).unwrap();
    }
    world.pool.remove(&p);
    world.vms.retain(|vm| vm.name() != "p");
    world.settle(&c, "return gone ~= nil");
    assert_eq!(text(&c, "return gone.code"), "h7/call_failed");
    // A new call to it fails at once.
    exec(&c, "p.Double(1):Then(function(v, err) after = err end)").unwrap();
    world.settle(&c, "return after ~= nil");
    assert_eq!(text(&c, "return after.code"), "h7/dep_missing");
}

#[test]
fn a_provider_reloaded_in_another_version_fails_old_calls() {
    let mut world = World::new();
    let (p, c) = pair(&mut world);
    world.pool.remove(&p);
    world.exports.remove(&p);
    world.vms.retain(|vm| vm.name() != "p");
    let p = world.plugin("p", Some("2.0.0"), &[]);
    exec(
        &p,
        "Plugins:Export({ Double = function(n) return n * 2 end })",
    )
    .unwrap();
    // The table from `Get` in 1.2.0 checks the range again on each call.
    exec(&c, "p.Double(1):Then(function(v, err) after = err end)").unwrap();
    world.settle(&c, "return after ~= nil");
    assert_eq!(text(&c, "return after.code"), "h7/dep_version");
}

#[test]
fn a_mirror_keeps_its_value_while_the_provider_is_gone_and_follows_a_reload() {
    let mut world = World::new();
    let p = world.plugin("p", Some("1.0.0"), &[]);
    exec(
        &p,
        "count = h7.Root:Value(1) Plugins:Export({ Count = count })",
    )
    .unwrap();
    let c = world.plugin("c", None, &[("p", "^1")]);
    exec(
        &c,
        r#"
        m = Plugins:Get("p")
        doubled = h7.Root:Computed(function(use) return use(m.Count) * 2 end)
        "#,
    )
    .unwrap();
    exec(&p, "count:Set(4)").unwrap();
    world.settle(&c, "return m.Count:Get() == 4");
    world.pool.remove(&p);
    world.exports.remove(&p);
    world.vms.retain(|vm| vm.name() != "p");
    // Entries in the consumer after the provider left keep the last value.
    exec(&c, "after = m.Count:Get()").unwrap();
    world.settle(&c, "return true");
    assert_eq!(eval::<i64>(&c, "return after"), 4);
    assert_eq!(eval::<i64>(&c, "return doubled:Get()"), 8);
    // The reloaded provider's value reaches the table from the first Get.
    let p = world.plugin("p", Some("1.0.0"), &[]);
    exec(
        &p,
        "count = h7.Root:Value(7) Plugins:Export({ Count = count })",
    )
    .unwrap();
    world.settle(&c, "return m.Count:Get() == 7");
    exec(&p, "count:Set(9)").unwrap();
    world.settle(&c, "return m.Count:Get() == 9");
    assert_eq!(eval::<i64>(&c, "return doubled:Get()"), 18);
}

#[test]
fn a_replaced_provider_cannot_overwrite_or_remove_its_successor() {
    let mut world = World::new();
    let old = world.plugin("p", Some("1.0.0"), &[]);
    exec(
        &old,
        r#"
        count = h7.Root:Value(1)
        Plugins:Export({ Count = count })
        pushed = false
        count.Changed:Connect(function() pushed = true end)
        "#,
    )
    .unwrap();
    let c = world.plugin("c", None, &[("p", "^1")]);
    exec(&c, r#"m = Plugins:Get("p")"#).unwrap();
    // The new VM exports before the old one is removed, and the old one
    // still runs work queued on its worker.
    let new = world.plugin("p", Some("1.0.0"), &[]);
    exec(
        &new,
        "count = h7.Root:Value(7) Plugins:Export({ Count = count })",
    )
    .unwrap();
    world.settle(&c, "return m.Count:Get() == 7");
    exec(&old, "count:Set(99)").unwrap();
    world.settle(&old, "return pushed");
    world.settle(&c, "return true");
    assert_eq!(eval::<i64>(&c, "return m.Count:Get()"), 7);
    // Removing the old VM last keeps the new one's exports.
    world.pool.remove(&old);
    world.exports.remove(&old);
    world.vms.retain(|vm| vm.name() != "p");
    world.vms.push(new.clone());
    exec(&new, "count:Set(8)").unwrap();
    world.settle(&c, "return m.Count:Get() == 8");
    let d = world.plugin("d", None, &[("p", "^1")]);
    exec(&d, r#"m = Plugins:Get("p")"#).unwrap();
    assert_eq!(eval::<i64>(&d, "return m.Count:Get()"), 8);
}

#[test]
fn a_reload_in_a_new_major_version_leaves_old_mirrors_frozen() {
    let mut world = World::new();
    let p = world.plugin("p", Some("1.0.0"), &[]);
    exec(
        &p,
        "count = h7.Root:Value(1) Plugins:Export({ Count = count })",
    )
    .unwrap();
    let c = world.plugin("c", None, &[("p", "^1")]);
    exec(
        &c,
        r#"
        m = Plugins:Get("p")
        doubled = h7.Root:Computed(function(use) return use(m.Count) * 2 end)
        seen = 0
        m.Count.Changed:Connect(function() seen += 1 end)
        "#,
    )
    .unwrap();
    world.pool.remove(&p);
    world.exports.remove(&p);
    world.vms.retain(|vm| vm.name() != "p");
    let p = world.plugin("p", Some("2.0.0"), &[]);
    exec(
        &p,
        "count = h7.Root:Value(7) Plugins:Export({ Count = count })",
    )
    .unwrap();
    exec(&p, "count:Set(9)").unwrap();
    // A consumer of 2.x sees the new value.
    let d = world.plugin("d", None, &[("p", "^2")]);
    exec(&d, r#"m = Plugins:Get("p")"#).unwrap();
    world.settle(&d, "return m.Count:Get() == 9");
    // The consumer pinned to ^1 keeps 1.0.0's last value.
    assert_eq!(eval::<i64>(&c, "return m.Count:Get()"), 1);
    assert_eq!(eval::<i64>(&c, "return doubled:Get()"), 2);
    assert_eq!(eval::<i64>(&c, "return seen"), 0);
}

#[test]
fn a_reload_out_of_a_tilde_range_leaves_its_mirror_frozen() {
    let mut world = World::new();
    let p = world.plugin("p", Some("1.2.0"), &[]);
    exec(
        &p,
        "count = h7.Root:Value(1) Plugins:Export({ Count = count })",
    )
    .unwrap();
    let c = world.plugin("c", None, &[("p", "~1.2")]);
    exec(&c, r#"m = Plugins:Get("p")"#).unwrap();
    world.pool.remove(&p);
    world.exports.remove(&p);
    world.vms.retain(|vm| vm.name() != "p");
    // 1.4.0 is ^1.2 but not ~1.2: c must not see its value.
    let p = world.plugin("p", Some("1.4.0"), &[]);
    exec(
        &p,
        "count = h7.Root:Value(7) Plugins:Export({ Count = count })",
    )
    .unwrap();
    let d = world.plugin("d", None, &[("p", "^1.4")]);
    exec(&d, r#"m = Plugins:Get("p")"#).unwrap();
    world.settle(&d, "return m.Count:Get() == 7");
    assert_eq!(eval::<i64>(&c, "return m.Count:Get()"), 1);
}

#[test]
fn a_failed_export_leaves_no_watcher_behind() {
    let mut world = World::new();
    let p = world.plugin("p", Some("1.0.0"), &[]);
    exec(
        &p,
        "count = h7.Root:Value(1) Plugins:Export({ Count = count })",
    )
    .unwrap();
    let c = world.plugin("c", None, &[("p", "^1")]);
    exec(&c, r#"m = Plugins:Get("p")"#).unwrap();
    world.pool.remove(&p);
    world.exports.remove(&p);
    world.vms.retain(|vm| vm.name() != "p");
    // The reload's first Export fails on a later key; the retry works.
    let p = world.plugin("p", Some("1.0.0"), &[]);
    exec(
        &p,
        r#"
        stale = h7.Root:Value(2)
        local api = { Count = stale, Bad = { f = function() end } }
        -- Count must come first, so the old code would have watched it.
        local first = next(api)
        if first ~= "Count" then
            api = { Bad = api.Bad, Count = stale }
            first = next(api)
        end
        count_first = first == "Count"
        local ok = pcall(function() Plugins:Export(api) end)
        failed = not ok
        count = h7.Root:Value(3)
        Plugins:Export({ Count = count })
        "#,
    )
    .unwrap();
    assert!(eval::<bool>(&p, "return failed"));
    assert!(eval::<bool>(&p, "return count_first"));
    world.settle(&c, "return m.Count:Get() == 3");
    // The value from the failed Export no longer reaches the mirror.
    exec(&p, "stale:Set(50)").unwrap();
    world.settle(&c, "return true");
    assert_eq!(eval::<i64>(&c, "return m.Count:Get()"), 3);
    exec(&p, "count:Set(4)").unwrap();
    world.settle(&c, "return m.Count:Get() == 4");
}
