#![allow(clippy::unwrap_used)]

use std::sync::Mutex;

use super::*;
use crate::services::FakeClock;
use crate::services::api::{BAD_ARGUMENT, SCOPE_DENIED};
use crate::services::history::NOT_FOUND;
use crate::services::sessions::UNAVAILABLE;
use crate::services::tasks::{TOO_MANY, TasksService};

/// Exports in one VM: what each plugin exported, handed back as is.
#[derive(Default)]
struct SameVm {
    calls: Mutex<Vec<String>>,
}

impl ExportsPort for SameVm {
    fn export(&self, lua: &Lua, plugin: &str, api: Table) -> mlua::Result<()> {
        self.calls.lock().unwrap().push(format!("export {plugin}"));
        lua.globals().set(format!("exported_{plugin}"), api)
    }

    fn get(&self, lua: &Lua, plugin: &str, name: &str) -> mlua::Result<Value> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("get {name} for {plugin}"));
        lua.globals().get(format!("exported_{name}"))
    }
}

/// A server with two plugins. Health and registry reads wait until the
/// test answers them.
#[derive(Default)]
struct Fake {
    log: Vec<String>,
    asked: Mutex<Vec<String>>,
    health: Mutex<Vec<Done<Vec<HealthCheck>>>>,
    registry: Mutex<Vec<Done<Vec<RegistryEntry>>>>,
}

fn info(name: &str, state: &str) -> PluginInfo {
    PluginInfo {
        name: name.into(),
        version: "1.2.0".into(),
        description: format!("about {name}"),
        tier: "official".into(),
        state: state.into(),
        why: (state == "failed").then(|| "it broke".into()),
        dev: false,
        services: BTreeMap::from([("sessions".into(), "^2.0".into())]),
        load_ms: Some(3.5),
    }
}

impl PluginsPort for Fake {
    fn all(&self) -> Vec<PluginInfo> {
        vec![info("git", "loaded"), info("usage", "failed")]
    }

    fn costs(&self) -> BTreeMap<String, PluginCost> {
        let cost = PluginCost {
            load_ms: Some(3.5),
            memory_bytes: 2048,
            memory_limit: 1 << 20,
            entries: vec![EntryCost {
                kind: "event".into(),
                name: "TurnEnded".into(),
                count: 4,
                p95_ms: Some(1.5),
                max_ms: 2.0,
            }],
            errors: 1,
            overruns: 0,
        };
        BTreeMap::from([("git".into(), cost)])
    }

    fn log(&self, name: &str, n: usize) -> Option<Vec<String>> {
        self.asked.lock().unwrap().push(format!("log {name} {n}"));
        (name == "git").then(|| {
            let skip = self.log.len().saturating_sub(n);
            self.log[skip..].to_vec()
        })
    }

    fn health(&self, name: &str, done: Done<Vec<HealthCheck>>) {
        self.asked.lock().unwrap().push(format!("health {name}"));
        self.health.lock().unwrap().push(done);
    }

    fn registry(&self, done: Done<Vec<RegistryEntry>>) {
        self.asked.lock().unwrap().push("registry".into());
        self.registry.lock().unwrap().push(done);
    }
}

struct Kit {
    svc: PluginsService,
    port: Arc<Fake>,
    exports: Arc<SameVm>,
    tasks: TasksService,
    lua: Lua,
    grant: Grant,
    woken: Arc<Mutex<Vec<String>>>,
}

fn kit(scopes: &[&str]) -> Kit {
    let port = Arc::new(Fake {
        log: (1..=600).map(|n| format!("line {n}")).collect(),
        ..Fake::default()
    });
    let exports = Arc::new(SameVm::default());
    let woken: Arc<Mutex<Vec<String>>> = Arc::default();
    let wake = {
        let woken = Arc::clone(&woken);
        Arc::new(move |p: &str| woken.lock().unwrap().push(p.to_string()))
    };
    let svc = PluginsService::new(port.clone(), exports.clone(), wake);
    let grant = Grant::new("manager").with(SERVICE, scopes);
    let kit = Kit {
        svc,
        port,
        exports,
        tasks: TasksService::new(Arc::new(FakeClock::at(1_000))),
        lua: Lua::new(),
        grant: grant.clone(),
        woken,
    };
    kit.expose("Plugins", &grant);
    kit.run("out = {}");
    kit
}

impl Kit {
    /// `Plugins` (or `name`) as a global for `grant`.
    fn expose(&self, name: &str, grant: &Grant) {
        let t = self.lua.create_table().unwrap();
        macro_rules! method {
            ($name:literal, $args:ty, |$lua:ident, $h:ident, $g:ident, $a:pat_param| $body:expr) => {{
                let ($h, $g) = (self.svc.clone(), grant.clone());
                let f = self
                    .lua
                    .create_function(move |$lua, (_this, $a): (Value, $args)| $body)
                    .unwrap();
                t.set($name, f).unwrap();
            }};
        }
        method!("Export", Table, |l, h, g, api| h.export(l, &g, api));
        method!("Get", String, |l, h, g, n| h.get(l, &g, n));
        method!("All", (), |l, h, g, ()| h.all(l, &g));
        method!("Costs", (), |l, h, g, ()| h.costs(l, &g));
        method!("Log", (String, Option<f64>), |l, h, g, (n, k)| h
            .log(l, &g, n, k));
        method!("Health", String, |l, h, g, n| h.health(l, &g, n));
        method!("Registry", (), |l, h, g, ()| h.registry(l, &g));
        method!("Install", String, |l, h, g, n| h.install(l, &g, n));
        method!("Update", Option<String>, |l, h, g, n| h.update(l, &g, n));
        method!("Remove", String, |l, h, g, n| h.remove(l, &g, n));
        method!("Enable", (String, bool), |l, h, g, (n, on)| h
            .enable(l, &g, n, on));
        method!("Reload", String, |l, h, g, n| h.reload(l, &g, n));
        self.lua.globals().set(name, t).unwrap();
    }

    fn run(&self, code: &str) {
        self.lua.load(code).exec().unwrap();
    }

    fn eval<T: mlua::FromLua>(&self, code: &str) -> T {
        self.lua.load(code).eval().unwrap()
    }

    fn error(&self, code: &str) -> String {
        self.lua.load(code).exec().unwrap_err().to_string()
    }

    /// Settles what was answered and runs the waiting tasks.
    fn pump(&self) {
        self.svc.pump(&self.lua, &self.grant).unwrap();
        let pump = self.tasks.pump(&self.lua).unwrap();
        assert!(pump.failed.is_empty(), "{:?}", pump.failed);
    }

    fn answer_health(&self, checks: Result<Vec<HealthCheck>, String>) {
        let done = self.port.health.lock().unwrap().remove(0);
        done(checks);
    }

    fn answer_registry(&self, entries: Result<Vec<RegistryEntry>, String>) {
        let done = self.port.registry.lock().unwrap().remove(0);
        done(entries);
    }
}

#[test]
fn exports_need_no_scope_and_reach_the_runtime_with_the_callers_name() {
    let k = kit(&[]);
    k.run("Plugins:Export({ Greet = function(n) return 'hi ' .. n end })");
    k.expose("Consumer", &Grant::new("consumer").with(SERVICE, &[]));
    let hi: String = k.eval("return Consumer:Get('manager').Greet('you')");
    assert_eq!(hi, "hi you");
    assert_eq!(
        *k.exports.calls.lock().unwrap(),
        ["export manager", "get manager for consumer"]
    );
    let bad = k.error("Consumer:Get('../x')");
    assert!(bad.contains(BAD_ARGUMENT), "{bad}");
}

#[test]
fn every_manage_method_needs_the_manage_scope() {
    let k = kit(&[]);
    for call in [
        "Plugins:All()",
        "Plugins:Costs()",
        "Plugins:Log('git')",
        "Plugins:Health('git')",
        "Plugins:Registry()",
        "Plugins:Install('git')",
        "Plugins:Update()",
        "Plugins:Remove('git')",
        "Plugins:Enable('git', false)",
        "Plugins:Reload('git')",
    ] {
        let denied = k.error(call);
        assert!(denied.contains(SCOPE_DENIED), "{call}: {denied}");
        assert!(denied.contains("manage scope of Plugins"), "{denied}");
    }
    assert!(k.port.asked.lock().unwrap().is_empty());
}

#[test]
fn all_lists_every_plugin_and_reads_the_server_each_time() {
    let k = kit(&["manage"]);
    k.run(
        "local all = Plugins:All()
         for _, p in all:Get() do
           table.insert(out, table.concat({p.Name, p.Version, p.Description, p.Tier, p.State,
             p.Why or '-', tostring(p.Dev), p.Services.sessions, tostring(p.LoadMs)}, ' '))
         end",
    );
    let rows: Vec<String> = k.eval("out");
    assert_eq!(
        rows,
        [
            "git 1.2.0 about git official loaded - false ^2.0 3.5",
            "usage 1.2.0 about usage official failed it broke false ^2.0 3.5",
        ]
    );
}

#[test]
fn costs_are_by_plugin_with_each_entry() {
    let k = kit(&["manage"]);
    let line: String = k.eval(
        "local c = Plugins:Costs():Get().git
         local e = c.Entries[1]
         return table.concat({c.LoadMs, c.MemoryBytes, c.MemoryLimit, c.Errors, c.Overruns,
           e.Kind, e.Name, e.Count, e.P95Ms, e.MaxMs}, ' ')",
    );
    assert_eq!(line, "3.5 2048 1048576 1 0 event TurnEnded 4 1.5 2");
}

#[test]
fn log_keeps_the_last_lines_at_most_500_and_checks_the_name() {
    let k = kit(&["manage"]);
    let ends: String =
        k.eval("local l = Plugins:Log('git'):Get(); return #l .. ' ' .. l[1] .. ' ' .. l[#l]");
    assert_eq!(ends, "500 line 101 line 600");
    let three: Vec<String> = k.eval("return Plugins:Log('git', 3):Get()");
    assert_eq!(three, ["line 598", "line 599", "line 600"]);
    let capped: usize = k.eval("return #Plugins:Log('git', 9000):Get()");
    assert_eq!(capped, 500);
    let missing = k.error("Plugins:Log('nope')");
    assert!(missing.contains(NOT_FOUND), "{missing}");
    for bad in [
        "Plugins:Log('git', 0)",
        "Plugins:Log('git', 1.5)",
        "Plugins:Log('a/b')",
    ] {
        assert!(k.error(bad).contains(BAD_ARGUMENT), "{bad}");
    }
}

#[test]
fn health_settles_later_and_at_most_eight_wait() {
    let k = kit(&["manage"]);
    k.run(
        "Plugins:Health('git'):Then(function(checks)
           for _, c in checks do table.insert(out, (c.Level or '-') .. ' ' .. c.Text .. ' ' .. (c.Code or '-')) end
         end)",
    );
    k.answer_health(Ok(vec![
        HealthCheck {
            level: Some("warn".into()),
            text: "slow".into(),
            code: Some("git/slow".into()),
        },
        HealthCheck {
            level: None,
            text: "fine".into(),
            code: None,
        },
    ]));
    assert_eq!(*k.woken.lock().unwrap(), ["manager"]);
    k.pump();
    let rows: Vec<String> = k.eval("out");
    assert_eq!(rows, ["warn slow git/slow", "- fine -"]);
    // Checks that cannot run fail the future.
    k.run("Plugins:Health('usage'):Then(function(_, err) out.failed = err.code .. ' ' .. err.message end)");
    k.answer_health(Err("the VM is gone".into()));
    k.pump();
    let failed: String = k.eval("out.failed");
    assert_eq!(
        failed,
        format!("{UNAVAILABLE} Plugins:Health: the VM is gone")
    );
    let missing = k.error("Plugins:Health('nope')");
    assert!(missing.contains(NOT_FOUND), "{missing}");
    for _ in 0..MAX_HEALTH {
        k.run("Plugins:Health('git')");
    }
    let busy = k.error("Plugins:Health('git')");
    assert!(busy.contains(TOO_MANY), "{busy}");
    // An answer frees a place.
    k.answer_health(Ok(Vec::new()));
    k.run("Plugins:Health('git')");
}

#[test]
fn registry_reads_one_at_a_time_and_a_failure_fails_the_future() {
    let k = kit(&["manage"]);
    k.run(
        "Plugins:Registry():Then(function(entries, err)
           if err then table.insert(out, err.code .. ' ' .. err.message) return end
           for _, e in entries do
             table.insert(out, table.concat({e.Name, e.Version, e.Tier, e.Categories[1], e.Services.git, e.Installed or '-'}, ' '))
           end
         end)",
    );
    let busy = k.error("Plugins:Registry()");
    assert!(busy.contains(TOO_MANY), "{busy}");
    k.answer_registry(Ok(vec![RegistryEntry {
        name: "git".into(),
        version: "2.0.0".into(),
        description: "Git".into(),
        tier: "official".into(),
        categories: vec!["vcs".into()],
        services: BTreeMap::from([("git".into(), "^2.0".into())]),
        installed: Some("1.2.0".into()),
    }]));
    k.pump();
    k.run(
        "Plugins:Registry():Then(function(_, err) table.insert(out, err.code .. ' ' .. err.message) end)",
    );
    k.answer_registry(Err("offline".into()));
    k.pump();
    let rows: Vec<String> = k.eval("out");
    assert_eq!(
        rows,
        [
            "git 2.0.0 official vcs ^2.0 1.2.0",
            &format!("{UNAVAILABLE} Plugins:Registry: offline"),
        ]
    );
}

#[test]
fn an_answer_after_unload_is_dropped() {
    let k = kit(&["manage"]);
    k.run("Plugins:Registry():Then(function() table.insert(out, 'settled') end)");
    k.svc.unload("manager");
    k.answer_registry(Ok(Vec::new()));
    k.pump();
    let rows: Vec<String> = k.eval("out");
    assert!(rows.is_empty(), "{rows:?}");
    assert!(k.woken.lock().unwrap().is_empty());
    // The read no longer counts: another may start.
    k.run("Plugins:Registry()");
}

#[test]
fn manage_writes_come_later_and_say_so() {
    let k = kit(&["manage"]);
    for call in [
        "Plugins:Install('git')",
        "Plugins:Update()",
        "Plugins:Remove('git')",
        "Plugins:Enable('git', false)",
        "Plugins:Reload('git')",
    ] {
        let later = k.error(call);
        assert!(later.contains(UNAVAILABLE), "{call}: {later}");
    }
}

#[test]
fn a_read_whose_future_cannot_be_made_frees_its_place() {
    let k = kit(&["manage"]);
    k.lua.gc_collect().unwrap();
    k.lua.set_memory_limit(k.lua.used_memory()).unwrap();
    assert!(k.svc.registry(&k.lua, &k.grant).is_err());
    for _ in 0..MAX_HEALTH {
        assert!(k.svc.health(&k.lua, &k.grant, "git".into()).is_err());
    }
    k.lua.set_memory_limit(0).unwrap();
    assert!(k.port.asked.lock().unwrap().is_empty());
    // None of the failed reads holds a place.
    k.run("Plugins:Registry()");
    for _ in 0..MAX_HEALTH {
        k.run("Plugins:Health('git')");
    }
    let busy = k.error("Plugins:Health('git')");
    assert!(busy.contains(TOO_MANY), "{busy}");
}
