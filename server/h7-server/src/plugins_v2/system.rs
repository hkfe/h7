//! The capability hosts of [`crate::services`] wired to v2 plugins:
//! Backends, Exec, Git, Workspace and Approvals (with the approval gate).
//!
//! - Their tables are written here over the hosts' Rust methods, as
//!   [`super::wired`] does for the others.
//! - A method that returns a Future (`Exec:Run`, `Git:Status`, ...) runs
//!   on a thread of its own ([`later`]): the plugin's worker thread, which
//!   other plugins share, never waits for git or a program. Its answer
//!   settles the Future in the plugin's VM.
//! - A live value (`Git:Watch`, `Backends.All`, `Workspace.Folders`,
//!   `Approvals.Pending`) is a host value of the VM over a
//!   `tokio::sync::watch` receiver; the runtime's pump asks
//!   [`Watches::changed`] each time, so a change redraws what reads it.
//! - `Approvals:Narrow` runs the plugin's narrower in its VM for the gate
//!   ([`Both`]), with the v1 hooks, until the deadline core gives.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use h7_api::Grant;
use h7_api::error::{bad_argument, thrown};
use h7_api::rt::{Entry, Fault, VmHandle};
use h7_core::gate::{GateRequest, Policy, Verdicts};
use h7_lua::error::H7Error;
use mlua::{Function, Lua, LuaSerdeExt, Table, Value};
use tokio::sync::watch;

use super::Inner;
use super::wired::{Core, method, prop, session_handle, table};
use crate::git::GitStatus;
use crate::git::status::Worktree;
use crate::services::approvals::{
    ApprovalRequest, ApprovalsHost, ApprovalsPolicy, Outcome, PendingApproval, ToolCall, Verdict,
};
use crate::services::backends::{BackendInfo, BackendsHost, Choice};
use crate::services::exec::{ExecParams, RunResult, RunSpec};
use crate::services::git::Places as GitPlaces;
use crate::services::sessions::{SessionsService, limits_table};
use crate::services::tasks::{self, Promise};
use crate::services::workspace::{Folder, plain_name};
use crate::services::{Caller, value};

/// The live values each plugin reads, by plugin: each says whether its
/// value changed since it was last asked, or that the value is gone.
#[derive(Clone, Default)]
pub struct Watches(Arc<Mutex<BTreeMap<String, Vec<Changed>>>>);

/// Whether one live value changed since it was last asked; `None` once
/// the value is gone (the VM freed it), which drops it from [`Watches`].
type Changed = Box<dyn FnMut() -> Option<bool> + Send>;

impl Watches {
    fn add(&self, plugin: &str, changed: impl FnMut() -> Option<bool> + Send + 'static) {
        (self.0.lock().unwrap_or_else(|e| e.into_inner()))
            .entry(plugin.to_string())
            .or_default()
            .push(Box::new(changed));
    }

    /// Whether any value changed since the last call. Values that are
    /// gone are dropped, and with them their receivers.
    pub fn changed(&self) -> bool {
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut any = false;
        for list in all.values_mut() {
            list.retain_mut(|changed| match changed() {
                Some(c) => {
                    any |= c;
                    true
                }
                None => false,
            });
        }
        all.retain(|_, list| !list.is_empty());
        any
    }

    /// How many live values plugin `plugin` reads now.
    #[cfg(test)]
    fn count(&self, plugin: &str) -> usize {
        let all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        all.get(plugin).map_or(0, Vec::len)
    }

    /// Plugin `plugin` stopped: its values go.
    pub fn close(&self, plugin: &str) {
        (self.0.lock().unwrap_or_else(|e| e.into_inner())).remove(plugin);
    }
}

/// What [`Watches`] asks of one live value: its own receiver, kept only
/// while the VM holds the value's getter (`alive`).
fn watch_entry<T: Send + Sync + 'static>(
    rx: &watch::Receiver<T>,
    alive: Weak<()>,
) -> impl FnMut() -> Option<bool> + Send + 'static {
    let mut seen = rx.clone();
    seen.mark_unchanged();
    move || {
        alive.upgrade()?;
        let changed = seen.has_changed().unwrap_or(false);
        if changed {
            seen.mark_unchanged();
        }
        Some(changed)
    }
}

/// Keeps `rx` in the VM's live values while the returned token is held:
/// for read values made by hand over `rx` that hold the token.
pub(super) fn keep_alive<T: Send + Sync + 'static>(
    core: &Core,
    plugin: &str,
    rx: &watch::Receiver<T>,
) -> Arc<()> {
    let alive = Arc::new(());
    core.watches
        .add(plugin, watch_entry(rx, Arc::downgrade(&alive)));
    alive
}

/// A host value of the VM over `rx`, each read made into Luau by `to_lua`.
/// Once the VM frees the value, its getter (and `rx`) goes, and so does
/// its entry in [`Watches`]: no receiver is left, so a watcher that runs
/// while someone listens (Git's) can stop.
pub(super) fn live<T: Clone + Send + Sync + 'static>(
    lua: &Lua,
    core: &Core,
    plugin: &str,
    rx: watch::Receiver<T>,
    to_lua: impl Fn(&Lua, &T) -> mlua::Result<Value> + 'static,
) -> mlua::Result<Value> {
    let alive = Arc::new(());
    core.watches
        .add(plugin, watch_entry(&rx, Arc::downgrade(&alive)));
    let get = lua.create_function(move |lua, ()| {
        let _alive = &alive;
        let now = rx.borrow().clone();
        to_lua(lua, &now)
    })?;
    value::read_value(lua, get)
}

/// The Futures this VM waits for, by id.
#[derive(Default)]
struct Waiting(RefCell<BTreeMap<u64, Promise>>);

fn waiting(lua: &Lua) -> mlua::AppDataRef<'_, Waiting> {
    if lua.app_data_ref::<Waiting>().is_none() {
        lua.set_app_data(Waiting::default());
    }
    #[allow(clippy::expect_used)]
    lua.app_data_ref::<Waiting>().expect("set above")
}

static NEXT: AtomicU64 = AtomicU64::new(1);

/// A Future for `work`, run on a thread of its own; once it ends, the
/// Future settles in the VM of `plugin` with what `done` makes of it, or
/// fails with its error. A VM made again meanwhile never hears of it.
pub(super) fn later<T: Send + 'static>(
    lua: &Lua,
    me: &Weak<Inner>,
    plugin: &str,
    work: impl FnOnce() -> Result<T, H7Error> + Send + 'static,
    done: impl FnOnce(&Lua, T) -> mlua::Result<Value> + Send + 'static,
) -> mlua::Result<Value> {
    let (future, promise) = tasks::promise(lua)?;
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    waiting(lua).0.borrow_mut().insert(id, promise);
    let (me, plugin) = (me.clone(), plugin.to_string());
    let spawned = std::thread::Builder::new()
        .name("plugins-v2-work".into())
        .spawn(move || {
            let result = work();
            let Some(vm) = vm_once_loaded(&me, &plugin) else {
                return;
            };
            let _ = vm.run_as(Entry::Event, "settle", move |lua| {
                let Some(promise) = waiting(lua).0.borrow_mut().remove(&id) else {
                    return Ok(());
                };
                match result {
                    Ok(value) => {
                        let value = done(lua, value)?;
                        promise.resolve(lua, value);
                    }
                    Err(e) => promise.fail(lua, &e.code, &e.message)?,
                }
                Ok(())
            });
        });
    if let Err(e) = spawned {
        waiting(lua).0.borrow_mut().remove(&id);
        return Err(thrown(
            "h7/unavailable",
            format!("H7 could not start the work: {e}"),
        ));
    }
    Ok(future)
}

/// The VM of `plugin`. One that asked while it loads has none yet, and the
/// answer may be quick: it waits for the load to end, which has a deadline.
fn vm_once_loaded(me: &Weak<Inner>, plugin: &str) -> Option<VmHandle> {
    loop {
        {
            let inner = me.upgrade()?;
            let state = inner.state();
            let found = state.plugins.get(plugin)?;
            if let Some(vm) = &found.vm {
                return Some(vm.clone());
            }
            if !state.lazy.is_loading(plugin) && !found.reloading {
                return None;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The scopes `grant` holds of `service`, declared and implied.
pub(super) fn scopes(grant: &Grant, service: &str) -> Vec<&'static str> {
    (grant.declared().into_iter())
        .find(|(name, _)| *name == service)
        .map(|(_, scopes)| scopes)
        .unwrap_or_default()
}

pub(super) fn raise(e: H7Error) -> mlua::Error {
    thrown(&e.code, e.message)
}

pub(super) fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

// ---- Backends ----

fn choices(lua: &Lua, list: &[Choice]) -> mlua::Result<Table> {
    let out = lua.create_table()?;
    for c in list {
        let t = lua.create_table()?;
        t.raw_set("Id", c.id.as_str())?;
        t.raw_set("Label", c.label.as_str())?;
        t.raw_set("Description", c.description.as_str())?;
        out.raw_push(t)?;
    }
    Ok(out)
}

fn backend_info(lua: &Lua, b: &BackendInfo) -> mlua::Result<Value> {
    let t = lua.create_table()?;
    t.raw_set("Id", b.id.as_str())?;
    t.raw_set("Name", b.name.as_str())?;
    t.raw_set("Enabled", b.enabled)?;
    t.raw_set("Experimental", b.experimental)?;
    t.raw_set("Why", b.why.as_deref())?;
    let caps = lua.create_table()?;
    caps.raw_set("Steer", b.caps.steer)?;
    caps.raw_set("Fork", b.caps.fork)?;
    caps.raw_set("Resume", b.caps.resume)?;
    caps.raw_set("Effort", b.caps.effort)?;
    caps.raw_set("Plan", b.caps.plan)?;
    caps.raw_set("Mcp", b.caps.mcp)?;
    caps.raw_set("Subagents", b.caps.subagents)?;
    caps.raw_set("UsageLimits", b.caps.usage_limits)?;
    t.raw_set("Caps", caps)?;
    t.raw_set("Modes", choices(lua, &b.modes)?)?;
    t.raw_set("Models", choices(lua, &b.models)?)?;
    t.raw_set("Efforts", choices(lua, &b.efforts)?)?;
    Ok(Value::Table(t))
}

/// The backends `config.toml` names, as the Backends host takes them.
pub fn backend_entries(hub: &crate::hub::Hub) -> Vec<crate::services::backends::Entry> {
    let table = h7_core::config::get(hub.core.h7_home(), &["backends"]).unwrap_or_default();
    let (backends, _warnings) = h7_core::backends::Backends::from_table(
        hub.core.backends().as_ref(),
        &hub.core.claude_program(),
        table.as_ref(),
    );
    crate::services::backends::entries(&backends)
}

impl Core {
    /// The Backends host, made from config.toml on first use.
    pub(super) fn backends(&self) -> Result<BackendsHost, String> {
        let mut kept = self.backends.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(host) = kept.as_ref() {
            return Ok(host.clone());
        }
        let hub = (self.me.upgrade())
            .and_then(|inner| inner.hub.upgrade())
            .ok_or("the server is stopping")?;
        let host = BackendsHost::new(backend_entries(&hub));
        *kept = Some(host.clone());
        Ok(host)
    }

    /// config.toml changed: Backends reads its `[backends]` again.
    pub fn backends_changed(&self, hub: &crate::hub::Hub) {
        self.set_backends(backend_entries(hub));
    }

    /// The backends are now `entries`: Backends and `Model:List` follow.
    pub(super) fn set_backends(&self, entries: Vec<crate::services::backends::Entry>) {
        let host = self
            .backends
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(host) = host {
            host.set(entries);
        }
        let model = (self.model.lock().unwrap_or_else(|e| e.into_inner())).clone();
        if let Some(model) = model {
            model.refresh();
        }
    }

    /// The CLI of thread `session` ran hook `event` with `input`: the
    /// plugins that connected `Backends.Hook` hear of it. Before any
    /// plugin used Backends there is no host, and no one listens.
    pub fn hooked(&self, session: &str, event: &str, input: &serde_json::Value) {
        let host = (self.backends.lock().unwrap_or_else(|e| e.into_inner())).clone();
        if let Some(host) = host {
            host.hooked(session, event, input);
            self.tell();
        }
    }
}

/// The backend id thread `session` (a handle) runs on.
fn backend_of(core: &Core, lua: &Lua, session: &Value) -> mlua::Result<String> {
    let id = SessionsService::id_of(lua, session)
        .ok_or_else(|| bad_argument("Backends:Of takes a Session"))?;
    let hub = (core.me.upgrade())
        .and_then(|inner| inner.hub.upgrade())
        .ok_or_else(|| thrown("h7/unavailable", "the server is stopping"))?;
    let session = hub
        .session(&id)
        .ok_or_else(|| bad_argument(format!("no thread {id:?}")))?;
    Ok(session.backend_id())
}

pub(super) fn backends_table(lua: &Lua, grant: &Arc<Grant>, core: &Core) -> mlua::Result<Table> {
    let unavailable = |why: String| thrown("h7/unavailable", format!("Backends: {why}"));
    let (c1, c2, c3) = (core.clone(), core.clone(), core.clone());
    let (c6, p6) = (core.clone(), grant.plugin().to_string());
    let methods = vec![
        method(lua, "Backends", "Get", move |lua, id: String| {
            let host = c1.backends().map_err(unavailable)?;
            match host.get(&id) {
                Some(b) => backend_info(lua, &b),
                None => Ok(Value::Nil),
            }
        })?,
        method(lua, "Backends", "Of", move |lua, session: Value| {
            let id = backend_of(&c2, lua, &session)?;
            let host = c2.backends().map_err(unavailable)?;
            // A backend config.toml named after the host last read it:
            // read it again before giving up on it.
            let found = host.get(&id).or_else(|| {
                let hub = (c2.me.upgrade()).and_then(|inner| inner.hub.upgrade())?;
                host.set(backend_entries(&hub));
                host.get(&id)
            });
            backend_info(lua, &found.unwrap_or_else(|| unknown_backend(&id)))
        })?,
        method(
            lua,
            "Backends",
            "ModelLabel",
            move |_, (backend, model): (String, String)| {
                let host = c3.backends().map_err(unavailable)?;
                Ok(host.model_label(&backend, &model))
            },
        )?,
        method(lua, "Backends", "Usage", move |lua, id: String| {
            let host = c6.backends().map_err(unavailable)?;
            let info = (host.get(&id))
                .ok_or_else(|| bad_argument(format!("Backends:Usage: no backend {id:?}")))?;
            let (driver, plan) = (host.driver(&id), c6.plan_limits.clone());
            // One turned off is not run.
            let driver = driver.filter(|_| info.enabled);
            let work = move || {
                let asked = driver.map(|d| d.check_usage(USAGE_WAIT));
                match asked {
                    Some(Ok(Some(limits))) => Ok(Some(limits)),
                    Some(Err(e)) => Err(H7Error {
                        code: "h7/unavailable".into(),
                        message: format!("{}: {e}", info.name),
                        retry: None,
                        after_ms: None,
                        details: None,
                    }),
                    _ => Ok(plan.last(
                        &id,
                        crate::services::Clock::now_ms(&crate::services::SystemClock),
                    )),
                }
            };
            later(lua, &c6.me, &p6, work, |lua, limits| match limits {
                Some(limits) => Ok(Value::Table(limits_table(lua, &limits)?)),
                None => Ok(Value::Nil),
            })
        })?,
    ];
    let (c4, plugin) = (core.clone(), grant.plugin().to_string());
    let (c5, p5, held) = (core.clone(), plugin.clone(), scopes(grant, "Backends"));
    let props = vec![
        prop(lua, "All", move |lua| {
            let host = c4.backends().map_err(unavailable)?;
            live(lua, &c4, &plugin, host.all(), |lua, list| {
                let out = lua.create_table()?;
                for b in list {
                    out.raw_push(backend_info(lua, b)?)?;
                }
                Ok(Value::Table(out))
            })
        })?,
        // Scope `hooks`: refused without it, before any event queues.
        prop(lua, "Hook", move |lua| {
            let host = c5.backends().map_err(unavailable)?;
            host.listen(&Caller::new(p5.clone()), &held)
                .map_err(raise)?;
            let signals = super::power::vm_signals(lua, BACKEND_SIGNALS, &["Hook"])?;
            signals.get::<Value>("Hook")
        })?,
    ];
    table(lua, methods, props)
}

/// How long `Backends:Usage` waits for a CLI to say what is left.
const USAGE_WAIT: Duration = Duration::from_secs(10);

/// The named registry key of a VM's Backends signals.
const BACKEND_SIGNALS: &str = "h7.v2.backend_signals";

/// What `Of` gives for a backend H7 does not list: its id, not enabled,
/// with nothing to pick.
fn unknown_backend(id: &str) -> BackendInfo {
    BackendInfo {
        id: id.to_string(),
        name: id.to_string(),
        enabled: false,
        experimental: false,
        why: Some(format!("H7 does not know the backend {id:?}")),
        caps: Default::default(),
        modes: Vec::new(),
        models: Vec::new(),
        efforts: Vec::new(),
    }
}

/// Fires the `Backends.Hook` signals queued for the plugin of `grant`:
/// the thread (its Session handle with `sessions.read`, else `{ Id }`),
/// then `{ Name, Payload }`.
pub fn pump_backends(core: &Core, lua: &Lua, grant: &Grant) -> mlua::Result<()> {
    let host = (core.backends.lock().unwrap_or_else(|e| e.into_inner())).clone();
    let Some(host) = host else {
        return Ok(());
    };
    let fired = host.take(&Caller::new(grant.plugin()));
    if fired.is_empty() {
        return Ok(());
    }
    let Some(fire) = super::power::fire_of(lua, BACKEND_SIGNALS, "Hook")? else {
        return Ok(());
    };
    for crate::services::backends::Fired(thread, hook) in fired {
        let session = super::power::thread_value(lua, core, grant, &thread)?;
        let raw = lua.create_table()?;
        raw.raw_set("Name", hook.name)?;
        raw.raw_set("Payload", lua.to_value(&hook.payload)?)?;
        fire.call::<()>((session, raw))?;
    }
    Ok(())
}

// ---- Exec ----

/// A RunSpec table, checked: what is wrong in it is thrown.
fn run_spec(lua: &Lua, core: &Core, spec: Value) -> mlua::Result<RunSpec> {
    let Value::Table(t) = spec else {
        return Err(bad_argument("Exec:Run takes a RunSpec table"));
    };
    let program: String = t
        .get::<Option<String>>("Program")?
        .ok_or_else(|| bad_argument("RunSpec.Program is the program's name"))?;
    let args: Vec<String> = t.get::<Option<Vec<String>>>("Args")?.unwrap_or_default();
    let env: BTreeMap<String, String> = match t.get::<Value>("Env")? {
        Value::Nil => BTreeMap::new(),
        v => lua
            .from_value(v)
            .map_err(|e| bad_argument(format!("RunSpec.Env maps names to strings: {e}")))?,
    };
    let session: Value = t.get("Session")?;
    let session = if session.is_nil() {
        invoking_session(lua, core)?
    } else {
        let id = open_session(lua, core, &session);
        Some(id.ok_or_else(|| bad_argument("RunSpec.Session is an open thread's Session"))?)
    };
    Ok(RunSpec {
        program,
        args,
        session,
        cwd: t.get("Cwd")?,
        input: t.get("Input")?,
        timeout_ms: t.get("TimeoutMs")?,
        env: env.into_iter().collect(),
    })
}

/// The session id of `session`, a Session handle of an open thread.
fn open_session(lua: &Lua, core: &Core, session: &Value) -> Option<String> {
    core.targets.folder(lua, session)?;
    SessionsService::id_of(lua, session)
}

/// The session id of the thread whose command or key is running now, if
/// any: Exec's default thread.
fn invoking_session(lua: &Lua, core: &Core) -> mlua::Result<Option<String>> {
    let session: Value = lua.named_registry_value(super::views::INVOKING)?;
    Ok(if session.is_nil() {
        None
    } else {
        open_session(lua, core, &session)
    })
}

/// The folder of the thread whose command or key is running now, if any.
pub(super) fn invoking_folder(lua: &Lua, core: &Core) -> mlua::Result<Option<PathBuf>> {
    let session: Value = lua.named_registry_value(super::views::INVOKING)?;
    Ok(if session.is_nil() {
        None
    } else {
        core.targets.folder(lua, &session)
    })
}

fn run_result(lua: &Lua, r: RunResult) -> mlua::Result<Value> {
    let t = lua.create_table()?;
    t.raw_set("Code", r.code)?;
    t.raw_set("Stdout", r.stdout)?;
    t.raw_set("Stderr", r.stderr)?;
    t.raw_set("Truncated", r.truncated)?;
    t.raw_set("DurationMs", r.duration_ms as f64)?;
    Ok(Value::Table(t))
}

impl Core {
    fn exec_params(&self, plugin: &str) -> Option<ExecParams> {
        (self.exec_params.lock().unwrap_or_else(|e| e.into_inner()))
            .get(plugin)
            .cloned()
    }
}

pub(super) fn exec_table(lua: &Lua, grant: &Arc<Grant>, core: &Core) -> mlua::Result<Table> {
    let plugin = grant.plugin().to_string();
    let denied = |plugin: &str| {
        thrown(
            "h7/exec_denied",
            format!(
                "{plugin} declares no programs: add exec = {{ programs = [...] }} to [services]"
            ),
        )
    };
    let (c1, p1) = (core.clone(), plugin.clone());
    let (c2, p2) = (core.clone(), plugin);
    let methods = vec![
        method(lua, "Exec", "Run", move |lua, spec: Value| {
            let params = c1.exec_params(&p1).ok_or_else(|| denied(&p1))?;
            let spec = run_spec(lua, &c1, spec)?;
            let caller = Caller::new(p1.clone());
            let host = c1.exec.clone();
            let slot = match host.begin(&caller) {
                Ok(slot) => slot,
                Err(e) => {
                    let (future, promise) = tasks::promise(lua)?;
                    promise.fail(lua, &e.code, &e.message)?;
                    return Ok(future);
                }
            };
            later(
                lua,
                &c1.me,
                &p1,
                move || {
                    let _slot = slot;
                    host.run(&caller, &params, spec)
                },
                run_result,
            )
        })?,
        method(
            lua,
            "Exec",
            "Has",
            move |lua, (program, session): (String, Option<Value>)| {
                let Some(params) = c2.exec_params(&p2) else {
                    return Ok(false);
                };
                let session = match session {
                    Some(Value::Nil) | None => invoking_session(lua, &c2)?,
                    // Not an open thread's Session: nothing is there.
                    Some(s) => match open_session(lua, &c2, &s) {
                        Some(id) => Some(id),
                        None => return Ok(false),
                    },
                };
                Ok(c2.exec.has(&params, &program, session.as_deref()))
            },
        )?,
    ];
    table(lua, methods, Vec::new())
}

// ---- Git ----

fn git_status(lua: &Lua, s: &Option<GitStatus>) -> mlua::Result<Value> {
    let Some(s) = s else { return Ok(Value::Nil) };
    let t = lua.create_table()?;
    t.raw_set("Root", path_text(&s.root))?;
    t.raw_set("Branch", s.branch.as_deref())?;
    t.raw_set("Head", s.head.as_str())?;
    t.raw_set("Detached", s.detached)?;
    t.raw_set("Upstream", s.upstream.as_deref())?;
    t.raw_set("Ahead", s.ahead as f64)?;
    t.raw_set("Behind", s.behind as f64)?;
    t.raw_set("Staged", s.staged as f64)?;
    t.raw_set("Unstaged", s.unstaged as f64)?;
    t.raw_set("Untracked", s.untracked as f64)?;
    t.raw_set("Conflicted", s.conflicted as f64)?;
    t.raw_set("Changed", s.changed as f64)?;
    t.raw_set("Dirty", s.dirty)?;
    t.raw_set("Operation", s.operation)?;
    t.raw_set("MainRoot", s.main_root.as_deref().map(path_text))?;
    t.raw_set("Remote", s.remote.as_deref())?;
    Ok(Value::Table(t))
}

fn worktree(lua: &Lua, w: &Worktree) -> mlua::Result<Value> {
    let t = lua.create_table()?;
    t.raw_set("Path", path_text(&w.path))?;
    t.raw_set("Branch", w.branch.as_deref())?;
    t.raw_set("Head", w.head.as_str())?;
    t.raw_set("Main", w.main)?;
    t.raw_set("Locked", w.locked)?;
    t.raw_set("Prunable", w.prunable)?;
    t.raw_set("Changed", w.changed.map(|n| n as f64))?;
    t.raw_set("Dirty", w.dirty)?;
    t.raw_set("Upstream", w.upstream.as_deref())?;
    t.raw_set("Ahead", w.ahead.map(|n| n as f64))?;
    t.raw_set("Behind", w.behind.map(|n| n as f64))?;
    Ok(Value::Table(t))
}

/// A Git method's folder: a path, or a Session for its thread's folder.
fn git_folder(core: &Core, lua: &Lua, method: &str, folder: &Value) -> mlua::Result<String> {
    match folder {
        Value::String(s) => Ok(s.to_str()?.to_string()),
        other => (core.targets.folder(lua, other))
            .map(|p| path_text(&p))
            .ok_or_else(|| bad_argument(format!("Git:{method} takes a folder or a Session"))),
    }
}

impl Core {
    /// What Git's worktree methods know of `caller`: its `$data`, its
    /// `dir` setting from config.toml, and the homes Fs keeps out of.
    fn git_places(&self, caller: &Caller) -> GitPlaces {
        let home = self.fs.user_home();
        GitPlaces {
            data: Some(self.fs.data_dir(caller)),
            dir: self.settings.user_text(&caller.plugin, "dir"),
            user_home: (!home.as_os_str().is_empty()).then(|| home.to_path_buf()),
            h7_home: Some(self.fs.h7_home().to_path_buf()),
        }
    }
}

pub(super) fn git_table(lua: &Lua, grant: &Arc<Grant>, core: &Core) -> mlua::Result<Table> {
    let plugin = grant.plugin().to_string();
    let held = scopes(grant, "Git");
    let git = |c: &Core| c.git.clone();
    let mut methods = Vec::new();
    {
        let (c, p, s) = (core.clone(), plugin.clone(), held.clone());
        methods.push(method(lua, "Git", "Watch", move |lua, folder: Value| {
            let folder = git_folder(&c, lua, "Watch", &folder)?;
            let rx = (c.git)
                .watch(&Caller::new(p.clone()), &s, &folder)
                .map_err(raise)?;
            live(lua, &c, &p, rx, git_status)
        })?);
    }
    {
        let (c, p, s) = (core.clone(), plugin.clone(), held.clone());
        methods.push(method(lua, "Git", "Status", move |lua, folder: Value| {
            let folder = git_folder(&c, lua, "Status", &folder)?;
            let (host, caller, s) = (git(&c), Caller::new(p.clone()), s.clone());
            later(
                lua,
                &c.me,
                &p,
                move || host.status(&caller, &s, &folder),
                |lua, st| git_status(lua, &st),
            )
        })?);
    }
    {
        let (c, p, s) = (core.clone(), plugin.clone(), held.clone());
        methods.push(method(
            lua,
            "Git",
            "Worktrees",
            move |lua, folder: String| {
                let (host, caller, s) = (git(&c), Caller::new(p.clone()), s.clone());
                later(
                    lua,
                    &c.me,
                    &p,
                    move || host.worktrees(&caller, &s, &folder),
                    |lua, list| {
                        let out = lua.create_table()?;
                        for w in &list {
                            out.raw_push(worktree(lua, w)?)?;
                        }
                        Ok(Value::Table(out))
                    },
                )
            },
        )?);
    }
    {
        let (c, p, s) = (core.clone(), plugin.clone(), held.clone());
        methods.push(method(
            lua,
            "Git",
            "AddWorktree",
            move |lua, (folder, branch, path, from): (String, String, String, Option<String>)| {
                let (host, caller, s) = (git(&c), Caller::new(p.clone()), s.clone());
                let places = c.git_places(&caller);
                later(
                    lua,
                    &c.me,
                    &p,
                    move || {
                        let from = from.as_deref();
                        host.add_worktree_from(&caller, &s, &folder, &branch, &path, from, &places)
                    },
                    |lua, w| worktree(lua, &w),
                )
            },
        )?);
    }
    {
        let (c, p, s) = (core.clone(), plugin.clone(), held.clone());
        methods.push(method(
            lua,
            "Git",
            "RemoveWorktree",
            move |lua, (folder, path): (String, String)| {
                let (host, caller, s) = (git(&c), Caller::new(p.clone()), s.clone());
                let places = c.git_places(&caller);
                later(
                    lua,
                    &c.me,
                    &p,
                    move || host.remove_worktree_in(&caller, &s, &folder, &path, &places),
                    |_, ok| Ok(Value::Boolean(ok)),
                )
            },
        )?);
    }
    {
        let (c, p, s) = (core.clone(), plugin.clone(), held.clone());
        methods.push(method(
            lua,
            "Git",
            "PruneWorktrees",
            move |lua, folder: Value| {
                let folder = git_folder(&c, lua, "PruneWorktrees", &folder)?;
                let (host, caller, s) = (git(&c), Caller::new(p.clone()), s.clone());
                later(
                    lua,
                    &c.me,
                    &p,
                    move || host.prune_worktrees(&caller, &s, &folder),
                    |_, ok| Ok(Value::Boolean(ok)),
                )
            },
        )?);
    }
    {
        let (c, p, s) = (core.clone(), plugin.clone(), held.clone());
        methods.push(method(
            lua,
            "Git",
            "DeleteBranch",
            move |lua, (folder, branch, force): (String, String, Option<bool>)| {
                let (host, caller, s) = (git(&c), Caller::new(p.clone()), s.clone());
                later(
                    lua,
                    &c.me,
                    &p,
                    move || host.delete_branch(&caller, &s, &folder, &branch, force),
                    |_, ok| Ok(Value::Boolean(ok)),
                )
            },
        )?);
    }
    {
        let (c, p, s) = (core.clone(), plugin, held);
        methods.push(method(
            lua,
            "Git",
            "Fetch",
            move |lua, (folder, remote): (String, Option<String>)| {
                let (host, caller, s) = (git(&c), Caller::new(p.clone()), s.clone());
                later(
                    lua,
                    &c.me,
                    &p,
                    move || host.fetch(&caller, &s, &folder, remote.as_deref()),
                    |_, ok| Ok(Value::Boolean(ok)),
                )
            },
        )?);
    }
    table(lua, methods, Vec::new())
}

// ---- Workspace ----

/// The handles of the threads in `folder`, oldest first: whole Sessions
/// with `sessions.read`, else Id-only stand-ins that Window:OpenSession,
/// OpenAgent and Windows:Showing take (Workspace.d.luau).
fn sessions_in(lua: &Lua, core: &Core, grant: &Grant, folder: &Folder) -> mlua::Result<Table> {
    let out = lua.create_table()?;
    let Some(hub) = core.me.upgrade().and_then(|inner| inner.hub.upgrade()) else {
        return Ok(out);
    };
    let key = crate::services::workspace::key;
    let mut infos: Vec<_> = (hub.infos().into_iter())
        .filter(|i| key(Path::new(&i.cwd)) == folder.key)
        .collect();
    infos.sort_by_key(|i| i.since_ms);
    for info in infos {
        let handle = session_handle(core, lua, grant, &info.session_id)?;
        if handle.is_nil() {
            out.raw_push(crate::services::windows::session_stand_in(
                lua,
                &info.session_id,
            )?)?;
        } else {
            out.raw_push(handle)?;
        }
    }
    Ok(out)
}

fn folder_value(lua: &Lua, core: &Core, grant: &Grant, f: &Folder) -> mlua::Result<Value> {
    let t = lua.create_table()?;
    t.raw_set("Path", path_text(&f.path))?;
    t.raw_set("Key", f.key.as_str())?;
    t.raw_set("Root", f.root.as_deref().map(path_text))?;
    t.raw_set("MainRoot", f.main_root.as_deref().map(path_text))?;
    t.raw_set("Trusted", f.trusted)?;
    t.raw_set("Threads", f.threads as f64)?;
    t.raw_set("Sessions", sessions_in(lua, core, grant, f)?)?;
    Ok(Value::Table(t))
}

/// Whether `path` is in the plugin's `$workspace`: a thread folder that is
/// the user's home or holds it counts only for a tier that may use `$home`
/// (Fs.d.luau), as for Fs.
fn in_workspace(core: &Core, grant: &Grant, path: &Path) -> bool {
    crate::services::workspace::in_workspace(
        path,
        &core.thread_folders(),
        core.fs.user_home(),
        super::data::home_allowed(grant.tier()),
    )
}

pub(super) fn workspace_table(lua: &Lua, grant: &Arc<Grant>, core: &Core) -> mlua::Result<Table> {
    let (c1, g1) = (core.clone(), Arc::clone(grant));
    let (c2, g2) = (core.clone(), Arc::clone(grant));
    let c3 = core.clone();
    let methods = vec![
        method(lua, "Workspace", "Describe", move |lua, path: String| {
            // nil for a path outside $workspace.
            if !in_workspace(&c1, &g1, Path::new(&path)) {
                return Ok(Value::Nil);
            }
            match c1.workspace.describe(&path) {
                Ok(f) => folder_value(lua, &c1, &g1, &f),
                Err(_) => Ok(Value::Nil),
            }
        })?,
        method(
            lua,
            "Workspace",
            "FindUp",
            move |_, (dir, name): (String, String)| {
                // nil, before any file call, for a bad name or a dir that
                // is not a full path; then for a dir outside $workspace.
                let full = Path::new(&dir).is_absolute();
                if !full || !plain_name(&name) || !in_workspace(&c2, &g2, Path::new(&dir)) {
                    return Ok(None);
                }
                Ok(c2.workspace.find_up(&dir, &name).map(|p| path_text(&p)))
            },
        )?,
        method(
            lua,
            "Workspace",
            "Inside",
            move |_, (a, b): (String, String)| c3.workspace.inside(&a, &b).map_err(raise),
        )?,
    ];
    let (c4, g4, plugin) = (core.clone(), Arc::clone(grant), grant.plugin().to_string());
    let props = vec![prop(lua, "Folders", move |lua| {
        let (c, g) = (c4.clone(), Arc::clone(&g4));
        live(
            lua,
            &c4,
            &plugin,
            c4.workspace.folders(),
            move |lua, list| {
                let out = lua.create_table()?;
                for f in list {
                    out.raw_push(folder_value(lua, &c, &g, f)?)?;
                }
                Ok(Value::Table(out))
            },
        )
    })?];
    table(lua, methods, props)
}

// ---- Approvals ----

/// The VM's narrower, set by `Approvals:Narrow`.
const NARROWER: &str = "h7.v2.narrower";

fn tool_call(lua: &Lua, t: &ToolCall) -> mlua::Result<Table> {
    let out = lua.create_table()?;
    out.raw_set("Id", t.id.as_str())?;
    out.raw_set("Name", t.name.as_str())?;
    out.raw_set("Kind", t.kind)?;
    out.raw_set("Verb", t.verb.as_str())?;
    out.raw_set("Target", t.target.as_str())?;
    let subjects = lua.create_table()?;
    for s in crate::services::approvals::subjects(&t.name, &t.input) {
        subjects.raw_push(s)?;
    }
    out.raw_set("Subjects", subjects)?;
    out.raw_set("Input", lua.to_value(&t.input)?)?;
    out.raw_set("AgentId", t.agent_id.as_deref())?;
    out.raw_set("AtMs", t.at_ms as f64)?;
    // Read-only, as Sessions' ToolCall is.
    out.set_readonly(true);
    Ok(out)
}

/// A thread for an approval: its Session handle with `sessions.read`,
/// else `{ Id }`.
fn thread_value(lua: &Lua, core: &Core, grant: &Grant, id: &str) -> mlua::Result<Value> {
    let handle = session_handle(core, lua, grant, id)?;
    if !handle.is_nil() {
        return Ok(handle);
    }
    let t = lua.create_table()?;
    t.raw_set("Id", id)?;
    Ok(Value::Table(t))
}

fn pending_value(
    lua: &Lua,
    core: &Core,
    grant: &Grant,
    p: &PendingApproval,
) -> mlua::Result<Value> {
    let t = lua.create_table()?;
    t.raw_set("Id", p.id.as_str())?;
    t.raw_set("Session", thread_value(lua, core, grant, &p.session)?)?;
    t.raw_set("Tool", tool_call(lua, &p.tool)?)?;
    t.raw_set("AgentId", p.agent_id.as_deref())?;
    t.raw_set("SinceMs", p.since_ms as f64)?;
    t.raw_set("Seen", p.seen)?;
    Ok(Value::Table(t))
}

/// Runs the narrower of `plugin` on `req` in its VM, waiting until
/// `until` at most.
fn narrow_in_vm(
    me: &Weak<Inner>,
    core: &Core,
    plugin: &str,
    req: &ApprovalRequest,
    until: Instant,
) -> Result<Option<Verdict>, String> {
    let inner = me.upgrade().ok_or("the server is stopping")?;
    let (vm, grant) = {
        let state = inner.state();
        let p = state.plugins.get(plugin).ok_or("it is gone")?;
        (p.vm.clone().ok_or("it is not loaded")?, p.grant.clone())
    };
    drop(inner);
    let (req, core, ran_on) = (req.clone(), core.clone(), vm.clone());
    let answer = vm.run_as(Entry::Event, "approvals:narrow", move |lua| {
        let Some(narrower) = lua.named_registry_value::<Option<Function>>(NARROWER)? else {
            return Ok(None);
        };
        let t = lua.create_table()?;
        t.raw_set("Id", req.id.as_str())?;
        t.raw_set("Session", thread_value(lua, &core, &grant, &req.session)?)?;
        t.raw_set("Tool", tool_call(lua, &req.tool)?)?;
        t.raw_set("AgentId", req.agent_id.as_deref())?;
        let offer = lua.create_table()?;
        for o in &req.offer {
            offer.raw_push(*o)?;
        }
        t.raw_set("Offer", offer)?;
        match narrower.call::<Value>(t)? {
            Value::Nil => Ok(None),
            Value::Table(v) => Ok(Some(Verdict {
                verdict: v.get("Verdict")?,
                reason: v.get("Reason")?,
                offer: v.get("Offer")?,
            })),
            _ => Err(mlua::Error::runtime("a narrower returns a Verdict or nil")),
        }
    });
    let left = until.saturating_duration_since(Instant::now());
    let (me, plugin) = (me.clone(), plugin.to_string());
    match answer.recv_timeout(left) {
        Ok(Ok(verdict)) => Ok(verdict),
        Ok(Err(fault)) => {
            let why = format!("{fault:?}");
            narrower_fault(me, plugin, ran_on, Ok(fault));
            Err(why)
        }
        Err(_) => {
            // Still running: its entry budget stops it, and that fault
            // counts as well.
            narrower_fault(me, plugin, ran_on, Err(answer));
            Err("it did not answer in time".into())
        }
    }
}

/// A narrower's `fault`, or the answer it may still give, goes to its
/// plugin's fault book like any entry's (spec 7.4), off the gate's
/// thread: a narrower that keeps failing turns its plugin off, which
/// loses the narrower (every request asks), and the user is told.
fn narrower_fault(
    me: Weak<Inner>,
    plugin: String,
    vm: VmHandle,
    fault: Result<Fault, Receiver<Result<Option<Verdict>, Fault>>>,
) {
    std::thread::spawn(move || {
        let fault = match fault {
            Ok(fault) => fault,
            Err(late) => match late.recv_timeout(super::ANSWER) {
                Ok(Err(fault)) => fault,
                _ => return,
            },
        };
        if let Some(inner) = me.upgrade() {
            inner.fault(&plugin, &vm, &fault);
        }
    });
}

pub(super) fn approvals_table(lua: &Lua, grant: &Arc<Grant>, core: &Core) -> mlua::Result<Table> {
    let plugin = grant.plugin().to_string();
    let held = scopes(grant, "Approvals");
    let (c1, p1, s1) = (core.clone(), plugin.clone(), held.clone());
    let methods = vec![method(
        lua,
        "Approvals",
        "Narrow",
        move |lua, f: Function| {
            let (me, core, name) = (c1.me.clone(), c1.clone(), p1.clone());
            let narrower: crate::services::approvals::Narrower =
                Arc::new(move |req, until| narrow_in_vm(&me, &core, &name, req, until));
            let handle = (c1.approvals)
                .narrow(&Caller::new(p1.clone()), &s1, narrower)
                .map_err(raise)?;
            lua.set_named_registry_value(NARROWER, f)?;
            let host = c1.approvals.clone();
            let out = lua.create_table()?;
            let remove = lua.create_function(move |lua, _this: Value| {
                // A stale handle (a later Narrow replaced it) leaves the
                // current narrower in place.
                if host.release(&handle) {
                    lua.unset_named_registry_value(NARROWER)?;
                }
                Ok(())
            })?;
            out.raw_set("Remove", remove.clone())?;
            out.raw_set("Disconnect", remove)?;
            Ok(out)
        },
    )?];
    let mut props = Vec::new();
    {
        let (c, g, p, s) = (
            core.clone(),
            Arc::clone(grant),
            plugin.clone(),
            held.clone(),
        );
        props.push(prop(lua, "Pending", move |lua| {
            let rx = (c.approvals)
                .pending(&Caller::new(p.clone()), &s)
                .map_err(raise)?;
            let (c2, g2) = (c.clone(), Arc::clone(&g));
            live(lua, &c, &p, rx, move |lua, list| {
                let out = lua.create_table()?;
                for a in list {
                    out.raw_push(pending_value(lua, &c2, &g2, a)?)?;
                }
                Ok(Value::Table(out))
            })
        })?);
    }
    for name in ["Requested", "Resolved"] {
        let (c, p, s) = (core.clone(), plugin.clone(), held.clone());
        props.push(prop(lua, name, move |lua| {
            (c.approvals)
                .listen(&Caller::new(p.clone()), &s)
                .map_err(raise)?;
            let signals = approval_signals(lua)?;
            signals.get::<Value>(name)
        })?);
    }
    table(lua, methods, props)
}

/// The VM's `Requested` and `Resolved` signals, made on first use.
fn approval_signals(lua: &Lua) -> mlua::Result<Table> {
    const KEY: &str = "h7.v2.approval_signals";
    if let Some(t) = lua.named_registry_value::<Option<Table>>(KEY)? {
        return Ok(t);
    }
    let t = lua.create_table()?;
    let mut fires = Vec::new();
    for name in ["Requested", "Resolved"] {
        let signal = h7_api::rt::Signal::new(lua)?;
        fires.push((name, signal.clone()));
        t.raw_set(name, signal)?;
    }
    lua.set_named_registry_value(KEY, &t)?;
    let fire = lua.create_table()?;
    for (name, signal) in fires {
        fire.raw_set(
            name,
            lua.create_function(move |lua, args: mlua::MultiValue| signal.fire(lua, args))?,
        )?;
    }
    lua.set_named_registry_value("h7.v2.approval_fire", fire)?;
    Ok(t)
}

/// Fires the Approvals signals queued for the plugin of `grant`.
pub fn pump_approvals(core: &Core, lua: &Lua, grant: &Grant) -> mlua::Result<()> {
    let fired = core.approvals.take(&Caller::new(grant.plugin()));
    if fired.is_empty() {
        return Ok(());
    }
    let Some(fire) = lua.named_registry_value::<Option<Table>>("h7.v2.approval_fire")? else {
        return Ok(());
    };
    for f in fired {
        match f {
            crate::services::approvals::Fired::Requested(p) => {
                let value = pending_value(lua, core, grant, &p)?;
                fire.get::<Function>("Requested")?.call::<()>(value)?;
            }
            crate::services::approvals::Fired::Resolved(p, outcome) => {
                let value = pending_value(lua, core, grant, &p)?;
                (fire.get::<Function>("Resolved")?).call::<()>((value, outcome.name()))?;
            }
        }
    }
    Ok(())
}

impl Core {
    /// A backend event of thread `session`: the Approvals host hears of
    /// requests that ask the user and of how they ended. `denied` says
    /// whether a resolved request was answered with a deny (the
    /// session keeps that: [`h7_core::Session::denied`]). `owner` names
    /// the subagent that made a tool call, if one did
    /// ([`h7_core::Session::owner_of_call`]).
    pub fn approval_event(
        &self,
        session: &str,
        event: &h7_backend::Event,
        denied: impl FnOnce(&str) -> bool,
        owner: impl FnOnce(&str) -> Option<String>,
    ) {
        use h7_backend::Event;
        // A question (AskUserQuestion) waits for the user like an
        // approval, and ends the same way (`ApprovalResolved` or
        // `ApprovalCancelled`): it is pending as a call of that tool.
        let asked = match event {
            Event::ApprovalNeeded {
                request_id,
                tool,
                input,
                tool_use_id,
            } => Some((request_id, tool.as_str(), input, tool_use_id)),
            Event::Question {
                request_id,
                input,
                tool_use_id,
                ..
            } => Some((request_id, h7_backend::QUESTION_TOOL, input, tool_use_id)),
            _ => None,
        };
        if let Some((request_id, tool, input, tool_use_id)) = asked {
            let agent_id = tool_use_id.as_deref().and_then(owner);
            let since_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
            self.approvals.requested(PendingApproval {
                id: request_id.clone(),
                session: session.to_string(),
                tool: ToolCall::of(tool, input, agent_id.clone()).with_id(tool_use_id.as_deref()),
                agent_id,
                since_ms,
                seen: false,
            });
            return;
        }
        match event {
            Event::ApprovalCancelled { request_id } => {
                self.approvals.resolved(request_id, Outcome::Cancelled);
            }
            Event::ApprovalResolved { request_id } => {
                let outcome = if denied(request_id) {
                    Outcome::Denied
                } else {
                    Outcome::Allowed
                };
                self.approvals.resolved(request_id, outcome);
            }
            // h7-core drops these requests without a cancel: the main
            // agent's with its turn, every one with the process.
            Event::TurnEnded { .. } => self.approvals.turn_ended(session),
            Event::Ended { .. } => self.approvals.thread_ended(session),
            _ => {}
        }
    }

    /// The gate of a thread (`thread` is its id, set once known): the v1
    /// hooks (`v1`), then the v2 narrowers.
    pub fn policy(&self, v1: Arc<dyn Policy>, thread: Arc<OnceLock<String>>) -> Arc<dyn Policy> {
        Arc::new(Both {
            v1,
            thread,
            v2: self.approvals.policy(),
            host: self.approvals.clone(),
            ready: Arc::clone(&self.ready),
            ready_by: self.ready_by,
        })
    }
}

/// The approval gate over both runtimes: v1's hooks answer first, then
/// the v2 narrowers, in load order. Until the eager v2 plugins have
/// loaded, every request waits for them, so a narrower that loads at
/// start is never missed: core gives the hooks that much more time
/// ([`Policy::warming`]), up to `ready_by`, and the narrowers then get
/// the usual deadline. (Bounded by the deadline alone, a request made
/// while a slow machine still loaded them asked the user, past every v1
/// deny and every rule the user kept.)
struct Both {
    v1: Arc<dyn Policy>,
    thread: Arc<OnceLock<String>>,
    v2: ApprovalsPolicy,
    host: ApprovalsHost,
    ready: Arc<AtomicBool>,
    ready_by: Instant,
}

impl Policy for Both {
    fn active(&self, cwd: &Path) -> bool {
        self.v1.active(cwd) || !self.ready.load(Ordering::Relaxed) || self.v2.active(cwd)
    }

    fn warming(&self) -> Duration {
        if self.ready.load(Ordering::Relaxed) {
            return Duration::ZERO;
        }
        self.ready_by.saturating_duration_since(Instant::now())
    }

    fn decide(
        &self,
        mut req: GateRequest,
        deadline: Duration,
        done: Box<dyn FnOnce(Verdicts) + Send>,
    ) {
        req.session_id = self.thread.get().cloned().unwrap_or_default();
        let until = Instant::now() + deadline;
        // What the narrowers get once the eager plugins have loaded: the
        // deadline without the time core added for that.
        let own = deadline.saturating_sub(self.warming());
        let join = Arc::new(Mutex::new(Join {
            v1: None,
            v2: None,
            done: Some(done),
        }));
        // v1 only when it has hooks for this folder: its plugin thread may
        // be busy, and a v2 deny must not wait for it.
        if self.v1.active(&req.cwd) {
            let j1 = Arc::clone(&join);
            self.v1.decide(
                req.clone(),
                deadline,
                Box::new(move |v| Join::put(&j1, true, v)),
            );
        } else {
            Join::put(&join, true, Verdicts::default());
        }
        let (v2, host, ready) = (self.v2.clone(), self.host.clone(), Arc::clone(&self.ready));
        std::thread::spawn(move || {
            while !ready.load(Ordering::Relaxed) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            let j2 = Arc::clone(&join);
            if host.active() {
                let left = until.saturating_duration_since(Instant::now()).min(own);
                v2.decide(req, left, Box::new(move |v| Join::put(&j2, false, v)));
            } else {
                Join::put(&j2, false, Verdicts::default());
            }
        });
    }
}

/// The two halves of [`Both::decide`]: once both answered, v1's answers
/// then v2's go to the gate. A half that never answers leaves it to
/// core's own deadline (the request asks).
struct Join {
    v1: Option<Verdicts>,
    v2: Option<Verdicts>,
    done: Option<Box<dyn FnOnce(Verdicts) + Send>>,
}

impl Join {
    fn put(join: &Mutex<Join>, v1: bool, verdicts: Verdicts) {
        let mut j = join.lock().unwrap_or_else(|e| e.into_inner());
        if v1 {
            j.v1 = Some(verdicts);
        } else {
            j.v2 = Some(verdicts);
        }
        if j.v1.is_none() || j.v2.is_none() {
            return;
        }
        let (Some(mut all), Some(second), Some(done)) = (j.v1.take(), j.v2.take(), j.done.take())
        else {
            return;
        };
        drop(j);
        all.answers.extend(second.answers);
        all.missing.extend(second.missing);
        all.lost.extend(second.lost);
        done(all);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::services::approvals::Fired;
    use h7_core::gate::{Narrow, OfferChoice};

    fn answered(plugin: &str) -> Verdicts {
        Verdicts {
            answers: vec![(plugin.into(), Narrow::Ask, OfferChoice::default())],
            ..Verdicts::default()
        }
    }

    #[test]
    fn v1_answers_come_first_whichever_half_ends_first() {
        let got: Arc<Mutex<Option<Verdicts>>> = Arc::default();
        let kept = Arc::clone(&got);
        let join = Mutex::new(Join {
            v1: None,
            v2: None,
            done: Some(Box::new(move |v| *kept.lock().unwrap() = Some(v))),
        });
        Join::put(&join, false, answered("v2"));
        assert!(got.lock().unwrap().is_none(), "waits for v1");
        Join::put(&join, true, answered("v1"));
        let all = got.lock().unwrap().take().unwrap();
        let names: Vec<&str> = all.answers.iter().map(|a| a.0.as_str()).collect();
        assert_eq!(names, ["v1", "v2"]);
        // A late call does nothing.
        Join::put(&join, true, answered("again"));
        assert!(got.lock().unwrap().is_none());
    }

    /// A v1 policy with no hooks whose thread never answers.
    struct Idle;

    impl Policy for Idle {
        fn active(&self, _cwd: &Path) -> bool {
            false
        }

        fn decide(&self, _req: GateRequest, _d: Duration, _done: Box<dyn FnOnce(Verdicts) + Send>) {
        }
    }

    #[test]
    fn a_request_names_the_subagent_that_made_its_call() {
        let home = tempfile::tempdir().unwrap();
        let mut registry = h7_api::ServiceRegistry::new();
        let core = super::super::wired::install(&mut registry, &Weak::new(), home.path());
        let event = h7_backend::Event::ApprovalNeeded {
            request_id: "r".into(),
            tool: "Bash".into(),
            input: serde_json::json!({ "command": "ls" }),
            tool_use_id: Some("call-1".into()),
        };
        let owner = |call: &str| (call == "call-1").then(|| "agent-1".to_string());
        core.approval_event("s", &event, |_| false, owner);
        let pending = (core.approvals)
            .pending(&Caller::new("p"), &["observe"])
            .unwrap();
        let list = pending.borrow();
        assert_eq!(list[0].agent_id.as_deref(), Some("agent-1"));
        assert_eq!(list[0].tool.agent_id.as_deref(), Some("agent-1"));
    }

    #[test]
    fn a_question_waits_like_an_approval_until_answered() {
        let home = tempfile::tempdir().unwrap();
        let mut registry = h7_api::ServiceRegistry::new();
        let core = super::super::wired::install(&mut registry, &Weak::new(), home.path());
        let caller = Caller::new("p");
        core.approvals.listen(&caller, &["observe"]).unwrap();
        let input = serde_json::json!({ "questions": [{ "question": "Which database?" }] });
        let asked = h7_backend::Event::Question {
            request_id: "q1".into(),
            questions: Vec::new(),
            input: input.clone(),
            tool_use_id: None,
        };
        core.approval_event("s", &asked, |_| false, |_| None);
        let pending = (core.approvals).pending(&caller, &["observe"]).unwrap();
        {
            let list = pending.borrow();
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].id, "q1");
            assert_eq!(list[0].session, "s");
            assert_eq!(list[0].tool.name, "AskUserQuestion");
            assert_eq!(list[0].tool.input, input);
            assert!(!list[0].seen);
        }
        let fired = core.approvals.take(&caller);
        assert!(
            matches!(&fired[..], [Fired::Requested(p)] if p.id == "q1"),
            "Requested fires for a question"
        );
        // A window drew it.
        core.approvals.shown_in("s", "q1");
        assert!(pending.borrow()[0].seen);
        // Answered from a window: it leaves the list.
        let answered = h7_backend::Event::ApprovalResolved {
            request_id: "q1".into(),
        };
        core.approval_event("s", &answered, |_| false, |_| None);
        assert!(pending.borrow().is_empty());
        let fired = core.approvals.take(&caller);
        assert!(matches!(&fired[..], [Fired::Resolved(p, Outcome::Allowed)] if p.id == "q1"));

        // Withdrawn by Claude: cancelled.
        let again = h7_backend::Event::Question {
            request_id: "q2".into(),
            questions: Vec::new(),
            input,
            tool_use_id: None,
        };
        core.approval_event("s", &again, |_| false, |_| None);
        let withdrawn = h7_backend::Event::ApprovalCancelled {
            request_id: "q2".into(),
        };
        core.approval_event("s", &withdrawn, |_| false, |_| None);
        assert!(pending.borrow().is_empty());
        let fired = core.approvals.take(&caller);
        assert!(matches!(
            &fired[..],
            [Fired::Requested(_), Fired::Resolved(p, Outcome::Cancelled)] if p.id == "q2"
        ));
    }

    fn both(ready: bool, ready_by: Instant) -> Both {
        let host = ApprovalsHost::default();
        Both {
            v1: Arc::new(Idle),
            thread: Arc::default(),
            v2: host.policy(),
            host,
            ready: Arc::new(AtomicBool::new(ready)),
            ready_by,
        }
    }

    // Until the eager plugins have loaded, core gives the hooks the time
    // left for that; then, or past it, none.
    #[test]
    fn the_gate_waits_for_the_eager_plugins_only_while_they_load() {
        let soon = Instant::now() + Duration::from_secs(5);
        let loading = both(false, soon);
        assert!(loading.active(Path::new(".")));
        let warming = loading.warming();
        assert!(warming > Duration::from_secs(4) && warming <= Duration::from_secs(5));
        assert_eq!(both(true, soon).warming(), Duration::ZERO);
        assert_eq!(both(false, Instant::now()).warming(), Duration::ZERO);
    }

    // A request made while they load is answered once they have, though
    // that is past the plain deadline.
    #[test]
    fn a_verdict_comes_once_the_eager_plugins_have_loaded() {
        let loading = both(false, Instant::now() + Duration::from_secs(5));
        let ready = Arc::clone(&loading.ready);
        let req = GateRequest {
            session_id: String::new(),
            request_id: "r".into(),
            generation: 1,
            tool: "Bash".into(),
            input: serde_json::json!({ "command": "ls" }),
            cwd: PathBuf::from("."),
            agent_id: None,
            tool_use_id: None,
            mode: "default".into(),
            eligible: Vec::new(),
            offer: None,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let deadline = h7_core::gate::GATE_DEADLINE + loading.warming();
        loading.decide(req, deadline, Box::new(move |v| tx.send(v).unwrap()));
        std::thread::sleep(h7_core::gate::GATE_DEADLINE * 2);
        assert!(rx.try_recv().is_err(), "answered before they loaded");
        ready.store(true, Ordering::Relaxed);
        let got = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(got, Verdicts::default());
    }

    #[test]
    fn the_verdict_does_not_wait_for_a_v1_without_hooks() {
        let host = ApprovalsHost::default();
        let both = Both {
            v1: Arc::new(Idle),
            thread: Arc::default(),
            v2: host.policy(),
            host,
            ready: Arc::new(AtomicBool::new(true)),
            ready_by: Instant::now(),
        };
        let req = GateRequest {
            session_id: String::new(),
            request_id: "r".into(),
            generation: 1,
            tool: "Bash".into(),
            input: serde_json::json!({ "command": "ls" }),
            cwd: PathBuf::from("."),
            agent_id: None,
            tool_use_id: None,
            mode: "default".into(),
            eligible: Vec::new(),
            offer: None,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        both.decide(
            req,
            Duration::from_secs(5),
            Box::new(move |v| tx.send(v).unwrap()),
        );
        let got = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(got, Verdicts::default());
    }

    #[test]
    fn watches_say_once_that_a_value_changed() {
        let (tx, rx) = watch::channel(1);
        let watches = Watches::default();
        let alive = Arc::new(());
        watches.add("p", watch_entry(&rx, Arc::downgrade(&alive)));
        assert!(!watches.changed());
        tx.send(2).unwrap();
        assert!(watches.changed());
        assert!(!watches.changed());
        watches.close("p");
        tx.send(3).unwrap();
        assert!(!watches.changed());
    }

    #[test]
    fn a_watch_whose_value_is_gone_drops_its_receiver() {
        let (tx, rx) = watch::channel(1);
        let watches = Watches::default();
        let alive = Arc::new(());
        watches.add("p", watch_entry(&rx, Arc::downgrade(&alive)));
        drop(rx);
        assert_eq!(tx.receiver_count(), 1);
        drop(alive);
        tx.send(2).unwrap();
        assert!(!watches.changed());
        assert_eq!(watches.count("p"), 0);
        assert_eq!(tx.receiver_count(), 0);
    }

    #[test]
    fn model_list_follows_a_backends_change_through_the_core() {
        use crate::services::backends::entry;
        use crate::services::model::{Completers, ModelHost};
        use h7_backend::fake::FakeBackend;
        let home = tempfile::tempdir().unwrap();
        let mut registry = h7_api::ServiceRegistry::new();
        let core = super::super::wired::install(&mut registry, &Weak::new(), home.path());
        let listed = |id: &str, enabled: bool| h7_core::backends::BackendInfo {
            id: id.into(),
            name: id.into(),
            enabled,
            experimental: false,
            why: None,
        };
        let models = |ids: &[&str]| h7_backend::Catalog {
            models: (ids.iter())
                .map(|id| h7_backend::ModelInfo {
                    id: id.to_string(),
                    ..h7_backend::ModelInfo::default()
                })
                .collect(),
            ..h7_backend::Catalog::default()
        };
        let one = |id: &str, enabled: bool, ids: &[&str]| {
            entry(
                &listed(id, enabled),
                Arc::new(FakeBackend::new(id).with_catalog(models(ids))),
            )
        };
        let backends = BackendsHost::new(vec![one("claude", true, &["haiku"])]);
        *core.backends.lock().unwrap() = Some(backends.clone());
        let none: Completers = Arc::new(|_: &str| None);
        let model = ModelHost::new(home.path(), backends, none, Arc::new(|_: &str| false));
        *core.model.lock().unwrap() = Some(model.clone());
        let mut list = model.list();
        list.mark_unchanged();
        // config.toml turned claude off and codex on.
        core.set_backends(vec![
            one("claude", false, &["haiku"]),
            one("codex", true, &["gpt"]),
        ]);
        assert!(list.has_changed().unwrap());
        let ids: Vec<(String, String)> = (list.borrow_and_update().iter())
            .map(|m| (m.backend.clone(), m.id.clone()))
            .collect();
        assert_eq!(ids, [("codex".to_string(), "gpt".to_string())]);
    }

    fn asked(id: &str, call: &str) -> h7_backend::Event {
        h7_backend::Event::ApprovalNeeded {
            request_id: id.into(),
            tool: "Bash".into(),
            input: serde_json::json!({ "command": "ls" }),
            tool_use_id: Some(call.into()),
        }
    }

    #[test]
    fn a_pending_tool_call_is_named_by_its_id_and_stamped() {
        let home = tempfile::tempdir().unwrap();
        let mut registry = h7_api::ServiceRegistry::new();
        let core = super::super::wired::install(&mut registry, &Weak::new(), home.path());
        core.approval_event("s", &asked("r", "call-1"), |_| false, |_| None);
        let pending = (core.approvals)
            .pending(&Caller::new("p"), &["observe"])
            .unwrap();
        let list = pending.borrow();
        assert_eq!(list[0].tool.id, "call-1");
        assert_eq!(list[0].tool.at_ms, list[0].since_ms);
        assert!(list[0].tool.at_ms > 0);
        // As Luau sees it: AtMs set, and read-only like Sessions' calls.
        let lua = Lua::new();
        let t = tool_call(&lua, &list[0].tool).unwrap();
        assert_eq!(t.get::<String>("Id").unwrap(), "call-1");
        assert!(t.get::<f64>("AtMs").unwrap() > 0.0);
        assert!(t.is_readonly());
    }

    #[test]
    fn requests_h7_core_drops_unanswered_leave_pending_as_cancelled() {
        use crate::services::approvals::Fired;
        let home = tempfile::tempdir().unwrap();
        let mut registry = h7_api::ServiceRegistry::new();
        let core = super::super::wired::install(&mut registry, &Weak::new(), home.path());
        let caller = Caller::new("p");
        core.approvals.listen(&caller, &["observe"]).unwrap();
        let pending = (core.approvals).pending(&caller, &["observe"]).unwrap();
        let owner = |call: &str| (call == "sub").then(|| "agent-1".to_string());
        core.approval_event("s", &asked("main", "c1"), |_| false, owner);
        core.approval_event("s", &asked("sub", "sub"), |_| false, owner);
        core.approvals.take(&caller);
        let cancelled = |fired: Vec<Fired>| -> Vec<String> {
            (fired.into_iter())
                .map(|f| match f {
                    Fired::Resolved(p, Outcome::Cancelled) => p.id,
                    other => panic!("not a cancel: {other:?}"),
                })
                .collect()
        };
        // An interrupt ends the turn: the main agent's request goes, the
        // subagent's may still be answered.
        let turn = h7_backend::Event::TurnEnded {
            usage: serde_json::Value::Null,
            context_tokens: 0,
            context_window: 0,
            cost_usd: 0.0,
            duration_ms: 0,
            is_error: false,
        };
        core.approval_event("s", &turn, |_| false, owner);
        assert_eq!(pending.borrow().len(), 1);
        assert_eq!(cancelled(core.approvals.take(&caller)), ["main"]);
        // The process exits: every request goes.
        let ended = h7_backend::Event::Ended {
            reason: "exited".into(),
        };
        core.approval_event("s", &ended, |_| false, owner);
        assert!(pending.borrow().is_empty());
        assert_eq!(cancelled(core.approvals.take(&caller)), ["sub"]);
    }
}
