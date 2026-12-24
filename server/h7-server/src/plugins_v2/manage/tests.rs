#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::sync::atomic::Ordering;
use std::time::SystemTime;

use serde_json::json;

use super::*;
use crate::mcp::shim::{CallError, ToolHost};
use crate::plugins_v2::Runtime;
use crate::services::tools::ThreadTools;

/// A plugin `name` in `home`: `services` under `[services]`, then
/// `extra`, with `init` as its `src/init.luau`.
fn plugin(home: &Path, name: &str, services: &str, extra: &str, init: &str) {
    let dir = home.join("scripts").join(name);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("plugin.toml"),
        format!(
            "schema = 3\nname = \"{name}\"\nversion = \"0.5.0\"\ndescription = \"d\"\n\
             [services]\ninput = \"^2.0\"\n{services}\n{extra}"
        ),
    )
    .unwrap();
    fs::write(dir.join("src/init.luau"), init).unwrap();
}

/// The consent record agrees to `items` for each plugin named.
fn consent(home: &Path, plugins: &[(&str, &[&str])]) {
    let mut text = String::new();
    for (name, items) in plugins {
        let items: Vec<String> = items.iter().map(|i| format!("{i:?}")).collect();
        text.push_str(&format!(
            "[plugins.{name}]\nversion = \"0.5.0\"\nitems = [{}]\n\n",
            items.join(", ")
        ));
    }
    fs::write(home.join("consent.toml"), text).unwrap();
}

/// Sets every file of `name`'s folder a minute later than now, so its
/// stamps differ whatever the file system's clock grain.
fn touch(home: &Path, name: &str) {
    let later = SystemTime::now() + Duration::from_secs(60);
    for file in ["plugin.toml", "src/init.luau"] {
        let path = home.join("scripts").join(name).join(file);
        let f = fs::File::options().write(true).open(path).unwrap();
        f.set_modified(later).unwrap();
    }
}

/// Runs `work` on its own thread while this one pumps the runtime, as
/// the runtime's thread does in a server: what `work` returned.
fn pumping<T: Send>(runtime: &Runtime, work: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        let job = scope.spawn(work);
        let mut pumped = BTreeMap::new();
        let since = Instant::now();
        while !job.is_finished() {
            assert!(since.elapsed() < Duration::from_secs(20), "no answer");
            runtime.inner.pump(&mut pumped);
            std::thread::sleep(Duration::from_millis(5));
        }
        job.join().unwrap()
    })
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let since = Instant::now();
    while !done() {
        assert!(since.elapsed() < Duration::from_secs(20), "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

const ECHO: &str = r#"
local Tools = h7:GetService("Tools")
Tools:Register({ Name = "echo", Handler = function(input, cx)
    return { Text = "hi " .. tostring(input.who) .. " in " .. cx.Session.Id }
end })
Tools:Register({ Name = "nap", Handler = function(input, cx)
    h7:GetService("Tasks"):Sleep(20):Await()
    return { Json = { n = input.n } }
end })
"#;

#[test]
fn a_plugins_tools_are_listed_loaded_by_their_trigger_and_called_in_its_vm() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    plugin(
        home,
        "echoer",
        "tools = \"^2.0\"\ntasks = \"^2.0\"",
        "[load]\non = [\"tool:echo\", \"tool:nap\"]\n\
         [tools.echo]\ndescription = \"Echo\"\n[tools.nap]\ndescription = \"Nap\"\n",
        ECHO,
    );
    // Without consent for Tools, a plugin's tools are not declared.
    plugin(
        home,
        "unasked",
        "tools = \"^2.0\"",
        "[load]\non = [\"tool:x\"]\n[tools.x]\ndescription = \"X\"\n",
        "",
    );
    consent(
        home,
        &[(
            "echoer",
            &["tools", "tools(tools=echo)", "tools(tools=nap)"],
        )],
    );
    let runtime = Runtime::start(Weak::new(), home);
    let host = ThreadTools::new(
        Arc::clone(&runtime.inner.extra.tools),
        VmTools(Arc::downgrade(&runtime.inner)),
        "t1",
        Box::new(|_| true),
    );
    let names: Vec<String> = host.list().unwrap().into_iter().map(|t| t.name).collect();
    assert_eq!(names, ["echoer_echo", "echoer_nap"]);
    assert!(runtime.inner.state().plugins["echoer"].vm.is_none());
    // The first call loads the plugin by its tool: trigger.
    let first = pumping(&runtime, || host.call("echoer_echo", json!({"who": "bo"})));
    assert_eq!(first, Ok(CallOutput::Text("hi bo in t1".into())));
    assert!(runtime.inner.state().plugins["echoer"].vm.is_some());
    // Calls at once, each awaiting in the VM, all answer.
    let answers = pumping(&runtime, || {
        std::thread::scope(|scope| {
            let calls: Vec<_> = (0..8)
                .map(|n| {
                    let host = &host;
                    scope.spawn(move || host.call("echoer_nap", json!({"n": n})))
                })
                .collect();
            calls
                .into_iter()
                .map(|c| c.join().unwrap())
                .collect::<Vec<_>>()
        })
    });
    for (n, answer) in answers.into_iter().enumerate() {
        assert_eq!(answer, Ok(CallOutput::Text(format!("{{\"n\":{n}}}"))));
    }
    assert_eq!(
        host.call("unasked_x", json!({})),
        Err(CallError::UnknownTool)
    );
}

const SPIN: &str = r#"
local Input = h7:GetService("Input")
Input:Command({ Name = "spin", Run = function() while true do end end })
"#;

const FIXED: &str = r#"
local Input = h7:GetService("Input")
Input:Command({ Name = "spin", Run = function() end })
"#;

/// Runs `/spin` until the plugin is off for timeouts.
fn turn_off(runtime: &Runtime) {
    for _ in 0..5 {
        runtime.run_command("spin", "", 1);
        if runtime.inner.state().plugins["spinner"].book.is_off() {
            return;
        }
    }
    panic!("the plugin never turned off");
}

#[test]
fn a_plugin_off_for_faults_is_on_again_once_its_files_change() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let lazy = "[load]\non = [\"command:spin\"]\n[commands.spin]\ndescription = \"s\"\n";
    plugin(home, "spinner", "", lazy, SPIN);
    let runtime = Runtime::start(Weak::new(), home);
    turn_off(&runtime);
    let off = Some(Ran::Failed("spinner is turned off".to_string()));
    // Off stays off while its files are as they were.
    assert_eq!(runtime.run_command("spin", "", 1), off);
    // Its file fixed: the next command loads it again and runs.
    fs::write(home.join("scripts/spinner/src/init.luau"), FIXED).unwrap();
    touch(home, "spinner");
    for _ in 0..5 {
        assert_eq!(runtime.run_command("spin", "", 1), Some(Ran::Done));
    }
    let state = runtime.inner.state();
    assert!(!state.plugins["spinner"].book.is_off());
    assert_eq!(state.plugins["spinner"].book.totals(), (0, 0));
}

#[test]
fn an_eager_plugin_off_for_faults_comes_back_without_a_call() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let eager = "[load]\neager = true\n[commands.spin]\ndescription = \"s\"\n";
    plugin(home, "spinner", "", eager, SPIN);
    let runtime = Runtime::start(Weak::new(), home);
    // The eager load runs once the hub is whole; load it here.
    runtime.inner.load("spinner");
    turn_off(&runtime);
    runtime.inner.revive_all();
    assert!(runtime.inner.state().plugins["spinner"].vm.is_none());
    fs::write(home.join("scripts/spinner/src/init.luau"), FIXED).unwrap();
    touch(home, "spinner");
    // What the pump runs every few ticks.
    runtime.inner.revive_all();
    let state = runtime.inner.state();
    assert!(state.plugins["spinner"].vm.is_some(), "it loaded again");
    drop(state);
    assert_eq!(runtime.run_command("spin", "", 1), Some(Ran::Done));
}

const BOSS: &str = r#"
local Input = h7:GetService("Input")
local Plugins = h7:GetService("Plugins")
local pending = {}
Input:Command({ Name = "reload", Run = function(inv)
    -- A Tasks Future: Then, as a key's Run cannot wait.
    pending.reload = Plugins:Reload(inv.Args)
    pending.reload:Then(function(ok, err)
        pending.ok, pending.err = ok, err
    end)
end })
Input:Command({ Name = "reloaded", Run = function()
    assert(pending.reload:State() == "done", pending.reload:State())
    assert(pending.ok == true, tostring(pending.err))
end })
Input:Command({ Name = "off", Run = function(inv) Plugins:Enable(inv.Args, false) end })
Input:Command({ Name = "on", Run = function(inv) Plugins:Enable(inv.Args, true) end })
Input:Command({ Name = "costs", Run = function()
    local costs = Plugins:Costs():Get()
    assert(costs.other.MemoryLimit > 0 and costs.other.Errors == 0)
    Plugins:Health("other"):Then(function(checks, err)
        pending.checks, pending.err = checks, err
    end)
end })
-- The profiler's fields (M3.8), of boss itself once its profile is in.
Input:Command({ Name = "profiled", Run = function()
    local me = Plugins:Costs():Get().boss
    assert(me.Trigger == "start (eager)", tostring(me.Trigger))
    assert(me.Calls >= 1 and me.TotalMs >= 0 and me.P95Ms ~= nil, tostring(me.Calls))
    assert(type(me.RecomputesPerSec) == "number" and type(me.LoadMs) == "number")
    local entry
    for _, e in me.Entries do
        if e.Kind == "command" then
            entry = e
        end
    end
    assert(entry ~= nil and entry.Count >= 1 and entry.TotalMs >= entry.MaxMs, "no command entry")
    -- A plugin that ran no entry yet has no p95.
    local other = Plugins:Costs():Get().other
    assert(other.Calls == 0 and other.P95Ms == nil and other.TotalMs == 0)
end })
Input:Command({ Name = "healthy", Run = function()
    assert(type(pending.checks) == "table", tostring(pending.err))
end })
-- Plugins.All: name, state and tier of each, as "name state tier".
Input:Command({ Name = "all", Run = function(inv)
    local seen = {}
    for _, p in Plugins.All:Get() do
        table.insert(seen, p.Name .. " " .. p.State .. " " .. p.Tier .. " " .. p.Version)
    end
    local want = table.concat(seen, ", ")
    assert(want == inv.Args, want)
end })
Input:Command({ Name = "self", Run = function() Plugins:Enable("boss", false) end })
"#;

fn boss(home: &Path) {
    let commands: String = [
        "reload", "reloaded", "off", "on", "costs", "profiled", "healthy", "all", "self",
    ]
    .iter()
    .map(|c| format!("[commands.{c}]\ndescription = \"{c}\"\n"))
    .collect();
    plugin(
        home,
        "boss",
        "plugins = { version = \"^2.0\", scopes = [\"manage\"] }",
        &format!("[load]\neager = true\n{commands}"),
        BOSS,
    );
    plugin(home, "other", "", "[load]\neager = true\n", "");
    // A v1 plugin: Plugins.All lists it as needs-migrate.
    let oldie = home.join("scripts").join("oldie");
    fs::create_dir_all(&oldie).unwrap();
    fs::write(
        oldie.join("plugin.toml"),
        "name = \"oldie\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(oldie.join("init.luau"), "return {}\n").unwrap();
    consent(home, &[("boss", &["plugins", "plugins:manage"])]);
}

#[test]
fn the_manage_scope_reloads_turns_off_and_reads_a_plugin() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    boss(home);
    let runtime = Runtime::start(Weak::new(), home);
    runtime.inner.extra.any_tier.store(true, Ordering::Relaxed);
    runtime.inner.load("boss");
    runtime.inner.load("other");
    let vm = || {
        runtime
            .inner
            .state()
            .plugins
            .get("other")
            .and_then(|p| p.vm.clone())
    };
    let first = vm().unwrap();
    // Reload: a new VM, and its Future is done and true.
    assert_eq!(runtime.run_command("reload", "other", 1), Some(Ran::Done));
    wait_until("reloaded", || vm().is_some_and(|now| !now.same(&first)));
    // The pump settles the Future once the reload ended.
    let mut pumped = BTreeMap::new();
    wait_until("the Future is done", || {
        runtime.inner.pump(&mut pumped);
        runtime.run_command("reloaded", "", 1) == Some(Ran::Done)
    });
    // Plugins.All lists both, loaded (any_tier: they are unverified here).
    let all = "boss loaded unverified 0.5.0, oldie needs-migrate unverified 0.1.0, other loaded unverified 0.5.0";
    wait_until(all, || {
        runtime.inner.pump(&mut pumped);
        runtime.run_command("all", all, 1) == Some(Ran::Done)
    });
    // Enable(false) writes plugins.disabled and unloads it.
    assert_eq!(runtime.run_command("off", "other", 1), Some(Ran::Done));
    let config = fs::read_to_string(home.join("config.toml")).unwrap();
    assert!(config.contains("other"), "{config}");
    wait_until("unloaded", || {
        !runtime.inner.state().plugins.contains_key("other")
    });
    assert_eq!(
        runtime.inner.plugin_state("other"),
        Some((PluginState::Disabled, None))
    );
    // A folder the runtime does not run is still listed, with its state.
    let all = "boss loaded unverified 0.5.0, oldie needs-migrate unverified 0.1.0, other disabled unverified 0.5.0";
    wait_until(all, || {
        runtime.inner.pump(&mut pumped);
        runtime.run_command("all", all, 1) == Some(Ran::Done)
    });
    // Enable(true) loads it again.
    assert_eq!(runtime.run_command("on", "other", 1), Some(Ran::Done));
    wait_until("loaded again", || vm().is_some());
    assert_eq!(runtime.run_command("costs", "", 1), Some(Ran::Done));
    // Costs was read: the server's loop asks the VMs for their profiles
    // (it does not run here, so the test asks).
    let mut profiles = BTreeMap::new();
    wait_until("the profiles are in", || {
        runtime.inner.extra.profile(&runtime.inner, &mut profiles);
        runtime.inner.pump(&mut pumped);
        runtime.run_command("profiled", "", 1) == Some(Ran::Done)
    });
    wait_until("the checks are in", || {
        runtime.inner.pump(&mut pumped);
        runtime.run_command("healthy", "", 1) == Some(Ran::Done)
    });
    // A plugin cannot turn itself off.
    assert_eq!(
        runtime.run_command("self", "", 1),
        Some(Ran::Failed("boss hit an error".to_string()))
    );
}

#[test]
fn only_official_plugins_may_manage() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    boss(home);
    let runtime = Runtime::start(Weak::new(), home);
    runtime.inner.load("boss");
    runtime.inner.load("other");
    assert_eq!(
        runtime.run_command("reload", "other", 1),
        Some(Ran::Failed("boss hit an error".to_string()))
    );
    // Nothing made the manage host, so nothing read the index.
    assert!(runtime.inner.extra.manage.get().is_none());
    assert!(runtime.inner.state().plugins["other"].vm.is_some());
}

/// The Registry and Detail scenario both the host and the H7Test mock
/// answer the same way (h7-lua tests/harness.rs runs it on the mock).
/// Read when the test runs: h7-server embeds no plugin code by hand
/// (scripts/registry.py).
fn detail_conformance() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../h7-lua/tests/conformance/plugins_detail.luau");
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn h7_plugin_index_names_a_url_or_a_folder() {
    assert_eq!(index_at(None).describe(), crate::pkg::engine::INDEX_URL);
    assert_eq!(
        index_at(Some(" ")).describe(),
        crate::pkg::engine::INDEX_URL
    );
    assert_eq!(
        index_at(Some("https://mirror.dev/h7")).describe(),
        "https://mirror.dev/h7/"
    );
    let folder = index_at(Some("/srv/index"));
    assert_eq!(
        folder.describe(),
        Path::new("/srv/index").display().to_string()
    );
}

#[test]
fn registry_and_detail_answer_as_the_mock_does() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    plugin(
        home,
        "boss",
        "plugins = { version = \"^2.0\", scopes = [\"manage\"] }\nlog = \"^2.0\"",
        "[load]\neager = true\n",
        &detail_conformance(),
    );
    plugin(home, "other", "", "", "");
    let other = home.join("scripts").join("other");
    fs::write(other.join("README.md"), "# other").unwrap();
    fs::create_dir_all(other.join("assets")).unwrap();
    fs::write(other.join("assets").join("shot.txt"), "M a.rs").unwrap();
    fs::write(other.join("assets").join("shot.png"), "not text").unwrap();
    consent(home, &[("boss", &["plugins", "plugins:manage"])]);
    let runtime = Runtime::start(Weak::new(), home);
    runtime.inner.extra.any_tier.store(true, Ordering::Relaxed);
    runtime.inner.load("boss");
    let mut pumped = BTreeMap::new();
    let since = Instant::now();
    let verdict = loop {
        runtime.inner.pump(&mut pumped);
        let lines = runtime.inner.plugin_log("boss", 50);
        if let Some(line) = lines.iter().find(|l| l.contains("conformance")) {
            break line.clone();
        }
        assert!(
            since.elapsed() < Duration::from_secs(20),
            "no verdict: {lines:?}, boss is {:?}, failure {:?}",
            runtime.inner.plugin_state("boss"),
            runtime
                .inner
                .state()
                .lazy
                .failure("boss")
                .map(str::to_string)
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(verdict, "info conformance ok");
}
