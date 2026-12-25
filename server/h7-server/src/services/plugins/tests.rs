#![allow(clippy::unwrap_used)]

use std::sync::mpsc;

use super::*;
use crate::pkg::prompt::Kind;

#[derive(Default)]
struct FakeRuntime {
    states: Mutex<BTreeMap<String, (PluginState, Option<String>)>>,
    costs: Mutex<BTreeMap<String, PluginCost>>,
    logs: Mutex<BTreeMap<String, Vec<String>>>,
    reloaded: Mutex<Vec<String>>,
    /// Reloads of these fail.
    broken: Mutex<BTreeSet<String>>,
    checks: Mutex<Vec<HealthCheck>>,
}

impl FakeRuntime {
    fn with(names: &[&str]) -> FakeRuntime {
        let rt = FakeRuntime::default();
        for name in names {
            rt.set(name, PluginState::Loaded, None);
        }
        rt
    }

    fn set(&self, name: &str, state: PluginState, why: Option<&str>) {
        let entry = (state, why.map(String::from));
        self.states.lock().unwrap().insert(name.into(), entry);
    }
}

impl Runtime for FakeRuntime {
    fn state(&self, name: &str) -> Option<(PluginState, Option<String>)> {
        self.states.lock().unwrap().get(name).cloned()
    }

    fn costs(&self) -> BTreeMap<String, PluginCost> {
        self.costs.lock().unwrap().clone()
    }

    fn log(&self, name: &str, n: usize) -> Vec<String> {
        let logs = self.logs.lock().unwrap();
        let lines = logs.get(name).cloned().unwrap_or_default();
        lines[lines.len().saturating_sub(n)..].to_vec()
    }

    fn reload(&self, name: &str) -> Result<(), String> {
        self.reloaded.lock().unwrap().push(name.into());
        assert_ne!(name, "crash", "a runtime bug");
        if self.broken.lock().unwrap().contains(name) {
            return Err("h7/load_failed: src/init.luau:3: oops".into());
        }
        Ok(())
    }

    fn checks(&self, _: &str) -> Vec<HealthCheck> {
        self.checks.lock().unwrap().clone()
    }
}

fn prompt(kind: Kind, needed: bool) -> Prompt {
    Prompt {
        kind,
        parts: Vec::new(),
        needed,
        asked: Vec::new(),
    }
}

/// A package engine that records what it was asked to do.
#[derive(Default)]
struct FakePackages {
    /// What a prompt returns; None: nothing would change.
    prompt: Mutex<Option<Prompt>>,
    /// What the index last read says; None: none read yet.
    updates: Mutex<Option<Vec<String>>>,
    /// What a refresh finds; None: it leaves `updates` as it is.
    registry: Option<Vec<String>>,
    /// Every index read fails with this, while it is set.
    unreachable: Mutex<Option<String>>,
    /// Why the newest index read failed, as the engine keeps it.
    failed: Mutex<Option<String>>,
    refreshes: Mutex<usize>,
    calls: Mutex<Vec<String>>,
    /// The prompt each install or update was made after.
    applied: Mutex<Vec<Prompt>>,
    /// Fails every change with this.
    fail: Option<String>,
    /// Each change waits for a message here, after moving to verifying.
    gate: Option<Mutex<mpsc::Receiver<()>>>,
    /// Each change panics.
    panics: bool,
}

impl FakePackages {
    fn prompting(p: Prompt) -> FakePackages {
        FakePackages {
            prompt: Mutex::new(Some(p)),
            ..FakePackages::default()
        }
    }

    /// One index read, as a refresh or a plan makes it.
    fn read(&self) -> Result<(), String> {
        let result = match self.unreachable.lock().unwrap().clone() {
            Some(e) => Err(e),
            None => {
                if let Some(found) = &self.registry {
                    *self.updates.lock().unwrap() = Some(found.clone());
                }
                Ok(())
            }
        };
        *self.failed.lock().unwrap() = result.clone().err();
        result
    }

    fn change(
        &self,
        call: String,
        asked: Option<&Prompt>,
        job: &Job,
    ) -> Result<Vec<String>, String> {
        self.calls.lock().unwrap().push(call.clone());
        if let Some(p) = asked {
            self.applied.lock().unwrap().push(p.clone());
        }
        job.step(Step::Verifying);
        assert!(!self.panics, "an engine bug");
        if let Some(gate) = &self.gate {
            gate.lock().unwrap().recv().unwrap();
        }
        let result = match &self.fail {
            Some(e) => Err(e.clone()),
            None => Ok(vec![call]),
        };
        match &result {
            Ok(_) => job.step(Step::Done),
            Err(e) => job.fail(e.clone()),
        }
        result
    }
}

impl Packages for FakePackages {
    fn install_prompt(&self, name: &str) -> Result<Option<Prompt>, String> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("install_prompt {name}"));
        self.read()?;
        Ok(self.prompt.lock().unwrap().clone())
    }

    fn install_asked(&self, name: &str, asked: &Prompt, job: &Job) -> Result<Vec<String>, String> {
        self.change(format!("install {name}"), Some(asked), job)
    }

    fn update_prompt(&self, name: &str) -> Result<Option<Prompt>, String> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("update_prompt {name}"));
        self.read()?;
        Ok(self.prompt.lock().unwrap().clone())
    }

    fn update_asked(&self, name: &str, asked: &Prompt, job: &Job) -> Result<Vec<String>, String> {
        self.change(format!("update {name}"), Some(asked), job)
    }

    fn known_updates(&self) -> Option<Result<Vec<String>, String>> {
        if let Some(e) = self.failed.lock().unwrap().clone() {
            return Some(Err(format!("could not read the registry: {e}")));
        }
        self.updates.lock().unwrap().clone().map(Ok)
    }

    fn refresh(&self) -> Result<(), String> {
        *self.refreshes.lock().unwrap() += 1;
        self.read()
    }

    fn remove(&self, name: &str, job: &Job) -> Result<Vec<String>, String> {
        self.change(format!("remove {name}"), None, job)
    }
}

/// Says `answer` and counts the prompts it was shown.
struct FakeAsker {
    answer: bool,
    asked: Mutex<Vec<Prompt>>,
}

impl FakeAsker {
    fn says(answer: bool) -> Arc<FakeAsker> {
        Arc::new(FakeAsker {
            answer,
            asked: Mutex::new(Vec::new()),
        })
    }

    fn count(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

impl Asker for FakeAsker {
    fn ask(&self, prompt: &Prompt) -> bool {
        self.asked.lock().unwrap().push(prompt.clone());
        self.answer
    }
}

/// Runs work at once, in the call.
fn inline() -> Spawn {
    Arc::new(|work| {
        work();
        Ok(())
    })
}

/// Holds work until the test runs it: what a busy machine looks like.
#[derive(Clone, Default)]
struct Held(Arc<Mutex<Vec<Work>>>);

type Work = Box<dyn FnOnce() + Send>;

impl Held {
    fn spawn(&self) -> Spawn {
        let held = self.0.clone();
        Arc::new(move |work| {
            held.lock().unwrap().push(work);
            Ok(())
        })
    }

    fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    fn run_all(&self) {
        let work = std::mem::take(&mut *self.0.lock().unwrap());
        for w in work {
            w();
        }
    }
}

fn wait_until(mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "timed out");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

struct Vm {
    lua: Lua,
    home: tempfile::TempDir,
    packages: Arc<FakePackages>,
    runtime: Arc<FakeRuntime>,
}

impl Vm {
    fn run(&self, code: &str) {
        self.lua.load(code).exec().unwrap();
    }

    fn out<T: mlua::FromLua>(&self, code: &str) -> T {
        self.lua.load(code).eval().unwrap()
    }

    /// The error a call raises.
    fn error(&self, code: &str) -> String {
        self.lua.load(code).exec().unwrap_err().to_string()
    }

    fn calls(&self) -> Vec<String> {
        self.packages.calls.lock().unwrap().clone()
    }
}

/// A VM where the manager (with `manage`) is `Plugins` and a plugin
/// without it is `Other`.
fn vm_with(
    packages: FakePackages,
    runtime: FakeRuntime,
    asker: Arc<dyn Asker>,
    spawn: Spawn,
) -> Vm {
    let home = tempfile::tempdir().unwrap();
    let (packages, runtime) = (Arc::new(packages), Arc::new(runtime));
    let host = Arc::new(PluginsManage::new(
        home.path(),
        packages.clone(),
        runtime.clone(),
        asker,
        spawn,
    ));
    let lua = Lua::new();
    let manager = Service {
        host: host.clone(),
        grant: Grant::new("manager", &[MANAGE]),
    };
    let other = Service {
        host,
        grant: Grant::new("weather", &[]),
    };
    lua.globals().set("Plugins", manager).unwrap();
    lua.globals().set("Other", other).unwrap();
    Vm {
        lua,
        home,
        packages,
        runtime,
    }
}

fn vm(packages: FakePackages, asker: Arc<dyn Asker>) -> Vm {
    vm_with(
        packages,
        FakeRuntime::with(&["git", "manager"]),
        asker,
        inline(),
    )
}

#[test]
fn every_manage_method_needs_the_manage_scope() {
    let vm = vm(FakePackages::default(), FakeAsker::says(true));
    for call in [
        r#"Other:Install("git")"#,
        r#"Other:Update("git")"#,
        "Other:Update()",
        r#"Other:Remove("git")"#,
        r#"Other:Enable("git", false)"#,
        r#"Other:Reload("git")"#,
        "Other:Costs()",
        r#"Other:Log("git")"#,
        r#"Other:Health("git")"#,
    ] {
        let err = vm.error(call);
        assert!(err.contains("h7/scope_denied: Plugins:"), "{call}: {err}");
        assert!(err.contains("needs the manage scope"), "{call}: {err}");
    }
    assert!(vm.calls().is_empty());
    assert!(vm.runtime.reloaded.lock().unwrap().is_empty());
}

#[test]
fn install_asks_in_core_then_installs_what_it_showed() {
    let asker = FakeAsker::says(true);
    let vm = vm(
        FakePackages::prompting(prompt(Kind::Install, true)),
        asker.clone(),
    );
    vm.run(
        r#"
        local job = Plugins:Install("lazygit-pane")
        assert(job.Name == "lazygit-pane")
        assert(job.Step:Get() == "done", job.Step:Get())
        assert(job.Error:Get() == nil)
        assert(job.Done:State() == "done")
        local ok, err = job.Done:Await()
        assert(ok == true and err == nil)
        "#,
    );
    assert_eq!(asker.count(), 1);
    assert_eq!(
        vm.calls(),
        ["install_prompt lazygit-pane", "install lazygit-pane"]
    );
    // The install is bound to the prompt the user saw.
    assert_eq!(
        *vm.packages.applied.lock().unwrap(),
        asker.asked.lock().unwrap().clone()
    );
}

#[test]
fn a_no_installs_nothing() {
    let vm = vm(
        FakePackages::prompting(prompt(Kind::Install, true)),
        FakeAsker::says(false),
    );
    vm.run(
        r#"
        local job = Plugins:Install("lazygit-pane")
        assert(job.Step:Get() == "declined", job.Step:Get())
        assert(job.Error:Get() == nil)
        assert(job.Done:State() == "done")
        assert(job.Done:Await() == false)
        "#,
    );
    assert_eq!(vm.calls(), ["install_prompt lazygit-pane"]);
}

#[test]
fn without_a_prompt_card_nothing_is_installed() {
    let vm = vm(
        FakePackages::prompting(prompt(Kind::Install, true)),
        Arc::new(NoAsker),
    );
    let step: String = vm.out(r#"return Plugins:Install("lazygit-pane").Step:Get()"#);
    assert_eq!(step, "failed");
    assert_eq!(vm.calls(), ["install_prompt lazygit-pane"]);
}

#[test]
fn installing_what_is_installed_asks_nothing() {
    let asker = FakeAsker::says(true);
    let vm = vm(FakePackages::default(), asker.clone());
    let step: String = vm.out(r#"return Plugins:Install("git").Step:Get()"#);
    assert_eq!(step, "done");
    assert_eq!(asker.count(), 0);
    assert_eq!(vm.calls(), ["install_prompt git"]);
}

#[test]
fn an_update_asks_only_when_it_adds_something() {
    // Nothing added: no prompt, but still bound to the plan.
    let asker = FakeAsker::says(false);
    let vm = vm(
        FakePackages::prompting(prompt(Kind::Update, false)),
        asker.clone(),
    );
    vm.run(
        r#"
        local job = Plugins:Update("git")
        assert(job.Name == "git")
        assert(job.Step:Get() == "done")
        "#,
    );
    assert_eq!(asker.count(), 0);
    assert_eq!(vm.calls(), ["update_prompt git", "update git"]);
    assert_eq!(vm.packages.applied.lock().unwrap().len(), 1);
    // A new permission: the user is asked, and a no stops it.
    *vm.packages.prompt.lock().unwrap() = Some(prompt(Kind::Update, true));
    let step: String = vm.out(r#"return Plugins:Update("git").Step:Get()"#);
    assert_eq!(step, "declined");
    assert_eq!(asker.count(), 1);
    assert_eq!(vm.calls().len(), 3);
}

#[test]
fn update_all_starts_a_job_per_update() {
    let packages = FakePackages {
        updates: Mutex::new(Some(vec!["agents".into(), "discord".into()])),
        ..FakePackages::prompting(prompt(Kind::Update, false))
    };
    let vm = vm(packages, FakeAsker::says(true));
    vm.run(
        r#"
        local jobs = Plugins:Update()
        assert(#jobs == 2)
        assert(jobs[1].Name == "agents" and jobs[2].Name == "discord")
        assert(jobs[2].Done:Await() == true)
        "#,
    );
    assert!(vm.calls().contains(&"update discord".to_string()));
}

#[test]
fn remove_runs_as_a_job_and_never_removes_the_caller() {
    let vm = vm(FakePackages::default(), FakeAsker::says(true));
    let step: String = vm.out(r#"return Plugins:Remove("git").Step:Get()"#);
    assert_eq!(step, "done");
    assert_eq!(vm.calls(), ["remove git"]);
    let err = vm.error(r#"Plugins:Remove("manager")"#);
    assert!(err.contains("cannot remove itself"), "{err}");
}

#[test]
fn a_failed_change_says_why() {
    let packages = FakePackages {
        fail: Some("h7/signature: the build's signature does not match".into()),
        ..FakePackages::default()
    };
    let vm = vm(packages, FakeAsker::says(true));
    vm.run(
        r#"
        local job = Plugins:Remove("git")
        assert(job.Step:Get() == "failed")
        assert(string.find(job.Error:Get(), "h7/signature", 1, true))
        assert(job.Done:Await() == false)
        "#,
    );
}

#[test]
fn names_are_checked_before_anything_runs() {
    let vm = vm(FakePackages::default(), FakeAsker::says(true));
    for call in [
        r#"Plugins:Install("../x")"#,
        r#"Plugins:Update("Git")"#,
        r#"Plugins:Remove("")"#,
        r#"Plugins:Log("a/b")"#,
        r#"Plugins:Health("plugins")"#,
    ] {
        let err = vm.error(call);
        assert!(err.contains("h7/bad_argument"), "{call}: {err}");
    }
    let err = vm.error(r#"Plugins:Log("nope")"#);
    assert!(err.contains("h7/not_found"), "{err}");
    assert!(vm.calls().is_empty());
}

fn config(vm: &Vm) -> String {
    std::fs::read_to_string(vm.home.path().join("config.toml")).unwrap_or_default()
}

#[test]
fn enable_writes_the_disabled_list_and_reloads() {
    let vm = vm(FakePackages::default(), FakeAsker::says(true));
    vm.run(r#"Plugins:Enable("git", false)"#);
    assert!(
        config(&vm).contains(r#"disabled = ["git"]"#),
        "{}",
        config(&vm)
    );
    vm.run(r#"Plugins:Enable("git", true)"#);
    assert!(!config(&vm).contains("\"git\""), "{}", config(&vm));
    assert_eq!(*vm.runtime.reloaded.lock().unwrap(), ["git", "git"]);
}

#[test]
fn enable_refuses_what_it_cannot_do() {
    let vm = vm(FakePackages::default(), FakeAsker::says(true));
    for (call, why) in [
        (r#"Plugins:Enable("git")"#, "on must be true or false"),
        (
            r#"Plugins:Enable("git", "false")"#,
            "on must be true or false",
        ),
        (
            r#"Plugins:Enable("builtin", false)"#,
            "builtin is part of H7",
        ),
        (r#"Plugins:Enable("nope", true)"#, "h7/not_found"),
        (
            r#"Plugins:Enable("manager", false)"#,
            "cannot turn itself off",
        ),
    ] {
        let err = vm.error(call);
        assert!(err.contains(why), "{call}: {err}");
    }
    assert_eq!(config(&vm), "");
    assert!(vm.runtime.reloaded.lock().unwrap().is_empty());
}

#[test]
fn reload_resolves_true_or_fails_with_why() {
    let runtime = FakeRuntime::with(&["git", "weather"]);
    runtime.broken.lock().unwrap().insert("weather".into());
    let vm = vm_with(
        FakePackages::default(),
        runtime,
        FakeAsker::says(true),
        inline(),
    );
    vm.run(
        r#"
        local ok, err = Plugins:Reload("git"):Await()
        assert(ok == true and err == nil)
        local later = Plugins:Reload("weather")
        assert(later:State() == "failed")
        local value, e = later:Await()
        assert(value == nil)
        assert(e.code == "h7/load_failed", e.code)
        assert(string.find(e.message, "init.luau:3", 1, true))
        "#,
    );
    let err = vm.error(r#"Plugins:Reload("nope")"#);
    assert!(err.contains("h7/not_found"), "{err}");
    assert_eq!(*vm.runtime.reloaded.lock().unwrap(), ["git", "weather"]);
}

#[test]
fn costs_and_log_read_the_runtime_on_each_get() {
    let runtime = FakeRuntime::with(&["git"]);
    let lines: Vec<String> = (1..=600).map(|i| format!("line {i}")).collect();
    runtime.logs.lock().unwrap().insert("git".into(), lines);
    let vm = vm_with(
        FakePackages::default(),
        runtime,
        FakeAsker::says(true),
        inline(),
    );
    vm.run(
        r#"
        costs = Plugins:Costs()
        assert(next(costs:Get()) == nil)
        local log = Plugins:Log("git", 3)
        local got = log:Get()
        assert(#got == 3 and got[1] == "line 598" and got[3] == "line 600")
        assert(#Plugins:Log("git"):Get() == 100)
        assert(#Plugins:Log("git", 500):Get() == 500)
        "#,
    );
    vm.runtime.costs.lock().unwrap().insert(
        "git".into(),
        PluginCost {
            load_ms: Some(1.2),
            memory_bytes: 600_000,
            memory_limit: 64 << 20,
            entries: vec![EntryCost {
                kind: "event".into(),
                name: "Sessions.Opened".into(),
                count: 14,
                p95_ms: Some(0.4),
                max_ms: 3.0,
                total_ms: 5.5,
            }],
            errors: 0,
            overruns: 0,
            trigger: Some("start (eager)".into()),
            calls: 14,
            p95_ms: Some(0.4),
            total_ms: 5.5,
            recomputes_per_sec: 2.0,
        },
    );
    vm.run(
        r#"
        local git = costs:Get().git
        assert(git.LoadMs == 1.2 and git.MemoryLimit == 64 * 1024 * 1024)
        assert(git.Errors == 0 and git.Overruns == 0)
        local e = git.Entries[1]
        assert(e.Kind == "event" and e.Name == "Sessions.Opened")
        assert(e.Count == 14 and e.P95Ms == 0.4 and e.MaxMs == 3 and e.TotalMs == 5.5)
        assert(git.Trigger == "start (eager)" and git.Calls == 14)
        assert(git.P95Ms == 0.4 and git.TotalMs == 5.5 and git.RecomputesPerSec == 2)
        "#,
    );
    for n in ["0", "501", "1.5", "-1"] {
        let err = vm.error(&format!(r#"Plugins:Log("git", {n})"#));
        assert!(err.contains("h7/bad_argument"), "{n}: {err}");
    }
}

#[test]
fn health_reports_state_faults_heap_then_the_runtime_checks() {
    let runtime = FakeRuntime::with(&["git"]);
    runtime.costs.lock().unwrap().insert(
        "git".into(),
        PluginCost {
            load_ms: Some(1.2),
            memory_bytes: 629_146,
            memory_limit: 64 << 20,
            ..PluginCost::default()
        },
    );
    *runtime.checks.lock().unwrap() = vec![HealthCheck::ok("git found on PATH (2.47)")];
    let texts =
        |checks: &[HealthCheck]| -> Vec<String> { checks.iter().map(|c| c.text.clone()).collect() };
    let checks = health(&runtime, "git").unwrap();
    assert_eq!(
        texts(&checks),
        [
            "loaded in 1.2 ms (budget 1000 ms)",
            "0 errors, 0 overruns since start",
            "heap 0.6 / 64 MiB",
            "git found on PATH (2.47)",
        ]
    );
    assert!(checks.iter().all(|c| c.level.is_none()));

    // Faults, a near-full heap and a slow load warn.
    runtime.costs.lock().unwrap().insert(
        "git".into(),
        PluginCost {
            load_ms: Some(1500.0),
            memory_bytes: 60 << 20,
            memory_limit: 64 << 20,
            errors: 2,
            overruns: 1,
            ..PluginCost::default()
        },
    );
    let checks = health(&runtime, "git").unwrap();
    let levels: Vec<Option<Level>> = checks.iter().map(|c| c.level).collect();
    assert_eq!(levels[..3], [Some(Level::Warn); 3]);
    assert_eq!(checks[1].text, "2 errors, 1 overruns since start");

    runtime.set("git", PluginState::Failed, Some("src/init.luau:3: oops"));
    let checks = health(&runtime, "git").unwrap();
    assert_eq!(checks[0].level, Some(Level::Error));
    assert_eq!(checks[0].code.as_deref(), Some("h7/load_failed"));
    assert_eq!(checks[0].text, "failed to load: src/init.luau:3: oops");

    assert!(
        health(&runtime, "nope")
            .unwrap_err()
            .starts_with("h7/not_found")
    );
}

#[test]
fn health_comes_to_luau_as_checks() {
    let runtime = FakeRuntime::with(&["git"]);
    runtime.set("git", PluginState::Lazy, None);
    let vm = vm_with(
        FakePackages::default(),
        runtime,
        FakeAsker::says(true),
        inline(),
    );
    vm.run(
        r#"
        local checks = Plugins:Health("git"):Await()
        assert(#checks == 1)
        assert(checks[1].Level == "info")
        assert(string.find(checks[1].Text, "not loaded yet", 1, true))
        local none, err = Plugins:Health("nope"):Await()
        assert(none == nil and err.code == "h7/not_found")
        "#,
    );
}

#[test]
fn a_job_shows_its_progress_while_it_runs() {
    let (open, gate) = mpsc::channel();
    let packages = FakePackages {
        gate: Some(Mutex::new(gate)),
        ..FakePackages::default()
    };
    let vm = vm_with(
        packages,
        FakeRuntime::with(&["git"]),
        FakeAsker::says(true),
        thread_spawn(),
    );
    vm.run(r#"job = Plugins:Remove("git")"#);
    let step = || -> String { vm.out("return job.Step:Get()") };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while step() != "verifying" {
        assert!(std::time::Instant::now() < deadline, "stuck at {}", step());
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    vm.run(
        r#"
        assert(job.Done:State() == "pending")
        local ok, err = pcall(function() return job.Done:Await() end)
        assert(not ok and string.find(tostring(err), "h7/not_async", 1, true))
        "#,
    );
    open.send(()).unwrap();
    while step() != "done" {
        assert!(std::time::Instant::now() < deadline, "stuck at {}", step());
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(vm.out::<bool>("return job.Done:Await()"));
}

#[test]
fn too_many_running_changes_are_refused() {
    let (open, gate) = mpsc::channel();
    let packages = FakePackages {
        gate: Some(Mutex::new(gate)),
        ..FakePackages::default()
    };
    let vm = vm_with(
        packages,
        FakeRuntime::with(&["git"]),
        FakeAsker::says(true),
        thread_spawn(),
    );
    vm.run(&format!(
        r#"jobs = {{}} for i = 1, {MAX_JOBS} do jobs[i] = Plugins:Remove("p" .. i) end"#
    ));
    let err = vm.error(r#"Plugins:Remove("one-more")"#);
    assert!(err.contains("h7/too_many"), "{err}");
    for _ in 0..MAX_JOBS {
        open.send(()).unwrap();
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let done: bool = vm.out(&format!(
            r#"for i = 1, {MAX_JOBS} do if jobs[i].Step:Get() ~= "done" then return false end end return true"#
        ));
        if done {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let step: String = vm.out(r#"return Plugins:Remove("one-more").Step:Get()"#);
    // The gate is closed for it too; it runs once opened.
    assert_ne!(step, "failed");
    open.send(()).unwrap();
}

#[test]
fn the_engine_reload_hook_goes_to_the_runtime() {
    let runtime = Arc::new(FakeRuntime::with(&["git"]));
    let hook = reload_hook(runtime.clone());
    hook("git").unwrap();
    assert_eq!(*runtime.reloaded.lock().unwrap(), ["git"]);
}

#[test]
fn health_names_each_state_that_is_not_loaded() {
    let runtime = FakeRuntime::default();
    for (state, level, text) in [
        (
            PluginState::Lazy,
            Level::Info,
            "not loaded yet: it loads when first used",
        ),
        (PluginState::Disabled, Level::Info, "turned off"),
        (PluginState::Off, Level::Info, "off: why"),
        (PluginState::Blocked, Level::Error, "blocked: why"),
        (
            PluginState::NeedsMigrate,
            Level::Warn,
            "needs `h7 plugin migrate`: why",
        ),
    ] {
        runtime.set("git", state, Some("why"));
        let checks = health(&runtime, "git").unwrap();
        assert_eq!(checks, [HealthCheck::at(level, text)], "{state:?}");
    }
}

#[test]
fn update_all_runs_any_number_of_updates_on_one_thread() {
    let held = Held::default();
    let packages = FakePackages {
        updates: Mutex::new(Some((0..=MAX_JOBS).map(|i| format!("p{i}")).collect())),
        ..FakePackages::prompting(prompt(Kind::Update, false))
    };
    let vm = vm_with(
        packages,
        FakeRuntime::with(&["manager"]),
        FakeAsker::says(true),
        held.spawn(),
    );
    held.run_all();
    vm.run("jobs = Plugins:Update()");
    assert_eq!(vm.out::<usize>("return #jobs"), MAX_JOBS + 1);
    // One thread for the updates, one worker for the next index read.
    assert_eq!(held.len(), 2);
    held.run_all();
    vm.run(
        r#"for _, j in ipairs(jobs) do assert(j.Step:Get() == "done", j.Name .. " " .. j.Step:Get()) end"#,
    );
    let updates = vm
        .calls()
        .iter()
        .filter(|c| c.starts_with("update p"))
        .count();
    assert_eq!(updates, MAX_JOBS + 1);
}

#[test]
fn update_all_counts_once_toward_the_limit() {
    let held = Held::default();
    let packages = FakePackages {
        updates: Mutex::new(Some(vec!["a".into(), "b".into()])),
        ..FakePackages::prompting(prompt(Kind::Update, false))
    };
    let vm = vm_with(
        packages,
        FakeRuntime::with(&["manager"]),
        FakeAsker::says(true),
        held.spawn(),
    );
    held.run_all();
    vm.run(&format!(
        r#"for i = 1, {} do Plugins:Remove("p" .. i) end"#,
        MAX_JOBS - 1
    ));
    vm.run("jobs = Plugins:Update()");
    let err = vm.error(r#"Plugins:Remove("one-more")"#);
    assert!(err.contains("h7/too_many"), "{err}");
    held.run_all();
    vm.run(r#"for _, j in ipairs(jobs) do assert(j.Step:Get() == "done") end"#);
}

#[test]
fn update_all_never_reads_the_registry_on_the_vm_thread() {
    let held = Held::default();
    let packages = FakePackages {
        registry: Some(vec!["discord".into()]),
        ..FakePackages::prompting(prompt(Kind::Update, false))
    };
    let vm = vm_with(
        packages,
        FakeRuntime::with(&["manager"]),
        FakeAsker::says(true),
        held.spawn(),
    );
    // No index read yet: refused at once. The read the start queued is
    // left to a worker.
    let err = vm.error("Plugins:Update()");
    assert!(err.contains("h7/not_ready"), "{err}");
    assert_eq!(*vm.packages.refreshes.lock().unwrap(), 0);
    held.run_all();
    assert_eq!(*vm.packages.refreshes.lock().unwrap(), 1);
    // Now it answers from what that read found, and reads again later.
    let name: String = vm.out("return Plugins:Update()[1].Name");
    assert_eq!(name, "discord");
    assert_eq!(*vm.packages.refreshes.lock().unwrap(), 1);
    held.run_all();
    assert_eq!(*vm.packages.refreshes.lock().unwrap(), 2);
}

/// Says yes slowly, and records the most prompts shown at once.
#[derive(Default)]
struct SlowAsker {
    now: Mutex<usize>,
    most: Mutex<usize>,
}

impl Asker for SlowAsker {
    fn ask(&self, _: &Prompt) -> bool {
        {
            let mut now = self.now.lock().unwrap();
            *now += 1;
            let mut most = self.most.lock().unwrap();
            *most = (*most).max(*now);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        *self.now.lock().unwrap() -= 1;
        true
    }
}

#[test]
fn prompts_are_asked_one_at_a_time() {
    let asker = Arc::new(SlowAsker::default());
    let vm = vm_with(
        FakePackages::prompting(prompt(Kind::Install, true)),
        FakeRuntime::with(&["manager"]),
        asker.clone(),
        thread_spawn(),
    );
    vm.run(r#"jobs = { Plugins:Install("a"), Plugins:Install("b"), Plugins:Install("c") }"#);
    wait_until(|| {
        vm.out(r#"for _, j in ipairs(jobs) do if j.Step:Get() ~= "done" then return false end end return true"#)
    });
    assert_eq!(*asker.most.lock().unwrap(), 1);
}

#[test]
fn a_panicking_change_fails_and_frees_its_slot() {
    let packages = FakePackages {
        panics: true,
        ..FakePackages::default()
    };
    let vm = vm(packages, FakeAsker::says(true));
    for _ in 0..=MAX_JOBS {
        vm.run(
            r#"
            local job = Plugins:Remove("git")
            assert(job.Step:Get() == "failed", job.Step:Get())
            assert(string.find(job.Error:Get(), "h7/failed", 1, true))
            assert(job.Done:Await() == false)
            "#,
        );
    }
}

#[test]
fn a_panicking_future_fails() {
    let vm = vm_with(
        FakePackages::default(),
        FakeRuntime::with(&["manager", "crash", "git"]),
        FakeAsker::says(true),
        thread_spawn(),
    );
    vm.run(r#"crashed = Plugins:Reload("crash")"#);
    wait_until(|| vm.out::<String>("return crashed:State()") != "pending");
    vm.run(
        r#"
        assert(crashed:State() == "failed")
        local ok, err = crashed:Await()
        assert(ok == nil and err.code == "h7/failed", err.message)
        "#,
    );
    // The worker kept going.
    vm.run(r#"after = Plugins:Reload("git")"#);
    wait_until(|| vm.out::<String>("return after:State()") == "done");
}

#[test]
fn futures_share_a_few_workers() {
    let held = Held::default();
    let vm = vm_with(
        FakePackages::default(),
        FakeRuntime::with(&["manager", "git"]),
        FakeAsker::says(true),
        held.spawn(),
    );
    vm.run(r#"later = {} for i = 1, 10 do later[i] = Plugins:Reload("git") end"#);
    assert_eq!(held.len(), MAX_WORKERS);
    held.run_all();
    vm.run(r#"for i = 1, 10 do assert(later[i]:State() == "done") end"#);
    assert_eq!(vm.runtime.reloaded.lock().unwrap().len(), 10);
    // The workers ended with the queue; new work starts one again.
    vm.run(r#"Plugins:Reload("git")"#);
    assert_eq!(held.len(), 1);
}

#[test]
fn many_updates_queue_one_registry_read() {
    let held = Held::default();
    let packages = FakePackages {
        updates: Mutex::new(Some(Vec::new())),
        ..FakePackages::default()
    };
    let vm = vm_with(
        packages,
        FakeRuntime::with(&["manager"]),
        FakeAsker::says(true),
        held.spawn(),
    );
    vm.run("for _ = 1, 10 do Plugins:Update() end");
    // The start's read is still queued: the ten calls add none.
    assert_eq!(held.len(), 1);
    held.run_all();
    assert_eq!(*vm.packages.refreshes.lock().unwrap(), 1);
    // Once it ended, the next call queues one more.
    vm.run("for _ = 1, 10 do Plugins:Update() end");
    held.run_all();
    assert_eq!(*vm.packages.refreshes.lock().unwrap(), 2);
}

#[test]
fn the_first_update_after_a_start_finds_the_index() {
    let packages = FakePackages {
        registry: Some(vec!["discord".into()]),
        ..FakePackages::prompting(prompt(Kind::Update, false))
    };
    let vm = vm(packages, FakeAsker::says(true));
    let name: String = vm.out("return Plugins:Update()[1].Name");
    assert_eq!(name, "discord");
}

#[test]
fn a_failed_registry_read_says_why() {
    let held = Held::default();
    let packages = FakePackages {
        unreachable: Mutex::new(Some("registry.h7.dev: connection refused".into())),
        ..FakePackages::default()
    };
    let vm = vm_with(
        packages,
        FakeRuntime::with(&["manager"]),
        FakeAsker::says(true),
        held.spawn(),
    );
    let err = vm.error("Plugins:Update()");
    assert!(err.contains("h7/not_ready"), "{err}");
    held.run_all();
    for _ in 0..2 {
        let err = vm.error("Plugins:Update()");
        assert!(err.contains("h7/failed"), "{err}");
        assert!(err.contains("connection refused"), "{err}");
        held.run_all();
    }
    assert_eq!(*vm.packages.refreshes.lock().unwrap(), 3);
}

#[test]
fn a_failed_read_after_a_good_one_still_says_why() {
    let held = Held::default();
    let packages = FakePackages {
        registry: Some(vec!["discord".into()]),
        ..FakePackages::prompting(prompt(Kind::Update, false))
    };
    let vm = vm_with(
        packages,
        FakeRuntime::with(&["manager"]),
        FakeAsker::says(true),
        held.spawn(),
    );
    held.run_all();
    *vm.packages.unreachable.lock().unwrap() = Some("h7/signature: bad index".into());
    // This call answers from the good read and queues one that fails.
    let name: String = vm.out("return Plugins:Update()[1].Name");
    assert_eq!(name, "discord");
    held.run_all();
    let err = vm.error("Plugins:Update()");
    assert!(err.contains("h7/failed"), "{err}");
    assert!(err.contains("bad index"), "{err}");
    // Once a read works again, the list is offered again.
    *vm.packages.unreachable.lock().unwrap() = None;
    held.run_all();
    let name: String = vm.out("return Plugins:Update()[1].Name");
    assert_eq!(name, "discord");
}

#[test]
fn a_good_install_read_clears_a_failed_registry_read() {
    let held = Held::default();
    let packages = FakePackages {
        registry: Some(vec!["discord".into()]),
        unreachable: Mutex::new(Some("registry.h7.dev: connection refused".into())),
        ..FakePackages::prompting(prompt(Kind::Install, false))
    };
    let vm = vm_with(
        packages,
        FakeRuntime::with(&["manager"]),
        FakeAsker::says(true),
        held.spawn(),
    );
    // The start's read fails.
    held.run_all();
    let err = vm.error("Plugins:Update()");
    assert!(err.contains("could not read the registry"), "{err}");
    // The read that call queued fails too.
    held.run_all();
    let refreshes = *vm.packages.refreshes.lock().unwrap();
    // The registry is back; only the install reads the index.
    *vm.packages.unreachable.lock().unwrap() = None;
    vm.run(r#"job = Plugins:Install("git")"#);
    held.run_all();
    assert_eq!(*vm.packages.refreshes.lock().unwrap(), refreshes);
    vm.run(r#"assert(job.Step:Get() == "done", job.Step:Get())"#);
    let name: String = vm.out("return Plugins:Update()[1].Name");
    assert_eq!(name, "discord");
}

#[test]
fn a_plugin_has_one_change_at_a_time() {
    let held = Held::default();
    let asker = FakeAsker::says(true);
    let packages = FakePackages {
        updates: Mutex::new(Some(vec!["git".into(), "discord".into()])),
        ..FakePackages::prompting(prompt(Kind::Update, true))
    };
    let vm = vm_with(
        packages,
        FakeRuntime::with(&["git", "manager"]),
        asker.clone(),
        held.spawn(),
    );
    vm.run(r#"first = Plugins:Update("git")"#);
    // While it waits for its turn, a second change to git is refused.
    for call in [
        r#"Plugins:Update("git")"#,
        r#"Plugins:Install("git")"#,
        r#"Plugins:Remove("git")"#,
    ] {
        let err = vm.error(call);
        assert!(err.contains("h7/busy"), "{call}: {err}");
    }
    // Update all leaves git to the job it has.
    let names: Vec<String> = vm.out(
        r#"local n = {} for _, j in ipairs(Plugins:Update()) do n[#n + 1] = j.Name end return n"#,
    );
    assert_eq!(names, ["discord"]);
    held.run_all();
    assert_eq!(asker.count(), 2);
    let git: Vec<String> = vm
        .calls()
        .into_iter()
        .filter(|c| c.ends_with(" git"))
        .collect();
    assert_eq!(git, ["update_prompt git", "update git"]);
    assert_eq!(vm.out::<String>("return first.Step:Get()"), "done");
    // Once it ends, git can change again.
    let step: String = vm.out(r#"return Plugins:Update("git").Step:Get()"#);
    assert_ne!(step, "failed");
}

/// Says yes once a message comes, and counts the prompts shown.
struct GatedAsker {
    asked: Mutex<usize>,
    gate: Mutex<mpsc::Receiver<()>>,
}

impl Asker for GatedAsker {
    fn ask(&self, _: &Prompt) -> bool {
        *self.asked.lock().unwrap() += 1;
        self.gate.lock().unwrap().recv().unwrap();
        true
    }
}

#[test]
fn a_prompt_is_planned_after_the_one_before_it_is_applied() {
    let (open, gate) = mpsc::channel();
    let asker = Arc::new(GatedAsker {
        asked: Mutex::new(0),
        gate: Mutex::new(gate),
    });
    let vm = vm_with(
        FakePackages::prompting(prompt(Kind::Install, true)),
        FakeRuntime::with(&["manager"]),
        asker.clone(),
        thread_spawn(),
    );
    vm.run(r#"jobs = { Plugins:Install("a"), Plugins:Install("b") }"#);
    wait_until(|| *asker.asked.lock().unwrap() == 1);
    std::thread::sleep(std::time::Duration::from_millis(50));
    // The other job has not planned while this one is asked.
    assert_eq!(vm.calls().len(), 1, "{:?}", vm.calls());
    open.send(()).unwrap();
    open.send(()).unwrap();
    wait_until(|| {
        vm.out(r#"for _, j in ipairs(jobs) do if j.Step:Get() ~= "done" then return false end end return true"#)
    });
    let calls = vm.calls();
    assert_eq!(calls.len(), 4);
    for pair in calls.chunks(2) {
        let name = pair[0].strip_prefix("install_prompt ").unwrap();
        assert_eq!(pair[1], format!("install {name}"));
    }
}

#[test]
fn a_remove_waits_for_an_open_install_prompt() {
    let (open, gate) = mpsc::channel();
    let asker = Arc::new(GatedAsker {
        asked: Mutex::new(0),
        gate: Mutex::new(gate),
    });
    let vm = vm_with(
        FakePackages::prompting(prompt(Kind::Install, true)),
        FakeRuntime::with(&["manager"]),
        asker.clone(),
        thread_spawn(),
    );
    vm.run(r#"install = Plugins:Install("a")"#);
    wait_until(|| *asker.asked.lock().unwrap() == 1);
    // The install waits at "confirming" while its prompt is up.
    assert_eq!(vm.out::<String>("return install.Step:Get()"), "confirming");
    vm.run(r#"remove = Plugins:Remove("b")"#);
    std::thread::sleep(std::time::Duration::from_millis(50));
    // Nothing is removed while the install prompt is open.
    assert_eq!(vm.calls(), ["install_prompt a"]);
    open.send(()).unwrap();
    wait_until(|| vm.out(r#"return remove.Step:Get() == "done""#));
    assert_eq!(vm.calls(), ["install_prompt a", "install a", "remove b"]);
    assert_eq!(vm.out::<String>("return install.Step:Get()"), "done");
}

#[test]
fn changes_take_their_turn_in_the_order_they_were_asked() {
    let (open, gate) = mpsc::channel();
    let asker = Arc::new(GatedAsker {
        asked: Mutex::new(0),
        gate: Mutex::new(gate),
    });
    let vm = vm_with(
        FakePackages::prompting(prompt(Kind::Install, true)),
        FakeRuntime::with(&["manager"]),
        asker.clone(),
        thread_spawn(),
    );
    vm.run(r#"jobs = { Plugins:Install("a") }"#);
    wait_until(|| *asker.asked.lock().unwrap() == 1);
    // These all wait while "a" is asked; then they go in this order.
    let names = ["b", "c", "d", "e", "f", "g"];
    for name in names {
        vm.run(&format!(r#"jobs[#jobs + 1] = Plugins:Install("{name}")"#));
    }
    std::thread::sleep(std::time::Duration::from_millis(50));
    for _ in 0..=names.len() {
        open.send(()).unwrap();
    }
    wait_until(|| {
        vm.out(r#"for _, j in ipairs(jobs) do if j.Step:Get() ~= "done" then return false end end return true"#)
    });
    let installed: Vec<String> = vm
        .calls()
        .into_iter()
        .filter_map(|c| c.strip_prefix("install ").map(String::from))
        .collect();
    assert_eq!(installed, ["a", "b", "c", "d", "e", "f", "g"]);
}

#[test]
fn a_refused_change_holds_no_one_up() {
    let (open, gate) = mpsc::channel();
    let vm = vm_with(
        FakePackages::prompting(prompt(Kind::Install, true)),
        FakeRuntime::with(&["manager"]),
        Arc::new(GatedAsker {
            asked: Mutex::new(0),
            gate: Mutex::new(gate),
        }),
        thread_spawn(),
    );
    vm.run(r#"first = Plugins:Install("a")"#);
    // Refused after it took a ticket: that ticket must not block "b".
    let err = vm.error(r#"Plugins:Install("a")"#);
    assert!(err.contains("h7/busy"), "{err}");
    vm.run(r#"after = Plugins:Install("b")"#);
    open.send(()).unwrap();
    open.send(()).unwrap();
    wait_until(|| vm.out(r#"return after.Step:Get() == "done""#));
    assert_eq!(vm.out::<String>("return first.Step:Get()"), "done");
}
