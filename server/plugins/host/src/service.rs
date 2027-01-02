//! The `plugins` service at `svc/plugins` (spec 12, Plan 10 Task 16):
//! `list`, `log`, `reload`, `install`, `update`, `remove`, `dev_add`,
//! `dev_remove`, the prompt
//! desk's `reply`, the event-trigger subscriptions of lazy plugins
//! (decisions 10 and 12), and the `started` and `stopped` subscriptions
//! of others, and its own subscription to `config.plugin_settings_saved`
//! (each save gives the running plugin its new `Settings` values).
//!
//! While a lazy plugin has a `folder:` or `file:` trigger, it also follows
//! `threads.appended`: a thread's `thread.created` or
//! `thread.session_started` entry names the folder it opened in, and
//! `PluginHost::opened` wakes the plugins whose trigger matches (plugin
//! API v3 12).
//!
//! `list`, `log`, `reply` and subscriptions answer inside `handle`.
//! `reload`, `install`, `update`, `remove`, `dev_add` and `dev_remove`
//! wait on a park, a start or a person, so they run on their own tasks and answer with `follow`:
//! `svc/plugins` keeps taking letters meanwhile (the `reply` an install
//! waits on among them). At most `MANAGE_SLOTS` such tasks run at once;
//! one more is answered `h7/busy`. The host's `manage` lock orders the
//! changes they make.
//!
//! `reply` is Plan 8's `prompt.reply`, sent by the gateway's prompt desk
//! with the desk's own grant (`prompt:reply`). `plugins.toml` declares it
//! as `[calls.reply]` so the Warden can check it (Task 9); here a plugin
//! sender is refused, and `by` is taken from the body only when the desk
//! sends it.
//!
//! `run_hook` (plugin API v3 8.3) runs a hook point's chain for the
//! thread actor, the only holder of `plugins:hooks`. It waits on plugins,
//! so it runs on its own task too, bounded by the chain's deadline.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h7_errors::{Coded, codes};
use h7_kernel::store::{BoxFuture, NewEntry, Since};
use h7_kernel::{
    ActorFault, Address, Behaviour, Body, ChainHead, Ctx, Hash, Kind, Letter, LogEntry, MsgId,
};
use h7_plugins_runtime::faults::{Level, LogLine};
use h7_services_api::pb::common::{Call, Event, call::Target};
use h7_services_api::pb::config::PluginSettingsSavedEvent;
use h7_services_api::pb::plugins::{
    DevAddReply, DevAddRequest, DevRemoveReply, DevRemoveRequest, HealthReply, HealthRequest,
    InstallReply, InstallRequest, KeepRequest, ListReply, LogLine as PbLogLine, LogReply,
    LogRequest, PinReply, PinRequest, ReadOnlyRequest, ReloadRequest, RemoveRequest, RollbackReply,
    RollbackRequest, RunHookRequest, UnpinRequest, UpdateReply, UpdateRequest,
};
use h7_services_api::pb::prompt::ReplyRequest;
use h7_services_api::pb::thread::{CreatedEvent, SessionStartedEvent};
use h7_services_api::pb::threads::AppendedEvent;
use h7_services_api::pb::tree::{PromptClosedEvent, PromptOpenEvent};
use h7_services_api::registry;
use h7_services_api::rt::{self, ServiceError};
use h7_services_host::codes::UNKNOWN_EVENT;
use prost::Message;
use semver::VersionReq;
use tokio::sync::oneshot;

use crate::actor::Appended;
use crate::consent::{Ask, CHOICES, Consent, Scope};
use crate::first_use::{self, Answer};
use crate::host::{Asks, HostState, MANAGE_SLOTS, PluginHost, lock};
use crate::packages::install::InstallError;

/// How long an install waits for a person (spec 9.3: a timeout, never a
/// server blocked on a client).
pub const PROMPT_TIMEOUT: Duration = Duration::from_secs(600);

/// How long a reply from a task waits out a busy caller: an install
/// answer can follow minutes of consent, so it is not dropped lightly.
const REPLY_PATIENCE: Duration = Duration::from_secs(30);
/// The shortest wait before a reply is sent again.
const MIN_RETRY: Duration = Duration::from_millis(10);

/// The prompt ids of this process.
static SEQ: AtomicU64 = AtomicU64::new(0);

/// Makes the `svc/plugins` actor over the host's state.
pub(crate) struct Factory(pub Arc<HostState>);

impl h7_kernel::Factory for Factory {
    fn make(&self, _: &Address) -> Box<dyn Behaviour> {
        Box::new(PluginsServiceActor {
            state: Arc::clone(&self.0),
            opens: HashMap::new(),
            settings: None,
            threads: None,
        })
    }
}

/// One event-trigger subscription `svc/plugins` holds for lazy plugins.
struct Waiting {
    service: Address,
    /// The service key and event the subscription is for.
    key: &'static str,
    event: &'static str,
    plugins: BTreeSet<String>,
}

/// Tells `svc/plugins` the specs changed (a reload, an install, an update,
/// a remove): it subscribes again for the lazy plugins' event triggers.
struct Retrigger;

/// Asks `svc/plugins` to subscribe again for the event triggers. Nothing
/// happens before it started: its start subscribes for all of them.
pub(crate) fn retrigger(state: &HostState) {
    if let Some(ctx) = lock(&state.svc_ctx).clone() {
        let _ = ctx.timer_after(Duration::ZERO, Body::local(Retrigger));
    }
}

pub struct PluginsServiceActor {
    state: Arc<HostState>,
    /// Our own opens, by id: one per (service, event) (Task 18 keeps one
    /// subscription per subscriber, service and event).
    opens: HashMap<MsgId, Waiting>,
    /// Our `config.plugin_settings_saved` subscription: its open and the
    /// config service's address.
    settings: Option<(MsgId, Address)>,
    /// Our `threads.appended` subscription, while a lazy plugin has a
    /// `folder:` or `file:` trigger: its open and the threads service's
    /// address.
    threads: Option<(MsgId, Address)>,
}

/// The config event that tells of a saved settings file.
const SETTINGS_SAVED: &str = "plugin_settings_saved";

/// The threads event that tells of a thread's new log entry.
const APPENDED: &str = "appended";

/// The log kinds that name the folder a thread opened in: its creation,
/// and each backend session start (a resume, a route change).
const OPENED_KINDS: &[&str] = &["thread.created", "thread.session_started"];

/// The most entries read to find the one an `appended` event names: it
/// is the last of `seq - from_seq`, which is 1 unless appends raced.
const OPENED_READ: u64 = 16;

/// The folder the thread entry `a` names (`cwd`), read from the thread's
/// log at the position the event gives. `None` when the entry is not
/// there or not one of [`OPENED_KINDS`].
async fn opened_in(ctx: &Ctx, a: &AppendedEvent) -> Option<String> {
    let thread: Address = a.thread.parse().ok()?;
    let hash: [u8; 32] = a.from_hash.as_slice().try_into().ok()?;
    let from = ChainHead {
        seq: a.from_seq,
        hash: Hash(hash),
    };
    let max = a
        .seq
        .checked_sub(a.from_seq)
        .filter(|n| (1..=OPENED_READ).contains(n))?;
    let max = usize::try_from(max).ok()?;
    let Ok(Since::Entries { entries, .. }) = ctx.store().since(&thread, from, max).await else {
        return None;
    };
    let entry = LogEntry::decode(entries.last()?).ok()?;
    if entry.seq != a.seq || entry.kind != a.kind {
        return None;
    }
    let cwd = match entry.kind.as_str() {
        "thread.created" => CreatedEvent::decode(entry.payload.as_ref()).ok()?.cwd,
        "thread.session_started" => {
            SessionStartedEvent::decode(entry.payload.as_ref())
                .ok()?
                .cwd
        }
        _ => return None,
    };
    (!cwd.is_empty()).then_some(cwd)
}

/// The body's bytes: wire bytes, or a local prost value.
fn bytes_of<T: Message + Default + 'static>(body: &Body) -> Option<Vec<u8>> {
    match body {
        Body::Wire(b) => Some(b.to_vec()),
        local => local.get::<T>().map(Message::encode_to_vec),
    }
}

fn coded(e: &impl Coded) -> ServiceError {
    ServiceError::new(
        e.code().as_str(),
        e.to_string(),
        e.next_step().unwrap_or_default(),
    )
}

fn decode<T: Message + Default>(args: &[u8]) -> Result<T, ServiceError> {
    T::decode(args).map_err(ServiceError::bad_request)
}

fn ms(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn level_str(l: Level) -> &'static str {
    match l {
        Level::Info => "info",
        Level::Warn => "warn",
        Level::Error => "error",
    }
}

fn pb_line(l: LogLine) -> PbLogLine {
    PbLogLine {
        at: ms(l.at),
        level: level_str(l.level).into(),
        text: l.text,
    }
}

/// Folds an event name for matching: lower case, no `_`.
fn fold(s: &str) -> String {
    s.chars()
        .filter(|c| *c != '_')
        .flat_map(char::to_lowercase)
        .collect()
}

/// An `event:<service>.<event>` trigger's 0.6 event: (service key, event),
/// by key and folded name, so `plugins.started` and `Plugins.Started`
/// both resolve.
fn resolve_event(value: &str) -> Option<(&'static str, &'static str)> {
    let (service, event) = value.split_once('.')?;
    let (service, event) = (fold(service), fold(event));
    registry::EVENTS
        .iter()
        .find(|e| fold(e.service) == service && fold(e.event) == event)
        .map(|e| (e.service, e.event))
}

/// Answers `cause` from `to` off the actor's task, waiting out a busy
/// caller for up to [`REPLY_PATIENCE`].
async fn answer(ctx: &Ctx, to: Address, cause: MsgId, result: Result<Vec<u8>, ServiceError>) {
    let body = rt::reply(result).encode_to_vec();
    let deadline = tokio::time::Instant::now() + REPLY_PATIENCE;
    loop {
        match ctx.follow(to.clone(), Kind::Reply, cause, Body::wire(body.clone())) {
            Ok(_) => return,
            Err(e) => match e.retry_after() {
                Some(d) if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(d.max(MIN_RETRY)).await;
                }
                Some(_) => {
                    tracing::warn!(to = %to, "a plugins reply was not delivered: the caller stayed busy");
                    return;
                }
                None => {
                    tracing::warn!(to = %to, error = %e, "a plugins reply was not delivered");
                    return;
                }
            },
        }
    }
}

/// The answer to a manage call while [`MANAGE_SLOTS`] are in flight.
fn busy() -> ServiceError {
    ServiceError::new(
        codes::BUSY.as_str(),
        format!("{MANAGE_SLOTS} plugin changes are already running"),
        "try again in a few seconds",
    )
}

/// Whether `from` is the gateway's prompt desk on this node (Plan 8
/// decision 11: `h7://<owner>/<node>/gateway/..`).
fn is_desk(node: &Address, from: &Address) -> bool {
    from.node_address() == *node
        && from
            .pairs()
            .next()
            .is_some_and(|(kind, _)| kind == "gateway")
}

/// Whether `from` is a plugin, or an actor below one.
fn is_plugin(from: &Address) -> bool {
    from.pairs().any(|(kind, _)| kind == "plugin")
}

impl PluginsServiceActor {
    fn host(&self) -> PluginHost {
        PluginHost(Arc::clone(&self.state))
    }

    /// A book line for each plugin, which then loads at start: an event
    /// trigger that cannot fire never leaves a silent lazy plugin.
    fn eager_instead(&self, plugins: &BTreeSet<String>, why: &str, wake: bool) {
        let st = &self.state;
        for p in plugins {
            st.shared.books.with(p, |b| b.write(Level::Warn, why));
            st.make_eager(p);
            if wake {
                let host = self.host();
                let p = p.clone();
                tokio::spawn(async move {
                    if let Err(e) = host.ensure_plugin(&p).await {
                        tracing::warn!(plugin = %p, error = %e, "starting a plugin failed");
                    }
                });
            }
        }
    }

    /// Opens one subscription per (service, event) the lazy plugins'
    /// `event:` triggers name. Called again after the specs changed, it
    /// keeps the subscriptions still named, with their plugins now, and
    /// cancels the rest, so a removed plugin is not left waiting.
    fn subscribe_triggers(&mut self, ctx: &Ctx) {
        let st = Arc::clone(&self.state);
        // At the host's first start, `PluginHost::start` starts the eager
        // set after this; on a later `svc/plugins` restart nobody would.
        let wake = st.is_ready();
        let mut groups: BTreeMap<(&'static str, &'static str), BTreeSet<String>> = BTreeMap::new();
        for (plugin, value) in st.event_triggers() {
            match resolve_event(&value) {
                Some(key) => {
                    groups.entry(key).or_default().insert(plugin);
                }
                None => {
                    let why = format!(
                        "{UNKNOWN_EVENT}: event:{value} is not a 0.6 event; it loads at start"
                    );
                    self.eager_instead(&BTreeSet::from([plugin]), &why, wake);
                }
            }
        }
        for (id, mut w) in std::mem::take(&mut self.opens) {
            match groups.remove(&(w.key, w.event)) {
                Some(plugins) => {
                    w.plugins = plugins;
                    self.opens.insert(id, w);
                }
                None => self.cancel_trigger(ctx, id, &w.service),
            }
        }
        for ((key, event), plugins) in groups {
            let Ok(service) = st.node.child("svc", key) else {
                self.eager_instead(&plugins, "event trigger: no service address", wake);
                continue;
            };
            let call = Call {
                target: Some(Target::Method("subscribe".into())),
                args: event.as_bytes().to_vec(),
            };
            let open = ctx.letter(
                service.clone(),
                Kind::StreamOpen,
                Body::wire(call.encode_to_vec()),
            );
            let id = open.id;
            // Our own events: added before the open is sent, so a plugin's
            // started can never beat it.
            let own = service == st.svc;
            if own {
                st.subs.add(&st.svc, event, st.svc.clone(), id);
            }
            match ctx.send_letter(open) {
                Ok(_) => {
                    self.opens.insert(
                        id,
                        Waiting {
                            service,
                            key,
                            event,
                            plugins,
                        },
                    );
                }
                Err(e) => {
                    if own {
                        st.subs.remove(id);
                    }
                    let why = format!(
                        "event:{key}.{event}: the subscription failed ({e}); it loads at start"
                    );
                    self.eager_instead(&plugins, &why, wake);
                }
            }
        }
    }

    /// Follows `config.plugin_settings_saved` for as long as `svc/plugins`
    /// runs. Without it a plugin still reads a saved value when it starts.
    fn subscribe_settings(&mut self, ctx: &Ctx) {
        let Ok(config) = self.state.node.child("svc", "config") else {
            return;
        };
        let call = Call {
            target: Some(Target::Method("subscribe".into())),
            args: SETTINGS_SAVED.as_bytes().to_vec(),
        };
        let open = ctx.letter(
            config.clone(),
            Kind::StreamOpen,
            Body::wire(call.encode_to_vec()),
        );
        let id = open.id;
        match ctx.send_letter(open) {
            Ok(_) => self.settings = Some((id, config)),
            Err(e) => tracing::warn!(
                error = %e,
                "plugins read saved settings only when they start: the config subscription failed"
            ),
        }
    }

    /// Follows `threads.appended` while a lazy plugin has a `folder:` or
    /// `file:` trigger, and ends the subscription once none has. When it
    /// cannot subscribe, those plugins load at start instead: a trigger
    /// that cannot fire never leaves a silent lazy plugin.
    fn subscribe_threads(&mut self, ctx: &Ctx) {
        let st = Arc::clone(&self.state);
        let plugins: BTreeSet<String> =
            (st.folder_triggers().into_iter()).map(|(p, _)| p).collect();
        if plugins.is_empty() {
            if let Some((open, threads)) = self.threads.take() {
                let _ = ctx.follow(threads, Kind::Cancel, open, Body::wire(Vec::new()));
            }
            return;
        }
        if self.threads.is_some() {
            return;
        }
        let wake = st.is_ready();
        let Ok(threads) = st.node.child("svc", "threads") else {
            self.eager_instead(
                &plugins,
                "folder and file triggers: no threads service address; it loads at start",
                wake,
            );
            return;
        };
        let call = Call {
            target: Some(Target::Method("subscribe".into())),
            args: APPENDED.as_bytes().to_vec(),
        };
        let open = ctx.letter(
            threads.clone(),
            Kind::StreamOpen,
            Body::wire(call.encode_to_vec()),
        );
        let id = open.id;
        match ctx.send_letter(open) {
            Ok(_) => self.threads = Some((id, threads)),
            Err(e) => {
                let why = format!(
                    "folder and file triggers: the threads subscription failed ({e}); it loads at start"
                );
                self.eager_instead(&plugins, &why, wake);
            }
        }
    }

    /// A thread got an entry: when it names the folder the thread opened
    /// in, the lazy plugins whose `folder:` or `file:` trigger matches it
    /// wake. The log is read off the actor's task.
    fn on_appended(&self, ctx: &Ctx, letter: &Letter) {
        let appended = bytes_of::<Event>(&letter.payload)
            .and_then(|b| Event::decode(b.as_slice()).ok())
            .and_then(|e| AppendedEvent::decode(e.body.as_slice()).ok());
        let Some(appended) = appended else { return };
        if !OPENED_KINDS.contains(&appended.kind.as_str()) {
            return;
        }
        let (ctx, host) = (ctx.clone(), self.host());
        tokio::spawn(async move {
            if let Some(folder) = opened_in(&ctx, &appended).await {
                host.opened(Path::new(&folder)).await;
            }
        });
    }

    /// A settings file was saved: its plugin, if running, gets the values.
    fn on_settings_saved(&self, letter: &Letter) {
        let saved = bytes_of::<Event>(&letter.payload)
            .and_then(|b| Event::decode(b.as_slice()).ok())
            .and_then(|e| PluginSettingsSavedEvent::decode(e.body.as_slice()).ok());
        let Some(saved) = saved else { return };
        let host = self.host();
        tokio::spawn(async move { host.settings_saved(&saved.plugin).await });
    }

    /// A `subscribe` open: `started` and `stopped` of the plugins.
    fn on_open(&self, ctx: &Ctx, letter: &Letter) {
        let st = &self.state;
        if letter.from == st.svc && self.opens.contains_key(&letter.id) {
            return; // our own, added before it was sent
        }
        let refuse = |e: ServiceError| {
            let close = rt::stream_close(Some(e)).encode_to_vec();
            let _ = ctx.follow(
                letter.from.clone(),
                Kind::StreamClose,
                letter.id,
                Body::wire(close),
            );
        };
        let call = bytes_of::<Call>(&letter.payload).and_then(|b| Call::decode(b.as_slice()).ok());
        let Some(Call {
            target: Some(Target::Method(method)),
            args,
        }) = call
        else {
            return refuse(ServiceError::bad_request("not a call"));
        };
        if method != "subscribe" {
            return refuse(ServiceError::unknown_method("plugins", &method));
        }
        let event = String::from_utf8_lossy(&args).into_owned();
        if registry::event("plugins", &event).is_some() {
            st.subs.add(&st.svc, &event, letter.from.clone(), letter.id);
        } else {
            refuse(ServiceError::new(
                UNKNOWN_EVENT,
                format!("plugins has no event {event}"),
                "plugins publishes started and stopped",
            ));
        }
    }

    /// An event on one of our trigger subscriptions: wake its plugins and
    /// end it. The event is not replayed (decision 12); a plugin
    /// subscribes itself once it runs.
    fn on_event(&mut self, ctx: &Ctx, letter: &Letter) {
        let Some(open) = letter.cause else { return };
        if self
            .settings
            .as_ref()
            .is_some_and(|(id, from)| *id == open && *from == letter.from)
        {
            self.on_settings_saved(letter);
            return;
        }
        if self
            .threads
            .as_ref()
            .is_some_and(|(id, from)| *id == open && *from == letter.from)
        {
            self.on_appended(ctx, letter);
            return;
        }
        // Only the service we subscribed to fires the trigger.
        match self.opens.get(&open) {
            Some(w) if w.service == letter.from => {}
            _ => return,
        }
        let Some(w) = self.opens.remove(&open) else {
            return;
        };
        self.cancel_trigger(ctx, open, &w.service);
        let line = format!("loaded by event:{}.{}", w.key, w.event);
        for p in w.plugins {
            (self.state.shared.books).with(&p, |b| b.write(Level::Info, &line));
            let host = self.host();
            tokio::spawn(async move {
                if let Err(e) = host.ensure_plugin(&p).await {
                    tracing::warn!(plugin = %p, error = %e, "waking a lazy plugin failed");
                }
            });
        }
        tracing::debug!(event = %w.event, "an event trigger fired");
    }

    /// Ends one of our trigger subscriptions: our own events leave the
    /// subscriber list, another service is told with a Cancel.
    fn cancel_trigger(&self, ctx: &Ctx, open: MsgId, service: &Address) {
        let st = &self.state;
        if *service == st.svc {
            st.subs.remove(open);
        } else {
            let _ = ctx.follow(service.clone(), Kind::Cancel, open, Body::wire(Vec::new()));
        }
    }

    /// The service refused or ended one of our trigger subscriptions.
    fn on_close(&mut self, letter: &Letter) {
        let Some(open) = letter.cause else { return };
        if self.settings.as_ref().is_some_and(|(id, _)| *id == open) {
            self.settings = None;
            tracing::warn!(
                "the config service ended the settings subscription; plugins read saved settings when they start"
            );
            return;
        }
        if self.threads.as_ref().is_some_and(|(id, _)| *id == open) {
            self.threads = None;
            let plugins: BTreeSet<String> = (self.state.folder_triggers().into_iter())
                .map(|(p, _)| p)
                .collect();
            self.eager_instead(
                &plugins,
                "folder and file triggers: the threads service ended the subscription; it loads now",
                true,
            );
            return;
        }
        let Some(w) = self.opens.remove(&open) else {
            return;
        };
        let why = format!(
            "event:{}.{}: the service ended the subscription; it loads now",
            w.service.id().unwrap_or_default(),
            w.event
        );
        self.eager_instead(&w.plugins, &why, true);
    }

    /// The prompt desk's answer (Plan 8 decision 11): the first one
    /// settles the install; later ones are ignored. A plugin never
    /// answers consent; `by` is the desk's word only when the desk sends
    /// it, else the sender is recorded.
    async fn on_reply(
        &self,
        ctx: &Ctx,
        from: &Address,
        args: &[u8],
    ) -> Result<Vec<u8>, ServiceError> {
        if is_plugin(from) {
            return Err(ServiceError::new(
                codes::DENIED.as_str(),
                "a plugin cannot answer an install prompt",
                "answer the prompt in an H7 client",
            ));
        }
        let mut req: ReplyRequest = decode(args)?;
        let desk = is_desk(&self.state.node, from);
        if !desk {
            req.by = Some(from.to_string());
        }
        // The desk sends the prompt node's address; a bare id works too.
        let key = req
            .prompt
            .parse::<Address>()
            .ok()
            .and_then(|a| a.id().map(String::from))
            .unwrap_or_else(|| req.prompt.clone());
        // A pack view (plugin API v3 spec 11.3): the answer is the ids
        // the person accepted; its node is the host's, not a log entry.
        let host = crate::host::PluginHost(Arc::clone(&self.state));
        let answer = (!req.timed_out).then_some(req.answer.as_deref().unwrap_or("[]"));
        if host.pack_answered(&key, answer).await {
            return Ok(Vec::new());
        }
        // An agent install request (plugin API v3 17.5): the ids ticked.
        // Only the prompt desk answers one, for a window: never an agent.
        if desk && host.agent_answered(&key, answer) {
            return Ok(Vec::new());
        }
        let Some((yes_word, tx)) = lock(&self.state.asks).remove(&key) else {
            return Ok(Vec::new());
        };
        let yes = !req.timed_out && req.answer.as_deref() == Some(yes_word);
        let closed = PromptClosedEvent {
            id: key,
            outcome: if req.timed_out {
                "timed_out"
            } else {
                "answered"
            }
            .into(),
            answer: req.answer,
            by: req.by,
        };
        let e = NewEntry::new(
            ctx.addr().clone(),
            "tree.prompt_closed",
            closed.encode_to_vec(),
        );
        // The closed entry lands before the install goes on. A store
        // fault still settles the ask and answers the desk: a desk left
        // without an answer would retry a prompt that is already settled.
        match ctx.append(&e).await {
            Ok(_) => (self.state.appended)(ctx.addr()),
            Err(err) => {
                tracing::warn!(error = %err, "tree.prompt_closed was not appended");
            }
        }
        let _ = tx.send(yes);
        Ok(Vec::new())
    }

    async fn on_call(&mut self, ctx: &Ctx, letter: Letter) -> Result<(), ActorFault> {
        let call = bytes_of::<Call>(&letter.payload)
            .ok_or_else(|| ServiceError::bad_request("not a call"))
            .and_then(|b| decode::<Call>(&b));
        let (method, args) = match call {
            Ok(Call {
                target: Some(Target::Method(m)),
                args,
            }) => (m, args),
            Ok(_) => {
                let _ = ctx.reply(
                    &letter,
                    reply_body(Err(ServiceError::bad_request("no method"))),
                );
                return Ok(());
            }
            Err(e) => {
                let _ = ctx.reply(&letter, reply_body(Err(e)));
                return Ok(());
            }
        };
        let now = match method.as_str() {
            "list" => Some(Ok(ListReply {
                plugins: self.host().list(),
            }
            .encode_to_vec())),
            "log" => Some(decode::<LogRequest>(&args).and_then(|r| {
                let host = self.host();
                let lines = if r.peek {
                    host.peek_log(&r.name)
                } else {
                    host.log(&r.name)
                };
                lines
                    .map(|lines| {
                        LogReply {
                            lines: lines.into_iter().map(pb_line).collect(),
                        }
                        .encode_to_vec()
                    })
                    .map_err(|e| coded(&e))
            })),
            "reply" => Some(self.on_reply(ctx, &letter.from, &args).await),
            "run_hook" => self.run_hook(ctx, &letter, &args).err().map(Err),
            "health" => self.health(ctx, &letter, &args).err().map(Err),
            "reload" | "install" | "update" | "remove" | "read_only" | "pin" | "unpin"
            | "rollback" | "keep" | "dev_add" | "dev_remove" => self
                .spawn_call(ctx, &letter, method.as_str(), args)
                .err()
                .map(Err),
            other => Some(Err(ServiceError::unknown_method("plugins", other))),
        };
        if let Some(result) = now {
            let _ = ctx.reply(&letter, reply_body(result));
        }
        Ok(())
    }

    /// `run_hook` on its own task: the chain waits on plugins, and its
    /// deadline bounds it. A plugin never runs a chain.
    fn run_hook(&self, ctx: &Ctx, letter: &Letter, args: &[u8]) -> Result<(), ServiceError> {
        if is_plugin(&letter.from) {
            return Err(ServiceError::new(
                codes::DENIED.as_str(),
                "a plugin cannot run a hook chain",
                "only the thread actor runs hook chains",
            ));
        }
        let req: RunHookRequest = decode(args)?;
        // No time left would starve every hook and run none.
        if req.deadline_ms == 0 {
            return Err(ServiceError::new(
                codes::BAD_ARGUMENT.as_str(),
                "deadline_ms is 0, so no hook could run",
                "send what is left of the chain's deadline, more than 0",
            ));
        }
        let (ctx, from, id) = (ctx.clone(), letter.from.clone(), letter.id);
        let host = self.host();
        tokio::spawn(async move {
            let deadline = Duration::from_millis(u64::from(req.deadline_ms));
            let result = host
                .run_hook(&req.point, req.input, deadline)
                .await
                .map(|r| r.encode_to_vec());
            answer(&ctx, from, id, result).await;
        });
        Ok(())
    }

    /// `health` on its own task: each plugin's run waits on the plugin,
    /// and its deadline bounds it (plugin API v3 16.3).
    fn health(&self, ctx: &Ctx, letter: &Letter, args: &[u8]) -> Result<(), ServiceError> {
        let req: HealthRequest = decode(args)?;
        let (ctx, from, id) = (ctx.clone(), letter.from.clone(), letter.id);
        let host = self.host();
        tokio::spawn(async move {
            let result = host
                .health(req.name.as_deref())
                .await
                .map(|plugins| HealthReply { plugins }.encode_to_vec())
                .map_err(|e| coded(&e));
            answer(&ctx, from, id, result).await;
        });
        Ok(())
    }

    /// The manage calls (`reload`, `install`, `update`, `remove`,
    /// `read_only`, `pin`, `unpin`, `rollback`, `keep`, `dev_add`, `dev_remove`) on their own
    /// task, at most [`MANAGE_SLOTS`] at once; one more is `h7/busy`. The
    /// host's `manage` lock orders what they change.
    fn spawn_call(
        &self,
        ctx: &Ctx,
        letter: &Letter,
        method: &str,
        args: Vec<u8>,
    ) -> Result<(), ServiceError> {
        let permit = Arc::clone(&self.state.slots)
            .try_acquire_owned()
            .map_err(|_| busy())?;
        let (ctx, from, id) = (ctx.clone(), letter.from.clone(), letter.id);
        let host = self.host();
        let state = Arc::clone(&self.state);
        let method = method.to_string();
        tokio::spawn(async move {
            let _permit = permit;
            let result = match method.as_str() {
                "reload" => reload(&host, &args).await,
                "install" => install(&ctx, &state, &host, &args).await,
                "update" => update(&ctx, &state, &host, &args).await,
                "read_only" => read_only(&host, &args).await,
                "pin" => pin(&state, &args).await,
                "unpin" => unpin(&state, &args).await,
                "rollback" => rollback(&host, &args).await,
                "keep" => keep(&host, &args).await,
                "dev_add" => dev_add(&host, &args).await,
                "dev_remove" => dev_remove(&host, &args).await,
                _ => remove(&host, &args).await,
            };
            answer(&ctx, from, id, result).await;
        });
        Ok(())
    }
}

fn reply_body(result: Result<Vec<u8>, ServiceError>) -> Body {
    Body::wire(rt::reply(result).encode_to_vec())
}

async fn reload(host: &PluginHost, args: &[u8]) -> Result<Vec<u8>, ServiceError> {
    let r: ReloadRequest = decode(args)?;
    host.reload(&r.name).await.map_err(|e| coded(&e))?;
    Ok(Vec::new())
}

async fn read_only(host: &PluginHost, args: &[u8]) -> Result<Vec<u8>, ServiceError> {
    let r: ReadOnlyRequest = decode(args)?;
    host.take_write(&r.name).await.map_err(|e| coded(&e))?;
    host.reload(&r.name).await.map_err(|e| coded(&e))?;
    Ok(Vec::new())
}

/// Runs a blocking installer call off the async workers.
async fn blocking<T: Send + 'static>(
    name: &str,
    f: impl FnOnce() -> Result<T, InstallError> + Send + 'static,
) -> Result<T, ServiceError> {
    let done = tokio::task::spawn_blocking(f).await.unwrap_or_else(|e| {
        Err(InstallError::Failed {
            name: name.to_string(),
            why: e.to_string(),
        })
    });
    done.map_err(|e| coded(&e))
}

/// Holds a plugin at its version in the lock; nothing restarts.
async fn pin(state: &Arc<HostState>, args: &[u8]) -> Result<Vec<u8>, ServiceError> {
    let r: PinRequest = decode(args)?;
    let (state, name) = (Arc::clone(state), r.name.clone());
    let version = blocking(&name, move || {
        state.installer.pin(&r.name, r.version.as_deref())
    })
    .await?;
    Ok(PinReply { version }.encode_to_vec())
}

/// Lets a pinned plugin go; nothing restarts.
async fn unpin(state: &Arc<HostState>, args: &[u8]) -> Result<Vec<u8>, ServiceError> {
    let r: UnpinRequest = decode(args)?;
    let (state, name) = (Arc::clone(state), r.name.clone());
    blocking(&name, move || state.installer.unpin(&r.name)).await?;
    Ok(Vec::new())
}

/// Moves a plugin back to its previous kept build and starts it.
async fn rollback(host: &PluginHost, args: &[u8]) -> Result<Vec<u8>, ServiceError> {
    let r: RollbackRequest = decode(args)?;
    let rolled = host.rollback(&r.name).await.map_err(|e| coded(&e))?;
    Ok(RollbackReply { version: rolled.to }.encode_to_vec())
}

/// Ends an agent-written plugin's probation (plugin API v3 17.5).
async fn keep(host: &PluginHost, args: &[u8]) -> Result<Vec<u8>, ServiceError> {
    let r: KeepRequest = decode(args)?;
    host.keep(&r.name).await.map_err(|e| coded(&e))?;
    Ok(Vec::new())
}

async fn dev_add(host: &PluginHost, args: &[u8]) -> Result<Vec<u8>, ServiceError> {
    let r: DevAddRequest = decode(args)?;
    let (name, added) = host
        .dev_add(Path::new(&r.dir))
        .await
        .map_err(|e| coded(&e))?;
    Ok(DevAddReply { name, added }.encode_to_vec())
}

async fn dev_remove(host: &PluginHost, args: &[u8]) -> Result<Vec<u8>, ServiceError> {
    let r: DevRemoveRequest = decode(args)?;
    let name = host
        .dev_remove(Path::new(&r.dir))
        .await
        .map_err(|e| coded(&e))?;
    Ok(DevRemoveReply { name }.encode_to_vec())
}

async fn remove(host: &PluginHost, args: &[u8]) -> Result<Vec<u8>, ServiceError> {
    let r: RemoveRequest = decode(args)?;
    host.forget(&r.name).await.map_err(|e| coded(&e))?;
    Ok(Vec::new())
}

fn consent(ctx: &Ctx, state: &HostState) -> PromptConsent {
    PromptConsent {
        ctx: ctx.clone(),
        asks: Arc::clone(&state.asks),
        appended: Arc::clone(&state.appended),
    }
}

/// The install consent of `svc/plugins`, for an install the host starts
/// itself (a team pack's, plugin API v3 17.7). `None` before the service
/// started.
pub(crate) fn prompt_consent(state: &HostState) -> Option<PromptConsent> {
    let ctx = lock(&state.svc_ctx).clone()?;
    Some(consent(&ctx, state))
}

/// The installed names an install error leaves behind (a partial one).
async fn adopt_partial(host: &PluginHost, e: &InstallError) {
    if let InstallError::Partial { installed, .. } = e {
        host.adopt(installed).await;
    }
}

async fn install(
    ctx: &Ctx,
    state: &HostState,
    host: &PluginHost,
    args: &[u8],
) -> Result<Vec<u8>, ServiceError> {
    let r: InstallRequest = decode(args)?;
    // One name, one plugin: an agent-written one keeps its name.
    if host.agent_book().plugins.contains_key(&r.name) {
        return Err(coded(&crate::host::HostError::AgentTaken(r.name)));
    }
    let wanted = r.version.as_deref().unwrap_or("*");
    let req = VersionReq::parse(wanted).map_err(|e| {
        ServiceError::new(
            codes::BAD_ARGUMENT.as_str(),
            format!("{wanted} is not a version range: {e}"),
            "give a range such as 1.2 or ^1, or leave the version out",
        )
    })?;
    let consent = consent(ctx, state);
    match state.installer.install(&r.name, &req, &consent).await {
        Ok(done) => {
            let names: Vec<String> = done.iter().map(|(n, _)| n.clone()).collect();
            host.adopt(&names).await;
            let version = (done.iter())
                .find(|(n, _)| *n == r.name)
                .map(|(_, v)| v.to_string())
                .unwrap_or_default();
            Ok(InstallReply { version }.encode_to_vec())
        }
        Err(e) => {
            adopt_partial(host, &e).await;
            Err(coded(&e))
        }
    }
}

async fn update(
    ctx: &Ctx,
    state: &HostState,
    host: &PluginHost,
    args: &[u8],
) -> Result<Vec<u8>, ServiceError> {
    let r: UpdateRequest = decode(args)?;
    let consent = consent(ctx, state);
    match state.installer.update(r.name.as_deref(), &consent).await {
        Ok(done) => {
            let updated: Vec<String> = done.iter().map(|u| u.name.clone()).collect();
            // Watched for a failure that rolls one back (plugin API v3 17.1).
            let moved: Vec<(String, String)> = (done.iter())
                .map(|u| (u.name.clone(), u.version.to_string()))
                .collect();
            host.adopt_updated(&moved).await;
            // The update notice: what each grant gained and lost, in the
            // plugin's log, after the new build's start.
            for u in &done {
                if let Some(line) = u.notice() {
                    (state.shared.books).with(&u.name, |b| b.write(Level::Info, &line));
                }
            }
            Ok(UpdateReply { updated }.encode_to_vec())
        }
        Err(e) => {
            adopt_partial(host, &e).await;
            Err(coded(&e))
        }
    }
}

impl Behaviour for PluginsServiceActor {
    fn start<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            ctx.set_grant(self.state.grant.clone());
            *lock(&self.state.svc_ctx) = Some(ctx.clone());
            self.opens.clear();
            self.threads = None;
            self.subscribe_triggers(ctx);
            self.subscribe_threads(ctx);
            self.subscribe_settings(ctx);
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            match letter.kind {
                Kind::Call => return self.on_call(ctx, letter).await,
                Kind::StreamOpen => self.on_open(ctx, &letter),
                Kind::Event if letter.from == *ctx.addr() && letter.payload.is::<Retrigger>() => {
                    self.subscribe_triggers(ctx);
                    self.subscribe_threads(ctx);
                }
                Kind::Event => self.on_event(ctx, &letter),
                Kind::StreamClose => self.on_close(&letter),
                Kind::Cancel => {
                    // A subscriber of ours ended its subscription.
                    if let Some(open) = letter.cause {
                        self.state.subs.remove(open);
                    }
                }
                _ => {}
            }
            Ok(())
        })
    }
}

/// Asks the person through a Prompt node (spec 9.3): `tree.prompt_open` in
/// `svc/plugins`'s log, answered by the desk's `reply` call (first answer
/// wins), closed as timed out after [`PROMPT_TIMEOUT`], or closed as
/// cancelled when the ask is dropped first (the plugin that asked stopped).
pub struct PromptConsent {
    ctx: Ctx,
    asks: Asks,
    appended: Appended,
}

impl PromptConsent {
    async fn append(&self, kind: &str, payload: Vec<u8>) -> bool {
        let e = NewEntry::new(self.ctx.addr().clone(), kind, payload);
        match self.ctx.append(&e).await {
            Ok(_) => {
                (self.appended)(self.ctx.addr());
                true
            }
            Err(err) => {
                tracing::warn!(kind, error = %err, "a prompt entry was not appended");
                false
            }
        }
    }
}

impl PromptConsent {
    /// Opens a prompt with `choices` (yes first) and waits for the first
    /// answer: `Some(true)` for the first choice, `Some(false)` for
    /// another, `None` when nobody answered in time or it could not open.
    async fn choose(
        &self,
        kind: &str,
        question: String,
        choices: [&'static str; 2],
    ) -> Option<bool> {
        let now = ms(SystemTime::now());
        let id = format!("{kind}-{now}-{}", SEQ.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = oneshot::channel();
        lock(&self.asks).insert(id.clone(), (choices[0], tx));
        // Closes the prompt `cancelled` if this ask is dropped first.
        let _cancels = Open {
            ctx: self.ctx.clone(),
            asks: Arc::clone(&self.asks),
            appended: Arc::clone(&self.appended),
            id: id.clone(),
        };
        let open = PromptOpenEvent {
            id: id.clone(),
            question,
            choices: choices.iter().map(|c| c.to_string()).collect(),
            timeout_ms: Some(u64::try_from(PROMPT_TIMEOUT.as_millis()).unwrap_or(u64::MAX)),
        };
        if !self.append("tree.prompt_open", open.encode_to_vec()).await {
            lock(&self.asks).remove(&id);
            return None;
        }
        match tokio::time::timeout(PROMPT_TIMEOUT, rx).await {
            Ok(Ok(yes)) => Some(yes),
            _ => {
                // First wins: a reply that took the ask already closed it.
                if lock(&self.asks).remove(&id).is_some() {
                    let closed = PromptClosedEvent {
                        id,
                        outcome: "timed_out".into(),
                        answer: None,
                        by: None,
                    };
                    self.append("tree.prompt_closed", closed.encode_to_vec())
                        .await;
                }
                None
            }
        }
    }
}

/// A prompt still open. Dropped before an answer or the timeout took it,
/// it closes the prompt `cancelled`, so no client keeps showing it.
/// Dropped while the open is still being appended, it cannot tell whether
/// the open landed, so it closes anyway: a close for a prompt no client
/// saw is harmless, a prompt left open is not.
struct Open {
    ctx: Ctx,
    asks: Asks,
    appended: Appended,
    id: String,
}

impl Drop for Open {
    fn drop(&mut self) {
        // First wins: an answer or the timeout already closed it.
        if lock(&self.asks).remove(&self.id).is_none() {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let consent = PromptConsent {
            ctx: self.ctx.clone(),
            asks: Arc::clone(&self.asks),
            appended: Arc::clone(&self.appended),
        };
        let closed = PromptClosedEvent {
            id: std::mem::take(&mut self.id),
            outcome: "cancelled".into(),
            answer: None,
            by: None,
        };
        rt.spawn(async move {
            consent
                .append("tree.prompt_closed", closed.encode_to_vec())
                .await;
        });
    }
}

impl Consent for PromptConsent {
    fn ask<'a>(&'a self, ask: Ask) -> crate::consent::BoxFuture<'a, bool> {
        Box::pin(async move {
            self.choose("install", ask.question(), CHOICES)
                .await
                .unwrap_or(false)
        })
    }
}

/// Asks the person, through the prompt desk, whether `plugin` may use
/// `scope` (`first_use`). Unanswered when `svc/plugins` has not started
/// yet or nobody answered in time.
pub(crate) async fn ask_first_use(state: &Arc<HostState>, plugin: &str, scope: Scope) -> Answer {
    let Some(ctx) = lock(&state.svc_ctx).clone() else {
        return Answer::Unanswered;
    };
    let question = {
        let specs = state
            .shared
            .specs
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let spec = specs.get(plugin);
        let why = spec
            .and_then(|s| s.manifest.services.get(scope.key))
            .and_then(|d| d.why.as_deref());
        // The calls a scope agreed to before has gained since.
        let before = spec.and_then(|s| s.consents.scopes.get(&scope.tool()));
        let new: Vec<&str> = match before {
            Some(calls) => (scope.def.methods.iter().copied())
                .filter(|m| !calls.contains(*m))
                .collect(),
            None => Vec::new(),
        };
        first_use::question(plugin, &scope, why, &new)
    };
    match consent(&ctx, state)
        .choose("consent", question, first_use::CHOICES)
        .await
    {
        Some(true) => Answer::Yes,
        Some(false) => Answer::No,
        None => Answer::Unanswered,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn event_names_fold_case_and_underscores() {
        assert_eq!(fold("Turn_Ended"), "turnended");
        assert_eq!(
            resolve_event("plugins.started"),
            Some(("plugins", "started"))
        );
        assert_eq!(
            resolve_event("Plugins.Started"),
            Some(("plugins", "started"))
        );
        assert_eq!(resolve_event("plugins.nope"), None);
        assert_eq!(resolve_event("no-dot"), None);
    }
}
