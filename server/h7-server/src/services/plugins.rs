//! Plugins (apis/plugins, design spec 5.4 and 15): the `manage` scope's
//! methods, which the `/plugins` manager uses. Install, Update and Remove
//! run the Rust package engine ([`crate::pkg::engine`]) as live Jobs on
//! their own thread (one `Update()` call: one thread for all its Jobs,
//! in order); Enable writes `plugins.disabled` in `config.toml`;
//! Registry and Detail read the signed index, builds and plugin folders
//! on a shared worker ([`crate::pkg::engine::detail`]);
//! Reload, Costs, Log and Health ask the VM runtime. Nothing here reads
//! the network or waits on the runtime on the VM's thread. Enable is the
//! one wait there: it writes `config.toml` under its locks (see
//! [`PluginsManage::enable`]).
//!
//! Every method here needs the `manage` scope. Only Official plugins may
//! hold it (`apis/plugins/service.toml`); the loader refuses the others.
//!
//! The user says yes in core, never in the plugin. An install, and an
//! update that adds anything, shows the install prompt
//! ([`crate::pkg::prompt`]) through an [`Asker`], and installs only what
//! that prompt showed (`Engine::install_asked`). With no asker, such a
//! change is refused.
//!
//! Stand-ins, until the pieces they stand for land on this branch:
//! - [`Grant`] for h7-api's (M1.4);
//! - [`Runtime`] for the per-plugin VM runtime (M3.1, M3.6, M3.8);
//! - [`ReadValue`] and [`Later`] for the reactive values and Futures
//!   (M3.3, M4.1): `Get`, `State` and `Await` only, no `Changed` signal,
//!   and `Await` cannot wait yet.
//!
//! `Export`, `Get` and `All` are M4.10's ([`exports`], and the v2
//! runtime's `plugins_v2::linked`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use mlua::{Lua, LuaSerdeExt, UserData, UserDataMethods, Value};
use serde::Serialize;

use crate::pkg::engine::detail::{PluginDetail, RegistryEntry};
use crate::pkg::engine::{Engine, Reload};
use crate::pkg::job::{Job, Step};
use crate::pkg::prompt::Prompt;

pub mod exports;

pub const SCOPE_DENIED: &str = "h7/scope_denied";
pub const BAD_ARGUMENT: &str = "h7/bad_argument";
pub const NOT_FOUND: &str = "h7/not_found";
pub const TOO_MANY: &str = "h7/too_many";
pub const NOT_ASYNC: &str = "h7/not_async";
/// The user said no to the prompt, or nothing could ask them.
pub const DECLINED: &str = "h7/declined";
/// A Future that failed without a code of its own.
pub const FAILED: &str = "h7/failed";
/// The registry could not be read.
pub const UNAVAILABLE: &str = "h7/unavailable";
/// `Update()` before the registry index was read: try again soon.
pub const NOT_READY: &str = "h7/not_ready";
/// The plugin already has a change running: try again when it ends.
pub const BUSY: &str = "h7/busy";

/// The scope every method here needs.
pub const MANAGE: &str = "manage";
/// The most log lines `Log` gives.
pub const MAX_LOG: usize = 500;
/// `Log` without `n`.
pub const DEFAULT_LOG: usize = 100;
/// Install, Update and Remove calls whose jobs are not all finished, at
/// once. Each call has one thread, so an `Update()` of every plugin
/// counts once, however many updates it has.
pub const MAX_JOBS: usize = 16;
/// Threads that run Reload, Health, Enable's reload and index reads.
/// More work waits its turn.
pub const MAX_WORKERS: usize = 4;
/// A plugin's load budget (spec 7.1), as Health reports it.
pub const LOAD_BUDGET_MS: f64 = 1000.0;
/// Health warns from this share of the heap limit.
const HEAP_WARN: f64 = 0.9;

/// Stand-in for h7-api's `Grant` (M1.4): the calling plugin and the
/// scopes it holds on Plugins.
#[derive(Debug, Clone)]
pub struct Grant {
    plugin: String,
    scopes: BTreeSet<String>,
}

impl Grant {
    pub fn new(plugin: impl Into<String>, scopes: &[&str]) -> Grant {
        Grant {
            plugin: plugin.into(),
            scopes: scopes.iter().map(|s| s.to_string()).collect(),
        }
    }

    pub fn plugin(&self) -> &str {
        &self.plugin
    }

    pub fn has(&self, scope: &str) -> bool {
        self.scopes.contains(scope)
    }
}

/// `PluginState` in `Plugins.d.luau`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PluginState {
    Loaded,
    Lazy,
    Off,
    Failed,
    Blocked,
    Disabled,
    NeedsMigrate,
}

/// `EntryCost`: one handler's calls.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EntryCost {
    pub kind: String,
    pub name: String,
    pub count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub p95_ms: Option<f64>,
    pub max_ms: f64,
    /// Time spent in it in all, for "slowest handlers".
    pub total_ms: f64,
}

/// `PluginCost`: what one plugin costs now (the M3.8 profile, read by
/// `/plugins` -> Profile).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct PluginCost {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_ms: Option<f64>,
    /// What loaded it (`start (eager)`, `command:/usage`); None while it
    /// is not loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
    /// Calls of all its entries, host work left out.
    pub calls: u64,
    /// The p95 of all its calls, plugin-wide; None before the first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub p95_ms: Option<f64>,
    /// Time spent in all its entries.
    pub total_ms: f64,
    /// Reactive recomputes in the last second.
    pub recomputes_per_sec: f64,
    pub memory_bytes: u64,
    pub memory_limit: u64,
    pub entries: Vec<EntryCost>,
    pub errors: u64,
    pub overruns: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Info,
    Warn,
    Error,
}

/// `HealthCheck`: no level means it passed.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct HealthCheck {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<Level>,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

impl HealthCheck {
    pub fn ok(text: impl Into<String>) -> HealthCheck {
        HealthCheck {
            level: None,
            text: text.into(),
            code: None,
        }
    }

    pub fn at(level: Level, text: impl Into<String>) -> HealthCheck {
        HealthCheck {
            level: Some(level),
            ..HealthCheck::ok(text)
        }
    }

    pub fn code(mut self, code: impl Into<String>) -> HealthCheck {
        self.code = Some(code.into());
        self
    }
}

/// What the VM runtime tells the manager and does for it. A stand-in
/// port until the runtime (M3.x) implements it.
///
/// `state`, `costs` and `log` are called on the VM's thread (Enable,
/// Reload and Log check the name with `state`; Costs and Log read on
/// each `Get`). They must answer from a snapshot and never wait: not on
/// a reload, a load or the per-name order `reload` keeps.
pub trait Runtime: Send + Sync {
    /// The plugin's state and why it is not loaded; None: no such plugin.
    fn state(&self, name: &str) -> Option<(PluginState, Option<String>)>;
    /// Every plugin's costs, by name.
    fn costs(&self) -> BTreeMap<String, PluginCost>;
    /// Its last `n` log lines, oldest first.
    fn log(&self, name: &str, n: usize) -> Vec<String>;
    /// Loads, reloads or unloads `name` to match its folder and
    /// `config.toml`. The other plugins keep running. Calls for the same
    /// name can overlap: Enable and Reload run it on any shared worker,
    /// and the engine's [`reload_hook`] on a job's thread. The runtime
    /// must take them one at a time per name.
    fn reload(&self, name: &str) -> Result<(), String>;
    /// The checks only the runtime can make: the plugin's own `health()`,
    /// the programs it runs.
    fn checks(&self, name: &str) -> Vec<HealthCheck>;
}

/// The package engine, as the manage writes use it. [`Engine`] is the
/// real one; each call finishes the job it is given.
pub trait Packages: Send + Sync {
    fn install_prompt(&self, name: &str) -> Result<Option<Prompt>, String>;
    fn install_asked(&self, name: &str, asked: &Prompt, job: &Job) -> Result<Vec<String>, String>;
    fn update_prompt(&self, name: &str) -> Result<Option<Prompt>, String>;
    fn update_asked(&self, name: &str, asked: &Prompt, job: &Job) -> Result<Vec<String>, String>;
    /// The plugins with an update allowed, by the newest index read (a
    /// refresh, or the read an install or update plans from). Never
    /// fetches. None: no index was read yet. Err: that read failed.
    fn known_updates(&self) -> Option<Result<Vec<String>, String>>;
    /// Reads the index again (from the network).
    fn refresh(&self) -> Result<(), String>;
    fn remove(&self, name: &str, job: &Job) -> Result<Vec<String>, String>;
    /// Every plugin a fresh read of the index has, at its newest version
    /// this H7 runs. Errors start with their code (`h7/unavailable`).
    fn registry(&self) -> Result<Vec<RegistryEntry>, String> {
        Err("h7/unavailable: no registry here".into())
    }
    /// One plugin's detail page, at `version` or the newest. Errors start
    /// with their code (`h7/plugin_unknown`, `h7/unavailable`).
    fn detail(
        &self,
        name: &str,
        _version: Option<&semver::Version>,
    ) -> Result<PluginDetail, String> {
        Err(format!("h7/unavailable: no detail of {name} here"))
    }
}

impl Packages for Engine {
    fn install_prompt(&self, name: &str) -> Result<Option<Prompt>, String> {
        Engine::install_prompt(self, name)
    }

    fn install_asked(&self, name: &str, asked: &Prompt, job: &Job) -> Result<Vec<String>, String> {
        Engine::install_asked(self, name, asked, job)
    }

    fn update_prompt(&self, name: &str) -> Result<Option<Prompt>, String> {
        Engine::update_prompt(self, name)
    }

    fn update_asked(&self, name: &str, asked: &Prompt, job: &Job) -> Result<Vec<String>, String> {
        Engine::update_asked(self, name, asked, job)
    }

    fn known_updates(&self) -> Option<Result<Vec<String>, String>> {
        Engine::known_updates(self).map(|r| r.map(|u| u.into_iter().map(|u| u.0).collect()))
    }

    fn refresh(&self) -> Result<(), String> {
        self.index().map(|_| ())
    }

    fn remove(&self, name: &str, job: &Job) -> Result<Vec<String>, String> {
        Engine::remove(self, name, job)
    }

    fn registry(&self) -> Result<Vec<RegistryEntry>, String> {
        Engine::registry(self)
    }

    fn detail(
        &self,
        name: &str,
        version: Option<&semver::Version>,
    ) -> Result<PluginDetail, String> {
        Engine::detail(self, name, version)
    }
}

/// The engine's reload hook for `runtime`: a changed folder is loaded,
/// reloaded or unloaded there.
pub fn reload_hook(runtime: Arc<dyn Runtime>) -> Reload {
    Box::new(move |name| runtime.reload(name))
}

/// Shows a prompt in core (the TUI's prompt card) and waits for the
/// user's answer. Called on a job's thread, never on a VM's.
/// [`PluginsManage`] makes the calls one at a time, never at once.
pub trait Asker: Send + Sync {
    /// Whether a prompt can be shown at all. When none can, a change
    /// that needs a yes fails: the user did not say no.
    fn can_ask(&self) -> bool {
        true
    }
    fn ask(&self, prompt: &Prompt) -> bool;
}

/// Asks no one: what runs until the prompt card is wired.
pub struct NoAsker;

impl Asker for NoAsker {
    fn can_ask(&self) -> bool {
        false
    }

    fn ask(&self, _: &Prompt) -> bool {
        false
    }
}

/// Runs work off the VM's thread.
pub type Spawn = Arc<dyn Fn(Box<dyn FnOnce() + Send>) -> std::io::Result<()> + Send + Sync>;

/// A thread per piece of work.
pub fn thread_spawn() -> Spawn {
    Arc::new(|work| {
        std::thread::Builder::new()
            .name("h7-plugins".into())
            .spawn(work)
            .map(|_| ())
    })
}

/// Work for the shared workers, and what to do if none can start.
struct Task {
    run: Box<dyn FnOnce() + Send>,
    fail: Box<dyn FnOnce(String) + Send>,
}

/// The shared workers' queue.
#[derive(Default)]
struct Queue {
    tasks: VecDeque<Task>,
    workers: usize,
}

/// A worker: runs queued tasks until there are none.
fn work_through(queue: &Mutex<Queue>) {
    loop {
        let task = {
            let mut q = locked(queue);
            match q.tasks.pop_front() {
                Some(task) => task,
                None => {
                    q.workers -= 1;
                    return;
                }
            }
        };
        // Each task settles its own panic; this keeps the worker going.
        let _ = catch_unwind(AssertUnwindSafe(task.run));
    }
}

/// Turns in the order they were taken. Each Install, Update and Remove
/// call takes a ticket on the VM's thread; its own thread then waits for
/// that ticket's turn. A plain lock would not keep that order.
#[derive(Default)]
struct Turns {
    served: Mutex<Served>,
    moved: Condvar,
}

#[derive(Default)]
struct Served {
    next: u64,
    /// The ticket whose turn it is.
    now: u64,
    /// Later tickets that already ended, or were dropped unused.
    ended: BTreeSet<u64>,
}

impl Turns {
    fn take(self: &Arc<Self>) -> Ticket {
        let mut served = locked(&self.served);
        let number = served.next;
        served.next += 1;
        Ticket {
            turns: self.clone(),
            number,
        }
    }
}

/// A place in [`Turns`]. Dropping it ends its turn, or gives up a turn
/// that never came, so a job that never ran holds no one up.
struct Ticket {
    turns: Arc<Turns>,
    number: u64,
}

impl Ticket {
    /// Waits for this ticket's turn. Returns at once while it has it.
    fn wait(&self) {
        let mut served = locked(&self.turns.served);
        while served.now != self.number {
            served = self
                .turns
                .moved
                .wait(served)
                .unwrap_or_else(|p| p.into_inner());
        }
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut served = locked(&self.turns.served);
        served.ended.insert(self.number);
        loop {
            let now = served.now;
            if !served.ended.remove(&now) {
                break;
            }
            served.now += 1;
        }
        drop(served);
        self.turns.moved.notify_all();
    }
}

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// What a panicking job or Future ends with.
fn internal(what: &str) -> String {
    format!("{FAILED}: {what} stopped on an internal error")
}

/// The host of the manage methods, shared by every plugin's VM.
pub struct PluginsManage {
    home: PathBuf,
    packages: Arc<dyn Packages>,
    runtime: Arc<dyn Runtime>,
    asker: Arc<dyn Asker>,
    /// Install, update and remove jobs take turns, in the order they
    /// were asked: each plans, asks and applies before the next starts.
    /// So the prompt card shows one prompt, and no prompt is made from a
    /// plan another job is changing.
    turns: Arc<Turns>,
    spawn: Spawn,
    /// The jobs of each Install, Update and Remove call not yet ended.
    jobs: Mutex<Vec<Vec<Job>>>,
    queue: Arc<Mutex<Queue>>,
    /// The registry index reads, at most one queued or running.
    index: Arc<IndexRead>,
}

/// The registry index reads `Update()` queues. What a read found, or
/// why it failed, the package engine keeps ([`Packages::known_updates`]).
#[derive(Default)]
struct IndexRead {
    /// A read is queued or running: another is not queued.
    busy: AtomicBool,
}

impl IndexRead {
    fn ended(&self) {
        self.busy.store(false, Ordering::Release);
    }
}

fn thrown(code: &str, message: impl std::fmt::Display) -> mlua::Error {
    mlua::Error::runtime(format!("{code}: {message}"))
}

fn bad_argument(message: impl std::fmt::Display) -> mlua::Error {
    thrown(BAD_ARGUMENT, message)
}

/// A finished Future's result, or its error text.
type Outcome = Result<serde_json::Value, String>;

impl PluginsManage {
    pub fn new(
        home: &Path,
        packages: Arc<dyn Packages>,
        runtime: Arc<dyn Runtime>,
        asker: Arc<dyn Asker>,
        spawn: Spawn,
    ) -> PluginsManage {
        let manage = PluginsManage {
            home: home.to_path_buf(),
            packages,
            runtime,
            asker,
            turns: Arc::default(),
            spawn,
            jobs: Mutex::new(Vec::new()),
            queue: Arc::default(),
            index: Arc::default(),
        };
        // So the first `Update()` after a start finds an index.
        manage.read_index();
        manage
    }

    /// Queues a read of the registry index, unless one is queued or
    /// running already.
    fn read_index(&self) {
        if self.index.busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let (packages, index, failed) = (
            self.packages.clone(),
            self.index.clone(),
            self.index.clone(),
        );
        self.queue(
            move || {
                // A failed read is kept by the engine; Update() reports it.
                let _ = catch_unwind(AssertUnwindSafe(|| packages.refresh()));
                index.ended();
            },
            move |_| failed.ended(),
        );
    }

    fn may(grant: &Grant, method: &str) -> mlua::Result<()> {
        if grant.has(MANAGE) {
            return Ok(());
        }
        Err(thrown(
            SCOPE_DENIED,
            format!("Plugins:{method} needs the manage scope"),
        ))
    }

    fn named(method: &str, name: &str) -> mlua::Result<()> {
        if h7_manifest::valid_name(name) {
            return Ok(());
        }
        Err(bad_argument(format!(
            "Plugins:{method}: {name:?} is not a plugin name"
        )))
    }

    fn known(&self, method: &str, name: &str) -> mlua::Result<()> {
        Self::named(method, name)?;
        if self.runtime.state(name).is_some() {
            return Ok(());
        }
        Err(thrown(
            NOT_FOUND,
            format!("Plugins:{method}: no plugin is named {name}"),
        ))
    }

    /// Counts `new` as one running call, and returns the jobs counted.
    /// A plugin has one change at a time: a job for a plugin with one
    /// running is refused, or with `skip` left out. Too many calls at
    /// once are refused.
    fn reserve(&self, method: &str, new: Vec<Job>, skip: bool) -> mlua::Result<Vec<Job>> {
        let mut runs = locked(&self.jobs);
        let running = |j: &Job| !j.state().step.finished();
        runs.retain(|run| run.iter().any(running));
        let busy = |job: &Job| {
            runs.iter()
                .flatten()
                .any(|j| j.name == job.name && running(j))
        };
        let new: Vec<Job> = if skip {
            new.into_iter().filter(|job| !busy(job)).collect()
        } else if let Some(job) = new.iter().find(|job| busy(job)) {
            return Err(thrown(
                BUSY,
                format!(
                    "Plugins:{method}: {} is already being changed; try again when that ends",
                    job.name
                ),
            ));
        } else {
            new
        };
        if new.is_empty() {
            return Ok(new);
        }
        if runs.len() >= MAX_JOBS {
            return Err(thrown(
                TOO_MANY,
                format!("{MAX_JOBS} plugin changes at most run at once; try again when one ends"),
            ));
        }
        runs.push(new.clone());
        Ok(new)
    }

    /// Runs `work` for each of `jobs`, in order, on one thread off the
    /// VM's. A panic fails that job, so it never holds its slot.
    fn run(&self, jobs: &[Job], mut work: impl FnMut(&Job) + Send + 'static) {
        if jobs.is_empty() {
            return;
        }
        let mine = jobs.to_vec();
        let started = (self.spawn)(Box::new(move || {
            for job in &mine {
                if catch_unwind(AssertUnwindSafe(|| work(job))).is_err() {
                    job.fail(internal("the change"));
                }
            }
        }));
        if let Err(e) = started {
            for job in jobs {
                job.fail(format!("could not start: {e}"));
            }
        }
    }

    /// Queues `run` for the shared workers, starting one if fewer than
    /// [`MAX_WORKERS`] run. `fail` gets why if none could start.
    fn queue(
        &self,
        run: impl FnOnce() + Send + 'static,
        fail: impl FnOnce(String) + Send + 'static,
    ) {
        let mut q = locked(&self.queue);
        q.tasks.push_back(Task {
            run: Box::new(run),
            fail: Box::new(fail),
        });
        if q.workers >= MAX_WORKERS {
            return;
        }
        q.workers += 1;
        drop(q);
        let queue = self.queue.clone();
        let Err(e) = (self.spawn)(Box::new(move || work_through(&queue))) else {
            return;
        };
        let stranded: Vec<Task> = {
            let mut q = locked(&self.queue);
            q.workers -= 1;
            // A running worker still takes them.
            if q.workers > 0 {
                return;
            }
            q.tasks.drain(..).collect()
        };
        for task in stranded {
            (task.fail)(format!("could not start: {e}"));
        }
    }

    /// Starts `work` as a new job for `name`, unless `name` has one
    /// running or too many run.
    fn start(
        &self,
        method: &str,
        name: &str,
        work: impl FnMut(&Job) + Send + 'static,
    ) -> mlua::Result<Job> {
        let jobs = self.reserve(method, vec![Job::new(name)], false)?;
        self.run(&jobs, work);
        Ok(jobs[0].clone())
    }

    /// Runs `work` on a shared worker; its outcome resolves the Later.
    /// A panic fails it.
    fn later(&self, work: impl FnOnce() -> Outcome + Send + 'static) -> Later {
        let slot: Arc<Mutex<Option<Outcome>>> = Arc::new(Mutex::new(None));
        let (fill, failed) = (slot.clone(), slot.clone());
        self.queue(
            move || {
                let outcome =
                    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|_| Err(internal("it")));
                *locked(&fill) = Some(outcome);
            },
            move |e| *locked(&failed) = Some(Err(e)),
        );
        Later(Box::new(move || match &*locked(&slot) {
            None => Poll::Pending,
            Some(Ok(v)) => Poll::Done(v.clone()),
            Some(Err(e)) => Poll::Failed(e.clone()),
        }))
    }

    /// `Plugins:Install(name)`.
    pub fn install(&self, grant: &Grant, name: &str) -> mlua::Result<Job> {
        Self::may(grant, "Install")?;
        Self::named("Install", name)?;
        let (packages, asker, ticket) =
            (self.packages.clone(), self.asker.clone(), self.turns.take());
        let owned = name.to_string();
        self.start("Install", name, move |job| {
            ticket.wait();
            let prompt = packages.install_prompt(&owned);
            let result = asked(&*asker, prompt, job, |p| {
                packages.install_asked(&owned, p, job)
            });
            settle(job, result);
        })
    }

    /// `Plugins:Update(name?)`: nil updates every plugin with an update
    /// and no change running. Each update asks only when it adds anything.
    pub fn update(&self, grant: &Grant, name: Option<&str>) -> mlua::Result<Vec<Job>> {
        Self::may(grant, "Update")?;
        let skip = name.is_none();
        let names = match name {
            Some(name) => {
                Self::named("Update", name)?;
                vec![name.to_string()]
            }
            // Never fetch on the VM's thread: use what the newest read of
            // the index found, and read it again for the next call. A
            // failed newest read wins over an older list: that list may
            // no longer be true, or no longer verify.
            None => {
                let known = self.packages.known_updates();
                self.read_index();
                match known {
                    Some(names) => {
                        names.map_err(|e| thrown(FAILED, format!("Plugins:Update: {e}")))?
                    }
                    None => {
                        return Err(thrown(
                            NOT_READY,
                            "Plugins:Update: the registry is still being read; try again in a moment",
                        ));
                    }
                }
            }
        };
        // One thread walks the jobs in order: they take turns anyway.
        let jobs = self.reserve("Update", names.iter().map(Job::new).collect(), skip)?;
        // One ticket for the call: its jobs keep the turn until all end.
        let (packages, asker, ticket) =
            (self.packages.clone(), self.asker.clone(), self.turns.take());
        self.run(&jobs, move |job| {
            ticket.wait();
            let prompt = packages.update_prompt(&job.name);
            let result = asked(&*asker, prompt, job, |p| {
                packages.update_asked(&job.name, p, job)
            });
            settle(job, result);
        });
        Ok(jobs)
    }

    /// `Plugins:Remove(name)`. A plugin cannot remove itself.
    pub fn remove(&self, grant: &Grant, name: &str) -> mlua::Result<Job> {
        Self::may(grant, "Remove")?;
        Self::named("Remove", name)?;
        if name == grant.plugin() {
            return Err(bad_argument(
                "Plugins:Remove: a plugin cannot remove itself",
            ));
        }
        let (packages, ticket) = (self.packages.clone(), self.turns.take());
        let owned = name.to_string();
        self.start("Remove", name, move |job| {
            // A remove can change what an open install prompt needs.
            ticket.wait();
            settle(job, packages.remove(&owned, job));
        })
    }

    /// `Plugins:Enable(name, on)`: writes `plugins.disabled`, then the
    /// runtime loads or unloads it.
    ///
    /// The write runs on the VM's thread and can block it: it waits for
    /// any other `config.toml` write in this process (no time limit),
    /// then for `config.toml.lock` (up to 5 s). Usually it takes
    /// milliseconds.
    pub fn enable(&self, grant: &Grant, name: &str, on: &Value) -> mlua::Result<()> {
        Self::may(grant, "Enable")?;
        // A missing or "false" `on` never turns a plugin off by mistake.
        let Value::Boolean(on) = *on else {
            return Err(bad_argument(
                "Plugins:Enable(name, on): on must be true or false",
            ));
        };
        if name == "builtin" {
            return Err(bad_argument(
                "Plugins:Enable: builtin is part of H7 and cannot be turned off",
            ));
        }
        self.known("Enable", name)?;
        if !on && name == grant.plugin() {
            return Err(bad_argument(
                "Plugins:Enable: a plugin cannot turn itself off",
            ));
        }
        h7_core::config::set_disabled(&self.home, name, !on)
            .map_err(|e| thrown(FAILED, format!("Plugins:Enable: {e}")))?;
        let runtime = self.runtime.clone();
        let owned = name.to_string();
        // A failed load is the runtime's to report, as at start.
        let _ = self.later(move || {
            runtime
                .reload(&owned)
                .map(|()| serde_json::Value::Bool(true))
        });
        Ok(())
    }

    /// `Plugins:Reload(name)`: true once reloaded; failed with why.
    pub fn reload(&self, grant: &Grant, name: &str) -> mlua::Result<Later> {
        Self::may(grant, "Reload")?;
        self.known("Reload", name)?;
        let runtime = self.runtime.clone();
        let owned = name.to_string();
        Ok(self.later(move || {
            runtime
                .reload(&owned)
                .map(|()| serde_json::Value::Bool(true))
        }))
    }

    /// `Plugins:Costs()`: each `Get` reads them now.
    pub fn costs(&self, grant: &Grant) -> mlua::Result<ReadValue> {
        Self::may(grant, "Costs")?;
        let runtime = self.runtime.clone();
        Ok(ReadValue(Box::new(move |lua| {
            to_lua(lua, &runtime.costs())
        })))
    }

    /// `Plugins:Log(name, n?)`: its last n lines, oldest first.
    pub fn log(&self, grant: &Grant, name: &str, n: Option<f64>) -> mlua::Result<ReadValue> {
        Self::may(grant, "Log")?;
        self.known("Log", name)?;
        let n = match n {
            None => DEFAULT_LOG,
            Some(n) if n.fract() == 0.0 && (1.0..=MAX_LOG as f64).contains(&n) => n as usize,
            Some(n) => {
                return Err(bad_argument(format!(
                    "Plugins:Log: n must be a whole number from 1 to {MAX_LOG}, not {n}"
                )));
            }
        };
        let runtime = self.runtime.clone();
        let owned = name.to_string();
        Ok(ReadValue(Box::new(move |lua| {
            let lines = runtime.log(&owned, n);
            let table = lua.create_sequence_from(lines)?;
            table.set_metatable(Some(lua.array_metatable()))?;
            Ok(Value::Table(table))
        })))
    }

    /// `Plugins:Registry()`: resolves with every registry plugin, read
    /// afresh off the VM's thread; fails `h7/unavailable` when the index
    /// cannot be read.
    pub fn registry(&self, grant: &Grant) -> mlua::Result<Later> {
        Self::may(grant, "Registry")?;
        let packages = self.packages.clone();
        Ok(self.later(move || {
            let entries = packages
                .registry()
                .map_err(|e| coded(UNAVAILABLE, "Registry", e))?;
            serde_json::to_value(entries).map_err(|e| e.to_string())
        }))
    }

    /// `Plugins:Detail(name, version?)`: resolves with the plugin's detail
    /// page; fails `h7/plugin_unknown` for no such plugin or version, and
    /// `h7/unavailable` when it needs the registry and cannot read it.
    pub fn detail(&self, grant: &Grant, name: &Value, version: &Value) -> mlua::Result<Later> {
        Self::may(grant, "Detail")?;
        let Value::String(name) = name else {
            return Err(bad_argument(format!(
                "Plugins:Detail: {} is not a plugin name",
                shown(name)
            )));
        };
        let name = name.to_str()?.to_string();
        Self::named("Detail", &name)?;
        let version = match version {
            Value::Nil => None,
            Value::String(v) => {
                Some(semver::Version::parse(&v.to_string_lossy()).map_err(|_| {
                    bad_argument(format!(
                        "Plugins:Detail: {:?} is not a version like 1.2.0",
                        v.to_string_lossy()
                    ))
                })?)
            }
            other => {
                return Err(bad_argument(format!(
                    "Plugins:Detail: version is a string like \"1.2.0\", not {}",
                    shown(other)
                )));
            }
        };
        let packages = self.packages.clone();
        Ok(self.later(move || {
            let detail = (packages.detail(&name, version.as_ref()))
                .map_err(|e| coded(FAILED, "Detail", e))?;
            serde_json::to_value(detail).map_err(|e| e.to_string())
        }))
    }

    /// `Plugins:Health(name)`: H7's checks, then the runtime's.
    pub fn health(&self, grant: &Grant, name: &str) -> mlua::Result<Later> {
        Self::may(grant, "Health")?;
        Self::named("Health", name)?;
        let runtime = self.runtime.clone();
        let owned = name.to_string();
        Ok(self.later(move || {
            let checks = health(&*runtime, &owned)?;
            serde_json::to_value(checks).map_err(|e| e.to_string())
        }))
    }
}

/// `error` as a Future's error text for `Plugins:{method}`: its own code
/// if it starts with one, else `code`.
fn coded(code: &str, method: &str, error: String) -> String {
    let own =
        (error.split_once(':')).is_some_and(|(c, _)| c.starts_with("h7/") && !c.contains(' '));
    match own {
        true => error,
        false => format!("{code}: Plugins:{method}: {error}"),
    }
}

/// A Lua value as an argument error names it.
fn shown(value: &Value) -> String {
    match value {
        Value::String(s) => format!("{:?}", s.to_string_lossy()),
        other => format!("a {}", other.type_name()),
    }
}

/// Asks the user about `prompt` when it needs a yes, then `apply`s it.
/// Nothing to change finishes the job as done. The job waits at
/// "confirming" while the prompt is up; a no ends it "declined", with no
/// error. With no prompt to show, the change fails.
fn asked(
    asker: &dyn Asker,
    prompt: Result<Option<Prompt>, String>,
    job: &Job,
    apply: impl FnOnce(&Prompt) -> Result<Vec<String>, String>,
) -> Result<Vec<String>, String> {
    let Some(prompt) = prompt? else {
        job.step(Step::Done);
        return Ok(Vec::new());
    };
    if prompt.needed {
        if !asker.can_ask() {
            return Err(format!(
                "{DECLINED}: no prompt could ask the user; nothing was changed"
            ));
        }
        job.step(Step::Confirming);
        if !asker.ask(&prompt) {
            job.decline();
            return Ok(Vec::new());
        }
    }
    apply(&prompt)
}

/// Ends `job` as `result` says, if the engine did not already.
fn settle(job: &Job, result: Result<Vec<String>, String>) {
    match result {
        Ok(_) => job.step(Step::Done),
        Err(e) => job.fail(e),
    }
}

fn ms(ms: f64) -> String {
    format!("{ms:.1} ms")
}

/// A plugin's health: its state, its faults, its heap, then the checks
/// only the runtime can make.
pub fn health(runtime: &dyn Runtime, name: &str) -> Result<Vec<HealthCheck>, String> {
    let Some((state, why)) = runtime.state(name) else {
        return Err(format!("{NOT_FOUND}: no plugin is named {name}"));
    };
    let why = why.unwrap_or_default();
    let cost = runtime.costs().remove(name);
    let mut checks = Vec::new();
    checks.push(match state {
        PluginState::Loaded => match cost.as_ref().and_then(|c| c.load_ms) {
            Some(t) if t > LOAD_BUDGET_MS => HealthCheck::at(
                Level::Warn,
                format!(
                    "loaded in {}, over its budget of {LOAD_BUDGET_MS:.0} ms",
                    ms(t)
                ),
            ),
            Some(t) => HealthCheck::ok(format!(
                "loaded in {} (budget {LOAD_BUDGET_MS:.0} ms)",
                ms(t)
            )),
            None => HealthCheck::ok("loaded"),
        },
        PluginState::Lazy => {
            HealthCheck::at(Level::Info, "not loaded yet: it loads when first used")
        }
        PluginState::Disabled => HealthCheck::at(Level::Info, "turned off"),
        PluginState::Off => HealthCheck::at(Level::Info, format!("off: {why}")),
        PluginState::Failed => {
            HealthCheck::at(Level::Error, format!("failed to load: {why}")).code("h7/load_failed")
        }
        PluginState::Blocked => HealthCheck::at(Level::Error, format!("blocked: {why}")),
        PluginState::NeedsMigrate => {
            HealthCheck::at(Level::Warn, format!("needs `h7 plugin migrate`: {why}"))
        }
    });
    if let Some(cost) = cost {
        let faults = format!(
            "{} errors, {} overruns since start",
            cost.errors, cost.overruns
        );
        checks.push(if cost.errors + cost.overruns == 0 {
            HealthCheck::ok(faults)
        } else {
            HealthCheck::at(Level::Warn, faults)
        });
        if cost.memory_limit > 0 {
            let mib = |b: u64| b as f64 / (1024.0 * 1024.0);
            let heap = format!(
                "heap {:.1} / {:.0} MiB",
                mib(cost.memory_bytes),
                mib(cost.memory_limit)
            );
            let share = cost.memory_bytes as f64 / cost.memory_limit as f64;
            checks.push(if share >= HEAP_WARN {
                HealthCheck::at(Level::Warn, heap)
            } else {
                HealthCheck::ok(heap)
            });
        }
    }
    checks.extend(runtime.checks(name));
    Ok(checks)
}

fn to_lua<T: Serialize>(lua: &Lua, value: &T) -> mlua::Result<Value> {
    let options = mlua::serde::SerializeOptions::new()
        .serialize_none_to_null(false)
        .serialize_unit_to_null(false);
    lua.to_value_with(value, options)
}

/// Stand-in for a core-owned `ReadValue` (M3.3): `Get` only.
pub struct ReadValue(Box<Read>);

/// What a `ReadValue` reads on each `Get`.
type Read = dyn Fn(&Lua) -> mlua::Result<Value>;

impl UserData for ReadValue {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Get", |lua, this, ()| (this.0)(lua));
    }
}

enum Poll {
    Pending,
    Done(serde_json::Value),
    Failed(String),
}

/// Stand-in for a `Future` (M4.1's Tasks): `State`, and `Await` once it
/// is no longer pending. Awaiting a pending one is refused, as it cannot
/// park the task yet.
pub struct Later(Box<dyn Fn() -> Poll>);

impl Later {
    fn of_job(job: &Job) -> Later {
        let job = job.clone();
        Later(Box::new(move || match job.state().step {
            Step::Done => Poll::Done(serde_json::Value::Bool(true)),
            Step::Declined | Step::Failed => Poll::Done(serde_json::Value::Bool(false)),
            _ => Poll::Pending,
        }))
    }
}

/// An `H7Error` value for `text`: its leading code, if it has one.
fn error_value(lua: &Lua, text: &str) -> mlua::Result<Value> {
    let code = text
        .split_once(':')
        .map(|(c, _)| c.trim())
        .filter(|c| c.starts_with("h7/") && !c.contains(' '))
        .unwrap_or(FAILED);
    let error = lua.create_table()?;
    error.set("code", code)?;
    error.set("message", text)?;
    Ok(Value::Table(error))
}

impl UserData for Later {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("State", |_, this, ()| {
            Ok(match (this.0)() {
                Poll::Pending => "pending",
                Poll::Done(_) => "done",
                Poll::Failed(_) => "failed",
            })
        });
        methods.add_method("Await", |lua, this, ()| match (this.0)() {
            Poll::Pending => Err(thrown(
                NOT_ASYNC,
                "Future:Await: it is still pending; check State first",
            )),
            Poll::Done(v) => Ok((to_lua(lua, &v)?, Value::Nil)),
            Poll::Failed(e) => Ok((Value::Nil, error_value(lua, &e)?)),
        });
    }
}

/// A `Job` as Luau sees it: `Name`, live `Step` and `Error`, and `Done`.
fn job_value(lua: &Lua, job: &Job) -> mlua::Result<Value> {
    let table = lua.create_table()?;
    table.set("Name", job.name.as_str())?;
    let step = job.clone();
    table.set(
        "Step",
        ReadValue(Box::new(move |lua| {
            lua.create_string(step.state().step.as_str())
                .map(Value::String)
        })),
    )?;
    let error = job.clone();
    table.set(
        "Error",
        ReadValue(Box::new(move |lua| match error.state().error {
            Some(e) => lua.create_string(e).map(Value::String),
            None => Ok(Value::Nil),
        })),
    )?;
    table.set("Done", Later::of_job(job))?;
    table.set_readonly(true);
    Ok(Value::Table(table))
}

/// The manage methods of `Plugins`, for the plugin holding `grant`.
pub struct Service {
    pub host: Arc<PluginsManage>,
    pub grant: Grant,
}

impl UserData for Service {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Install", |lua, this, name: String| {
            job_value(lua, &this.host.install(&this.grant, &name)?)
        });
        // Update(name) is one Job; Update() a Job for each update.
        methods.add_method("Update", |lua, this, name: Option<String>| {
            let jobs = this.host.update(&this.grant, name.as_deref())?;
            if name.is_some() {
                return match jobs.first() {
                    Some(job) => job_value(lua, job),
                    None => Err(thrown(FAILED, "Plugins:Update: no job was started")),
                };
            }
            let table = lua.create_table()?;
            for job in &jobs {
                table.push(job_value(lua, job)?)?;
            }
            table.set_metatable(Some(lua.array_metatable()))?;
            Ok(Value::Table(table))
        });
        methods.add_method("Remove", |lua, this, name: String| {
            job_value(lua, &this.host.remove(&this.grant, &name)?)
        });
        methods.add_method("Enable", |_, this, (name, on): (String, Value)| {
            this.host.enable(&this.grant, &name, &on)
        });
        methods.add_method("Reload", |_, this, name: String| {
            this.host.reload(&this.grant, &name)
        });
        methods.add_method("Costs", |_, this, ()| this.host.costs(&this.grant));
        methods.add_method("Log", |_, this, (name, n): (String, Option<f64>)| {
            this.host.log(&this.grant, &name, n)
        });
        methods.add_method("Health", |_, this, name: String| {
            this.host.health(&this.grant, &name)
        });
        methods.add_method("Registry", |_, this, ()| this.host.registry(&this.grant));
        methods.add_method("Detail", |_, this, (name, version): (Value, Value)| {
            this.host.detail(&this.grant, &name, &version)
        });
    }
}

#[cfg(test)]
mod tests;
