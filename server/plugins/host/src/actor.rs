//! One supervised kernel actor per plugin (decisions 4, 6, 8, 10, 12).
//!
//! Only the actor appends to the plugin's log, and every entry carries
//! `taint::PLUGIN` (spec 8). The pump sends envelopes and posts the
//! incarnation's wake letters; it never appends.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use h7_errors::{Code, Coded};
use h7_identity::Keypair;
use h7_kernel::store::{BoxFuture, NewEntry};
use h7_kernel::{
    ActorFault, Address, Behaviour, Body, Ctx, Factory, Grant, Kind, Letter, MsgId, taint,
};
use h7_plugins_runtime::error::{DEP_MISSING, PLUGIN_ERROR};
use h7_plugins_runtime::faults::{Level, Stopped, Verdict};
use h7_plugins_runtime::outbox::{CallId, OUTBOX, Outbox, PanelOut};
use h7_plugins_runtime::rt::{
    About, Answer, Budgets, DEFAULT_HEAP, Entry, Fault, Pool, VmConfig, check_heap,
};
use h7_plugins_runtime::{bridge, exports, future, loader, tasks, ui};
use h7_services_api::pb::common::{Call, Event, Reply, StreamClose, call::Target, reply};
use h7_services_api::pb::plugin::{
    CommandReply, CommandRequest, ExportsReply, InvokeReply, InvokeRequest, KeyReply, KeyRequest,
    UiEventReply, UiEventRequest,
};
use h7_services_api::pb::plugins::{PanelRemovedEvent, PanelSetEvent, StartedEvent, StoppedEvent};
use h7_services_api::rt::{self, ServiceError};
use prost::Message;

use crate::books::Books;
use crate::catalog::{self, Uses};
use crate::grant::{mint_for, renew_after};
use crate::language::{SelfInfo, language};
use crate::manifest::{Manifest, code_dir};
use crate::pump::{
    Answers, Pending, Pump, PumpParts, Waiting, call_body, letter, lock, send_waiting,
};
use crate::settings::{self, SettingsBook};
use crate::ui::{UiChange, UiSink, UiWriter};
use crate::workspaces::{WorkspaceFinder, WorkspaceGrants};

/// How long a turn that left work behind waits before it runs again.
pub const FRAME: Duration = Duration::from_millis(33);
/// `h7/needs_migrate` (Task 5's `BUILTIN` entry).
pub const NEEDS_MIGRATE: Code = Code::new("h7/needs_migrate");
/// `h7/plugin_unknown` (Task 9's schema).
pub const PLUGIN_UNKNOWN: Code = Code::new("h7/plugin_unknown");
/// `h7/plugin_ui_unknown` (`plugin.ui_event`, spec 9.6).
pub const PLUGIN_UI_UNKNOWN: Code = Code::new("h7/plugin_ui_unknown");
/// The tries a reply owed at stop gets while the caller is busy.
const STOP_REPLY_TRIES: u32 = 3;

/// Tells the replicator that `addr`'s log grew.
pub type Appended = Arc<dyn Fn(&Address) + Send + Sync>;

/// Sees every entry a plugin appends, after [`Appended`]: (plugin, kind,
/// payload). The plugin host publishes `plugins.started` and
/// `plugins.stopped` to the `plugins` service's subscribers through it.
pub type Life = Arc<dyn Fn(&Address, &str, &[u8]) + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Registry,
    Dev,
}

#[derive(Clone)]
pub struct PluginSpec {
    pub name: String,
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub origin: Origin,
    pub tier: &'static str,
    /// The person let it change files in their workspaces when they
    /// installed it (G6). Every plugin reads them.
    pub write: bool,
}

/// What every plugin actor of a node shares: the plugin host's state.
pub struct Shared {
    pub owner: String,
    pub key: Arc<Keypair>,
    pub pool: Arc<Pool>,
    pub budgets: Budgets,
    pub plugin_agents: u32,
    pub specs: Arc<RwLock<BTreeMap<String, PluginSpec>>>,
    pub books: Books,
    pub appended: Appended,
    /// The host's hook on appended entries (`|_, _, _| {}` in tests).
    pub life: Life,
    pub about: About,
    /// `grant::GRANT_LIFETIME` outside tests.
    pub grant_lifetime: Duration,
    /// The node's workspaces, for calls that need one (G6).
    pub workspaces: Arc<dyn WorkspaceFinder>,
    /// Where the plugins' UI mounts and accents go (spec 9.6).
    pub ui: Arc<dyn UiSink>,
    /// `<home>/secrets.toml`, where the plugins' secret settings are
    /// (`None` in tests: every secret setting reads as unset).
    pub secrets_file: Option<PathBuf>,
    /// Each running plugin's `Settings` values, and the home their files
    /// are read from.
    pub settings: Arc<SettingsBook>,
}

/// The incarnation's own wake letters (Plan 1B decision 12).
#[derive(Debug, Clone, PartialEq)]
pub enum Wake {
    /// A `Tasks` timer is due.
    Timer(CallId),
    /// The frame after a turn that left work behind.
    Frame,
    /// Mint the grant again.
    Renew,
    /// The host changed some `Settings` values: fire `Settings.Changed`.
    Settings,
    /// The plugin set (`panel` Some) or removed (None) its panel `id`
    /// (spec 9.6): the actor writes `plugins.panel_set` or
    /// `plugins.panel_removed` to the plugin's own log. `seq` numbers the
    /// pump's panel wakes in the order the VM sent them: wake letters
    /// are separate timers and may arrive out of order, so one older than
    /// the last written for its id is dropped.
    Panel {
        id: String,
        seq: u64,
        panel: Option<Box<PanelOut>>,
    },
    /// A mount or accent changed (spec 9.6). `seq` numbers the pump's UI
    /// wakes as `Panel`'s does; the incarnation's `UiWriter` drops an
    /// older one.
    Ui { seq: u64, change: UiChange },
    /// Writes that waited for the plugin's UI write limit may go now.
    UiFlush,
}

/// Wakes incarnation `inc`, whose context is `ctx`, to fire
/// `Settings.Changed` for the values the host changed.
pub(crate) fn wake_settings(ctx: &Ctx, inc: u64) {
    let _ = ctx.timer_after(
        Duration::ZERO,
        Body::local(Stamped {
            inc,
            wake: Wake::Settings,
        }),
    );
}

/// A wake letter with the stamp of the incarnation that set it: a letter
/// still queued when the incarnation ends never reaches the next (D4).
#[derive(Debug)]
pub(crate) struct Stamped {
    pub inc: u64,
    pub wake: Wake,
}

/// Stamps only need to be unique within the process.
static INCARNATION: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct PluginStopped(String);

pub struct PluginFactory {
    pub shared: Arc<Shared>,
}

impl Factory for PluginFactory {
    fn make(&self, addr: &Address) -> Box<dyn Behaviour> {
        Box::new(PluginActor {
            shared: Arc::clone(&self.shared),
            name: addr.id().unwrap_or_default().to_string(),
            inc: INCARNATION.fetch_add(1, Ordering::Relaxed),
            live: None,
        })
    }
}

/// What a running incarnation holds; `None` before boot and after stop.
/// Whoever takes it frees it with [`PluginActor::release`]: `stop`, or
/// `Drop` when the kernel drops the behaviour without a stop (a park, a
/// panic, a store fault; review I1).
struct Live {
    /// The incarnation's context, for the letters `Drop` still sends.
    ctx: Ctx,
    vm: h7_plugins_runtime::rt::VmHandle,
    _pump: Pump,
    pending: Pending,
    answers: Answers,
    uses: Uses,
    frame_armed: bool,
    /// The `seq` of the last panel wake written, by panel id.
    panels: BTreeMap<String, u64>,
    /// The incarnation's mounts and accents in the state tree.
    ui: UiWriter,
    /// A `UiFlush` wake is set.
    ui_armed: bool,
}

pub struct PluginActor {
    shared: Arc<Shared>,
    name: String,
    inc: u64,
    live: Option<Live>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A VM job's answer; a dropped answer means the pool lost the VM.
async fn ask<R>(rx: Answer<Result<R, Fault>>) -> Result<R, Fault> {
    rx.await.unwrap_or(Err(Fault::Dead))
}

/// The body's bytes: wire bytes, or a local prost value.
fn bytes_of<T: Message + Default + 'static>(body: &Body) -> Option<Vec<u8>> {
    match body {
        Body::Wire(b) => Some(b.to_vec()),
        local => local.get::<T>().map(Message::encode_to_vec),
    }
}

fn heap_of(memory: u64) -> usize {
    usize::try_from(memory)
        .ok()
        .filter(|n| *n > 0)
        .and_then(|n| check_heap(n).ok())
        .unwrap_or(DEFAULT_HEAP)
}

impl PluginActor {
    fn spec(&self) -> Option<PluginSpec> {
        self.shared
            .specs
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&self.name)
            .cloned()
    }

    fn entry(&self, ctx: &Ctx, kind: &str, payload: Vec<u8>) -> NewEntry {
        // Spec 8: every plugin entry carries the taint.
        NewEntry::new(ctx.addr().clone(), kind, payload).with_taint(taint::PLUGIN)
    }

    /// Appends (the store's busy answers are waited out by `Ctx::append`),
    /// then tells the replicator.
    async fn append(&self, ctx: &Ctx, e: NewEntry) -> Result<(), ActorFault> {
        ctx.append(&e).await?;
        (self.shared.appended)(ctx.addr());
        (self.shared.life)(ctx.addr(), &e.kind, e.payload.as_ref());
        Ok(())
    }

    fn stamped(&self, wake: Wake) -> Body {
        Body::local(Stamped {
            inc: self.inc,
            wake,
        })
    }

    /// Mints the plugin's grant and sets the renewal.
    fn mint(&self, ctx: &Ctx, uses: &Uses) -> Result<(), Stopped> {
        let s = &self.shared;
        let token = mint_for(
            &s.key,
            &s.owner,
            uses,
            s.plugin_agents,
            now_secs(),
            s.grant_lifetime,
        )
        .map_err(|e| {
            self.decided(
                PLUGIN_ERROR,
                format!("{} could not get its grant", self.name),
                e.to_string(),
            )
        })?;
        ctx.set_grant(Grant::Token(token.into_bytes().into()));
        let _ = ctx.timer_after(renew_after(s.grant_lifetime), self.stamped(Wake::Renew));
        Ok(())
    }

    /// A stop the host decided: counted by the book and kept for the notice.
    fn decided(&self, code: Code, message: String, cause: String) -> Stopped {
        self.shared.books.with(&self.name, |b| {
            b.stopped(Stopped {
                code,
                message,
                cause,
            })
        })
    }

    fn load_failed(&self, error: &str) -> Stopped {
        self.shared
            .books
            .with(&self.name, |b| b.load_failed(error, Instant::now()))
    }

    /// Start steps 1 to 6. `Ok(Err(s))`: stop with `s`. `Err(f)`: a kernel fault.
    async fn boot(&mut self, ctx: &Ctx) -> Result<Result<(), Stopped>, ActorFault> {
        let Some(spec) = self.spec() else {
            return Err(ActorFault::failed(
                PLUGIN_UNKNOWN.as_str(),
                PluginStopped(format!("no plugin is named {}", self.name)),
            ));
        };
        let m = &spec.manifest;
        if m.schema < 3 {
            return Ok(Err(self.decided(
                NEEDS_MIGRATE,
                format!("{} needs h7 plugin migrate", self.name),
                format!("plugin.toml schema {}", m.schema),
            )));
        }
        let uses = match catalog::uses(m) {
            Ok(u) => u,
            Err(e) => {
                return Ok(Err(self.decided(
                    e.code(),
                    format!("{} cannot start", self.name),
                    e.to_string(),
                )));
            }
        };
        let deps: BTreeSet<String> = {
            let specs = self
                .shared
                .specs
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            for (dep, d) in m.dependencies.iter().filter(|(_, d)| !d.optional) {
                let ok = specs
                    .get(dep)
                    .and_then(|s| s.manifest.exports.as_ref())
                    .and_then(|x| x.version.as_ref())
                    .is_some_and(|v| d.req.matches(v));
                if !ok {
                    return Ok(Err(self.decided(
                        DEP_MISSING,
                        format!("{} cannot start", self.name),
                        format!(
                            "[dependencies] {dep} {}: not installed or no matching [exports] version",
                            d.req
                        ),
                    )));
                }
            }
            m.dependencies.keys().cloned().collect()
        };
        if let Err(s) = self.mint(ctx, &uses) {
            return Ok(Err(s));
        }
        let Some(code) = code_dir(&spec.dir) else {
            return Ok(Err(self.load_failed("the plugin has no src/init.luau")));
        };

        // The saved settings, read off the workers (a file read).
        let home = self.shared.settings.home().map(PathBuf::from);
        let manifest = m.clone();
        let loaded =
            tokio::task::spawn_blocking(move || settings::load(&manifest, home.as_deref()))
                .await
                .unwrap_or_else(|_| settings::load(m, None));
        let values = settings::declare(m, &loaded);

        let (outbox, rx) = Outbox::channel(OUTBOX);
        let mut budgets = self.shared.budgets;
        budgets.heap = heap_of(m.load.memory);
        // A dev folder's plugin gets no secrets: the file is the person's,
        // by plugin name, and a folder can bring a plugin of any name.
        let secrets_file = match spec.origin {
            Origin::Registry => self.shared.secrets_file.clone(),
            Origin::Dev => None,
        };
        let secret_settings = crate::secrets::settings_for(m, secrets_file);
        let ui_fn: bridge::LocalFn = Arc::new(ui::ui_table);
        let input_fn: bridge::LocalFn = Arc::new(ui::input_table);
        let tasks_fn: bridge::LocalFn = Arc::new(tasks::tasks_table);
        let locals: Vec<(&'static str, bridge::LocalFn)> = vec![
            ("UI", ui_fn),
            ("Input", input_fn),
            ("Tasks", tasks_fn),
            ("Plugins", exports::plugins_local(deps)),
            (
                "Secrets",
                h7_plugins_runtime::secrets::secrets_local(secret_settings.clone()),
            ),
            (
                "Net",
                h7_plugins_runtime::secrets::net_local(secret_settings),
            ),
            (
                "Settings",
                h7_plugins_runtime::settings::local(Arc::clone(&values)),
            ),
        ];
        let mut me = SelfInfo::of(m, spec.origin == Origin::Dev, &uses);
        me.tier = spec.tier;
        let config = VmConfig::new(budgets)
            .with_get_service(bridge::get_service(uses.names.clone(), locals))
            .with_language(language(me, m.errors.clone()))
            .with_about(self.shared.about.clone());
        // `Pool::spawn` waits on the plugin worker, which may be running
        // another plugin's job: not on a tokio worker (review M5).
        let pool = Arc::clone(&self.shared.pool);
        let name = self.name.clone();
        let spawned = tokio::task::spawn_blocking(move || pool.spawn(&name, config)).await;
        let vm = match spawned {
            Ok(Ok(vm)) => vm,
            Ok(Err(e)) => return Ok(Err(self.load_failed(&e.to_string()))),
            Err(join) => return Ok(Err(self.load_failed(&join.to_string()))),
        };
        let version = m
            .exports
            .as_ref()
            .and_then(|x| x.version.as_ref())
            .map(ToString::to_string)
            .unwrap_or_default();
        // A test harness's clock (`crate::clock`), read before the code runs.
        let clock = crate::clock::of(ctx.addr());
        let load = ask(vm.run(Entry::Load, move |lua| {
            outbox.install(lua);
            future::install(lua)?;
            if let Some(clock) = clock {
                tasks::set_clock(lua, std::rc::Rc::new(move || clock.now_ms()));
            }
            exports::set_version(lua, &version);
            loader::load(lua, &code)?;
            exports::loaded(lua);
            Ok(())
        }))
        .await;
        if let Err(f) = load {
            self.shared.pool.remove(&vm);
            return Ok(Err(self.load_failed(&f.to_string())));
        }

        let pending: Pending = Arc::default();
        let answers: Answers = Arc::default();
        let s = &self.shared;
        let grants = WorkspaceGrants::new(
            Arc::clone(&s.key),
            &s.owner,
            uses.clone(),
            s.plugin_agents,
            s.grant_lifetime,
            spec.write,
        );
        let pump = Pump::start(PumpParts {
            ctx: ctx.clone(),
            rx,
            pending: Arc::clone(&pending),
            answers: Arc::clone(&answers),
            vm: vm.clone(),
            books: self.shared.books.clone(),
            name: self.name.clone(),
            inc: self.inc,
            panels: 0,
            workspaces: Arc::clone(&self.shared.workspaces),
            grants: Arc::new(grants),
            ui: 0,
        });
        self.live = Some(Live {
            ctx: ctx.clone(),
            vm,
            _pump: pump,
            pending,
            answers,
            uses,
            frame_armed: false,
            panels: BTreeMap::new(),
            ui: UiWriter::new(ctx.addr().clone(), Arc::clone(&self.shared.ui)),
            ui_armed: false,
        });
        self.shared
            .settings
            .started(&self.name, self.inc, ctx.clone(), values);
        let started = StartedEvent {
            name: self.name.clone(),
            version: m.version.to_string(),
            runs: m.runs.as_str().into(),
        };
        self.append(
            ctx,
            self.entry(ctx, "plugins.started", started.encode_to_vec()),
        )
        .await?;
        // The manifest's warnings (`h7/runs_parked` among them) go to the
        // plugin's log, where `/plugin log` shows them.
        self.shared.books.with(&self.name, |b| {
            b.started();
            for w in &m.warnings {
                b.write(Level::Warn, &format!("{}: {}", w.code, w.message));
            }
            for w in &loaded.warnings {
                b.write(Level::Warn, w);
            }
        });
        Ok(Ok(()))
    }

    /// Runs a VM job; its fault is collected, not returned early (review M14).
    async fn job<R: Send + 'static>(
        &self,
        faults: &mut Vec<Fault>,
        entry: Entry,
        f: impl FnOnce(&mlua::Lua) -> mlua::Result<R> + Send + 'static,
    ) -> Option<R> {
        let vm = self.live.as_ref()?.vm.clone();
        match ask(vm.run(entry, f)).await {
            Ok(r) => Some(r),
            Err(fault) => {
                faults.push(fault);
                None
            }
        }
    }

    /// One letter. `Ok(Some(s))`: the host decided to stop (design D8).
    async fn on_letter(
        &mut self,
        ctx: &Ctx,
        letter: Letter,
        faults: &mut Vec<Fault>,
    ) -> Result<Option<Stopped>, ActorFault> {
        // Clone what the arms need, so no borrow of `live` is held (D11).
        let Some(pending) = self.live.as_ref().map(|l| Arc::clone(&l.pending)) else {
            return Ok(None);
        };
        if letter.from == *ctx.addr() && letter.payload.is::<Stamped>() {
            let Ok(Stamped { inc, wake }) = letter.payload.take::<Stamped>() else {
                return Ok(None);
            };
            if inc != self.inc {
                return Ok(None);
            }
            match wake {
                Wake::Timer(id) => {
                    self.job(faults, Entry::Event, move |lua| {
                        tasks::fire(lua, id)?;
                        future::settle(lua, id, Ok(mlua::Value::Nil))
                    })
                    .await;
                }
                Wake::Frame => {
                    if let Some(l) = self.live.as_mut() {
                        l.frame_armed = false;
                    }
                }
                Wake::Settings => {
                    let keys = self.shared.settings.take_changed(&self.name, self.inc);
                    self.job(faults, Entry::Event, move |lua| {
                        h7_plugins_runtime::settings::changed(lua, &keys)
                    })
                    .await;
                }
                Wake::Panel { id, seq, panel } => self.panel(ctx, id, seq, panel).await?,
                Wake::Ui { seq, change } => {
                    if let Some(l) = self.live.as_mut() {
                        l.ui.offer(seq, change);
                    }
                    self.write_ui(ctx);
                }
                Wake::UiFlush => {
                    if let Some(l) = self.live.as_mut() {
                        l.ui_armed = false;
                    }
                    self.write_ui(ctx);
                }
                Wake::Renew => {
                    // A failing mint will fail again: stop now (design D8).
                    let uses = self
                        .live
                        .as_ref()
                        .map(|l| l.uses.clone())
                        .unwrap_or_default();
                    if let Err(s) = self.mint(ctx, &uses) {
                        return Ok(Some(s));
                    }
                }
            }
            return Ok(None);
        }
        let cause = letter.cause;
        match letter.kind {
            Kind::Reply | Kind::StreamChunk | Kind::StreamClose | Kind::Event => {
                // Only the address the letter went to settles it (review M3).
                let waiting = {
                    let mut p = lock(&pending);
                    match cause {
                        Some(c) if p.get(&c).is_some_and(|w| *w.to() == letter.from) => {
                            if matches!(letter.kind, Kind::Reply | Kind::StreamClose) {
                                p.remove(&c)
                            } else {
                                p.get(&c).cloned()
                            }
                        }
                        _ => None,
                    }
                };
                self.answered(letter, waiting, faults).await;
            }
            Kind::Call => self.serve_call(ctx, letter, faults).await,
            // The plugin service has no streams: its sender hears so
            // instead of waiting forever (review M7).
            Kind::StreamOpen => {
                let err = ServiceError::bad_request("the plugin service has no streams");
                let _ = ctx.reply(&letter, Body::wire(rt::reply(Err(err)).encode_to_vec()));
            }
            _ => {}
        }
        Ok(None)
    }

    /// A reply, stream item, stream end or event for something the plugin sent.
    async fn answered(
        &mut self,
        letter: Letter,
        waiting: Option<Waiting>,
        faults: &mut Vec<Fault>,
    ) {
        match (letter.kind, waiting) {
            (Kind::Reply, Some(Waiting::Call { id, .. })) => {
                let b = bytes_of::<Reply>(&letter.payload).unwrap_or_default();
                self.job(faults, Entry::Event, move |lua| bridge::reply(lua, id, &b))
                    .await;
            }
            (Kind::Reply, Some(Waiting::Invoke { id, .. })) => {
                let b = bytes_of::<Reply>(&letter.payload).unwrap_or_default();
                let bad = |why: String| future::Failure {
                    code: "h7/bad_request".into(),
                    message: why,
                    next: String::new(),
                };
                let result = match Reply::decode(b.as_slice()).ok().and_then(|r| r.result) {
                    Some(reply::Result::Ok(ok)) => InvokeReply::decode(ok.as_slice())
                        .map(|r| r.result)
                        .map_err(|e| bad(e.to_string())),
                    Some(reply::Result::Error(e)) => Err(bridge::failure_of(&e)),
                    None => Err(bad("an empty reply".into())),
                };
                self.job(faults, Entry::Event, move |lua| {
                    exports::answered(lua, id, result)
                })
                .await;
            }
            (Kind::StreamChunk, Some(Waiting::Stream { id, .. })) => {
                let b = bytes_of::<Reply>(&letter.payload).unwrap_or_default();
                self.job(faults, Entry::Event, move |lua| bridge::chunk(lua, id, &b))
                    .await;
            }
            (Kind::StreamClose, Some(Waiting::Stream { id, .. })) => {
                let b = bytes_of::<StreamClose>(&letter.payload).unwrap_or_default();
                self.job(faults, Entry::Event, move |lua| bridge::close(lua, id, &b))
                    .await;
            }
            (Kind::Event, Some(Waiting::Events { service, event, .. })) => {
                let body = bytes_of::<Event>(&letter.payload)
                    .and_then(|b| Event::decode(b.as_slice()).ok())
                    .map(|e| e.body)
                    .unwrap_or_default();
                self.job(faults, Entry::Event, move |lua| {
                    bridge::event(lua, service, event, &body)
                })
                .await;
            }
            (Kind::StreamClose, Some(Waiting::Events { service, event, to })) => {
                // A service that gave up on a subscriber that fell behind
                // closes with `h7/svc_busy` and says to subscribe again: the
                // events in between are lost, the later ones still come.
                let busy = bytes_of::<StreamClose>(&letter.payload)
                    .and_then(|b| StreamClose::decode(b.as_slice()).ok())
                    .and_then(|c| c.error)
                    .is_some_and(|e| e.code == h7_services_host::codes::BUSY);
                let open = self
                    .live
                    .as_ref()
                    .map(|l| (l.ctx.clone(), Arc::clone(&l.pending)));
                let again = match open {
                    Some((ctx, pending)) if busy => {
                        resubscribe(&ctx, &pending, service, event, to).await
                    }
                    _ => false,
                };
                let (level, said) = if again {
                    (
                        Level::Info,
                        format!("the {service}.{event} subscription fell behind; subscribed again"),
                    )
                } else {
                    (
                        Level::Warn,
                        format!("the {service}.{event} subscription closed"),
                    )
                };
                self.shared
                    .books
                    .with(&self.name, |b| b.write(level, &said));
            }
            // A late reply to a call the plugin no longer waits for.
            _ => {}
        }
    }

    /// Writes a panel change to the plugin's own log, where the plugin
    /// deriver makes it the `Panel` node at `plugin/<name>/panel/<id>`.
    ///
    /// Warden scoping by construction (spec 9.6): the entry goes to this
    /// actor's own log, and the deriver only shapes nodes under the log's
    /// own plugin address, so a plugin can only ever write its own
    /// `plugin/<name>/panel/**`. The VM never names the plugin: `name` is
    /// the actor's.
    async fn panel(
        &mut self,
        ctx: &Ctx,
        id: String,
        seq: u64,
        panel: Option<Box<PanelOut>>,
    ) -> Result<(), ActorFault> {
        let Some(live) = self.live.as_mut() else {
            return Ok(());
        };
        if live.panels.get(&id).is_some_and(|last| *last >= seq) {
            return Ok(());
        }
        live.panels.insert(id.clone(), seq);
        let e = match panel {
            Some(p) => {
                let PanelOut { title, elements } = *p;
                let ev = PanelSetEvent {
                    name: self.name.clone(),
                    id,
                    title,
                    elements,
                };
                self.entry(ctx, "plugins.panel_set", ev.encode_to_vec())
            }
            None => {
                let ev = PanelRemovedEvent {
                    name: self.name.clone(),
                    id,
                };
                self.entry(ctx, "plugins.panel_removed", ev.encode_to_vec())
            }
        };
        self.append(ctx, e).await
    }

    /// Writes the plugin's waiting UI changes as far as its write limit
    /// allows, and sets a `UiFlush` wake for the rest.
    fn write_ui(&mut self, ctx: &Ctx) {
        let inc = self.inc;
        let Some(l) = self.live.as_mut() else {
            return;
        };
        let now = Instant::now();
        if let Some(at) = l.ui.flush(now)
            && !l.ui_armed
        {
            l.ui_armed = true;
            let wake = Stamped {
                inc,
                wake: Wake::UiFlush,
            };
            let _ = ctx.timer_after(at.saturating_duration_since(now), Body::local(wake));
        }
    }

    /// The plugin service (Task 9). Every call gets a reply, a failing
    /// handler included (its fault is also counted).
    ///
    /// `command` runs a handler of this plugin's VM only: a caller
    /// addresses `plugin/<name>`, so a panel's button (spec 9.6), which
    /// clients send as this same call to the panel owner's address, can
    /// only ever run the owner's own commands. `UI:SetPanel` already
    /// refuses a button whose command the VM has not registered.
    async fn serve_call(&mut self, ctx: &Ctx, letter: Letter, faults: &mut Vec<Fault>) {
        let call = bytes_of::<Call>(&letter.payload).and_then(|b| Call::decode(b.as_slice()).ok());
        let Some(Call {
            target: Some(Target::Method(method)),
            args,
        }) = call
        else {
            let err = ServiceError::bad_request("not a plugin call");
            let _ = ctx.reply(&letter, Body::wire(rt::reply(Err(err)).encode_to_vec()));
            return;
        };
        let before = faults.len();
        let handler_failed = |faults: &Vec<Fault>| {
            faults.get(before).map(|f| {
                ServiceError::new(
                    PLUGIN_ERROR.as_str(),
                    f.to_string(),
                    "/plugin log shows the error",
                )
            })
        };
        let result: Result<Vec<u8>, ServiceError> = match method.as_str() {
            "command" => match CommandRequest::decode(args.as_slice()) {
                Ok(r) => {
                    let ran = self
                        .job(faults, Entry::Key, move |lua| {
                            ui::command(lua, &r.name, &r.args, r.thread.as_deref())
                        })
                        .await;
                    handler_failed(faults).map_or(
                        Ok(CommandReply {
                            ran: ran.unwrap_or(false),
                        }
                        .encode_to_vec()),
                        Err,
                    )
                }
                Err(e) => Err(ServiceError::bad_request(e)),
            },
            "key" => match KeyRequest::decode(args.as_slice()) {
                Ok(r) => {
                    let ran = self
                        .job(faults, Entry::Key, move |lua| {
                            ui::key(lua, &r.action, r.thread.as_deref())
                        })
                        .await;
                    handler_failed(faults).map_or(
                        Ok(KeyReply {
                            ran: ran.unwrap_or(false),
                        }
                        .encode_to_vec()),
                        Err,
                    )
                }
                Err(e) => Err(ServiceError::bad_request(e)),
            },
            "ui_event" => match UiEventRequest::decode(args.as_slice()) {
                Ok(r) => {
                    let (mount, path, kind) = (r.mount.clone(), r.path.clone(), r.kind.clone());
                    let acted = self
                        .job(faults, Entry::Key, move |lua| {
                            ui::act(lua, &r.mount, &r.path, &r.kind, &r.value)
                        })
                        .await;
                    match (handler_failed(faults), acted) {
                        (Some(e), _) => Err(e),
                        (None, Some(ui::Acted::Ran)) => {
                            Ok(UiEventReply { handled: true }.encode_to_vec())
                        }
                        (None, Some(ui::Acted::Unknown)) => Err(ServiceError::new(
                            PLUGIN_UI_UNKNOWN.as_str(),
                            format!("{} has no {kind} at {mount} {path}", self.name),
                            "the plugin's UI changed; try again on what it shows now",
                        )),
                        (None, Some(ui::Acted::Bad(why))) => Err(ServiceError::bad_request(why)),
                        (None, None) => Err(self.not_running()),
                    }
                }
                Err(e) => Err(ServiceError::bad_request(e)),
            },
            "exports" => {
                let l = self
                    .job(faults, Entry::Event, |lua| Ok(exports::listing(lua)))
                    .await;
                match l {
                    Some(l) => Ok(ExportsReply {
                        version: l.version,
                        functions: l.functions,
                        data: l.data,
                    }
                    .encode_to_vec()),
                    None => Err(self.not_running()),
                }
            }
            "invoke" => match InvokeRequest::decode(args.as_slice()) {
                // Numbered from the VM's own outbox counter, so an exported
                // call never shares an id with the plugin's own calls.
                Ok(r) => match self
                    .job(faults, Entry::Event, |lua| Ok(Outbox::of(lua)?.next_id()))
                    .await
                {
                    Some(id) => {
                        if let Some(l) = self.live.as_ref() {
                            lock(&l.answers).insert(id, (letter.from.clone(), letter.id));
                        }
                        self.job(faults, Entry::Call, move |lua| {
                            exports::serve(lua, id, &r.function, &r.args, r.depth)
                        })
                        .await;
                        // The pump replies when `Outgoing::Answer { id }` comes.
                        return;
                    }
                    None => Err(self.not_running()),
                },
                Err(e) => Err(ServiceError::bad_request(e)),
            },
            m => Err(ServiceError::unknown_method("plugin", m)),
        };
        let _ = ctx.reply(&letter, Body::wire(rt::reply(result).encode_to_vec()));
    }

    fn not_running(&self) -> ServiceError {
        ServiceError::new(
            PLUGIN_ERROR.as_str(),
            format!("{} is not running", self.name),
            "/plugin log shows why",
        )
    }

    /// After every letter: run what is due, redraw, drain the backlog.
    async fn settle(&mut self, ctx: &Ctx, faults: &mut Vec<Fault>) {
        let Some(vm) = self.live.as_ref().map(|l| l.vm.clone()) else {
            return;
        };
        match vm.deliver().await {
            Ok(fs) => faults.extend(fs),
            Err(_) => faults.push(Fault::Dead),
        }
        let more = self
            .job(faults, Entry::Render, |lua| {
                ui::flush(lua)?;
                Ok(ui::pending(lua) + Outbox::drain(lua)?)
            })
            .await
            .unwrap_or(0);
        let inc = self.inc;
        if let Some(l) = self.live.as_mut()
            && more > 0
            && !l.frame_armed
        {
            l.frame_armed = true;
            let frame = Stamped {
                inc,
                wake: Wake::Frame,
            };
            let _ = ctx.timer_after(FRAME, Body::local(frame));
        }
    }

    /// Records every fault in order; the first that stops wins, none is
    /// dropped. The book ignores `Fault::Dead`, but a running plugin that
    /// lost its VM can do nothing, so the host stops it (review M1).
    fn verdict(&self, faults: Vec<Fault>) -> Option<Stopped> {
        let now = Instant::now();
        let mut stop = None;
        for f in &faults {
            if let Verdict::Stop(s) = self.shared.books.with(&self.name, |b| b.record(f, now)) {
                stop.get_or_insert(s);
            }
        }
        if stop.is_none() && self.live.is_some() && faults.iter().any(|f| matches!(f, Fault::Dead))
        {
            stop = Some(self.decided(
                PLUGIN_ERROR,
                format!("{} lost its VM", self.name),
                "its plugin worker no longer has the VM".into(),
            ));
        }
        stop
    }

    /// Frees what a live incarnation holds: the VM leaves the pool, the
    /// pump stops, every open stream and
    /// subscription is cancelled (one try each: review M4), and the
    /// replies owed to the invokes it served and did not answer come back
    /// for the caller to send (design D9).
    fn release(&self, mut live: Live) -> (Ctx, Vec<Letter>) {
        // Its mounts and accents go with it (spec 9.6).
        live.ui.clear();
        self.shared.pool.remove(&live.vm);
        self.shared.settings.stopped(&self.name, self.inc);
        let ctx = live.ctx.clone();
        let open: Vec<(MsgId, Address)> = lock(&live.pending)
            .iter()
            .filter(|(_, w)| w.is_open())
            .map(|(m, w)| (*m, w.to().clone()))
            .collect();
        let owed: Vec<_> = lock(&live.answers).drain().map(|(_, a)| a).collect();
        drop(live);
        for (m, to) in open {
            let _ = ctx.send_letter(letter(
                &ctx,
                Kind::Cancel,
                to,
                Body::wire(Vec::new()),
                Some(m),
            ));
        }
        let replies = owed
            .into_iter()
            .map(|(from, cause)| {
                let err = ServiceError::new(
                    PLUGIN_ERROR.as_str(),
                    format!("{} stopped", self.name),
                    format!("/plugin log {}", self.name),
                );
                let body = Body::wire(rt::reply(Err(err)).encode_to_vec());
                letter(&ctx, Kind::Reply, from, body, Some(cause))
            })
            .collect();
        (ctx, replies)
    }

    /// Stops this incarnation: the VM goes, the pump goes (the incarnation
    /// timers die with the cell), every invoke it
    /// served and did not answer gets an error (design D9),
    /// `plugins.stopped` is logged, and the Err makes the kernel hold the
    /// address.
    async fn stop(&mut self, ctx: &Ctx, s: Stopped) -> ActorFault {
        if let Some(live) = self.live.take() {
            let (_, replies) = self.release(live);
            for l in replies {
                let _ = send_waiting(ctx, l, Some(STOP_REPLY_TRIES)).await;
            }
        }
        let restarts = self.shared.books.with(&self.name, |b| b.restarts());
        let ev = StoppedEvent {
            name: self.name.clone(),
            code: s.code.to_string(),
            message: s.message.clone(),
            cause: s.cause.clone(),
            restarts,
        };
        if let Err(f) = self
            .append(ctx, self.entry(ctx, "plugins.stopped", ev.encode_to_vec()))
            .await
        {
            return f;
        }
        ActorFault::failed(PLUGIN_ERROR.as_str(), PluginStopped(s.message))
    }
}

/// The kernel drops the behaviour without a stop on a park, a panic in
/// `handle`, or a store fault: the VM is freed and every caller still owed
/// an answer gets one (review I1). No await here: one try per letter.
impl Drop for PluginActor {
    fn drop(&mut self) {
        if let Some(live) = self.live.take() {
            let (ctx, replies) = self.release(live);
            for l in replies {
                let _ = ctx.send_letter(l);
            }
        }
    }
}

impl Behaviour for PluginActor {
    fn start<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            // A restart in place starts the same behaviour again: free
            // what the last start left first.
            if let Some(live) = self.live.take() {
                let (_, replies) = self.release(live);
                for l in replies {
                    let _ = send_waiting(ctx, l, Some(STOP_REPLY_TRIES)).await;
                }
            }
            // A new stamp for every start: a wake a last start left queued
            // (a timer, a renewal or a panel) never reaches this one.
            self.inc = INCARNATION.fetch_add(1, Ordering::Relaxed);
            match self.boot(ctx).await? {
                Err(s) => Err(self.stop(ctx, s).await),
                Ok(()) => {
                    let mut faults = Vec::new();
                    self.settle(ctx, &mut faults).await;
                    match self.verdict(faults) {
                        Some(s) => Err(self.stop(ctx, s).await),
                        None => Ok(()),
                    }
                }
            }
        })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            let mut faults = Vec::new();
            let decided = self.on_letter(ctx, letter, &mut faults).await?;
            self.settle(ctx, &mut faults).await;
            // Faults are always recorded; the host's own stop wins.
            let counted = self.verdict(faults);
            match decided.or(counted) {
                Some(s) => Err(self.stop(ctx, s).await),
                None => Ok(()),
            }
        })
    }
}

/// Opens `service`'s `event` subscription again, at the address the closed
/// one went to; false when the send failed for good.
async fn resubscribe(
    ctx: &Ctx,
    pending: &Pending,
    service: &'static str,
    event: &'static str,
    to: Address,
) -> bool {
    let body = call_body("subscribe", event.as_bytes().to_vec());
    let l = letter(ctx, Kind::StreamOpen, to.clone(), body, None);
    let id = l.id;
    // Recorded before the send, so a fast event always finds it.
    lock(pending).insert(id, Waiting::Events { service, event, to });
    if send_waiting(ctx, l, None).await.is_err() {
        lock(pending).remove(&id);
        return false;
    }
    true
}
