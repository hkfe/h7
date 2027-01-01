//! One tokio task per incarnation: drains the VM's outbox into envelopes.
//! It never appends. Timers and UI mounts (panels among them) and accents
//! are incarnation timer letters (a mount's goes at once; the actor
//! writes it, so a stale incarnation's never lands).

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h7_errors::codes;
use h7_kernel::error::SendError;
use h7_kernel::{Address, Body, Ctx, Envelope, Grant, Kind, Letter, MsgId};
use h7_plugins_runtime::error::{BAD_ARGUMENT, UNAVAILABLE};
use h7_plugins_runtime::faults::Level;
use h7_plugins_runtime::future::Failure;
use h7_plugins_runtime::outbox::{self, CallId, Outgoing};
use h7_plugins_runtime::rt::{Entry, VmHandle};
use h7_plugins_runtime::ui::intent::AskOutcome;
use h7_plugins_runtime::{bridge, exports, stream};
use h7_services_api::pb::common::{Call, call::Target};
use h7_services_api::pb::intents as i;
use h7_services_api::pb::plugin::{AskPageReply, CompleteReply, InvokeReply, InvokeRequest};
use h7_services_api::registry;
use h7_services_api::rt::{self, ServiceError};
use h7_warden::Refusal;
use prost::Message;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::actor::{Stamped, Wake};
use crate::books::Books;
use crate::consent;
use crate::first_use::{Answer, FirstUse};
use crate::ui::{
    ASK_GRACE, Asks, Callers, Intents, OpenAsk, Owed, UiChange, UiSink, ask_wait_ms, check_target,
    prompt_props, stamp,
};
use crate::workspaces::{WorkspaceFinder, WorkspaceGrants, folder_arg};

/// A call a plugin made without a consent it needs: asked the first time
/// when the plugin may be asked, else refused (`first_use`).
pub const CONSENT_NEEDED: &str = codes::CONSENT_NEEDED.as_str();
/// A call above the plugin's API level (plugin API v3 spec 16.5).
pub const API_LEVEL: &str = codes::PLUGIN_API_LEVEL.as_str();

/// What each letter the plugin sent waits for, by the letter's id.
pub(crate) type Pending = Arc<Mutex<HashMap<MsgId, Waiting>>>;
/// The incoming `plugin.invoke` calls this plugin serves: (caller, call id).
pub(crate) type Answers = Arc<Mutex<HashMap<CallId, (Address, MsgId)>>>;

/// Each entry names the address the letter went to: only a letter from
/// that address settles it (review M3). A call or stream keeps the
/// request it is part of, so the job its answer wakes is part of it too.
#[derive(Debug, Clone)]
pub(crate) enum Waiting {
    Call {
        id: CallId,
        to: Address,
        trace: Option<MsgId>,
    },
    Stream {
        id: CallId,
        to: Address,
        trace: Option<MsgId>,
    },
    Invoke {
        id: CallId,
        to: Address,
    },
    Events {
        service: &'static str,
        event: &'static str,
        to: Address,
    },
}

impl Waiting {
    /// The address the letter went to.
    pub(crate) fn to(&self) -> &Address {
        match self {
            Waiting::Call { to, .. }
            | Waiting::Stream { to, .. }
            | Waiting::Invoke { to, .. }
            | Waiting::Events { to, .. } => to,
        }
    }

    /// The request a call or stream is part of.
    pub(crate) fn trace(&self) -> Option<MsgId> {
        match self {
            Waiting::Call { trace, .. } | Waiting::Stream { trace, .. } => *trace,
            Waiting::Invoke { .. } | Waiting::Events { .. } => None,
        }
    }

    /// Whether the plugin keeps it open until it cancels it: a stream or a
    /// subscription, which the actor cancels when it stops (review M4).
    pub(crate) fn is_open(&self) -> bool {
        matches!(self, Waiting::Stream { .. } | Waiting::Events { .. })
    }
}

pub(crate) struct PumpParts {
    pub ctx: Ctx,
    pub rx: mpsc::Receiver<Outgoing>,
    pub pending: Pending,
    pub answers: Answers,
    pub vm: VmHandle,
    pub books: Books,
    pub name: String,
    /// It runs from a dev folder: it may make `proposed` calls (plugin API
    /// v3 spec 16.5).
    pub dev: bool,
    /// The incarnation's stamp: wake letters carry it (design D4).
    pub inc: u64,
    /// The node's workspaces and this plugin's grants for them (G6).
    pub workspaces: Arc<dyn WorkspaceFinder>,
    pub grants: Arc<WorkspaceGrants>,
    /// The last UI wake's `seq` (see `Wake::Ui`).
    pub ui: u64,
    /// Asks the person for a scope the first time the plugin needs it
    /// (`first_use`).
    pub first_use: Arc<dyn FirstUse>,
    /// Where its intents go (contract spec 5.5).
    pub intents: Arc<Intents>,
    /// Where its asks' Prompt nodes go.
    pub ui_sink: Arc<dyn UiSink>,
    /// The caller tokens it was given.
    pub callers: Callers,
    /// Its open asks.
    pub asks: Asks,
    /// The pending replies it still owes.
    pub owed: Owed,
    /// It may send to every window.
    pub broadcast: bool,
    /// Set by the actor when the incarnation stops, before it reads
    /// `pending` for the opens to cancel.
    pub stopped: Arc<AtomicBool>,
    /// Its `Threads.Events` connections (shared with the actor).
    pub events: Arc<crate::events::Book>,
    /// Its dry run, when one was begun (`dry`): calls that are not reads
    /// are recorded and answered with an empty success.
    pub dry: Option<Arc<crate::dry::DryRun>>,
}

/// Aborts its task on drop.
pub(crate) struct Pump(tokio::task::JoinHandle<()>);

impl Pump {
    /// Aborts its task. The abort lands at the task's next await, so a
    /// send already under way still finishes (see `PumpParts::send`).
    pub(crate) fn stop(&self) {
        self.0.abort();
    }
}

impl Drop for Pump {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The calls held while the person is asked, and the asks still open.
/// The asks go with the pump: a stopped plugin's prompt closes
/// `cancelled` and nothing waits on it.
struct Held {
    tx: mpsc::UnboundedSender<(Outgoing, Answer)>,
    asks: JoinSet<()>,
}

impl Pump {
    pub(crate) fn start(mut p: PumpParts) -> Pump {
        Pump(tokio::spawn(async move {
            // Calls held for the person's answer come back here with it.
            let (tx, mut answered) = mpsc::unbounded_channel();
            let mut held = Held {
                tx,
                asks: JoinSet::new(),
            };
            loop {
                tokio::select! {
                    out = p.rx.recv() => match out {
                        Some(out) => p.checked(out, None, &mut held).await,
                        None => break,
                    },
                    Some((out, answer)) = answered.recv() => {
                        p.checked(out, Some(answer), &mut held).await;
                    }
                    // An ask that ended leaves the set.
                    Some(_) = held.asks.join_next(), if !held.asks.is_empty() => {}
                }
            }
        }))
    }
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The service actor for a schema service key: `<node>/svc/<key>`.
pub(crate) fn svc_addr(ctx: &Ctx, key: &str) -> Option<Address> {
    ctx.addr().node_address().child("svc", key).ok()
}

/// Where a call to `service` goes: its actor at `<node>/svc/<key>`, or,
/// for `Thread:At(address)`, that address when its first kind is the
/// service's key (`thread/<id>`, a subagent below it too). The Warden then
/// checks the owner and the call's tool as for any other call (G4).
/// `Err` is the code and the message the call fails with.
pub(crate) fn call_addr(
    ctx: &Ctx,
    service: &str,
    at: Option<&str>,
) -> Result<Address, (&'static str, String)> {
    let Some(at) = at else {
        return svc_addr(ctx, service).ok_or_else(|| {
            (
                UNAVAILABLE.as_str(),
                format!("{service} has no address on this node"),
            )
        });
    };
    let bad = |why: String| (BAD_ARGUMENT.as_str(), why);
    let addr: Address = at
        .parse()
        .map_err(|e| bad(format!("{at:?} is not an address: {e}")))?;
    // A thread or a thread under it (a subagent), never another actor
    // inside one (its prompts): the first and the last kind are the service.
    let first = addr.pairs().next().is_some_and(|(kind, _)| kind == service);
    let last = addr.pairs().last().is_some_and(|(kind, _)| kind == service);
    let fits = first && last;
    if fits {
        Ok(addr)
    } else {
        Err(bad(format!("{at} is not a {service} address")))
    }
}

/// Another plugin's actor: `<node>/plugin/<name>`.
pub(crate) fn plugin_addr(ctx: &Ctx, name: &str) -> Option<Address> {
    ctx.addr().node_address().child("plugin", name).ok()
}

/// The code a failed send reports (spec 10.2): the gate's own, else
/// `h7/unavailable`.
pub(crate) fn code_of(e: &SendError) -> &'static str {
    match e {
        SendError::Refused { code, .. } => code,
        _ => UNAVAILABLE.as_str(),
    }
}

pub(crate) fn call_body(method: &str, args: Vec<u8>) -> Body {
    Body::wire(
        Call {
            target: Some(Target::Method(method.into())),
            args,
        }
        .encode_to_vec(),
    )
}

/// A letter from the plugin. `call` and `stream_open` carry its grant (the
/// shared one, so a renewed grant applies at once).
pub(crate) fn letter(
    ctx: &Ctx,
    kind: Kind,
    to: Address,
    body: Body,
    cause: Option<MsgId>,
) -> Letter {
    let mut letter = Envelope::new(kind, ctx.addr().clone(), to, body);
    if matches!(kind, Kind::Call | Kind::StreamOpen) {
        letter = letter.with_grant(ctx.grant());
    }
    if let Some(c) = cause {
        letter = letter.caused_by(c);
    }
    letter
}

/// Sends `letter`, waiting out `Busy` (spec 10.1: waiting replaces
/// refusing) up to `tries` times (`None`: no limit).
pub(crate) async fn send_waiting(
    ctx: &Ctx,
    mut letter: Letter,
    tries: Option<u32>,
) -> Result<MsgId, SendError> {
    let mut left = tries;
    loop {
        match ctx.send_letter(letter) {
            Err(SendError::Busy {
                retry_after,
                letter: back,
            }) if left != Some(0) => {
                left = left.map(|n| n.saturating_sub(1));
                tokio::time::sleep(retry_after).await;
                letter = *back;
            }
            other => return other,
        }
    }
}

impl PumpParts {
    /// Sends, with `waiting` recorded under the letter's id before the
    /// first try, so a fast reply always finds it (no lock is held across
    /// the send). A send that fails for good forgets it again.
    ///
    /// A stream or subscription open sent while the actor stopped may be
    /// one the actor did not see in `pending`. The actor sets `stopped`
    /// before it reads `pending`, so such an open sees the flag here and
    /// is cancelled after it went out. At worst it is cancelled twice.
    async fn send(&self, l: Letter, waiting: Option<Waiting>) -> Result<MsgId, SendError> {
        let id = l.id;
        let open = (waiting.as_ref())
            .filter(|w| w.is_open())
            .map(|w| w.to().clone());
        if let Some(w) = waiting {
            lock(&self.pending).insert(id, w);
        }
        let sent = send_waiting(&self.ctx, l, None).await;
        if sent.is_err() {
            lock(&self.pending).remove(&id);
        } else if let Some(to) = open
            && self.stopped.load(Ordering::SeqCst)
        {
            lock(&self.pending).remove(&id);
            let cancel = letter(
                &self.ctx,
                Kind::Cancel,
                to,
                Body::wire(Vec::new()),
                Some(id),
            );
            let _ = self.ctx.send_letter(cancel);
        }
        sent
    }

    fn wake(&self, wake: Wake, after: Duration) {
        let _ = self.ctx.timer_after(
            after,
            Body::local(Stamped {
                inc: self.inc,
                wake,
            }),
        );
    }

    /// A call that never left settles the VM's Future with its code.
    fn failed(&self, id: CallId, code: &str, message: String) {
        let err = ServiceError::new(code, message, "the plugin's log has the call that failed");
        let bytes = rt::reply(Err(err)).encode_to_vec();
        self.vm.post(move |vm| {
            if let Some(vm) = vm {
                let _ = vm.run(Entry::Event, |lua| bridge::reply(lua, id, &bytes));
            }
        });
    }

    /// The grant a call carries: the plugin's own, or for a call whose
    /// schema needs a workspace, the plugin's grant for the workspace that
    /// holds the folder the call names (G6). A call that names no folder
    /// in a workspace keeps the plugin's own grant, which has none, so the
    /// Warden refuses it `h7/no_workspace`. A call that needs write consent
    /// though its schema asks for read (`threads.create`) is refused here.
    fn call_grant(
        &self,
        service: &str,
        method: &str,
        request: &[u8],
    ) -> Result<Option<Grant>, (&'static str, String)> {
        let Some(info) = registry::method(service, method) else {
            return Ok(None);
        };
        if matches!(info.requires.workspace, rt::Workspace::None) {
            return Ok(None);
        }
        // A call whose schema writes meets the read-only grant. One that
        // reads its folder but writes through its scope (`threads.create`)
        // is refused here.
        if crate::catalog::writes_in_workspace(service, method)
            && matches!(info.requires.workspace, rt::Workspace::Read)
            && !self.grants.consents().writes()
        {
            let r = Refusal::ReadOnly(format!("{service}.{method}"));
            return Err((
                r.code(),
                format!(
                    "{r}: {} may only read your workspaces; it was not allowed to change them when it was installed",
                    self.name
                ),
            ));
        }
        let Some(folder) = folder_arg(service, method, request) else {
            return Ok(None);
        };
        let Some(handle) = self.workspaces.find(Path::new(&folder)) else {
            return Ok(None);
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.grants.grant(&handle, now).map(Some).map_err(|e| {
            (
                e.code(),
                format!("{} could not get a grant for {handle}: {e}", self.name),
            )
        })
    }

    /// A stream that never opened ends with its code.
    fn failed_stream(&self, id: CallId, code: &str, message: String) {
        let f = Failure {
            code: code.to_string(),
            message,
            next: "the plugin's log has the call that failed".to_string(),
        };
        self.vm.post(move |vm| {
            if let Some(vm) = vm {
                let _ = vm.run(Entry::Event, |lua| stream::end(lua, id, Some(f)));
            }
        });
    }

    /// A `Threads.Events` connection the host refused: its `onError` gets
    /// the code and why, and the plugin's log says it too.
    fn events_closed(&self, id: CallId, code: &'static str, why: String) {
        self.books.with(&self.name, |b| b.write(Level::Warn, &why));
        self.vm.post(move |vm| {
            if let Some(vm) = vm {
                let _ = vm.run(Entry::Event, |lua| {
                    h7_plugins_runtime::events::closed(lua, id, code, &why)
                });
            }
        });
    }

    /// Hands a mount or accent change to the actor, numbered.
    fn ui_wake(&mut self, change: UiChange) {
        self.ui += 1;
        let seq = self.ui;
        self.wake(Wake::Ui { seq, change }, Duration::ZERO);
    }

    /// Writes why an intent did not go to the plugin's log.
    fn not_sent(&self, kind: &str, e: &ServiceError) {
        let line = format!("a {kind} intent was not sent: {}: {}", e.code, e.message);
        self.books.with(&self.name, |b| b.write(Level::Warn, &line));
    }

    /// An intent the VM sent: checked, stamped and delivered. One that
    /// cannot go is written to the plugin's log; the code that sent it
    /// has moved on.
    fn emit(&self, mut intent: i::Intent, target: i::Target) {
        // A reply with a request closes a pending reply: no longer owed.
        if intent.kind() == i::IntentKind::Reply
            && let Some(request) = &intent.request
        {
            lock(&self.owed).remove(request);
        }
        let kind = match intent.kind() {
            i::IntentKind::Open => "open",
            i::IntentKind::Focus => "focus",
            i::IntentKind::Close => "close",
            i::IntentKind::Ask => "ask",
            i::IntentKind::Reply => "reply",
            i::IntentKind::Notify => "notify",
            i::IntentKind::Unspecified => "unknown",
        };
        let sent = check_target(&self.name, &target, &self.callers, self.broadcast)
            .and_then(|()| stamp(&self.name, &mut intent, now_ms()))
            .and_then(|()| self.intents.deliver(intent, target));
        if let Err(e) = sent {
            self.not_sent(kind, &e);
        }
    }

    /// An ask the VM sent (contract spec 5.4): its live Prompt node opens
    /// under the plugin's own node, then the `ask` intent goes to the
    /// window. The prompt desk's answer comes to the actor (`prompt.reply`);
    /// an ask that cannot go ends now as declined.
    fn ask(&self, id: CallId, mut intent: i::Intent, target: i::Target, client: Option<String>) {
        let now = now_ms();
        let pid = format!("ask-{now}-{id}");
        let addr = match self.ctx.addr().child("prompt", &pid) {
            Ok(a) => a,
            Err(_) => return self.ask_ended(id, AskOutcome::Declined),
        };
        let checked = check_target(&self.name, &target, &self.callers, self.broadcast)
            .and_then(|()| stamp(&self.name, &mut intent, now));
        if let Err(e) = checked {
            self.not_sent("ask", &e);
            return self.ask_ended(id, AskOutcome::Declined);
        }
        let Some(ask) = intent.ask.as_mut() else {
            return self.ask_ended(id, AskOutcome::Declined);
        };
        ask.prompt = addr.to_string();
        let wait = ask_wait_ms(ask);
        ask.timeout_ms = Some(wait);
        let props = prompt_props(ask, client.as_deref(), now.saturating_add(wait));
        lock(&self.asks).insert(
            pid.clone(),
            OpenAsk {
                call: id,
                intent: intent.id.clone(),
                client,
                addr: addr.clone(),
            },
        );
        self.ui_sink.set(&addr, props);
        if let Err(e) = self.intents.deliver(intent, target) {
            self.not_sent("ask", &e);
            // Taken back only if no answer took it first.
            if lock(&self.asks).remove(&pid).is_some() {
                self.ui_sink.remove(&addr);
                self.ask_ended(id, AskOutcome::Declined);
            }
            return;
        }
        // The prompt desk times it out at its deadline. If that never
        // reaches the plugin, the host ends it a little later itself.
        let after = Duration::from_millis(wait).saturating_add(ASK_GRACE);
        self.wake(Wake::AskDue(pid), after);
    }

    /// Ends ask `id` in the VM, through the actor.
    fn ask_ended(&self, id: CallId, outcome: AskOutcome) {
        self.wake(Wake::AskEnded { call: id, outcome }, Duration::ZERO);
    }

    fn no_route(&self, what: &str) -> String {
        format!("{} cannot address {what}", self.name)
    }

    /// `out`, once it has the consents it needs (contract spec 7.4). A
    /// call into a scope that asks for consent, which the person has not
    /// agreed to (a scope never agreed to, or a call a sensitive scope
    /// gained since), is held while the person is asked the first time,
    /// and comes back with their `answer`; when it may not be asked, it is
    /// refused `h7/consent_needed`. The calls already agreed to keep going
    /// meanwhile. Before all that, a call the plugin's API level does not
    /// reach is refused `h7/plugin_api_level` (plugin API v3 spec 16.5).
    async fn checked(&mut self, out: Outgoing, answer: Option<Answer>, held: &mut Held) {
        let Some(out) = self.dry_run(out) else {
            return;
        };
        let call = match &out {
            Outgoing::Call {
                id,
                service,
                method,
                ..
            } => Some((*id, *service, *method, false)),
            Outgoing::Open {
                id,
                service,
                method,
                ..
            } => Some((*id, *service, *method, true)),
            _ => None,
        };
        let Some((id, service, method, stream)) = call else {
            return self.one(out).await;
        };
        // A call the plugin's API level does not reach never leaves, and
        // nobody is asked for it (plugin API v3 spec 16.5).
        let refused = registry::method(service, method)
            .and_then(|info| crate::host::level_refusal(info, &self.name, self.dev));
        if let Some(why) = refused {
            let why = format!("{}: {why}", self.name);
            if stream {
                self.failed_stream(id, API_LEVEL, why);
            } else {
                self.failed(id, API_LEVEL, why);
            }
            return;
        }
        // A scope its grant does not hold is the Warden's to refuse.
        let Some(scope) =
            consent::scope_of(service, method).filter(|s| self.grants.holds(&s.tool()))
        else {
            return self.one(out).await;
        };
        match answer {
            Some(Answer::Yes) => self.grants.allow(&scope),
            Some(Answer::No) => self.grants.refuse(&scope),
            _ => {}
        }
        let consents = self.grants.consents();
        if consents.has(&scope, &format!("{service}.{method}")) {
            return self.one(out).await;
        }
        if answer.is_none() && consents.may_ask(&scope) {
            let (first_use, name, tx) = (
                Arc::clone(&self.first_use),
                self.name.clone(),
                held.tx.clone(),
            );
            held.asks.spawn(async move {
                let answer = first_use.ask(&name, scope).await;
                let _ = tx.send((out, answer));
            });
            return;
        }
        let why = format!(
            "{} needs your permission for {service}.{method} ({}): {} It was not given",
            self.name,
            scope.tool(),
            scope.def.doc
        );
        if stream {
            self.failed_stream(id, CONSENT_NEEDED, why);
        } else {
            self.failed(id, CONSENT_NEEDED, why);
        }
    }

    /// In a dry run (`dry`), a call that is not a read is recorded and
    /// settles with an empty success: the method's reply with every field
    /// at its default, or a stream that ends at once. One whose scope the
    /// grant does not hold is refused, as the Warden refuses it in a real
    /// run, and is kept as a refusal. A call to another plugin's export
    /// answers `null`. Everything else comes back to go on.
    fn dry_run(&self, out: Outgoing) -> Option<Outgoing> {
        let Some(dry) = &self.dry else {
            return Some(out);
        };
        let at = self.ctx.addr();
        match out {
            Outgoing::Call {
                id,
                service,
                method,
                ref request,
                ..
            } if !crate::dry::is_read(service, method) => {
                if let Some((code, why)) = self.ungranted(dry, service, method) {
                    self.failed(id, code, why);
                    return None;
                }
                dry.call(at, service, method, request);
                let bytes = crate::dry::empty_reply();
                self.vm.post(move |vm| {
                    if let Some(vm) = vm {
                        let _ = vm.run(Entry::Event, |lua| bridge::reply(lua, id, &bytes));
                    }
                });
                None
            }
            Outgoing::Open {
                id,
                service,
                method,
                ref request,
                ..
            } if !crate::dry::is_read(service, method) => {
                if let Some((code, why)) = self.ungranted(dry, service, method) {
                    self.failed_stream(id, code, why);
                    return None;
                }
                dry.call(at, service, method, request);
                self.vm.post(move |vm| {
                    if let Some(vm) = vm {
                        let _ = vm.run(Entry::Event, |lua| stream::end(lua, id, None));
                    }
                });
                None
            }
            Outgoing::Invoke {
                id,
                ref plugin,
                ref function,
                ..
            } => {
                dry.invoke(at, plugin, function);
                self.vm.post(move |vm| {
                    if let Some(vm) = vm {
                        let _ = vm.run(Entry::Event, |lua| {
                            exports::answered(lua, id, Ok("null".into()))
                        });
                    }
                });
                None
            }
            out => Some(out),
        }
    }

    /// In a dry run, the refusal of `service.method` when the plugin's
    /// grant does not hold its scope, kept in `dry`. The check is at scope
    /// level, as `checked` asks for consent.
    fn ungranted(
        &self,
        dry: &crate::dry::DryRun,
        service: &str,
        method: &str,
    ) -> Option<(&'static str, String)> {
        let tool = registry::method(service, method)?.requires.tool;
        if crate::catalog::scope_of_tool(tool).is_none() || self.grants.holds(tool) {
            return None;
        }
        let r = Refusal::ToolNotGranted(tool.to_string());
        dry.refuse(service, method, tool, r.code());
        Some((
            r.code(),
            format!(
                "{r}: {} may not call {service}.{method}; its grant does not hold {tool}",
                self.name
            ),
        ))
    }

    async fn one(&mut self, out: Outgoing) {
        match out {
            Outgoing::Call {
                id,
                service,
                method,
                request,
                at,
                trace,
            } => {
                // Caused by the request the plugin's job was part of
                // (contract spec 8.5), so `h7 debug --cause` follows it here.
                let trace = trace.map(MsgId::from_u128);
                let to = match call_addr(&self.ctx, service, at.as_deref()) {
                    Ok(to) => to,
                    Err((code, why)) => return self.failed(id, code, why),
                };
                let grant = match self.call_grant(service, method, &request) {
                    Ok(g) => g,
                    Err((code, why)) => return self.failed(id, code, why),
                };
                let mut l = letter(
                    &self.ctx,
                    Kind::Call,
                    to.clone(),
                    call_body(method, request),
                    trace,
                );
                if let Some(g) = grant {
                    l = l.with_grant(g);
                }
                if let Err(e) = self.send(l, Some(Waiting::Call { id, to, trace })).await {
                    self.failed(id, code_of(&e), e.to_string());
                }
            }
            Outgoing::Open {
                id,
                service,
                method,
                request,
                at,
                trace,
            } => {
                let trace = trace.map(MsgId::from_u128);
                let to = match call_addr(&self.ctx, service, at.as_deref()) {
                    Ok(to) => to,
                    Err((code, why)) => return self.failed_stream(id, code, why),
                };
                let grant = match self.call_grant(service, method, &request) {
                    Ok(g) => g,
                    Err((code, why)) => return self.failed_stream(id, code, why),
                };
                let mut l = letter(
                    &self.ctx,
                    Kind::StreamOpen,
                    to.clone(),
                    call_body(method, request),
                    trace,
                );
                if let Some(g) = grant {
                    l = l.with_grant(g);
                }
                if let Err(e) = self.send(l, Some(Waiting::Stream { id, to, trace })).await {
                    self.failed(id, code_of(&e), e.to_string());
                }
            }
            Outgoing::Close { id } => {
                let open = {
                    let mut pending = lock(&self.pending);
                    let m = pending.iter().find_map(|(m, w)| {
                        matches!(w, Waiting::Stream { id: s, .. } if *s == id).then_some(*m)
                    });
                    m.and_then(|m| match pending.remove(&m) {
                        Some(Waiting::Stream { to, .. }) => Some((m, to)),
                        _ => None,
                    })
                };
                if let Some((m, to)) = open {
                    let l = letter(&self.ctx, Kind::Cancel, to, Body::wire(Vec::new()), Some(m));
                    let _ = send_waiting(&self.ctx, l, None).await;
                }
            }
            Outgoing::Subscribe { service, event } => {
                let body = call_body("subscribe", event.as_bytes().to_vec());
                let why = match svc_addr(&self.ctx, service) {
                    Some(to) => {
                        let l = letter(&self.ctx, Kind::StreamOpen, to.clone(), body, None);
                        let w = Waiting::Events { service, event, to };
                        match self.send(l, Some(w)).await {
                            Ok(_) => return,
                            Err(e) => format!("{}: {e}", code_of(&e)),
                        }
                    }
                    None => self.no_route(service),
                };
                self.books.with(&self.name, |b| {
                    b.write(
                        h7_plugins_runtime::faults::Level::Warn,
                        &format!("could not subscribe to {service}.{event}: {why}"),
                    )
                });
            }
            Outgoing::Invoke {
                id,
                plugin,
                function,
                args,
                depth,
            } => {
                let body = call_body(
                    "invoke",
                    InvokeRequest {
                        function,
                        args,
                        depth,
                    }
                    .encode_to_vec(),
                );
                let (code, message) = match plugin_addr(&self.ctx, &plugin) {
                    Some(to) => {
                        let l = letter(&self.ctx, Kind::Call, to.clone(), body, None);
                        match self.send(l, Some(Waiting::Invoke { id, to })).await {
                            Ok(_) => return,
                            Err(e) => (code_of(&e), e.to_string()),
                        }
                    }
                    None => (UNAVAILABLE.as_str(), self.no_route(&plugin)),
                };
                let f = Failure {
                    code: code.to_string(),
                    message,
                    next: String::new(),
                };
                self.vm.post(move |vm| {
                    if let Some(vm) = vm {
                        let _ = vm.run(Entry::Event, |lua| exports::answered(lua, id, Err(f)));
                    }
                });
            }
            Outgoing::ThreadEvents { id, kinds, thread } => {
                // `thread/<id>` is a thread of this node.
                let node = self.ctx.addr().node_address();
                let thread = thread.map(|t| {
                    let local = t.strip_prefix("thread/").map(|at| node.child("thread", at));
                    match local {
                        Some(Ok(a)) => a.to_string(),
                        _ => t,
                    }
                });
                let added =
                    (self.events).add(id, kinds, thread.as_deref(), |tool| self.grants.holds(tool));
                if let Err((code, why)) = added {
                    self.events_closed(id, code, why);
                }
            }
            Outgoing::ThreadEventsOff { id } => self.events.remove(id),
            // Only Task 16's dependency check asks for exports.
            Outgoing::Exports { .. } => {}
            Outgoing::Timer { id, after } => {
                if let Some(clock) = crate::clock::of(self.ctx.addr()) {
                    clock.armed(after);
                }
                self.wake(Wake::Timer(id), after);
            }
            Outgoing::Emit { intent, target } => self.emit(*intent, target),
            Outgoing::Ask {
                id,
                intent,
                target,
                client,
            } => self.ask(id, *intent, target, client),
            Outgoing::Mount { id, mount } => self.ui_wake(UiChange::Mount { id, mount }),
            Outgoing::Accent { id, accent } => self.ui_wake(UiChange::Accent { id, accent }),
            Outgoing::Answer { id, result } => {
                let reply = result.map(|json| InvokeReply { result: json }.encode_to_vec());
                self.answer(id, reply).await;
            }
            Outgoing::Page { id, result } => {
                let reply = result.map(|page| {
                    AskPageReply {
                        choices: page.choices,
                        more: page.more,
                    }
                    .encode_to_vec()
                });
                self.answer(id, reply).await;
            }
            Outgoing::Completed { id, result } => {
                let reply = result.map(|choices| CompleteReply { choices }.encode_to_vec());
                self.answer(id, reply).await;
            }
        }
    }

    /// Replies to the incoming call the host numbered `id` (an exported
    /// call, a page or a completion), if it still waits.
    async fn answer(&self, id: CallId, reply: Result<Vec<u8>, outbox::AnswerError>) {
        let Some((from, cause)) = lock(&self.answers).remove(&id) else {
            return;
        };
        let reply = rt::reply(reply.map_err(|e| ServiceError::new(&e.code, e.message, e.next)));
        let l = letter(
            &self.ctx,
            Kind::Reply,
            from,
            Body::wire(reply.encode_to_vec()),
            Some(cause),
        );
        let _ = send_waiting(&self.ctx, l, None).await;
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
