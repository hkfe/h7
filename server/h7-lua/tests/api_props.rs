//! Exercise the live plugin API in a fresh sandbox for each case.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "support/isolation.rs"]
mod support;

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use h7_core::Open;
use h7_lua::{
    About, AgentsAccess, Budgets, RunAccess, Scripts, SessionInfo, SessionsAccess, Setup,
};
use h7_manifest::services;
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use support::{Recorder, World, notices};

const PEER: &str = r#"
return {
  session = h7.session("s2"),
  private = function() return shared == nil and h7.shared == nil end,
}
"#;

// Skip session:send. It can start a process and block writing to it.
// complete, run, agents.start, presence, fork and new_thread have in-memory
// stand-ins.
// after and every just register timers. We never run the timers.
const PROBE: &str = r#"
local peer = h7.require("peer")
local function noop() end
local subscription = h7.on("unused", noop)
local timer = h7.after(0, noop)
local calls = {}

h7.on("user", function(_, ctx)
  shared = true
  h7.shared = true
  assert(peer.private())
  assert(table.isfrozen(peer) and table.isfrozen(table) and table.isfrozen(string))
  ctx.notify("private globals and frozen tables")
end)

h7.command("discover", "", function(source, ctx)
  local function walk(prefix, t, receiver)
    for name, value in t do
      local path = prefix .. "." .. name
      if type(value) == "table" then
        walk(path, value)
      elseif type(value) == "function" and path ~= "session.send" then
        calls[path] = {fn = value, receiver = receiver}
        ctx.notify(path)
      end
    end
  end
  walk("h7", h7)
  walk("ctx", ctx)
  local chat = assert(h7.chat("fixture"))
  walk("chat", chat, chat)

  -- mlua hides the userdata metatables. The editor types omit some methods.
  -- Use registration names as hints and look each up on the public handles.
  local handles = {session = ctx.session, subscription = subscription, timer = timer}
  local methods = {}
  for prefix in handles do methods[prefix] = {} end
  for key in string.gmatch(source, '%.add_method%(%s*"([%w_]+)"') do
    local found = false
    for prefix, handle in handles do
      local ok, method = pcall(function() return handle[key] end)
      if ok and type(method) == "function" then
        methods[prefix][key] = method
        found = true
      end
    end
    assert(found, key)
  end
  for prefix, handle in handles do
    assert(next(methods[prefix]), prefix)
    walk(prefix, methods[prefix], handle)
  end
  ctx.notify("ready")
end)

local values = {
  yes = true, no = false, nan = 0/0, inf = math.huge, neginf = -math.huge,
  huge = 2^100, negative = -(2^100), one = 1,
  empty = "", nul = "a\0b\0", text = "s2", callback = noop,
  timer = timer, subscription = subscription, other = assert(h7.session("s2")),
  foreign = assert(peer.session), null = h7.null,
}
local function argument(tag)
  if tag == "nil" then return nil end
  if tag == "deep" then
    local t = {}
    for _ = 1, 64 do t = {t} end
    return t
  end
  if tag == "cycle" then
    local t = {}
    t[1] = t
    return t
  end
  if tag == "spec" then return {cmd = "fake-claude", prompt = "hello"} end
  -- Punctuation avoids a megabyte-long word in the scrubber's patterns.
  if tag == "big" then return string.rep("!", 1024 * 1024) end
  assert(values[tag] ~= nil, tag)
  return values[tag]
end

-- Luau's clock is monotonic. Unpack arguments before starting it.
local function timed(fn, ...)
  local start = os.clock()
  local ok, result = pcall(fn, ...)
  return ok, result, os.clock() - start
end

h7.command("invoke", "", function(line, ctx)
  local parts = string.split(line, " ")
  local call = assert(calls[parts[1]], parts[1])
  local args = {}
  local n = 0
  if call.receiver ~= nil then
    n = 1
    args[1] = call.receiver
  end
  for i = 2, #parts do
    n += 1
    args[n] = argument(parts[i])
  end
  local ok, result, elapsed = timed(call.fn, table.unpack(args, 1, n))
  if not ok then
    assert(result ~= nil)
    -- Pass the raw error back as an mlua Value outside pcall. A wrapped
    -- Rust panic resumes here. Just printing it in Lua would hide it.
    ctx.status(result)
  end
  ctx.notify((ok and "ok " or "error ") .. tostring(elapsed))
end)
"#;

struct Probe {
    world: World,
    scripts: Scripts,
    recorder: Arc<Recorder>,
    paths: Vec<String>,
    budget: Duration,
}

impl Probe {
    fn new() -> Self {
        // Every service a `--!` header can declare, as the registry lists
        // them; notify and history have no separate access hook in Setup.
        // `network` needs a schema-2 `hosts` list, so h7.http is tested
        // with a plugin.toml elsewhere.
        let keys: Vec<&str> = (services::SERVICES.iter())
            .filter(|s| s.form != services::Form::Hosts)
            .map(|s| s.key)
            .collect();
        let grants: Vec<&str> = (keys.iter())
            .map(|&p| if p == "run" { "run:fake-claude" } else { p })
            .collect();
        let world = World::with_config(&format!(
            "claude = 'fake-claude'\n[plugins.allowed]\nprobe = {grants:?}\n"
        ));
        world.script(
            "probe.luau",
            &format!(
                "--! permissions: {}\n--! run: fake-claude\n{PROBE}",
                keys.join(", ")
            ),
        );
        support::add_globals_probe(&world);
        support::add_event_handlers(&world);
        support::add_leaked_handle(&world);

        // Pin and rename update the host's existing chats.json.
        world.core.rename_chat("fixture", "A chat").unwrap();
        let other = world
            .core
            .open(Open::New(world.session.status().cwd))
            .unwrap();
        world.sessions.lock().unwrap().push(SessionInfo {
            session_id: "s2".into(),
            ..SessionInfo::default()
        });
        let sessions = [("s1", world.session.clone()), ("s2", other)];
        let by_id = sessions.clone();
        let window = world.session.clone();
        let recorder = Recorder::new(&["probe", "v"]);
        let setup = Setup {
            bundled: vec![("peer.luau", PEER)],
            about: Some(About {
                home: world.home.clone(),
                ..About::default()
            }),
            session_by_id: Some(Arc::new(move |id| {
                by_id
                    .iter()
                    .find(|(key, _)| *key == id)
                    .map(|(_, s)| s.clone())
            })),
            id_of: Some(Arc::new(move |s| {
                sessions
                    .iter()
                    .find(|(_, other)| s.same(other))
                    .map(|(key, _)| key.to_string())
            })),
            window: Some(Arc::new(move |id| (id == 1).then(|| Some(window.clone())))),
            drive: Some(SessionsAccess {
                allowed: Arc::new(|id| id.name == "probe"),
                allow: Arc::new(|_| {}),
            }),
            fork: Some(Arc::new(|_, _, _| Ok("s2".into()))),
            new_thread: Some(Arc::new(|_, _, _| Ok("s2".into()))),
            agents: Some(AgentsAccess {
                allowed: Arc::new(|id| id.name == "probe"),
                allow: Arc::new(|_| {}),
                start: Arc::new(|_, _, _| Ok("s2".into())),
            }),
            run: Some(RunAccess {
                allowed: Arc::new(|id, _| id.name == "probe"),
                allow: Arc::new(|_, _| {}),
                start: Arc::new(|_, _, _| {}),
            }),
            // Give the 1 MiB case the same time as the standalone scrubber.
            budgets: Budgets::scaled(2_000),
            ..world.setup(&recorder)
        };
        let budget = setup.budgets.call;
        let mut scripts = Scripts::load_with(setup);
        assert_eq!(notices(&mut scripts), Vec::<String>::new());
        assert!(scripts.run_command(
            "discover",
            include_str!("../src/api.rs"),
            Some(&world.session)
        ));
        let mut paths = notices(&mut scripts);
        assert_eq!(paths.pop().as_deref(), Some("ready"));
        paths.sort();
        for prefix in ["h7.", "ctx.", "session."] {
            assert!(
                paths.iter().any(|path| path.starts_with(prefix)),
                "{paths:?}"
            );
        }
        Self {
            world,
            scripts,
            recorder,
            paths,
            budget,
        }
    }

    /// Whether the call returned (else it raised a Lua error), and its
    /// time inside Lua. A call the budget stopped counts as an error that
    /// took the whole budget.
    fn call(&mut self, path: &str, args: &[&str]) -> (bool, Duration) {
        match self.try_call(path, args) {
            Outcome::Done(ok, elapsed) => (ok, elapsed),
            Outcome::Stopped => (false, self.budget),
        }
    }

    fn try_call(&mut self, path: &str, args: &[&str]) -> Outcome {
        let mut line = path.to_owned();
        for tag in args {
            line.push(' ');
            line.push_str(tag);
        }
        assert!(
            self.scripts
                .run_command("invoke", &line, Some(&self.world.session))
        );
        // A command can exist and still fault. Only a completed pcall
        // reports back; the budget says it stopped the command.
        let mut shown = notices(&mut self.scripts);
        let last = shown
            .pop()
            .unwrap_or_else(|| panic!("no result and no budget notice for {line}"));
        if last.contains("took longer than") {
            return Outcome::Stopped;
        }
        let (ok, seconds) = match last.split_once(' ') {
            Some(("ok", seconds)) => (true, seconds),
            Some(("error", seconds)) => (false, seconds),
            _ => panic!("{line}: {last}"),
        };
        Outcome::Done(ok, Duration::from_secs_f64(seconds.parse().unwrap()))
    }
}

/// How one call ended.
enum Outcome {
    /// It returned (`true`) or raised a Lua error, in this time inside Lua.
    Done(bool, Duration),
    /// The budget stopped the command (a 1 MiB scrub, say).
    Stopped,
}

fn arguments() -> impl Strategy<Value = Vec<&'static str>> {
    const TAGS: &[&str] = &[
        "nil",
        "yes",
        "no",
        "nan",
        "inf",
        "neginf",
        "huge",
        "negative",
        "one",
        "empty",
        "nul",
        "text",
        "big",
        "deep",
        "cycle",
        "callback",
        "timer",
        "subscription",
        "other",
        "foreign",
        "null",
        "spec",
    ];
    // Also reach the callbacks past the argument checks.
    prop_oneof![
        8 => prop::collection::vec(prop::sample::select(TAGS), 0..=4),
        1 => prop::sample::select(vec!["spec", "one", "other", "foreign", "text"])
            .prop_map(|first| vec![first, "callback"]),
    ]
}

type Call = (String, Vec<&'static str>);

fn any_call() -> impl Strategy<Value = Call> {
    (prop::sample::select(Probe::new().paths), arguments())
}

// Sampling alone could miss a function, even with 64 cases.
fn every_path() -> impl Strategy<Value = Vec<Call>> {
    Probe::new()
        .paths
        .into_iter()
        .map(|path| (Just(path), arguments()))
        .collect::<Vec<_>>()
}

fn files(world: &World) -> BTreeSet<PathBuf> {
    // No store API yet. Reserve only the probe's own data directory.
    let data = world.home.join("data/probe");
    let work = world.session.status().cwd;
    let mut pending = vec![world.home.parent().unwrap().to_path_buf()];
    let mut files = BTreeSet::new();
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                if path != work && path != data {
                    pending.push(path);
                }
            } else {
                files.insert(path);
            }
        }
    }
    files
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        rng_seed: RngSeed::Fixed(7),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn arbitrary_calls_return_or_raise_a_lua_error_without_panicking(
        (path, args) in any_call(),
    ) {
        let mut probe = Probe::new();
        probe.call(&path, &args);
        // h7.array accepts a missing argument, nil or a mutable table.
        let accepted = matches!(
            args.first().copied(),
            None | Some("nil" | "deep" | "cycle" | "spec")
        );
        prop_assert_eq!(probe.call("h7.array", &args).0, accepted);
    }


    #[test]
    fn isolation_survives_a_sequence_of_calls(calls in prop::collection::vec(any_call(), 1..=8)) {
        let mut probe = Probe::new();
        for (path, args) in calls {
            probe.call(&path, &args);
        }
        let before = probe.recorder.calls();
        prop_assert!(before.iter().all(|(id, _)| id.name == "probe"));
        support::assert_sandboxed(&mut probe.scripts);
        probe.world.event(&mut probe.scripts, "user");
        let shown = notices(&mut probe.scripts);
        support::assert_frozen_event(&shown);
        support::assert_handle_rejected(&shown);
        prop_assert!(
            shown.iter().any(|s| s == "private globals and frozen tables"),
            "{:?}", shown
        );
        prop_assert_eq!(probe.recorder.calls(), before);
        prop_assert_ne!(probe.world.session.status().mode, "bypassPermissions");
    }

    #[test]
    fn calls_create_no_files_outside_plugin_data_or_work(
        calls in prop::collection::vec(any_call(), 1..=8),
    ) {
        let mut probe = Probe::new();
        let before = files(&probe.world);
        for (path, args) in calls {
            probe.call(&path, &args);
            prop_assert_eq!(&files(&probe.world), &before, "{} {:?}", path, args);
        }
    }
}

proptest! {
    // Every function each case, a 1 MiB argument among them: few cases,
    // and few shrinks (each replays every function).
    #![proptest_config(ProptestConfig {
        cases: 8,
        max_shrink_iters: 4,
        rng_seed: RngSeed::Fixed(7),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn every_non_blocking_call_returns_within_its_budget(calls in every_path()) {
        let mut probe = Probe::new();
        // The budget counts CPU time, and a call it did not stop used
        // less than that; a loaded machine stretches it on the wall
        // clock, hence the margin. A call that blocks is still past it.
        let limit = probe.budget + Duration::from_millis(1_000);
        for (path, args) in calls {
            let begun = Instant::now();
            match probe.try_call(&path, &args) {
                // Timed inside Lua, around the call alone.
                Outcome::Done(_, elapsed) => {
                    prop_assert!(elapsed <= limit, "{} {:?} took {:?}", path, args, elapsed);
                }
                // The budget stopped it: that is the budget holding. It
                // counts CPU time, which a loaded machine stretches on the
                // wall clock, so the bound is its wall ceiling (ten
                // budgets), plus a margin for the machine around the call.
                Outcome::Stopped => {
                    let taken = begun.elapsed();
                    prop_assert!(
                        taken <= probe.budget * 10 + Duration::from_millis(1_000),
                        "{} {:?} was stopped only after {:?}", path, args, taken
                    );
                }
            }
        }
    }
}
