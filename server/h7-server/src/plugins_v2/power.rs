//! The power set's Agents host of [`crate::services`] wired to v2
//! plugins, as [`super::system`] does for the capability hosts.
//!
//! - `For`, `Get` and `Watch` read the host's per-thread lists, fed by
//!   the hub's agent changes ([`Core::agent_changed`]). `For` and `Watch`
//!   are live values; a subagent's live fields (`State`, `Action`, ...)
//!   are read values of the copy the list or watch holds, so a Computed
//!   that uses the list or the watch sees them change.
//! - `Start` opens a background thread through the hub ([`HubStarter`])
//!   off the VM's worker, and its Future settles with the thread's
//!   Session. A thread starts only in a folder the user trusts
//!   (`trusted.json`): the owner's rule for worktree threads, which no
//!   one is there to ask about.
//! - `SubagentStarted`, `SubagentFinished` and `BackgroundEnded` queue in
//!   the host and fire on the runtime's pump ([`pump_agents`]).

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Weak};

use h7_api::Grant;
use h7_api::error::bad_argument;
use mlua::{Function, Lua, Table, Value};

use super::Inner;
use super::system::{later, live, raise, scopes};
use super::wired::{Core, method, prop, session_handle, stand_in, table};
use crate::services::agents::{Fired, StartSpec, Starter, Subagent, TurnResult};
use crate::services::sessions::SessionsService;
use crate::services::{Caller, error, value};

/// A thread that is not in a folder the user trusts.
pub const UNTRUSTED: &str = "h7/untrusted_folder";

/// The hub, as Agents starts threads through it.
pub struct HubStarter(pub Weak<Inner>);

impl HubStarter {
    fn hub(&self) -> Result<Arc<crate::hub::Hub>, String> {
        (self.0.upgrade())
            .and_then(|inner| inner.hub.upgrade())
            .ok_or_else(|| "the server is stopping".to_string())
    }
}

impl Starter for HubStarter {
    fn bypasses(&self, spec: &StartSpec) -> bool {
        // No mode: the default, which `open` never lets bypass.
        let Some(mode) = &spec.mode else {
            return false;
        };
        let Ok(hub) = self.hub() else {
            return true;
        };
        let backend = (hub.core.backends()).default_backend(hub.core.session_program());
        match backend.catalog() {
            Ok(catalog) => catalog.bypasses(mode),
            Err(_) => mode == "bypassPermissions",
        }
    }

    fn open(&self, from: &str, spec: &StartSpec) -> Result<String, String> {
        let hub = self.hub()?;
        let folder = PathBuf::from(&spec.cwd);
        if !folder.is_dir() {
            return Err(format!("no folder {}", folder.display()));
        }
        let session = (hub.core)
            .open(h7_core::Open::New(folder.clone()))
            .map_err(|e| e.to_string())?;
        if let Some(backend) = &spec.backend
            && *backend != session.backend_id()
        {
            return Err(format!(
                "this H7 starts background threads on {} only, not {backend}",
                session.backend_id()
            ));
        }
        if let Some(model) = &spec.model {
            session.set_model(model).map_err(|e| e.to_string())?;
        }
        // Never a mode the plugin did not ask for that turns approvals
        // off: a config that does is the user's own threads' default.
        let mode = match &spec.mode {
            Some(mode) => mode.clone(),
            None => match hub.core.default_mode() {
                mode if session.mode_bypasses(&mode) => "default".to_string(),
                mode => mode,
            },
        };
        session.set_mode(&mode).map_err(|e| e.to_string())?;
        let background = h7_protocol::Background {
            by: from.to_string(),
            name: spec.name.clone(),
            started_at: crate::hub::now_ms(),
            ..Default::default()
        };
        let origin = crate::hub::Origin {
            cwd: folder,
            session_id: None,
        };
        let id = hub.add_background(session, background, origin);
        crate::log::write(format!("session {id}: started in the background by {from}"));
        Ok(id)
    }

    fn send(&self, id: &str, prompt: &str) -> Result<(), String> {
        let hub = self.hub()?;
        let session = hub.session(id).ok_or_else(|| format!("no thread {id}"))?;
        // Its launch may take long: the answer comes once the launch
        // holds the thread, and a launch that fails closes it.
        let (held, holds) = mpsc::channel();
        let (prompt, weak, launching) = (prompt.to_string(), Arc::downgrade(&hub), id.to_string());
        let failed = held.clone();
        std::thread::Builder::new()
            .name("plugins-v2-start".into())
            .spawn(move || {
                let sent = session.send_first(&prompt, || {
                    let _ = held.send(Ok(()));
                });
                if let Err(e) = sent {
                    crate::log::write(format!(
                        "session {launching}: could not start ({e}), closed"
                    ));
                    if let Some(hub) = weak.upgrade() {
                        hub.close(&launching);
                    }
                    let _ = failed.send(Err(e.to_string()));
                }
            })
            .map_err(|e| format!("cannot start a thread: {e}"))?;
        holds
            .recv()
            .unwrap_or_else(|_| Err("the thread did not start".into()))
    }
}

impl Core {
    /// A subagent of thread `session` changed (the hub's agent change).
    pub fn agent_changed(&self, session: &str, change: &h7_core::agents::Change) {
        self.agents.changed(session, std::slice::from_ref(change));
        self.tell();
    }

    /// The hub's threads now: Agents hears of those that closed.
    pub(super) fn agents_threads(&self, open: &[String]) {
        let mut known = self.agent_threads.lock().unwrap_or_else(|e| e.into_inner());
        for gone in known.iter().filter(|id| !open.contains(id)) {
            self.agents.closed(gone);
        }
        for new in open.iter().filter(|id| !known.contains(*id)) {
            self.agents.opened(new);
        }
        *known = open.iter().cloned().collect();
    }

    /// A backend event of thread `session`: a background thread's first
    /// turn or its process ended.
    pub(super) fn agents_event(&self, session: &str, event: &h7_backend::Event) {
        use h7_backend::Event;
        match event {
            Event::TurnEnded {
                cost_usd,
                duration_ms,
                is_error,
                usage,
                ..
            } => self.agents.turn_ended(
                session,
                TurnResult {
                    is_error: *is_error,
                    interrupted: false,
                    duration_ms: Some(*duration_ms),
                    cost_usd: Some(*cost_usd),
                    output_tokens: usage.get("output_tokens").and_then(|t| t.as_u64()),
                    last_text: None,
                },
            ),
            Event::Ended { .. } => self.agents.process_ended(session),
            _ => {}
        }
    }
}

/// The thread id of a Session handle, or `h7/bad_argument`.
fn thread_of(lua: &Lua, method: &str, session: &Value) -> mlua::Result<String> {
    SessionsService::id_of(lua, session)
        .ok_or_else(|| bad_argument(format!("Agents:{method} takes a Session from Sessions")))
}

/// A read value that always reads `v`.
fn fixed(lua: &Lua, v: Value) -> mlua::Result<Value> {
    let get = lua.create_function(move |_, ()| Ok(v.clone()))?;
    value::read_value(lua, get)
}

fn subagent(lua: &Lua, a: &Subagent) -> mlua::Result<Value> {
    let t = lua.create_table()?;
    t.raw_set("Id", a.id.as_str())?;
    t.raw_set("N", a.n)?;
    t.raw_set("Name", a.name.as_str())?;
    t.raw_set("Kind", a.kind.as_str())?;
    t.raw_set("StartedAtMs", a.started_at_ms as f64)?;
    t.raw_set("Todo", a.todo.as_deref())?;
    t.raw_set(
        "State",
        fixed(lua, Value::String(lua.create_string(a.state)?))?,
    )?;
    let action = match &a.action {
        Some(s) => Value::String(lua.create_string(s)?),
        None => Value::Nil,
    };
    t.raw_set("Action", fixed(lua, action)?)?;
    let ended = a
        .ended_at_ms
        .map_or(Value::Nil, |ms| Value::Number(ms as f64));
    t.raw_set("EndedAtMs", fixed(lua, ended)?)?;
    t.raw_set("Tools", fixed(lua, Value::Number(f64::from(a.tools)))?)?;
    t.raw_set("Tokens", fixed(lua, Value::Number(a.tokens as f64))?)?;
    let todos = mlua::LuaSerdeExt::to_value(lua, &a.todos)?;
    t.raw_set("Todos", fixed(lua, todos)?)?;
    let result = match &a.result {
        Some(s) => Value::String(lua.create_string(s)?),
        None => Value::Nil,
    };
    t.raw_set("Result", fixed(lua, result)?)?;
    Ok(Value::Table(t))
}

fn start_spec(t: &Table) -> mlua::Result<StartSpec> {
    let text = |key: &str| -> mlua::Result<Option<String>> { t.get(key) };
    let need = |key: &str| -> mlua::Result<String> {
        text(key)?.ok_or_else(|| bad_argument(format!("StartSpec.{key} is a string")))
    };
    Ok(StartSpec {
        cwd: need("Cwd")?,
        prompt: need("Prompt")?,
        name: need("Name")?,
        model: text("Model")?,
        mode: text("Mode")?,
        backend: text("Backend")?,
        notify_session: match t.get::<Value>("NotifySession")? {
            Value::Nil => None,
            _ => Some("session".into()),
        },
    })
}

/// Whether `folder` is one the user trusts.
fn trusted(core: &Core, folder: &Path) -> bool {
    (core.me.upgrade())
        .and_then(|inner| inner.hub.upgrade())
        .is_some_and(|hub| hub.core.folder_trusted(folder))
}

pub(super) fn agents_table(lua: &Lua, grant: &Arc<Grant>, core: &Core) -> mlua::Result<Table> {
    let plugin = grant.plugin().to_string();
    let held = scopes(grant, "Agents");
    let mut methods = Vec::new();
    {
        let (c, p, s) = (core.clone(), plugin.clone(), held.clone());
        methods.push(method(lua, "Agents", "For", move |lua, session: Value| {
            let id = thread_of(lua, "For", &session)?;
            let rx = (c.agents)
                .for_(&Caller::new(p.clone()), &s, &id)
                .map_err(raise)?;
            live(lua, &c, &p, rx, |lua, list| {
                let out = lua.create_table()?;
                for a in list {
                    out.raw_push(subagent(lua, a)?)?;
                }
                Ok(Value::Table(out))
            })
        })?);
    }
    {
        let (c, p, s) = (core.clone(), plugin.clone(), held.clone());
        methods.push(method(
            lua,
            "Agents",
            "Get",
            move |lua, (session, id): (Value, String)| {
                let thread = thread_of(lua, "Get", &session)?;
                match (c.agents)
                    .get(&Caller::new(p.clone()), &s, &thread, &id)
                    .map_err(raise)?
                {
                    Some(a) => subagent(lua, &a),
                    None => Ok(Value::Nil),
                }
            },
        )?);
    }
    {
        let (c, p, s) = (core.clone(), plugin.clone(), held.clone());
        methods.push(method(
            lua,
            "Agents",
            "Watch",
            move |lua, (session, id): (Value, String)| {
                let thread = thread_of(lua, "Watch", &session)?;
                let rx = (c.agents)
                    .watch(&Caller::new(p.clone()), &s, &thread, &id)
                    .map_err(raise)?;
                live(lua, &c, &p, rx, |lua, a| match a {
                    Some(a) => subagent(lua, a),
                    None => Ok(Value::Nil),
                })
            },
        )?);
    }
    {
        let (c, g, s) = (core.clone(), Arc::clone(grant), held.clone());
        let bypass = grant.has("Sessions", "bypass");
        methods.push(method(lua, "Agents", "Start", move |lua, spec: Value| {
            let Value::Table(t) = spec else {
                return Err(bad_argument("Agents:Start takes a StartSpec table"));
            };
            let spec = start_spec(&t)?;
            let caller = Caller::new(g.plugin());
            // Checked here too, so a plugin without `start` is told at
            // once rather than through its Future.
            crate::services::need_scope(
                &caller,
                crate::services::agents::SERVICE,
                &s,
                "start",
                crate::services::agents::IMPLIES,
                "Agents:Start",
            )
            .map_err(raise)?;
            let (host, core, scopes) = (c.agents.clone(), c.clone(), s.clone());
            let done_core = c.clone();
            let grant = Arc::clone(&g);
            later(
                lua,
                &c.me,
                g.plugin(),
                move || {
                    let folder = Path::new(&spec.cwd);
                    if folder.is_absolute() && !trusted(&core, folder) {
                        return Err(error(
                            UNTRUSTED,
                            format!(
                                "{} is not a folder you trust: H7 starts threads only in trusted folders",
                                spec.cwd
                            ),
                        ));
                    }
                    host.start(&caller, &scopes, bypass, spec)
                },
                move |lua, id| {
                    let handle = session_handle(&done_core, lua, &grant, &id)?;
                    if !handle.is_nil() {
                        return Ok(handle);
                    }
                    // Its own thread, even without `sessions.read`.
                    done_core.sessions.refresh();
                    if done_core.sessions.is_open(&id) {
                        let g = stand_in(&grant);
                        return Ok(Value::Table(done_core.sessions.handle(lua, &g, &id)?));
                    }
                    let t = lua.create_table()?;
                    t.raw_set("Id", id)?;
                    Ok(Value::Table(t))
                },
            )
        })?);
    }
    let mut props = Vec::new();
    for &name in SIGNALS {
        let (c, p, s) = (core.clone(), plugin.clone(), held.clone());
        props.push(prop(lua, name, move |lua| {
            (c.agents)
                .listen(&Caller::new(p.clone()), &s)
                .map_err(raise)?;
            let signals = vm_signals(lua, AGENT_SIGNALS, SIGNALS)?;
            signals.get::<Value>(name)
        })?);
    }
    table(lua, methods, props)
}

/// Agents' signals.
const SIGNALS: &[&str] = &["SubagentStarted", "SubagentFinished", "BackgroundEnded"];

/// The named registry key of a VM's Agents signals.
const AGENT_SIGNALS: &str = "h7.v2.agent_signals";

/// The VM's signals `names`, kept under the named registry key `key` and
/// made on first use; `key` + `.fire` holds a function per signal that
/// fires it.
pub(super) fn vm_signals(lua: &Lua, key: &str, names: &[&'static str]) -> mlua::Result<Table> {
    if let Some(t) = lua.named_registry_value::<Option<Table>>(key)? {
        return Ok(t);
    }
    let t = lua.create_table()?;
    let fire = lua.create_table()?;
    for &name in names {
        let signal = h7_api::rt::Signal::new(lua)?;
        t.raw_set(name, signal.clone())?;
        fire.raw_set(
            name,
            lua.create_function(move |lua, args: mlua::MultiValue| signal.fire(lua, args))?,
        )?;
    }
    lua.set_named_registry_value(key, &t)?;
    lua.set_named_registry_value(&format!("{key}.fire"), fire)?;
    Ok(t)
}

/// The function that fires signal `name` of the VM's signals at `key`,
/// if the plugin made them.
pub(super) fn fire_of(lua: &Lua, key: &str, name: &str) -> mlua::Result<Option<Function>> {
    match lua.named_registry_value::<Option<Table>>(&format!("{key}.fire"))? {
        Some(fire) => fire.get(name),
        None => Ok(None),
    }
}

fn turn_value(lua: &Lua, r: &TurnResult) -> mlua::Result<Value> {
    let t = lua.create_table()?;
    t.raw_set("IsError", r.is_error)?;
    t.raw_set("Interrupted", r.interrupted)?;
    t.raw_set("DurationMs", r.duration_ms.map(|v| v as f64))?;
    t.raw_set("CostUsd", r.cost_usd)?;
    t.raw_set("OutputTokens", r.output_tokens.map(|v| v as f64))?;
    t.raw_set("LastText", r.last_text.as_deref())?;
    Ok(Value::Table(t))
}

/// A thread for a signal: its Session handle with `sessions.read`, else
/// `{ Id }`.
pub(super) fn thread_value(lua: &Lua, core: &Core, grant: &Grant, id: &str) -> mlua::Result<Value> {
    let handle = session_handle(core, lua, grant, id)?;
    if !handle.is_nil() {
        return Ok(handle);
    }
    let t = lua.create_table()?;
    t.raw_set("Id", id)?;
    Ok(Value::Table(t))
}

/// Fires the Agents signals queued for the plugin of `grant`.
pub fn pump_agents(core: &Core, lua: &Lua, grant: &Grant) -> mlua::Result<()> {
    let fired = core.agents.take(&Caller::new(grant.plugin()));
    for f in fired {
        let (name, thread, second) = match f {
            Fired::SubagentStarted(s, a) => ("SubagentStarted", s, subagent(lua, &a)?),
            Fired::SubagentFinished(s, a) => ("SubagentFinished", s, subagent(lua, &a)?),
            Fired::BackgroundEnded(s, r) => {
                let end = lua.create_table()?;
                if r.interrupted {
                    end.raw_set("Reason", "ended")?;
                    end.raw_set("Text", "stopped")?;
                } else if r.duration_ms.is_none() {
                    end.raw_set("Reason", "ended")?;
                } else {
                    end.raw_set("Reason", "turn_ended")?;
                    end.raw_set("Turn", turn_value(lua, &r)?)?;
                }
                ("BackgroundEnded", s, Value::Table(end))
            }
        };
        if let Some(fire) = fire_of(lua, AGENT_SIGNALS, name)? {
            let session = thread_value(lua, core, grant, &thread)?;
            fire.call::<()>((session, second))?;
        }
    }
    Ok(())
}
