//! Tasks and futures: entry points that wait, `h7.spawn`, and futures
//! from `h7.complete` without a callback.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use h7_lua::{MAX_TASKS, ModelAccess, PluginId, Scripts, Setup, UiPiece};

struct World {
    dir: tempfile::TempDir,
    /// The model calls started, by id.
    asked: Arc<Mutex<Vec<u64>>>,
    scripts: Scripts,
}

impl World {
    /// Plugin `p` with `code`, allowed to use the model.
    fn new(code: &str) -> World {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), code);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&asked);
        let mut scripts = Scripts::load_with(Setup {
            dirs: vec![dir.path().into()],
            model: Some(ModelAccess {
                allowed: Arc::new(|_: &PluginId| true),
                allow: Arc::new(|_: &PluginId| {}),
                start: Arc::new(move |id, _, _| seen.lock().unwrap().push(id)),
            }),
            ..Setup::default()
        });
        let load = notices(&mut scripts);
        assert!(load.is_empty(), "load: {load:?}");
        World {
            dir,
            asked,
            scripts,
        }
    }

    fn run(&mut self, command: &str) -> Vec<String> {
        assert!(self.scripts.run_command(command, "", None), "{command}");
        notices(&mut self.scripts)
    }

    fn asked(&self) -> Vec<u64> {
        self.asked.lock().unwrap().clone()
    }

    fn answer(&mut self, id: u64, text: &str) -> Vec<String> {
        self.scripts.completed(id, Ok(text.into()));
        notices(&mut self.scripts)
    }
}

fn write(dir: &Path, code: &str) {
    let path = dir.join("p.luau");
    fs::write(&path, format!("--! permissions: model\n{code}")).unwrap();
    // A distinct change time, even on coarse file systems.
    let later = SystemTime::now() + Duration::from_secs(5);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(later)
        .unwrap();
}

fn notices(scripts: &mut Scripts) -> Vec<String> {
    (scripts.take_output().into_iter())
        .filter_map(|ui| match ui.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

#[test]
fn a_command_that_waits_is_handled_at_once_and_resumes_later() {
    let mut w = World::new(
        r#"h7.command("ask", "ask", function(args, ctx)
  local f = h7.complete({prompt = "hello"})
  ctx.notify("asked " .. tostring(f:done()))
  local answer, err = f:await()
  ctx.notify("got " .. answer.text .. " " .. tostring(err))
end)"#,
    );
    assert_eq!(w.run("ask"), ["asked false"]);
    let ids = w.asked();
    assert_eq!(ids.len(), 1);
    assert_eq!(w.answer(ids[0], "hi"), ["got hi nil"]);
}

#[test]
fn a_spawned_task_runs_after_the_entry_point_and_resolves_its_future() {
    let mut w = World::new(
        r#"local order = {}
h7.command("go", "go", function(args, ctx)
  local f = h7.spawn(function()
    table.insert(order, "spawned")
    return 5
  end)
  table.insert(order, "after spawn")
  local v, err = f:await()
  table.insert(order, "awaited " .. v)
  ctx.notify(table.concat(order, ", ") .. " " .. tostring(err))
end)"#,
    );
    assert_eq!(w.run("go"), ["after spawn, spawned, awaited 5 nil"]);
}

#[test]
fn a_future_done_before_await_returns_at_once() {
    let mut w = World::new(
        r#"h7.command("a", "a", function(args, ctx) F = h7.spawn(function() return "x" end) end)
h7.command("b", "b", function(args, ctx)
  local done = F:done()
  ctx.notify(tostring(done) .. " " .. F:await())
end)"#,
    );
    assert_eq!(w.run("a"), Vec::<String>::new());
    assert_eq!(w.run("b"), ["true x"]);
}

#[test]
fn every_waiter_resumes_in_the_order_it_waited() {
    let mut w = World::new(
        r#"h7.command("start", "start", function(args, ctx) F = h7.complete({prompt = "q"}) end)
for _, name in {"w1", "w2", "w3"} do
  h7.command(name, name, function(args, ctx)
    local v = F:await()
    ctx.notify(name .. " " .. v.text)
  end)
end"#,
    );
    w.run("start");
    for name in ["w2", "w1", "w3"] {
        assert_eq!(w.run(name), Vec::<String>::new());
    }
    let ids = w.asked();
    assert_eq!(w.answer(ids[0], "hi"), ["w2 hi", "w1 hi", "w3 hi"]);
}

#[test]
fn cancel_wakes_waiters_with_cancelled_and_a_late_answer_is_dropped() {
    let mut w = World::new(
        r#"h7.command("start", "start", function(args, ctx) F = h7.complete({prompt = "q"}) end)
h7.command("wait", "wait", function(args, ctx)
  local v, err = F:await()
  ctx.notify(tostring(v) .. " " .. err.code .. " " .. tostring(F:done()))
end)
h7.command("cancel", "cancel", function(args, ctx) F:cancel(); F:cancel() end)"#,
    );
    w.run("start");
    w.run("wait");
    assert_eq!(w.run("cancel"), ["nil h7/cancelled true"]);
    let ids = w.asked();
    assert_eq!(w.answer(ids[0], "late"), Vec::<String>::new());
}

#[test]
fn on_done_runs_its_callback_as_a_task() {
    let mut w = World::new(
        r#"h7.command("start", "start", function(args, ctx)
  local f = h7.complete({prompt = "q"})
  f:on_done(function(v, err) ctx.notify("done " .. v.text) end)
end)
h7.command("late", "late", function(args, ctx)
  local f = h7.spawn(function() return 1 end)
  h7.spawn(function()
    f:await()
    f:on_done(function(v) ctx.notify("already " .. v) end)
  end)
end)"#,
    );
    assert_eq!(w.run("start"), Vec::<String>::new());
    let ids = w.asked();
    assert_eq!(w.answer(ids[0], "hi"), ["done hi"]);
    assert_eq!(w.run("late"), ["already 1"]);
}

#[test]
fn a_spawned_task_that_fails_gives_its_error_as_a_value() {
    let mut w = World::new(
        r#"h7.command("go", "go", function(args, ctx)
  local v, err = h7.spawn(function() error("boom") end):await()
  ctx.notify(tostring(v) .. " " .. err.code)
end)"#,
    );
    let out = w.run("go");
    assert_eq!(out.len(), 2, "{out:?}");
    assert!(out[0].contains("boom"), "{out:?}");
    assert_eq!(out[1], "nil h7/internal");
}

#[test]
fn waiting_where_it_cannot_throws_not_async() {
    let mut w = World::new(
        r#"local pending = h7.complete
local ok, err = pcall(function() return h7.spawn(function() end):await() end)
LOAD = tostring(ok) .. " " .. tostring(string.match(tostring(err), "(h7/[%w_]+):"))
h7.command("load", "load", function(args, ctx) ctx.notify(LOAD) end)
h7.command("sort", "sort", function(args, ctx)
  local f = h7.complete({prompt = "q"})
  local ok, err = pcall(table.sort, {2, 1}, function(a, b) f:await(); return a < b end)
  ctx.notify(tostring(ok) .. " " .. tostring(string.match(tostring(err), "(h7/[%w_]+):")))
end)
h7.command("co", "co", function(args, ctx)
  local f = h7.complete({prompt = "q"})
  local co = coroutine.create(function() return f:await() end)
  local ok, err = coroutine.resume(co)
  ctx.notify(tostring(ok) .. " " .. tostring(string.match(tostring(err), "(h7/[%w_]+):")))
end)"#,
    );
    assert_eq!(w.run("load"), ["false h7/not_async"]);
    assert_eq!(w.run("sort"), ["false h7/not_async"]);
    assert_eq!(w.run("co"), ["false h7/not_async"]);
}

#[test]
fn yielding_without_await_is_an_error() {
    let mut w = World::new(r#"h7.command("y", "y", function(args, ctx) coroutine.yield(1) end)"#);
    let out = w.run("y");
    assert_eq!(out.len(), 1, "{out:?}");
    assert!(out[0].contains("yielded outside"), "{out:?}");
}

#[test]
fn a_plugin_has_at_most_max_tasks() {
    let mut w = World::new(&format!(
        r#"h7.command("many", "many", function(args, ctx)
  local f = h7.complete({{prompt = "q"}})
  local refused = 0
  for i = 1, {} do
    local t = h7.spawn(function() f:await() end)
    if t:done() then
      local _, err = t:await()
      if err.code == "h7/too_many" then refused += 1 end
    end
  end
  ctx.notify("refused " .. refused)
end)"#,
        MAX_TASKS + 8
    ));
    // The command's own task counts: 31 spawn, 9 are refused.
    assert_eq!(w.run("many"), ["refused 9"]);
}

#[test]
fn a_reload_drops_waiting_tasks() {
    let mut w = World::new(
        r#"h7.command("ask", "ask", function(args, ctx)
  local v = h7.complete({prompt = "q"}):await()
  ctx.notify("resumed")
end)"#,
    );
    w.run("ask");
    let ids = w.asked();
    write(
        w.dir.path(),
        r#"h7.command("ask", "ask", function(args, ctx) end)"#,
    );
    assert!(w.scripts.reload_if_changed());
    let _ = notices(&mut w.scripts);
    assert!(!w.scripts.completed(ids[0], Ok("hi".into())));
    assert_eq!(notices(&mut w.scripts), Vec::<String>::new());
}

#[test]
fn a_timer_whose_last_run_still_waits_is_skipped() {
    let mut w = World::new(
        r#"local n = 0
h7.every(250, function(ctx)
  n += 1
  ctx.notify("tick " .. n)
  if n == 1 then F = h7.complete({prompt = "q"}); F:await() end
end)"#,
    );
    let mut said = Vec::new();
    let until = Instant::now() + Duration::from_millis(900);
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
        w.scripts.run_timers();
        said.extend(notices(&mut w.scripts));
    }
    assert_eq!(said, ["tick 1"]);
    let ids = w.asked();
    w.answer(ids[0], "hi");
    let until = Instant::now() + Duration::from_millis(600);
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
        w.scripts.run_timers();
        said.extend(notices(&mut w.scripts));
    }
    assert!(said.len() >= 2, "{said:?}");
    assert_eq!(said[1], "tick 2");
}

#[test]
fn a_spawned_function_returns_its_value_and_error() {
    let mut w = World::new(
        r#"h7.command("go", "go", function(args, ctx)
  local v, err = h7.spawn(function() return nil, h7.error("nope") end):await()
  ctx.notify(tostring(v) .. " " .. err.code)
end)"#,
    );
    assert_eq!(w.run("go"), ["nil p/nope"]);
}

#[test]
fn a_spawned_task_cancelled_before_it_starts_never_runs() {
    let mut w = World::new(
        r#"h7.command("go", "go", function(args, ctx)
  local f = h7.spawn(function() ctx.notify("ran") end)
  f:cancel()
  local _, err = f:await()
  ctx.notify(err.code)
end)"#,
    );
    assert_eq!(w.run("go"), ["h7/cancelled"]);
}

#[test]
fn a_task_resumed_by_plugin_code_stops() {
    let mut w = World::new(
        r#"h7.command("start", "start", function(args, ctx) F = h7.complete({prompt = "q"}) end)
h7.command("wait", "wait", function(args, ctx)
  CO = coroutine.running()
  local v = F:await()
  ctx.notify("resumed with " .. tostring(v))
end)
h7.command("poke", "poke", function(args, ctx)
  local ok, err = coroutine.resume(CO, "early")
  ctx.notify(tostring(ok) .. " " .. tostring(string.match(tostring(err), "(h7/[%w_]+):")))
end)"#,
    );
    w.run("start");
    w.run("wait");
    assert_eq!(w.run("poke"), ["false h7/not_async"]);
    let ids = w.asked();
    assert_eq!(w.answer(ids[0], "hi"), Vec::<String>::new());
}

#[test]
fn spawning_forever_never_holds_up_the_host() {
    let mut w = World::new(
        r#"local function again() h7.spawn(again) end
h7.spawn(again)
h7.command("still", "still", function(args, ctx) ctx.notify("here") end)"#,
    );
    assert_eq!(w.run("still"), ["here"]);
    assert!(w.scripts.next_timer().is_some());
}

#[test]
fn turning_a_plugin_off_ends_its_futures() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("a.luau"),
        r#"--! permissions: model
local F
h7.command("make", "make", function(args, ctx) F = h7.complete({prompt = "q"}) end)
h7.command("boom", "boom", function(args, ctx) error("boom") end)
return {get = function() return F end}"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("b.luau"),
        r#"local a = h7.require("a")
h7.command("wait", "wait", function(args, ctx)
  local v, err = a.get():await()
  ctx.notify("b got " .. err.code)
end)"#,
    )
    .unwrap();
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![dir.path().into()],
        model: Some(ModelAccess {
            allowed: Arc::new(|_: &PluginId| true),
            allow: Arc::new(|_: &PluginId| {}),
            start: Arc::new(|_, _, _| {}),
        }),
        ..Setup::default()
    });
    assert_eq!(notices(&mut scripts), Vec::<String>::new());
    assert!(scripts.run_command("make", "", None));
    assert!(scripts.run_command("wait", "", None));
    assert_eq!(notices(&mut scripts), Vec::<String>::new());
    for _ in 0..5 {
        scripts.run_command("boom", "", None);
    }
    let said = notices(&mut scripts);
    assert!(said.iter().any(|s| s == "b got h7/cancelled"), "{said:?}");
}

/// Random answers and cancels across many waiting commands: every
/// command resumes exactly once.
#[test]
fn every_waiting_task_resumes_exactly_once() {
    let mut code = String::from(
        r#"F = {}
h7.command("make", "make", function(args, ctx) table.insert(F, h7.complete({prompt = "q"})) end)
h7.command("cancel", "cancel", function(args, ctx) F[tonumber(args)]:cancel() end)
"#,
    );
    // At most 4 model calls are under way at once.
    let (futures, commands) = (4, 24);
    for i in 0..commands {
        code.push_str(&format!(
            "h7.command(\"w{i}\", \"w\", function(args, ctx) F[{}]:await(); ctx.notify(\"r{i}\") end)\n",
            i % futures + 1
        ));
    }
    let mut w = World::new(&code);
    for _ in 0..futures {
        w.run("make");
    }
    let mut said = Vec::new();
    for i in 0..commands {
        said.extend(w.run(&format!("w{i}")));
    }
    let ids = w.asked();
    assert_eq!(ids.len(), futures);
    // A small LCG: the same "random" order on every run.
    let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
    let mut order: Vec<usize> = (0..futures).collect();
    for i in (1..order.len()).rev() {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        order.swap(i, (seed >> 33) as usize % (i + 1));
    }
    for (n, k) in order.into_iter().enumerate() {
        if n % 2 == 0 {
            assert!(w.scripts.run_command("cancel", &(k + 1).to_string(), None));
            said.extend(notices(&mut w.scripts));
        } else {
            said.extend(w.answer(ids[k], "hi"));
        }
        // An answer after a cancel, or twice, changes nothing.
        said.extend(w.answer(ids[k], "again"));
    }
    said.sort();
    let mut expected: Vec<String> = (0..commands).map(|i| format!("r{i}")).collect();
    expected.sort();
    assert_eq!(said, expected);
}
