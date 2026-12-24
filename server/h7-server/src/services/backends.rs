//! Backends (apis/backends, design spec 5.6): the agent CLIs and what each
//! can do. Labels for modes, models and efforts come from here, so no
//! plugin keeps its own list of Claude names.
//!
//! - The primitive is h7-core's backend registry with the drivers of
//!   h7-server's `BackendFactory` (M0.4): [`entry`] turns one backend's
//!   [`h7_backend::Caps`] and [`h7_backend::Catalog`] into what plugins see.
//! - `All` is a live value (`tokio::sync::watch`, the stand-in for
//!   ReadValue until M3.3); the hub hands a new list to [`BackendsHost::set`]
//!   when config.toml changes.
//! - `Of` follows the thread's backend through [`BackendsHost::bound`].
//! - `Hook` (scope `hooks`) is observe only: H7 has answered the hook
//!   already. Signals queue per listening plugin, and the runtime takes
//!   them after the entry that fired them ([`BackendsHost::take`]).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use h7_backend::{Backend, Catalog, Effort, H7Mode, Subagents};
use h7_lua::PluginId;
use h7_lua::error::H7Error;
use serde_json::Value;
use tokio::sync::watch;

use super::{Caller, bad_argument, need_scope};

/// The service's key in plugin.toml.
pub const SERVICE: &str = "backends";

/// Signals waiting for one plugin. Past this, the oldest go.
const QUEUE_CAP: usize = 1024;

/// What a backend can do: the fields of `apis/backends` `Caps`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Caps {
    pub steer: bool,
    pub fork: bool,
    pub resume: bool,
    pub effort: bool,
    pub plan: bool,
    pub mcp: bool,
    pub subagents: bool,
    pub usage_limits: bool,
}

/// One entry of a picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub description: String,
}

/// One backend: the fields of `apis/backends` `BackendInfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendInfo {
    pub id: String,
    pub name: String,
    /// A thread can start on it.
    pub enabled: bool,
    pub experimental: bool,
    /// Why it is not enabled.
    pub why: Option<String>,
    pub caps: Caps,
    pub modes: Vec<Choice>,
    /// Without the hidden ones.
    pub models: Vec<Choice>,
    pub efforts: Vec<Choice>,
}

/// One backend as the host keeps it: what plugins see, and the driver
/// that labels its models.
#[derive(Clone)]
pub struct Entry {
    pub info: BackendInfo,
    pub backend: Arc<dyn Backend>,
}

/// The entry of `backend` as the registry lists it (`listed`). A catalog
/// that cannot be read leaves the lists empty.
pub fn entry(listed: &h7_core::backends::BackendInfo, backend: Arc<dyn Backend>) -> Entry {
    let caps = backend.caps();
    let catalog = backend.catalog().unwrap_or_default();
    let mut info = BackendInfo {
        id: listed.id.clone(),
        name: listed.name.clone(),
        enabled: listed.enabled,
        experimental: listed.experimental,
        why: listed.why.clone(),
        caps: Caps {
            steer: caps.steer,
            fork: caps.fork,
            resume: caps.resume,
            effort: caps.effort != Effort::None,
            plan: (catalog.modes.iter()).any(|m| m.h7 == Some(H7Mode::Plan)),
            mcp: caps.mcp,
            subagents: caps.subagents != Subagents::None,
            usage_limits: caps.usage_limits,
        },
        modes: Vec::new(),
        models: Vec::new(),
        efforts: Vec::new(),
    };
    lists(&mut info, &catalog);
    Entry { info, backend }
}

/// `info`'s Modes, Models and Efforts, from `catalog`.
fn lists(info: &mut BackendInfo, catalog: &Catalog) {
    info.modes = (catalog.modes.iter())
        .map(|m| choice(&m.id, &m.name, &m.description))
        .collect();
    info.models = (catalog.models.iter())
        .filter(|m| !m.hidden)
        .map(|m| choice(&m.id, &m.name, &m.description))
        .collect();
    info.efforts = efforts(catalog);
}

/// Every entry of `registry`, in its order (Claude Code first).
pub fn entries(registry: &h7_core::backends::Backends) -> Vec<Entry> {
    (registry.list().iter())
        .filter_map(|listed| registry.any(&listed.id).map(|b| entry(listed, b)))
        .collect()
}

fn choice(id: &str, label: &str, description: &str) -> Choice {
    let label = if label.trim().is_empty() { id } else { label };
    Choice {
        id: id.to_string(),
        label: label.to_string(),
        description: description.to_string(),
    }
}

/// The efforts any model takes, in the order first seen.
fn efforts(catalog: &Catalog) -> Vec<Choice> {
    let mut seen: Vec<&str> = Vec::new();
    for effort in catalog.models.iter().flat_map(|m| &m.efforts) {
        if !seen.contains(&effort.as_str()) {
            seen.push(effort);
        }
    }
    seen.into_iter().map(|e| choice(e, e, "")).collect()
}

/// A raw hook event: `apis/backends` `RawHook`.
#[derive(Debug, Clone, PartialEq)]
pub struct RawHook {
    /// As the CLI spells it: `PreToolUse`, ...
    pub name: String,
    pub payload: Value,
}

/// One `Hook` signal: the thread's id, then the event.
#[derive(Debug, Clone, PartialEq)]
pub struct Fired(pub String, pub RawHook);

#[derive(Default)]
struct Inner {
    entries: Vec<Entry>,
    /// Each thread's backend id.
    threads: HashMap<String, String>,
    queues: HashMap<PluginId, VecDeque<Fired>>,
}

/// The Backends host.
#[derive(Clone)]
pub struct BackendsHost {
    all: watch::Sender<Vec<BackendInfo>>,
    inner: Arc<Mutex<Inner>>,
}

impl BackendsHost {
    pub fn new(entries: Vec<Entry>) -> BackendsHost {
        let host = BackendsHost {
            all: watch::channel(Vec::new()).0,
            inner: Arc::default(),
        };
        host.set(entries);
        host
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `Backends.All`: every backend, live.
    pub fn all(&self) -> watch::Receiver<Vec<BackendInfo>> {
        self.all.subscribe()
    }

    /// `Backends:Get(id)`. A CLI tells its models once it runs (Codex
    /// only then), so the lists are the driver's as they are now; a change
    /// reaches `All` too.
    pub fn get(&self, id: &str) -> Option<BackendInfo> {
        let catalog = self.driver(id)?.catalog().ok();
        let info = {
            let mut inner = self.lock();
            let entry = inner.entries.iter_mut().find(|e| e.info.id == id)?;
            if let Some(catalog) = &catalog {
                lists(&mut entry.info, catalog);
            }
            entry.info.clone()
        };
        self.all
            .send_if_modified(|all| match all.iter_mut().find(|i| i.id == id) {
                Some(old) if *old != info => {
                    *old = info.clone();
                    true
                }
                _ => false,
            });
        Some(info)
    }

    /// `Backends:Of(session)`: the backend thread `session` runs on.
    pub fn of(&self, session: &str) -> Result<BackendInfo, H7Error> {
        let id = self.backend_of(session);
        let id = id.ok_or_else(|| bad_argument(format!("no thread {session:?}")))?;
        (self.get(&id)).ok_or_else(|| bad_argument(format!("no backend {id:?}")))
    }

    /// The id of the backend thread `session` runs on, if H7 knows it.
    pub fn backend_of(&self, session: &str) -> Option<String> {
        self.lock().threads.get(session).cloned()
    }

    /// `Backends:ModelLabel(backend, model)`: what that backend calls
    /// `model` for short. A backend H7 does not know keeps the id.
    pub fn model_label(&self, backend: &str, model: &str) -> String {
        let driver = (self.lock().entries.iter())
            .find(|e| e.info.id == backend)
            .map(|e| Arc::clone(&e.backend));
        match driver {
            Some(driver) => driver.model_label(model),
            None => model.to_string(),
        }
    }

    /// The driver of backend `id`, for Model.
    pub fn driver(&self, id: &str) -> Option<Arc<dyn Backend>> {
        (self.lock().entries.iter())
            .find(|e| e.info.id == id)
            .map(|e| Arc::clone(&e.backend))
    }

    /// The plugin connected `Hook`: from now on hook events queue for it.
    pub fn listen(&self, caller: &Caller, scopes: &[&str]) -> Result<(), H7Error> {
        need_scope(caller, SERVICE, scopes, "hooks", &[], "Backends.Hook")?;
        self.lock().queues.entry(caller.id()).or_default();
        Ok(())
    }

    /// The plugin's signals since it last took them, oldest first.
    pub fn take(&self, caller: &Caller) -> Vec<Fired> {
        let mut inner = self.lock();
        (inner.queues.get_mut(&caller.id()))
            .map(|q| q.drain(..).collect())
            .unwrap_or_default()
    }

    /// The plugin unloaded: its signals go.
    pub fn unload(&self, caller: &Caller) {
        self.lock().queues.remove(&caller.id());
    }

    /// The backends changed (config.toml): `All` and `Get` show `entries`.
    pub fn set(&self, entries: Vec<Entry>) {
        let infos: Vec<BackendInfo> = entries.iter().map(|e| e.info.clone()).collect();
        self.lock().entries = entries;
        self.all.send_if_modified(|all| {
            let changed = *all != infos;
            *all = infos;
            changed
        });
    }

    /// Thread `session` runs on backend `backend` (the hub's seam).
    pub fn bound(&self, session: &str, backend: &str) {
        (self.lock().threads).insert(session.to_string(), backend.to_string());
    }

    /// Thread `session` closed.
    pub fn closed(&self, session: &str) {
        self.lock().threads.remove(session);
    }

    /// The CLI of thread `session` ran hook `event` with `input`
    /// ([`h7_backend::Event::Hook`]): every listening plugin gets it.
    pub fn hooked(&self, session: &str, event: &str, input: &Value) {
        let mut inner = self.lock();
        let fired = Fired(
            session.to_string(),
            RawHook {
                name: event.to_string(),
                payload: input.clone(),
            },
        );
        for queue in inner.queues.values_mut() {
            if queue.len() >= QUEUE_CAP {
                queue.pop_front();
            }
            queue.push_back(fired.clone());
        }
    }
}

#[cfg(test)]
mod tests;
