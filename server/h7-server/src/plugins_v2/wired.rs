//! The M4 hosts of [`crate::services`] that apigen does not generate a
//! table for yet, wired to v2 plugins: Sessions, Windows, Chat, Settings,
//! Storage, Prompt and Theme, plus the generated Notify host.
//!
//! - Each service's table is written here (`ServiceRegistry::insert_with`)
//!   over the host's stand-in trait (`services::api`), with the plugin's
//!   whole grant, scopes and all. Members that are values or signals
//!   (`Sessions.All`, `Chat.Changed`) are read on first use, so a plugin
//!   without the scope they need gets `h7/scope_denied` only when it
//!   reads them.
//! - The hosts reach the hub through the ports in [`super::ports`].
//! - Host values are reactive in the VM ([`crate::services::value`]):
//!   [`pump`] asks them again and runs the hosts' queued signals, after
//!   the runtime has told the hosts what changed ([`Core::refresh`]).
//! - Which grants a plugin holds comes from its manifest and the install
//!   consent record ([`super::consent`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use h7_api::error::{bad_argument, thrown};
use h7_api::glue::colon;
use h7_api::{Grant, Host, ServiceRegistry};
use h7_manifest::Manifest;
use mlua::{Function, Lua, LuaSerdeExt, MultiValue, Table, Value};

use super::Inner;
use super::ports::{self, HubChats, HubSessions, HubTargets, HubWindows};
use super::system::{self, Watches};
use crate::git::Git;
use crate::services::agents::AgentsHost;
use crate::services::api::{
    self, ChatHost as _, PromptHost as _, SessionsHost as _, SettingsHost as _, StorageHost as _,
    WindowsHost as _,
};
use crate::services::approvals::ApprovalsHost;
use crate::services::backends::BackendsHost;
use crate::services::chat::ChatService;
use crate::services::clipboard::ClipboardHost;
use crate::services::exec::{ExecHost, ExecParams};
use crate::services::git::GitHost;
use crate::services::history::{HistoryPort, HistoryService, Threads};
use crate::services::notify::{NoteSpec, NotifyHost};
use crate::services::presence::PresenceService;
use crate::services::prompt::PromptService;
use crate::services::sessions::{self, SessionsService};
use crate::services::settings::{DiskFolderFiles, SettingsService};
use crate::services::storage::StorageService;
use crate::services::storage::book::{DiskPersist, HomeV1};
use crate::services::theme::{MotionSpec, MsOf, PaletteHandle, THEME_INCOMPLETE, ThemeHost};
use crate::services::windows::WindowsService;
use crate::services::workspace::WorkspaceHost;
use crate::services::{Caller, Clock, SystemClock, value};
use crate::services::{Targets, Threads as ThreadList};

/// The services wired here, by name (the generated Notify host too).
#[cfg(test)]
pub const WIRED: &[&str] = &[
    "Sessions",
    "Windows",
    "Chat",
    "Settings",
    "Storage",
    "Prompt",
    "Theme",
    "Notify",
    "Backends",
    "Exec",
    "Git",
    "Workspace",
    "Approvals",
    "Agents",
    "Presence",
    "Clipboard",
    "Fs",
    "Secrets",
    "Net",
    "Model",
    "History",
];

/// The hosts the runtime keeps: it tells them what changed and pumps
/// their signals.
#[derive(Clone)]
pub struct Core {
    pub sessions: SessionsService,
    pub windows: WindowsService,
    pub chat: ChatService,
    pub settings: SettingsService,
    pub storage: StorageService,
    pub theme: ThemeHost,
    /// The loaded v2 plugins that set a palette or motion spec: while
    /// any is, windows that load get the Theme pieces (else v1's themes
    /// plugin keeps them).
    theme_users: Arc<Mutex<BTreeSet<String>>>,
    /// Chats whose change a v2 plugin made through Chat: the hub's
    /// `chat_changed` for them must not fire `Changed` again.
    pub muted: Arc<Mutex<BTreeSet<String>>>,
    /// Goes up each time a host has news a plugin may hear: the pump
    /// runs [`pump`] on each loaded VM whose last pump saw an older one.
    pub news: Arc<AtomicU64>,
    /// The palettes each plugin registered, to take away when it stops.
    palettes: Arc<Mutex<BTreeMap<String, Vec<PaletteHandle>>>>,
    /// The runtime, for what runs off a plugin's thread.
    pub(super) me: Weak<Inner>,
    /// What a thread or folder target means.
    pub targets: Arc<dyn Targets>,
    /// Backends, made from config.toml on first use.
    pub backends: Arc<Mutex<Option<BackendsHost>>>,
    pub exec: ExecHost,
    /// Each loaded plugin's `exec` programs.
    pub exec_params: Arc<Mutex<BTreeMap<String, ExecParams>>>,
    pub git: GitHost,
    pub workspace: WorkspaceHost,
    pub approvals: ApprovalsHost,
    pub agents: AgentsHost,
    pub presence: PresenceService,
    pub fs: crate::services::fs::FsHost,
    pub secrets: crate::services::secrets::SecretsHost,
    pub net: crate::services::net::NetHost,
    pub history: HistoryService,
    /// Context chips: it hears each thread's chip changes.
    pub prompt: PromptService,
    /// Made on first use: it needs the Backends host.
    pub(super) model: Arc<Mutex<Option<crate::services::model::ModelHost>>>,
    /// The plan limits each backend last reported: Model refuses a call
    /// with `h7/limited` while its backend's is hit.
    pub plan_limits: crate::services::model::PlanLimits,
    /// Each plugin's `secret = true` settings.
    pub(super) secrets_of:
        Arc<Mutex<BTreeMap<String, Vec<crate::services::secrets::SecretSetting>>>>,
    /// Each plugin's service parameters (`providers`), by service key.
    pub(super) params: Arc<Mutex<BTreeMap<String, Params>>>,
    /// The threads Agents knows are open.
    pub(super) agent_threads: Arc<Mutex<BTreeSet<String>>>,
    /// The live values plugins read.
    pub watches: Watches,
    /// The eager plugins have loaded (or failed to): the gate stops
    /// waiting for their narrowers.
    pub ready: Arc<AtomicBool>,
    /// Until when, at most, the gate waits for the eager plugins: the
    /// same [`super::READY_WAIT`] a window's `ui.load` waits, from the
    /// runtime's start.
    pub ready_by: std::time::Instant,
    threads: ThreadList,
}

impl Core {
    /// A loaded v2 plugin set a palette or motion spec.
    pub fn theme_used(&self) -> bool {
        !(self.theme_users.lock().unwrap_or_else(|e| e.into_inner())).is_empty()
    }

    /// Something a plugin may hear changed.
    pub fn tell(&self) {
        self.news.fetch_add(1, Ordering::Relaxed);
    }

    /// Every open thread's folder.
    pub fn thread_folders(&self) -> Vec<PathBuf> {
        (self.threads)().into_iter().map(|t| t.folder).collect()
    }

    /// The hub listed new sessions or windows: the hosts read them.
    pub fn refresh(&self) {
        self.sessions.refresh();
        self.windows.refresh();
        self.workspace.threads(&self.thread_folders());
        if let Some(hub) = self.me.upgrade().and_then(|inner| inner.hub.upgrade()) {
            let open: Vec<String> = hub.infos().into_iter().map(|i| i.session_id).collect();
            self.agents_threads(&open);
            // A closed or removed thread's requests are cancelled.
            self.approvals.threads(&open);
        }
        self.tell();
    }

    /// A backend event of session `id`. A delta changes no host value
    /// and fires no signal, so it wakes no VM.
    pub fn event(&self, id: &str, event: &h7_backend::Event) {
        use h7_backend::Event;
        if is_delta(event) {
            return;
        }
        let session = || {
            let hub = self.me.upgrade().and_then(|inner| inner.hub.upgrade())?;
            hub.session(id)
        };
        self.sessions.event(id, event);
        if let Event::Limits(limits) = event
            && let Some(session) = session()
        {
            let now_ms = SystemClock.now_ms();
            self.plan_limits.seen(&session.backend_id(), limits, now_ms);
        }
        self.agents_event(id, event);
        self.approval_event(
            id,
            event,
            |request| session().is_some_and(|s| s.denied(request)),
            |call| session().and_then(|s| s.owner_of_call(call)),
        );
        if let Event::TurnEnded { .. } = event
            && let Some(session) = session()
        {
            self.git.git().turn_ended(&session.status().cwd);
        }
        self.tell();
    }

    /// The hub says chat `chat_id` changed: `Chat.Changed`, unless a
    /// plugin's own Chat call made the change (it fired already).
    pub fn chat_changed(&self, chat_id: &str) {
        let mine = (self.muted.lock().unwrap_or_else(|e| e.into_inner())).remove(chat_id);
        if !mine {
            self.chat.chat_changed(chat_id);
            self.tell();
        }
    }

    /// Thread `session_id`'s context chips changed: plugins with a chip
    /// handle hear it (`Sent`, `Dismissed`), and `Chips(...)` values are
    /// asked again.
    pub fn chips_changed(
        &self,
        session_id: &str,
        chips: &[h7_core::Chip],
        change: &h7_core::ChipChange,
    ) {
        self.prompt.chips_changed(session_id, chips, change);
        self.tell();
    }

    /// Plugin `manifest` loads (its VM is being made): its settings and
    /// stores open.
    pub fn open(&self, home: &Path, manifest: &Manifest, config: &toml::Table) {
        let raw = raw_manifest(home, &manifest.name);
        self.settings
            .load(manifest.clone(), folder_keys(raw.as_ref()), config);
        let quota = manifest.storage.as_ref().map_or(1024 * 1024, |s| s.quota);
        self.storage
            .open(&manifest.name, quota, stores(raw.as_ref(), manifest));
        let programs = (manifest.services.get("exec"))
            .and_then(|decl| decl.params.get("programs"))
            .and_then(|programs| ExecParams::new(programs).ok());
        let mut params = self.exec_params.lock().unwrap_or_else(|e| e.into_inner());
        match programs {
            Some(programs) => params.insert(manifest.name.clone(), programs),
            None => params.remove(&manifest.name),
        };
        let all = (manifest.services.iter())
            .map(|(key, decl)| (key.clone(), decl.params.clone()))
            .collect();
        (self.params.lock().unwrap_or_else(|e| e.into_inner())).insert(manifest.name.clone(), all);
        (self.secrets_of.lock().unwrap_or_else(|e| e.into_inner())).insert(
            manifest.name.clone(),
            super::data::secret_settings(manifest),
        );
    }

    /// The parameters plugin `plugin` gives service `key`.
    pub(super) fn params_of(&self, plugin: &str, key: &str) -> BTreeMap<String, Vec<String>> {
        let params = self.params.lock().unwrap_or_else(|e| e.into_inner());
        (params.get(plugin).and_then(|p| p.get(key)).cloned()).unwrap_or_default()
    }

    /// Plugin `plugin` stopped: its queues, values and stores go, and the
    /// palettes it registered.
    pub fn close(&self, plugin: &str) {
        self.sessions.unload(plugin);
        self.windows.unload(plugin);
        self.chat.unload(plugin);
        self.settings.unload(plugin);
        if let Err(e) = self.storage.close(plugin) {
            crate::log::write(format!("plugins v2: {plugin}: its storage: {e}"));
        }
        self.watches.close(plugin);
        self.approvals.unload(&Caller::new(plugin));
        self.agents.unload(&Caller::new(plugin));
        if let Some(host) = (self.backends.lock().unwrap_or_else(|e| e.into_inner())).clone() {
            host.unload(&Caller::new(plugin));
        }
        self.presence.unload(plugin);
        self.history.unload(plugin);
        self.prompt.unload(plugin);
        (self.secrets_of.lock().unwrap_or_else(|e| e.into_inner())).remove(plugin);
        (self.params.lock().unwrap_or_else(|e| e.into_inner())).remove(plugin);
        (self.exec_params.lock().unwrap_or_else(|e| e.into_inner())).remove(plugin);
        (self.theme_users.lock().unwrap_or_else(|e| e.into_inner())).remove(plugin);
        let handles = (self.palettes.lock().unwrap_or_else(|e| e.into_inner())).remove(plugin);
        for handle in handles.into_iter().flatten() {
            self.theme.unregister(&handle);
        }
    }
}

/// Adds the hosts to `registry`, tied to the runtime `me`.
pub(super) fn install(registry: &mut ServiceRegistry, me: &Weak<Inner>, home: &Path) -> Core {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let news = Arc::new(AtomicU64::new(0));
    let woken = Arc::clone(&news);
    let sessions = SessionsService::new(Arc::new(HubSessions(me.clone())), Arc::clone(&clock))
        .with_wake(Arc::new(move || {
            woken.fetch_add(1, Ordering::Relaxed);
        }));
    let windows = WindowsService::new(
        Arc::new(HubWindows(me.clone())),
        Arc::clone(&clock),
        sessions.clone(),
    );
    let ports: Vec<Arc<dyn HistoryPort>> = vec![Arc::new(ports::History(me.clone()))];
    let woken = Arc::clone(&news);
    let forked = Arc::clone(&news);
    let history = HistoryService::new(
        ports,
        Arc::new(super::data::ModelLedger(
            crate::services::model::ledger::Ledger::new(home),
        )),
        Arc::new(Threads("h7-history-read")),
        Arc::new(move |_plugin: &str| {
            woken.fetch_add(1, Ordering::Relaxed);
        }),
    );
    let muted: Arc<Mutex<BTreeSet<String>>> = Arc::default();
    let chat = ChatService::new(
        Arc::new(HubChats {
            me: me.clone(),
            muted: Arc::clone(&muted),
        }),
        sessions.clone(),
        history.clone(),
        Arc::new(Threads("h7-chat-fork")),
        Arc::new(move || {
            forked.fetch_add(1, Ordering::Relaxed);
        }),
    );
    let targets = Arc::new(HubTargets(me.clone()));
    let settings = SettingsService::new(Arc::new(DiskFolderFiles), targets.clone());
    let threads = ports::threads(me.clone());
    let trusted = ports::trust(me.clone());
    let storage = StorageService::new(
        Arc::new(DiskPersist::new(home)),
        // A 0.4 home's v1 data, which a store's version 0 migration takes in.
        Arc::new(HomeV1::new(home)),
        targets.clone(),
        Arc::new(ports::Notices(me.clone())),
    );
    let config_home = home.to_path_buf();
    let theme =
        ThemeHost::new(ports::publish(me.clone())).with_asked_reduced(Arc::new(move || {
            matches!(
                h7_core::config::get(&config_home, &["motion", "reduced"]),
                Ok(Some(toml::Value::Boolean(true)))
            )
        }));
    let core = Core {
        sessions,
        windows,
        chat,
        settings,
        storage,
        theme,
        theme_users: Arc::default(),
        muted,
        news,
        palettes: Arc::default(),
        me: me.clone(),
        targets,
        backends: Arc::default(),
        exec: ExecHost::new(home, threads.clone()),
        exec_params: Arc::default(),
        git: GitHost::new(Git::from_env(), threads.clone(), trusted.clone())
            .keeping_trust(ports::keep_trust(me.clone())),
        workspace: WorkspaceHost::new(trusted),
        approvals: ApprovalsHost::default(),
        agents: AgentsHost::new(Arc::new(super::power::HubStarter(me.clone()))),
        agent_threads: Arc::default(),
        presence: PresenceService::new(
            Arc::new(SystemClock),
            vec![(
                "discord".to_string(),
                Arc::new(super::reach::HubPresence(me.clone())),
            )],
        ),
        params: Arc::default(),
        fs: crate::services::fs::FsHost::new(
            home,
            std::env::home_dir().unwrap_or_default(),
            threads.clone(),
        ),
        secrets: crate::services::secrets::SecretsHost::new(home),
        net: crate::services::net::NetHost::new(
            Arc::new(crate::net::Net::start()),
            crate::services::secrets::SecretsHost::new(home),
        ),
        history,
        model: Arc::default(),
        plan_limits: crate::services::model::PlanLimits::default(),
        secrets_of: Arc::default(),
        watches: Watches::default(),
        ready: Arc::default(),
        ready_by: std::time::Instant::now() + super::READY_WAIT,
        prompt: PromptService::new(Arc::new(ports::Threads(me.clone()))),
        threads,
    };
    add(registry, "Sessions", &core, sessions_table);
    add(registry, "Windows", &core, windows_table);
    add(registry, "Chat", &core, chat_table);
    add(registry, "Settings", &core, settings_table);
    add(registry, "Storage", &core, storage_table);
    add(registry, "Theme", &core, theme_table);
    add(registry, "Backends", &core, system::backends_table);
    add(registry, "Exec", &core, system::exec_table);
    add(registry, "Git", &core, system::git_table);
    add(registry, "Workspace", &core, system::workspace_table);
    add(registry, "Approvals", &core, system::approvals_table);
    add(registry, "Agents", &core, super::power::agents_table);
    add(registry, "Presence", &core, super::reach::presence_table);
    add(registry, "Fs", &core, super::data::fs_table);
    add(registry, "Secrets", &core, super::data::secrets_table);
    add(registry, "Net", &core, super::data::net_table);
    add(registry, "Model", &core, super::data::model_table);
    add(registry, "History", &core, super::data::history_table);
    registry.insert(Host::Clipboard(Arc::new(super::reach::Clipboard {
        me: me.clone(),
        host: ClipboardHost::new(Arc::new(super::reach::HubWindows(me.clone()))),
    })));
    let prompt = core.prompt.clone();
    registry.insert_with("Prompt", move |lua, grant| {
        prompt_table(lua, &grant, prompt.clone())
    });
    registry.insert(Host::Notify(Arc::new(Notify(NotifyHost::default()))));
    core
}

fn add(
    registry: &mut ServiceRegistry,
    name: &str,
    core: &Core,
    make: impl Fn(&Lua, &Arc<Grant>, &Core) -> mlua::Result<Table> + Send + Sync + 'static,
) {
    let core = core.clone();
    registry.insert_with(name, move |lua, grant| make(lua, &grant, &core));
}

/// The stand-in grant the hosts take, with every scope of `grant`.
pub fn stand_in(grant: &Grant) -> api::Grant {
    let mut out = api::Grant::new(grant.plugin());
    for (service, scopes) in grant.declared() {
        out.declare(service, &scopes);
    }
    out
}

/// Runs what the hosts queued for the plugin of `grant` in its VM, after
/// asking every host value again: their handlers' errors.
pub fn pump(core: &Core, lua: &Lua, grant: &Grant) -> Vec<mlua::Error> {
    let g = stand_in(grant);
    let mut errors = Vec::new();
    if let Err(e) = value::poll(lua) {
        errors.push(e);
    }
    errors.extend(core.sessions.pump(lua, &g));
    errors.extend(core.windows.pump(lua, &g));
    errors.extend(core.chat.pump(lua, &g));
    if let Err(e) = core.history.pump(lua, &g) {
        errors.push(e);
    }
    errors.extend(core.prompt.pump(lua, &g));
    errors.extend(core.settings.pump(lua, &g));
    if let Err(e) = system::pump_approvals(core, lua, grant) {
        errors.push(e);
    }
    if let Err(e) = super::power::pump_agents(core, lua, grant) {
        errors.push(e);
    }
    if let Err(e) = system::pump_backends(core, lua, grant) {
        errors.push(e);
    }
    errors
}

/// The `Session` handle of hub thread `id` for the plugin of `grant`,
/// when it may read threads and the thread is open.
pub fn session_handle(core: &Core, lua: &Lua, grant: &Grant, id: &str) -> mlua::Result<Value> {
    if !grant.has("Sessions", "read") {
        return Ok(Value::Nil);
    }
    if !core.sessions.is_open(id) {
        core.sessions.refresh();
    }
    if !core.sessions.is_open(id) {
        return Ok(Value::Nil);
    }
    Ok(Value::Table(core.sessions.handle(
        lua,
        &stand_in(grant),
        id,
    )?))
}

/// The `Window` handle of window `id`, or `{ Id = id }` when the hub does
/// not list it (it went, or it is not a window).
pub fn window_handle(core: &Core, lua: &Lua, grant: &Grant, id: u64) -> mlua::Result<Value> {
    let g = stand_in(grant);
    let found = core.windows.get(lua, &g, id as f64)?;
    if !found.is_nil() {
        return Ok(found);
    }
    core.windows.refresh();
    let found = core.windows.get(lua, &g, id as f64)?;
    if !found.is_nil() {
        return Ok(found);
    }
    let window = lua.create_table()?;
    window.raw_set("Id", id)?;
    Ok(Value::Table(window))
}

/// A plugin's service parameters: by service key, each parameter's
/// values (`presence(providers=discord)`).
pub(super) type Params = BTreeMap<String, BTreeMap<String, Vec<String>>>;

/// A service table: `methods` (each called with a colon), and `props`,
/// members read on first use and kept.
pub(super) fn table(
    lua: &Lua,
    methods: Vec<(&'static str, Function)>,
    props: Vec<(&'static str, Function)>,
) -> mlua::Result<Table> {
    let out = lua.create_table()?;
    for (name, f) in methods {
        out.raw_set(name, f)?;
    }
    let getters = lua.create_table()?;
    for (name, f) in props {
        getters.raw_set(name, f)?;
    }
    let kept = lua.create_table()?;
    let meta = lua.create_table()?;
    meta.raw_set(
        "__index",
        lua.create_function(move |_, (_this, key): (Value, Value)| {
            let Value::String(key) = key else {
                return Ok(Value::Nil);
            };
            let got = kept.raw_get::<Value>(&key)?;
            if !got.is_nil() {
                return Ok(got);
            }
            let Some(get) = getters.raw_get::<Option<Function>>(&key)? else {
                return Ok(Value::Nil);
            };
            let value = get.call::<Value>(())?;
            kept.raw_set(key, value.clone())?;
            Ok(value)
        })?,
    )?;
    out.set_metatable(Some(meta))?;
    out.set_readonly(true);
    Ok(out)
}

/// A method: `f` gets the arguments after the receiver.
pub(super) fn method<A, R>(
    lua: &Lua,
    service: &'static str,
    name: &'static str,
    f: impl Fn(&Lua, A) -> mlua::Result<R> + 'static,
) -> mlua::Result<(&'static str, Function)>
where
    A: mlua::FromLuaMulti,
    R: mlua::IntoLuaMulti,
{
    let f = lua.create_function(move |lua, args: MultiValue| {
        let mut args = args.into_vec().into_iter();
        let this = args.next().unwrap_or(Value::Nil);
        if !this.is_table() {
            return Err(colon(service, name));
        }
        let rest = A::from_lua_multi(MultiValue::from_vec(args.collect()), lua)?;
        let t0 = std::time::Instant::now();
        let out = f(lua, rest);
        let took = t0.elapsed();
        if took > std::time::Duration::from_millis(20) {
            eprintln!("H7PROF host {service}.{name} {took:?}");
        }
        out
    })?;
    Ok((name, f))
}

/// A member read on first use.
pub(super) fn prop(
    lua: &Lua,
    name: &'static str,
    f: impl Fn(&Lua) -> mlua::Result<Value> + 'static,
) -> mlua::Result<(&'static str, Function)> {
    Ok((
        name,
        lua.create_function(move |lua, ()| {
            let t0 = std::time::Instant::now();
            let out = f(lua);
            if t0.elapsed() > std::time::Duration::from_millis(20) {
                eprintln!("H7PROF prop {name} {:?}", t0.elapsed());
            }
            out
        })?,
    ))
}

fn sessions_table(lua: &Lua, grant: &Arc<Grant>, core: &Core) -> mlua::Result<Table> {
    let g = stand_in(grant);
    let s = core.sessions.clone();
    let (s1, g1) = (s.clone(), g.clone());
    let (s2, g2) = (s.clone(), g.clone());
    let methods = vec![
        method(lua, "Sessions", "Get", move |lua, id: String| {
            s1.get(lua, &g1, id)
        })?,
        method(lua, "Sessions", "ByChat", move |lua, id: String| {
            s2.by_chat(lua, &g2, id)
        })?,
    ];
    let mut props = Vec::new();
    let (s3, g3) = (s.clone(), g.clone());
    props.push(prop(lua, "All", move |lua| s3.all(lua, &g3))?);
    for &name in sessions::SIGNALS {
        let (s, g) = (s.clone(), g.clone());
        props.push(prop(lua, name, move |lua| {
            s.signal(lua, &g, name.to_string())
        })?);
    }
    table(lua, methods, props)
}

fn windows_table(lua: &Lua, grant: &Arc<Grant>, core: &Core) -> mlua::Result<Table> {
    let g = stand_in(grant);
    let w = core.windows.clone();
    let (w1, g1) = (w.clone(), g.clone());
    let (w2, g2) = (w.clone(), g.clone());
    let methods = vec![
        method(lua, "Windows", "Get", move |lua, id: f64| {
            w1.get(lua, &g1, id)
        })?,
        method(lua, "Windows", "Showing", move |lua, session: Value| {
            w2.showing(lua, &g2, session)
        })?,
    ];
    let mut props = Vec::new();
    let (w3, g3) = (w.clone(), g.clone());
    props.push(prop(lua, "All", move |lua| w3.all(lua, &g3))?);
    let (w4, g4) = (w.clone(), g.clone());
    props.push(prop(lua, "Focused", move |lua| w4.focused(lua, &g4))?);
    for name in ["Opened", "Closed"] {
        let (w, g) = (w.clone(), g.clone());
        props.push(prop(lua, name, move |lua| {
            w.signal(lua, &g, name.to_string())
        })?);
    }
    table(lua, methods, props)
}

fn chat_table(lua: &Lua, grant: &Arc<Grant>, core: &Core) -> mlua::Result<Table> {
    let g = stand_in(grant);
    let c = core.chat.clone();
    let news = Arc::clone(&core.news);
    let (c1, g1) = (c.clone(), g.clone());
    let (c2, g2) = (c.clone(), g.clone());
    let (c3, g3) = (c.clone(), g.clone());
    let (c4, g4, n4) = (c.clone(), g.clone(), Arc::clone(&news));
    let (c5, g5, n5) = (c.clone(), g.clone(), Arc::clone(&news));
    let (c6, g6) = (c.clone(), g.clone());
    let methods = vec![
        method(lua, "Chat", "Get", move |lua, id: String| {
            c1.get(lua, &g1, id)
        })?,
        method(lua, "Chat", "Of", move |lua, s: Value| c2.of(lua, &g2, s))?,
        method(
            lua,
            "Chat",
            "Transcript",
            move |lua, (s, limit): (Value, Option<f64>)| c3.transcript(lua, &g3, s, limit),
        )?,
        method(
            lua,
            "Chat",
            "Rename",
            move |lua, (s, name): (Value, String)| {
                let out = c4.rename(lua, &g4, s, name);
                n4.fetch_add(1, Ordering::Relaxed);
                out
            },
        )?,
        method(
            lua,
            "Chat",
            "Pin",
            move |lua, (s, pinned): (Value, bool)| {
                let out = c5.pin(lua, &g5, s, pinned);
                n5.fetch_add(1, Ordering::Relaxed);
                out
            },
        )?,
        method(
            lua,
            "Chat",
            "Fork",
            move |lua, (s, opts): (Value, Option<Table>)| c6.fork(lua, &g6, s, opts),
        )?,
    ];
    let (c7, g7) = (c.clone(), g.clone());
    let props = vec![prop(lua, "Changed", move |lua| c7.changed(lua, &g7))?];
    table(lua, methods, props)
}

fn settings_table(lua: &Lua, grant: &Arc<Grant>, core: &Core) -> mlua::Result<Table> {
    type Getter = fn(&SettingsService, &Lua, &api::Grant, String) -> mlua::Result<Value>;
    let getters: [(&'static str, Getter); 8] = [
        ("Bool", |s, l, g, k| s.bool(l, g, k)),
        ("MaybeBool", |s, l, g, k| s.maybe_bool(l, g, k)),
        ("Number", |s, l, g, k| s.number(l, g, k)),
        ("MaybeNumber", |s, l, g, k| s.maybe_number(l, g, k)),
        ("String", |s, l, g, k| s.string(l, g, k)),
        ("MaybeString", |s, l, g, k| s.maybe_string(l, g, k)),
        ("List", |s, l, g, k| s.list(l, g, k)),
        ("MaybeList", |s, l, g, k| s.maybe_list(l, g, k)),
    ];
    let g = stand_in(grant);
    let s = core.settings.clone();
    let mut methods = Vec::new();
    for (name, get) in getters {
        let (s, g) = (s.clone(), g.clone());
        methods.push(method(lua, "Settings", name, move |lua, key: String| {
            get(&s, lua, &g, key)
        })?);
    }
    let (s1, g1) = (s.clone(), g.clone());
    methods.push(method(
        lua,
        "Settings",
        "For",
        move |lua, folder: Value| s1.for_(lua, &g1, folder),
    )?);
    let (s2, g2) = (s.clone(), g.clone());
    let props = vec![prop(lua, "Changed", move |lua| s2.changed(lua, &g2))?];
    table(lua, methods, props)
}

fn storage_table(lua: &Lua, grant: &Arc<Grant>, core: &Core) -> mlua::Result<Table> {
    let g = stand_in(grant);
    let s = core.storage.clone();
    let (s1, g1) = (s.clone(), g.clone());
    let (s2, g2) = (s.clone(), g.clone());
    let (s3, g3) = (s.clone(), g.clone());
    let (s4, g4) = (s.clone(), g.clone());
    let methods = vec![
        method(lua, "Storage", "GetStore", move |lua, name: String| {
            s1.get_store(lua, &g1, name)
        })?,
        method(lua, "Storage", "GetRecord", move |lua, name: String| {
            s2.get_record(lua, &g2, name)
        })?,
        method(
            lua,
            "Storage",
            "Migrate",
            move |lua, (store, from, f): (String, f64, Function)| {
                s3.migrate(lua, &g3, store, from, f)
            },
        )?,
        method(lua, "Storage", "Usage", move |lua, ()| s4.usage(lua, &g4))?,
    ];
    table(lua, methods, Vec::new())
}

fn prompt_table(lua: &Lua, grant: &Arc<Grant>, prompt: PromptService) -> mlua::Result<Table> {
    let g = stand_in(grant);
    let (p1, g1) = (prompt.clone(), g.clone());
    let (p2, g2) = (prompt, g);
    let methods = vec![
        method(
            lua,
            "Prompt",
            "Attach",
            move |lua, (session, block): (Value, Table)| p1.attach(lua, &g1, session, block),
        )?,
        method(lua, "Prompt", "Chips", move |lua, session: Value| {
            p2.chips(lua, &g2, session)
        })?,
    ];
    table(lua, methods, Vec::new())
}

/// The calling plugin, as the capability hosts take it.
fn caller(grant: &Grant) -> Caller {
    Caller::new(grant.plugin())
}

/// A capability host's error: `h7/scope_denied` and `h7/bad_argument`
/// are thrown with their code.
fn raise(e: h7_lua::error::H7Error) -> mlua::Error {
    thrown(&e.code, e.message)
}

fn theme_table(lua: &Lua, grant: &Arc<Grant>, core: &Core) -> mlua::Result<Table> {
    let define = grant.has("Theme", "define");
    let who = caller(grant);
    let theme = core.theme.clone();
    let (t1, t2, t3, t4) = (theme.clone(), theme.clone(), theme.clone(), theme.clone());
    let (w2, w3, w4) = (who.clone(), who.clone(), who);
    let used = Arc::clone(&core.theme_users);
    let used2 = Arc::clone(&core.theme_users);
    let (p3, p4) = (grant.plugin().to_string(), grant.plugin().to_string());
    let palettes = Arc::clone(&core.palettes);
    let plugin = grant.plugin().to_string();
    // Spec 7.3: a lazy plugin may not set what lasts as it loads.
    let (m2, m3, m4) = (core.me.clone(), core.me.clone(), core.me.clone());
    let lasting = |me: &Weak<Inner>, plugin: &str, call: &str| -> mlua::Result<()> {
        super::views::upgrade(me)?.lasting(plugin, call, None)
    };
    let methods = vec![
        method(lua, "Theme", "Ms", move |_, of: Value| {
            let of = match of {
                Value::String(s) => MsOf::Token(s.to_str()?.to_string()),
                Value::Number(n) => MsOf::Ms(n),
                Value::Integer(n) => MsOf::Ms(n as f64),
                _ => {
                    return Err(bad_argument(
                        "Theme:Ms takes a motion token or milliseconds",
                    ));
                }
            };
            t1.ms(&of).map(|ms| ms as f64).map_err(raise)
        })?,
        method(
            lua,
            "Theme",
            "Register",
            move |lua, (name, palette): (String, Value)| {
                lasting(&m2, &plugin, "Theme:Register")?;
                let colors = palette_colors(palette)?;
                let handle = t2.register(&w2, define, &name, colors).map_err(raise)?;
                (palettes.lock().unwrap_or_else(|e| e.into_inner()))
                    .entry(plugin.clone())
                    .or_default()
                    .push(handle.clone());
                let theme = t2.clone();
                let out = lua.create_table()?;
                out.raw_set(
                    "Remove",
                    lua.create_function(move |_, _this: Value| {
                        theme.unregister(&handle);
                        Ok(())
                    })?,
                )?;
                Ok(out)
            },
        )?,
        method(lua, "Theme", "Use", move |_, name: String| {
            lasting(&m3, &p3, "Theme:Use")?;
            t3.use_palette(&w3, define, &name).map_err(raise)?;
            (used.lock().unwrap_or_else(|e| e.into_inner())).insert(p3.clone());
            Ok(())
        })?,
        method(lua, "Theme", "SetMotion", move |lua, spec: Value| {
            lasting(&m4, &p4, "Theme:SetMotion")?;
            let spec = motion_spec(lua, spec)?;
            t4.set_motion(&w4, define, spec).map_err(raise)?;
            (used2.lock().unwrap_or_else(|e| e.into_inner())).insert(p4.clone());
            Ok(())
        })?,
    ];
    let (c, r) = (theme.clone(), theme);
    let props = vec![
        prop(lua, "Current", move |lua| {
            let c = c.clone();
            let get = lua.create_function(move |lua, ()| {
                let now = c.current().borrow().clone();
                let out = lua.create_table()?;
                out.raw_set("Name", now.name)?;
                out.raw_set("Light", now.light)?;
                Ok(out)
            })?;
            value::read_value(lua, get)
        })?,
        prop(lua, "Reduced", move |lua| {
            let r = r.clone();
            let get = lua.create_function(move |_, ()| Ok(*r.reduced().borrow()))?;
            value::read_value(lua, get)
        })?,
    ];
    table(lua, methods, props)
}

/// `Theme:Register`'s palette, as Luau gives it: a key or value that is
/// not a string is an incomplete palette, as a bad colour is.
fn palette_colors(palette: Value) -> mlua::Result<BTreeMap<String, String>> {
    let Value::Table(t) = palette else {
        return Err(bad_argument(
            "Theme:Register takes a palette: a table of tokens to \"#rrggbb\"",
        ));
    };
    let mut colors = BTreeMap::new();
    for pair in t.pairs::<Value, Value>() {
        let (key, value) = pair?;
        let Value::String(key) = key else {
            return Err(thrown(
                THEME_INCOMPLETE,
                format!("a palette's keys are tokens, not {}", key.type_name()),
            ));
        };
        let key = key.to_str()?.to_string();
        let Value::String(value) = value else {
            return Err(thrown(
                THEME_INCOMPLETE,
                format!("{key} is a {}: a colour is \"#rrggbb\"", value.type_name()),
            ));
        };
        colors.insert(key, value.to_str()?.to_string());
    }
    Ok(colors)
}

/// `Theme:SetMotion`'s spec, as Luau gives it.
fn motion_spec(lua: &Lua, spec: Value) -> mlua::Result<MotionSpec> {
    let Value::Table(t) = spec else {
        return Err(bad_argument("Theme:SetMotion takes a MotionSpec table"));
    };
    let from = |key: &str| -> mlua::Result<Value> { t.get(key) };
    let read = |key: &str, what: &str| -> mlua::Result<serde_json::Value> {
        let v = from(key)?;
        if v.is_nil() {
            return Ok(serde_json::Value::Object(Default::default()));
        }
        lua.from_value(v)
            .map_err(|e| bad_argument(format!("MotionSpec.{key} is {what}: {e}")))
    };
    let tokens = serde_json::from_value(read("Tokens", "milliseconds by name")?)
        .map_err(|e| bad_argument(format!("MotionSpec.Tokens: {e}")))?;
    let easings = serde_json::from_value(read("Easings", "four numbers by name")?)
        .map_err(|e| bad_argument(format!("MotionSpec.Easings: {e}")))?;
    let presets = serde_json::from_value(read("Presets", "animations by name")?)
        .map_err(|e| bad_argument(format!("MotionSpec.Presets: {e}")))?;
    Ok(MotionSpec {
        tokens,
        easings,
        presets,
        fps: t.get("Fps")?,
        reduced: t.get("Reduced")?,
    })
}

/// Notify over the generated table: the note goes through the v1 rate
/// limit to the OS.
struct Notify(NotifyHost);

impl h7_api::notify::NotifyHost for Notify {
    fn send(
        &self,
        lua: &Lua,
        grant: &Grant,
        note: h7_api::notify::Note,
    ) -> mlua::Result<(bool, Option<Value>)> {
        let session = match &note.session {
            Some(v) if !v.is_nil() => Some(
                SessionsService::id_of(lua, v)
                    .ok_or_else(|| bad_argument("Note.Session is a Session from Sessions"))?,
            ),
            _ => None,
        };
        let spec = NoteSpec {
            title: note.title,
            body: note.body,
            tag: note.tag,
            urgency: note.urgency.map(|u| u.as_str().to_string()),
            session,
        };
        match self.0.send(&caller(grant), spec) {
            Ok(None) => Ok((true, None)),
            Ok(Some(e)) => Ok((false, Some(error_value(lua, &e)?))),
            Err(e) => Err(raise(e)),
        }
    }
}

/// An error as a value: an `H7Error`, `{ code, message }`, as every
/// other service returns one.
fn error_value(lua: &Lua, e: &h7_lua::error::H7Error) -> mlua::Result<Value> {
    let t = lua.create_table()?;
    t.raw_set("code", e.code.as_str())?;
    t.raw_set("message", e.message.as_str())?;
    Ok(Value::Table(t))
}

/// `<home>/scripts/<name>/plugin.toml` as a table, for what schema 3's
/// `Manifest` does not keep yet (`folder = true`, `inherit`).
fn raw_manifest(home: &Path, name: &str) -> Option<toml::Table> {
    let path = home.join("scripts").join(name).join("plugin.toml");
    toml::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// The settings declared `folder = true`.
fn folder_keys(raw: Option<&toml::Table>) -> BTreeSet<String> {
    let Some(settings) = raw
        .and_then(|t| t.get("settings"))
        .and_then(toml::Value::as_table)
    else {
        return BTreeSet::new();
    };
    (settings.iter())
        .filter(|(_, s)| s.get("folder").and_then(toml::Value::as_bool) == Some(true))
        .map(|(k, _)| k.clone())
        .collect()
}

/// The stores `[storage.stores.*]` declares, as the Storage host takes
/// them.
fn stores(raw: Option<&toml::Table>, manifest: &Manifest) -> BTreeMap<String, api::Store> {
    let Some(raw) = raw else {
        return BTreeMap::new();
    };
    let text = toml::to_string(raw).unwrap_or_default();
    let input = match h7_manifest::types_gen::TypesInput::from_toml(&text, "plugin.toml") {
        Ok(input) => input,
        Err(why) => {
            crate::log::write(format!(
                "plugins v2: {}: [storage] {why}; no stores",
                manifest.name
            ));
            return BTreeMap::new();
        }
    };
    let declared = raw
        .get("storage")
        .and_then(|s| s.get("stores"))
        .and_then(toml::Value::as_table);
    (input.stores.into_iter())
        .map(|(name, s)| {
            let inherit = declared
                .and_then(|d| d.get(&name))
                .and_then(|d| d.get("inherit"))
                .and_then(toml::Value::as_bool)
                .unwrap_or(false);
            let store = api::Store {
                scope: s.scope,
                version: s.version,
                schema: store_type(s.schema),
                record: s.record,
                inherit,
            };
            (name, store)
        })
        .collect()
}

fn store_type(t: h7_manifest::types_gen::StoreType) -> api::StoreType {
    match t {
        h7_manifest::types_gen::StoreType::Atom {
            base,
            list,
            optional,
        } => api::StoreType::Atom {
            base,
            list,
            optional,
        },
        h7_manifest::types_gen::StoreType::Table(fields) => api::StoreType::Table(
            (fields.into_iter())
                .map(|(k, v)| (k, store_type(v)))
                .collect(),
        ),
    }
}

/// The parts of config.toml the v2 hosts read: `[plugins]` (Settings)
/// and `[backends]` (Backends). A change to either is a config change
/// for them; Settings reads only `[plugins]`.
pub fn config(hub: &crate::hub::Hub) -> toml::Table {
    let mut out = toml::Table::new();
    for key in ["plugins", "backends"] {
        if let Some(value) = hub.core.setting(key) {
            out.insert(key.into(), value);
        }
    }
    out
}

/// A streamed piece of a block (or a subagent's): the block's own event
/// follows, so no host value or signal changes for it.
fn is_delta(event: &h7_backend::Event) -> bool {
    use h7_backend::Event;
    match event {
        Event::Nested { event, .. } => is_delta(event),
        Event::TextDelta { .. } | Event::ThinkingDelta { .. } | Event::ToolOutput { .. } => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_delta_wakes_no_vm_but_a_finished_block_does() {
        use h7_backend::Event;
        let delta = Event::TextDelta { text: "a".into() };
        assert!(is_delta(&delta));
        assert!(is_delta(&Event::Nested {
            parent: "t".into(),
            event: Box::new(delta),
        }));
        assert!(!is_delta(&Event::Text { text: "a".into() }));
        assert!(!is_delta(&Event::ApprovalResolved {
            request_id: "r".into()
        }));
    }

    #[test]
    fn the_theme_pieces_stop_when_the_plugin_that_set_them_unloads() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = super::super::Runtime::start(Weak::new(), dir.path());
        let core = runtime.core();
        assert!(!core.theme_used());
        (core.theme_users.lock().unwrap()).insert("themes".into());
        assert!(core.theme_used());
        core.close("other");
        assert!(core.theme_used());
        core.close("themes");
        assert!(!core.theme_used());
    }

    #[test]
    fn the_stand_in_grant_has_every_scope_the_grant_holds() {
        let mut grant = Grant::new("p");
        grant.declare("sessions", "^2.0", &["bypass"]).unwrap();
        grant.declare("theme", "^2.0", &["define"]).unwrap();
        let g = stand_in(&grant);
        assert!(g.has("Sessions", "bypass") && g.has("Sessions", "drive"));
        assert!(g.has("Sessions", "read") && g.has("Theme", "define"));
        assert!(!g.has("Chat", "read"));
    }

    #[test]
    fn a_member_is_read_on_first_use_and_methods_check_the_colon() {
        let lua = Lua::new();
        let reads = std::rc::Rc::new(std::cell::Cell::new(0));
        let counted = std::rc::Rc::clone(&reads);
        let t = table(
            &lua,
            vec![method(&lua, "X", "Twice", |_, n: f64| Ok(n * 2.0)).unwrap()],
            vec![
                prop(&lua, "Value", move |_| {
                    counted.set(counted.get() + 1);
                    Ok(Value::Integer(7))
                })
                .unwrap(),
            ],
        )
        .unwrap();
        lua.globals().set("X", t).unwrap();
        assert_eq!(reads.get(), 0);
        let got: (f64, i64, i64) = lua
            .load("return X:Twice(4), X.Value, X.Value")
            .eval()
            .unwrap();
        assert_eq!(got, (8.0, 7, 7));
        assert_eq!(reads.get(), 1);
        let err = lua.load("return X.Twice(4)").exec().unwrap_err();
        assert!(
            err.to_string().contains("call X:Twice with a colon"),
            "{err}"
        );
        assert!(lua.load("X.Other = 1").exec().is_err());
    }

    #[test]
    fn folder_keys_and_stores_come_from_the_raw_manifest() {
        let raw: toml::Table = toml::from_str(
            r#"
            [settings.dir]
            type = "string"
            default = ""
            folder = true
            [settings.other]
            type = "bool"
            default = false
            [storage.stores.notes]
            scope = "thread"
            schema = "string"
            inherit = true
            "#,
        )
        .unwrap();
        assert_eq!(folder_keys(Some(&raw)), BTreeSet::from(["dir".to_string()]));
        let mut with_name = raw.clone();
        with_name.insert("name".into(), "p".into());
        let dir = tempfile::tempdir().unwrap();
        let plugin = dir.path().join("p");
        std::fs::create_dir_all(plugin.join("src")).unwrap();
        std::fs::write(plugin.join("src/init.luau"), "").unwrap();
        std::fs::write(
            plugin.join("plugin.toml"),
            "schema = 3\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"x\"\n[h7]\nmin = \"0.5.0\"\n",
        )
        .unwrap();
        let m = h7_manifest::parse_dir(&plugin).unwrap();
        let stores = stores(Some(&with_name), &m);
        let notes = &stores["notes"];
        assert_eq!(notes.scope, "thread");
        assert!(notes.inherit && !notes.record);
    }
}
