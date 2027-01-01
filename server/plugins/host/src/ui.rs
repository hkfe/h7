//! Plugin UI in the state tree (spec 9.6): a plugin's mounts and accents
//! become the ephemeral `Mount` and `Accent` nodes at
//! `plugin/<name>/ui/<id>` and `plugin/<name>/accent/<id>`.
//!
//! The VM posts a mount or an accent whole when it changed; the actor
//! hands it to its incarnation's [`UiWriter`], which writes through the
//! host's [`UiSink`] (the server's replicator). Warden scoping by
//! construction: the writer builds every address under the actor's own
//! address, never from a name the plugin gives. At most
//! [`WRITES_PER_SECOND`] writes go out per plugin in any second; more
//! wait, and a newer change of the same mount or accent replaces the one
//! that waits (the last one wins). When the plugin stops or restarts, the
//! writer removes everything it wrote.
//!
//! Intents (contract spec 5.5): the host checks what a plugin sends (its
//! own mounts, callers it was given, `"all"` only with `broadcast`),
//! stamps the sender and an id, and hands it to the [`IntentSink`], the
//! gateway's `deliver`. What windows say back comes in through
//! [`Intents`], which wakes the plugin it is for. An ask opens a live
//! `Prompt` node under the plugin's own node ([`prompt_props`]).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use h7_errors::codes;
use h7_kernel::{Address, Body, Ctx};
use h7_plugins_runtime::outbox::{AccentOut, CallId, MountOut};
use h7_plugins_runtime::ui::intent::{COMMAND_UNHANDLED, INTENT_NOT_YOURS, REPLY_WAIT};
use h7_services_api::pb::intents as i;
use h7_services_api::pb::tree::PromptState;
use h7_services_api::problem::{self, legacy_code};
use h7_services_api::rt::ServiceError;
use h7_statetree::Value;
use prost::Message;

use crate::actor::{Stamped, Wake, plugin_problem};

/// How many tree writes (a mount or accent set or removed) one plugin
/// makes in any second.
pub const WRITES_PER_SECOND: usize = 10;

/// The window [`WRITES_PER_SECOND`] counts over.
const WINDOW: Duration = Duration::from_secs(1);

/// Where plugin UI goes: the state tree's ephemeral nodes. The server
/// implements it over the replicator; tests use `testing::fake_ui_sink`.
pub trait UiSink: Send + Sync {
    /// Sets these props of the node at `addr`, making the node if needed.
    fn set(&self, addr: &Address, props: Vec<(&'static str, Value)>);
    /// Removes the node at `addr`.
    fn remove(&self, addr: &Address);
}

/// A sink that drops every write: a host with no state tree.
pub struct NoUi;

impl UiSink for NoUi {
    fn set(&self, _: &Address, _: Vec<(&'static str, Value)>) {}
    fn remove(&self, _: &Address) {}
}

/// A mount or an accent of one plugin, by id.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum UiKey {
    Mount(String),
    Accent(String),
}

/// A change the VM posted: the new mount or accent, or None for its
/// removal.
#[derive(Debug, Clone, PartialEq)]
pub enum UiChange {
    Mount {
        id: String,
        mount: Option<Box<MountOut>>,
    },
    Accent {
        id: String,
        accent: Option<Box<AccentOut>>,
    },
}

/// A list prop of messages: each item its protobuf encoding, which
/// clients decode with the generated type.
fn list<M: Message>(items: &[M]) -> Value {
    Value::List(
        items
            .iter()
            .map(|m| Value::Bytes(Bytes::from(m.encode_to_vec())))
            .collect(),
    )
}

/// An address prop: unset when `addr` is empty or not an address.
fn addr_prop(addr: &str) -> Value {
    addr.parse::<Address>().map_or(Value::Null, Value::Addr)
}

/// The `Mount` node's props. `nodes` goes last, so a reader that sees
/// the tree sees where it shows.
pub fn mount_props(m: MountOut) -> Vec<(&'static str, Value)> {
    vec![
        ("client", addr_prop(&m.client)),
        ("slot", Value::I64(i64::from(m.slot as i32))),
        ("show", Value::I64(i64::from(m.show as i32))),
        ("title", Value::Str(m.title)),
        ("order", Value::F64(m.order)),
        ("target", Value::Str(m.target)),
        ("at", Value::U64(m.at)),
        ("problem", Value::Str(m.problem)),
        ("nodes", list(&m.nodes)),
    ]
}

/// The `Accent` node's props.
pub fn accent_props(a: AccentOut) -> Vec<(&'static str, Value)> {
    vec![
        ("kind", Value::I64(i64::from(a.kind as i32))),
        ("label", Value::Str(a.label)),
        ("colors", list(&a.colors)),
        (
            "words",
            Value::List(a.words.into_iter().map(Value::Str).collect()),
        ),
    ]
}

/// One plugin incarnation's UI writes.
pub struct UiWriter {
    /// The plugin's own address: every write goes under it.
    plugin: Address,
    sink: Arc<dyn UiSink>,
    /// What waits to be written, by key: props, or None for a removal.
    waiting: BTreeMap<UiKey, Option<Vec<(&'static str, Value)>>>,
    /// The newest change seen for each key, by the pump's number.
    seen: BTreeMap<UiKey, u64>,
    /// What the tree holds now.
    written: BTreeSet<UiKey>,
    /// When the writes of the last second went out.
    recent: VecDeque<Instant>,
}

impl UiWriter {
    pub fn new(plugin: Address, sink: Arc<dyn UiSink>) -> UiWriter {
        UiWriter {
            plugin,
            sink,
            waiting: BTreeMap::new(),
            seen: BTreeMap::new(),
            written: BTreeSet::new(),
            recent: VecDeque::new(),
        }
    }

    fn addr(&self, key: &UiKey) -> Option<Address> {
        match key {
            UiKey::Mount(id) => self.plugin.child("ui", id).ok(),
            UiKey::Accent(id) => self.plugin.child("accent", id).ok(),
        }
    }

    /// Takes change number `seq` (the pump numbers them in the order the
    /// VM posted them): it replaces what waits for its mount or accent.
    /// A change older than one already taken is dropped.
    pub fn offer(&mut self, seq: u64, change: UiChange) {
        let (key, props) = match change {
            UiChange::Mount { id, mount } => (UiKey::Mount(id), mount.map(|m| mount_props(*m))),
            UiChange::Accent { id, accent } => {
                (UiKey::Accent(id), accent.map(|a| accent_props(*a)))
            }
        };
        if self.seen.get(&key).is_some_and(|last| *last >= seq) {
            return;
        }
        self.seen.insert(key.clone(), seq);
        self.waiting.insert(key, props);
    }

    /// Writes what waits, as far as this second's writes allow. Returns
    /// when to flush again while something still waits.
    pub fn flush(&mut self, now: Instant) -> Option<Instant> {
        while self
            .recent
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= WINDOW)
        {
            self.recent.pop_front();
        }
        while self.recent.len() < WRITES_PER_SECOND {
            let (key, props) = self.waiting.pop_first()?;
            let Some(addr) = self.addr(&key) else {
                continue;
            };
            match props {
                Some(props) => {
                    self.sink.set(&addr, props);
                    self.written.insert(key);
                }
                // Never written: nothing to remove, nothing counted.
                None if !self.written.remove(&key) => continue,
                None => self.sink.remove(&addr),
            }
            self.recent.push_back(now);
        }
        if self.waiting.is_empty() {
            None
        } else {
            self.recent.front().map(|t| *t + WINDOW)
        }
    }

    /// Removes every mount and accent written (the plugin stopped or
    /// restarts) and drops what waits. Not limited: the plugin is gone.
    pub fn clear(&mut self) {
        self.waiting.clear();
        self.seen.clear();
        self.recent.clear();
        for key in std::mem::take(&mut self.written) {
            if let Some(addr) = self.addr(&key) {
                self.sink.remove(&addr);
            }
        }
    }
}

/// Where intents go: the gateway's `deliver` (contract spec 5.5). The
/// server sets it; until then [`NoWindows`] refuses every intent.
pub trait IntentSink: Send + Sync {
    /// Sends `intent` to the windows `target` names. No window is
    /// `h7/intent_caller_gone`.
    fn deliver(&self, intent: i::Intent, target: i::Target) -> Result<(), ServiceError>;
}

/// A sink with no window: a host with no gateway.
pub struct NoWindows;

/// `h7/intent_caller_gone`.
pub const CALLER_GONE: &str = codes::INTENT_CALLER_GONE.as_str();

impl IntentSink for NoWindows {
    fn deliver(&self, _: i::Intent, _: i::Target) -> Result<(), ServiceError> {
        Err(ServiceError::new(
            CALLER_GONE,
            "no window is open",
            "run it again from an open window",
        ))
    }
}

/// The tiers that may send to every window (`"all"`), until the ui scope
/// `broadcast` lands with schema scopes (contract part c).
pub const BROADCAST_TIERS: &[&str] = &["official"];

/// The `diagnostics.report` kind a window sends when the picker provider
/// it fed faulted or did not draw in time, and it drew its own picker
/// (plugin API v3 9.3). A slow draw of an open ask counts as a fault of
/// that plugin, once per ask ([`Intents::reported`]).
pub const PICKER_FAULT: &str = "picker_fault";

/// The mount interface a picker provider declares (`[provides] picker`).
pub const PICKER: &str = "picker";

/// How many asks the host remembers a picker fault for; the oldest go.
pub const PICKER_FAULTS_KEPT: usize = 1024;

/// What a picker fault's detail says, for the plugin's log.
fn picker_fault_text(detail: &str) -> &'static str {
    match detail {
        "slow" => "did not draw within 500 ms",
        _ => "failed",
    }
}

/// How many caller tokens a plugin incarnation remembers; the oldest go.
pub const MAX_CALLERS: usize = 1024;

/// How long an ask waits by default, and at most, in ms.
pub const ASK_WAIT_MS: u64 = 300_000;
pub const MAX_ASK_WAIT_MS: u64 = 3_600_000;
/// The shortest wait an ask may name, in ms.
pub const MIN_ASK_WAIT_MS: u64 = 1_000;
/// How long past its deadline the host itself ends an ask the prompt
/// desk did not close: a backstop, so an ask never waits for good.
pub const ASK_GRACE: Duration = Duration::from_secs(5);

/// The caller tokens an incarnation was given (with its commands, keys and
/// UI events): it may address only those.
#[derive(Clone, Default)]
pub struct Callers(Arc<Mutex<VecDeque<String>>>);

impl Callers {
    /// Remembers a token a call carried.
    pub fn remember(&self, token: &str) {
        if token.is_empty() {
            return;
        }
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if known.iter().any(|t| t == token) {
            return;
        }
        if known.len() >= MAX_CALLERS {
            known.pop_front();
        }
        known.push_back(token.to_string());
    }

    pub fn knows(&self, token: &str) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|t| t == token)
    }
}

/// An ask whose Prompt node is open.
#[derive(Clone, Debug)]
pub struct OpenAsk {
    /// The VM's ask id.
    pub call: CallId,
    /// The intent that carried it.
    pub intent: String,
    /// The window it pops up in.
    pub client: Option<String>,
    /// Its Prompt node, `plugin/<name>/prompt/<id>`.
    pub addr: Address,
}

/// An incarnation's open asks, by prompt id.
pub type Asks = Arc<Mutex<BTreeMap<String, OpenAsk>>>;

/// The replies an incarnation still owes (`outcome = pending`), by
/// request: the caller token each goes to. The reply intent that closes
/// one takes it off; the rest are closed when the plugin stops.
pub type Owed = Arc<Mutex<BTreeMap<String, Option<String>>>>;

/// The reply intent that closes a pending reply the plugin can no longer
/// give: it stopped or restarted first.
pub fn stopped_reply(plugin: &str, request: &str) -> i::Intent {
    let text = format!("{plugin} stopped before it answered");
    let next = format!("/plugin log {plugin}");
    i::Intent {
        kind: i::IntentKind::Reply as i32,
        reply: Some(i::Reply {
            problem: Some(plugin_problem(
                plugin,
                COMMAND_UNHANDLED.as_str(),
                &text,
                &next,
                "",
            )),
            text,
            tone: i::Tone::Error as i32,
            code: Some(legacy_code(COMMAND_UNHANDLED.as_str()).to_string()),
            next: Some(next),
        }),
        request: Some(request.to_string()),
        ..i::Intent::default()
    }
}

fn not_yours(plugin: &str, what: &str) -> ServiceError {
    ServiceError::new(
        INTENT_NOT_YOURS.as_str(),
        format!("{plugin} cannot address {what}"),
        "open only your own mounts, with the caller your handler got",
    )
}

/// Checks where a plugin sends an intent: a caller token it was given,
/// and `"all"` only when it may broadcast.
pub fn check_target(
    plugin: &str,
    target: &i::Target,
    callers: &Callers,
    broadcast: bool,
) -> Result<(), ServiceError> {
    if target.all && target.caller.is_some() {
        return Err(ServiceError::bad_request(
            "a target names a caller or all, not both",
        ));
    }
    // A missing scope is the caller's to fix (error codes spec 6.4).
    if target.all && !broadcast {
        return Err(ServiceError::new(
            codes::TOOL_NOT_GRANTED.as_str(),
            format!("{plugin} cannot send to every window"),
            "it needs the ui scope broadcast, which only official plugins have",
        ));
    }
    match &target.caller {
        Some(token) if !callers.knows(token) => Err(not_yours(plugin, "a caller it was not given")),
        _ => Ok(()),
    }
}

static INTENT_SEQ: AtomicU64 = AtomicU64::new(1);

/// A fresh intent id: `<plugin>/<ms>-<n>`. The plugin's name comes first,
/// so a decline finds its sender by the id alone.
pub fn intent_id(plugin: &str, now_ms: u64) -> String {
    let n = INTENT_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{plugin}/{now_ms}-{n}")
}

/// The plugin an intent id names ([`intent_id`]).
pub fn sender_of(intent: &str) -> Option<&str> {
    intent
        .split_once('/')
        .map(|(p, _)| p)
        .filter(|p| !p.is_empty())
}

/// Checks that a mount view is `plugin`'s own, and fills it in when unset.
fn own_mount(plugin: &str, view: &mut i::View) -> Result<(), ServiceError> {
    if view.kind != i::ViewKind::Mount as i32 {
        return Ok(());
    }
    match view.plugin.as_deref() {
        None | Some("") => view.plugin = Some(plugin.to_string()),
        Some(p) if p == plugin => {}
        Some(other) => {
            let mount = view.mount.as_deref().unwrap_or_default();
            return Err(not_yours(plugin, &format!("{other}'s mount {mount}")));
        }
    }
    Ok(())
}

/// Checks and stamps an intent of `plugin` (contract spec 5.5): a mount
/// view, and an ask's preview, is the plugin's own (it is filled in when
/// unset), `from` is `plugin:<name>`, and it gets a fresh id and the time.
pub fn stamp(plugin: &str, intent: &mut i::Intent, now_ms: u64) -> Result<(), ServiceError> {
    if let Some(view) = intent.view.as_mut() {
        own_mount(plugin, view)?;
    }
    if let Some(preview) = intent.ask.as_mut().and_then(|a| a.preview.as_mut()) {
        own_mount(plugin, preview)?;
    }
    // A plugin pages only its own asks.
    if let Some(source) = intent.ask.as_mut().and_then(|a| a.source.as_mut()) {
        *source = plugin.to_string();
    }
    // An error reply with a code carries the envelope (error codes spec
    // 11.4); its old code field keeps a renamed code's old name.
    if let Some(reply) = intent.reply.as_mut()
        && reply.tone == i::Tone::Error as i32
        && reply.problem.is_none()
        && let Some(code) = reply.code.clone()
    {
        let next = reply.next.clone().unwrap_or_default();
        reply.problem = Some(plugin_problem(plugin, &code, &reply.text, &next, ""));
        reply.code = Some(legacy_code(&code).to_string());
    }
    // The old text follows the shown envelope (error codes spec 6.6), so
    // a raw message `show` keeps back never reaches a window. A reply
    // answers a call, so a `log` code sends its title, as a failed call
    // does; the text goes to server.log.
    if let Some(reply) = intent.reply.as_mut()
        && let Some(p) = reply.problem.take()
    {
        let p = problem::shown(p);
        if p.message != reply.text {
            log_kept(&p, plugin, &reply.text);
            reply.text = p.message.clone();
        }
        reply.problem = Some(p);
    }
    intent.from = format!("plugin:{plugin}");
    intent.id = intent_id(plugin, now_ms);
    intent.sent_ms = now_ms;
    Ok(())
}

/// Writes the text `show` kept from a window to server.log, at the
/// problem's severity (error codes spec 6.3).
fn log_kept(p: &h7_services_api::pb::problems::Problem, plugin: &str, text: &str) {
    let code = p.code.as_str();
    match problem::level_of(p.severity) {
        "info" => tracing::info!(code, plugin, "a reply's text, kept from the window: {text}"),
        "warn" => tracing::warn!(code, plugin, "a reply's text, kept from the window: {text}"),
        _ => tracing::error!(code, plugin, "a reply's text, kept from the window: {text}"),
    }
}

/// How long an ask waits: its own timeout within bounds, else
/// [`ASK_WAIT_MS`].
pub fn ask_wait_ms(ask: &i::Ask) -> u64 {
    ask.timeout_ms
        .unwrap_or(ASK_WAIT_MS)
        .clamp(MIN_ASK_WAIT_MS, MAX_ASK_WAIT_MS)
}

/// The props of the live `Prompt` node an ask opens (`tree.Prompt`):
/// `choices` holds the answers a client sends back (yes and no, or each
/// pick's or multi's id), `choices_detail` their labels, `pattern` the
/// regex the gateway checks a text answer against, `source` the plugin
/// that pages a paged ask's choices (it lists none). `deadline_ms` comes
/// before `status`, so the prompt desk sees an open prompt with its
/// deadline.
/// `state` is always open: the host removes the node once the ask ends.
pub fn prompt_props(
    ask: &i::Ask,
    client: Option<&str>,
    deadline_ms: u64,
) -> Vec<(&'static str, Value)> {
    let choices: Vec<Value> = if ask.form == i::AskForm::Confirm as i32 {
        vec![Value::Str("yes".into()), Value::Str("no".into())]
    } else {
        ask.choices
            .iter()
            .map(|c| Value::Str(c.id.clone()))
            .collect()
    };
    vec![
        ("question", Value::Str(ask.question.clone())),
        ("choices", Value::List(choices)),
        ("form", Value::I64(i64::from(ask.form))),
        ("client", client.map_or(Value::Null, addr_prop)),
        ("choices_detail", list(&ask.choices)),
        (
            "pattern",
            ask.pattern.clone().map_or(Value::Null, Value::Str),
        ),
        ("source", ask.source.clone().map_or(Value::Null, Value::Str)),
        ("deadline_ms", Value::Time(deadline_ms)),
        ("state", Value::I64(i64::from(PromptState::Open as i32))),
        ("status", Value::Str("open".into())),
    ]
}

/// The host's side of intents: where they go, and the running plugins
/// that hear what windows say back.
pub struct Intents {
    sink: RwLock<Arc<dyn IntentSink>>,
    /// Each running plugin's incarnation and context, to wake it, and its
    /// open asks.
    running: Mutex<BTreeMap<String, (u64, Ctx, Asks)>>,
    /// The asks a picker fault was counted for, as (provider, prompt).
    picker_faults: Mutex<VecDeque<(String, String)>>,
    /// How long a pending reply may take, in ms ([`REPLY_WAIT`]).
    reply_wait_ms: AtomicU64,
}

impl Default for Intents {
    fn default() -> Intents {
        Intents {
            sink: RwLock::new(Arc::new(NoWindows)),
            running: Mutex::default(),
            picker_faults: Mutex::default(),
            reply_wait_ms: AtomicU64::new(
                u64::try_from(REPLY_WAIT.as_millis()).unwrap_or(u64::MAX),
            ),
        }
    }
}

impl Intents {
    /// Sends intents through `sink` from now on (the gateway's `deliver`).
    pub fn set_sink(&self, sink: Arc<dyn IntentSink>) {
        *self.sink.write().unwrap_or_else(PoisonError::into_inner) = sink;
    }

    /// How long a pending reply may take before the host closes it.
    pub fn reply_wait(&self) -> Duration {
        Duration::from_millis(self.reply_wait_ms.load(Ordering::Relaxed))
    }

    /// Changes [`Intents::reply_wait`]. Tests make it short.
    pub fn set_reply_wait(&self, wait: Duration) {
        let ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
        self.reply_wait_ms.store(ms, Ordering::Relaxed);
    }

    pub fn deliver(&self, intent: i::Intent, target: i::Target) -> Result<(), ServiceError> {
        let sink = Arc::clone(&self.sink.read().unwrap_or_else(PoisonError::into_inner));
        sink.deliver(intent, target)
    }

    /// Incarnation `inc` of `plugin` runs: it hears what windows say back.
    /// `asks` are its open asks.
    pub(crate) fn started(&self, plugin: &str, inc: u64, ctx: Ctx, asks: Asks) {
        self.lock_running()
            .insert(plugin.to_string(), (inc, ctx, asks));
    }

    /// Incarnation `inc` of `plugin` stopped. A newer one keeps its place.
    pub(crate) fn stopped(&self, plugin: &str, inc: u64) {
        let mut running = self.lock_running();
        if running.get(plugin).is_some_and(|(i, _, _)| *i == inc) {
            running.remove(plugin);
        }
    }

    fn lock_running(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, (u64, Ctx, Asks)>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wakes `plugin`'s running incarnation with `wake`. False when it is
    /// not running.
    fn wake(&self, plugin: &str, wake: Wake) -> bool {
        let Some((inc, ctx, _)) = self.lock_running().get(plugin).cloned() else {
            return false;
        };
        let _ = ctx.timer_after(Duration::ZERO, Body::local(Stamped { inc, wake }));
        true
    }

    /// A window declined intent `intent` (`intents.decline`): its sender
    /// logs it, and an ask it carried ends as declined.
    pub fn declined(&self, intent: &str, reason: &str, detail: &str) {
        if let Some(plugin) = sender_of(intent) {
            self.wake(
                plugin,
                Wake::Declined {
                    intent: intent.to_string(),
                    reason: reason.to_string(),
                    detail: detail.to_string(),
                },
            );
        }
    }

    /// Window `client` could not read `plugin`'s output
    /// (`diagnostics.report`, contract spec 8.4): a line in the plugin's
    /// log, so its author sees what a window could not draw. A plugin
    /// that is not running has no log to write: the line goes to
    /// server.log instead. A [`PICKER_FAULT`] may count as a fault of the
    /// plugin (see `picker_fault`).
    pub fn reported(
        &self,
        plugin: &str,
        client: &str,
        kind: &str,
        detail: &str,
        address: Option<&str>,
    ) {
        if kind == PICKER_FAULT {
            return self.picker_fault(plugin, client, detail, address);
        }
        let at = address.map(|a| format!(" at {a}")).unwrap_or_default();
        let line =
            format!("window {client} could not read this plugin's output{at}: {kind}: {detail}");
        if !self.wake(plugin, Wake::Reported(line)) {
            tracing::warn!(%plugin, %client, %kind, %detail, address = ?address, "a window could not read the output of a plugin that is not running");
        }
    }

    /// Window `client` drew its own picker in place of `plugin`'s for the
    /// ask at `address`. Only a slow draw counts as a fault: an error the
    /// provider's OnAsk raised was counted when it ran. It counts only for
    /// an ask that is open and shown in that window, and once per ask,
    /// however many windows report it. The plugin's actor counts it only
    /// if the plugin provides `picker`. Anything else is a log line.
    fn picker_fault(&self, plugin: &str, client: &str, detail: &str, address: Option<&str>) {
        let at = address.map(|a| format!(" at {a}")).unwrap_or_default();
        let line = format!(
            "window {client} drew its own picker{at}: this plugin's picker {}",
            picker_fault_text(detail)
        );
        let counts = detail == "slow"
            && address.is_some_and(|a| self.shown(a, client) && self.first_fault(plugin, a));
        let wake = if counts {
            Wake::Fault(line)
        } else {
            Wake::Reported(line)
        };
        if !self.wake(plugin, wake) {
            tracing::warn!(%plugin, %client, %detail, "a window reported the picker of a plugin that is not running");
        }
    }

    /// Whether `prompt` is an open ask of a running plugin, shown in window
    /// `client` (or in any window).
    fn shown(&self, prompt: &str, client: &str) -> bool {
        let Ok(addr) = prompt.parse::<Address>() else {
            return false;
        };
        let (Some("prompt"), Some(id)) = (addr.kind(), addr.id()) else {
            return false;
        };
        let asker = addr.parent();
        let Some(asker) = asker.as_ref().and_then(|p| p.id()) else {
            return false;
        };
        let Some((_, _, asks)) = self.lock_running().get(asker).cloned() else {
            return false;
        };
        let asks = asks.lock().unwrap_or_else(PoisonError::into_inner);
        asks.get(id)
            .is_some_and(|a| a.addr == addr && a.client.as_deref().is_none_or(|c| c == client))
    }

    /// True the first time `plugin` is blamed for the ask at `prompt`.
    fn first_fault(&self, plugin: &str, prompt: &str) -> bool {
        let mut seen = self
            .picker_faults
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if seen.iter().any(|(p, a)| p == plugin && a == prompt) {
            return false;
        }
        if seen.len() >= PICKER_FAULTS_KEPT {
            seen.pop_front();
        }
        seen.push_back((plugin.to_string(), prompt.to_string()));
        true
    }

    /// The person closed `view` in a window (`intents.closed`): a mount's
    /// plugin runs its `OnClose`.
    pub fn closed(&self, view: &i::View) {
        if view.kind != i::ViewKind::Mount as i32 {
            return;
        }
        if let (Some(plugin), Some(mount)) = (view.plugin.as_deref(), view.mount.as_deref()) {
            self.wake(plugin, Wake::ViewClosed(mount.to_string()));
        }
    }

    /// The session of window `client` ended: every running plugin drops
    /// the mounts only that window drew and ends the asks it was shown.
    pub fn ended(&self, client: &Address) {
        let plugins: Vec<String> = self.lock_running().keys().cloned().collect();
        for plugin in plugins {
            self.wake(&plugin, Wake::WindowGone(client.to_string()));
        }
    }
}
