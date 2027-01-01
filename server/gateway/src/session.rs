//! One session actor per client connection (spec 7.1, 9.3). A slow client
//! only slows itself: output is built only when its queue is empty.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use h7_identity::VerifiedGrant;
use h7_kernel::{AddrPattern, Address, Envelope, Kind, MsgId};
use h7_services_api::problem::Caller;
use h7_services_api::rt::{self, Coalesce, Dispatched, RemoteInfo, RemoteKind};
use h7_statetree::Value;
use h7_statetree::image::Mark;
use h7_statetree::summary::{Summary, summarize};
use h7_statetree::traits::TreeRead;
use h7_warden::{Admitted, Checked};
use prost::Message;
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinError, JoinSet};
use tokio::time::Instant;

use crate::GatewayError;
use crate::codec::{self, Inbound, Open, pb::diagnostics as d, pb::gateway as g, pb::intents as i};
use crate::deliver::{Declined, Reported};
use crate::gateway::{OpenStream, Shared};
use crate::logsub::{LogSub, check_marks};
use crate::prompt::{Answer, BadAnswer, check_answer};
use crate::queue::{Flush, SendQueue};
use crate::rate::{Limiters, TokioClock};
use crate::remotes::{RemoteCtx, from_client, rate_of, remote_id, to_client};
use crate::treesub::TreeSub;

pub(crate) enum SessionMsg {
    FromClient(Box<Checked<Bytes>>),
    ToClient(Box<Envelope>),
    Fire {
        info: &'static RemoteInfo,
        body: Vec<u8>,
    },
    /// An intent for this window (`gateway.deliver`).
    Intent(Box<i::Intent>),
    #[cfg(feature = "testing")]
    Crash,
}

struct SummarySub {
    pattern: AddrPattern,
    every: Duration,
    due: Instant,
    last: Option<Summary>,
}

/// A remote event waiting for its rate.
struct Held {
    info: &'static RemoteInfo,
    args: Bytes,
    /// Server to client (`Gateway::fire`), else client to server.
    outbound: bool,
    due: Instant,
}

/// A finished call: the request it answers, who made it (error codes spec
/// 6.4) and its result.
type CallResult = (
    Option<MsgId>,
    Caller<'static>,
    Result<Vec<u8>, rt::ServiceError>,
);

/// The key of a coalesced remote: service, remote, outbound.
type LatestKey = (&'static str, &'static str, bool);

struct LogEntrySub {
    sub: LogSub,
    /// Forwards this thread's `log_signal` into `log_wake` (review I12).
    watcher: AbortHandle,
}

impl Drop for LogEntrySub {
    fn drop(&mut self) {
        self.watcher.abort();
    }
}

pub(crate) struct Session {
    shared: Arc<Shared>,
    client: Address,
    rx: mpsc::Receiver<SessionMsg>,
    queue: SendQueue,
    attach: Option<(MsgId, Arc<VerifiedGrant>)>,
    trees: HashMap<MsgId, TreeSub>,
    summaries: HashMap<MsgId, SummarySub>,
    logs: HashMap<MsgId, LogEntrySub>,
    limiters: Limiters<TokioClock>,
    held: VecDeque<Held>,
    latest: HashMap<LatestKey, Held>,
    calls: JoinSet<CallResult>,
    tree_dirty: bool,
    logs_dirty: HashSet<MsgId>,
    log_wake_tx: mpsc::Sender<MsgId>,
    log_wake: mpsc::Receiver<MsgId>,
    /// The latest intents written to this window, id and sender, so a
    /// decline reaches the sender. Bounded by `SENT_CAP`.
    sent: VecDeque<(String, String)>,
    /// Intents this window declined.
    declines: u64,
}

const FAR: Duration = Duration::from_secs(3600);

/// Intents a session remembers for declines. A window declines at once,
/// so only the latest matter.
const SENT_CAP: usize = 256;

impl Session {
    pub(crate) fn new(
        shared: Arc<Shared>,
        client: Address,
        rx: mpsc::Receiver<SessionMsg>,
    ) -> Session {
        let queue = SendQueue::new(shared.config.control_queue, shared.config.link_retry_min);
        let (log_wake_tx, log_wake) = mpsc::channel(shared.config.max_subs.max(1));
        Session {
            shared,
            client,
            rx,
            queue,
            attach: None,
            trees: HashMap::new(),
            summaries: HashMap::new(),
            logs: HashMap::new(),
            limiters: Limiters::with_clock(TokioClock::new()),
            held: VecDeque::new(),
            latest: HashMap::new(),
            calls: JoinSet::new(),
            tree_dirty: false,
            logs_dirty: HashSet::new(),
            log_wake_tx,
            log_wake,
            sent: VecDeque::new(),
            declines: 0,
        }
    }

    fn now_ms(&self) -> u64 {
        (self.shared.clock)()
    }

    pub(crate) async fn run(mut self) {
        let mut tree_rx = self.shared.replicator.subscribe();
        loop {
            if !self.flush() {
                return;
            }
            if self.queue.is_empty() {
                self.pump().await;
                if !self.flush() {
                    return;
                }
            }
            let wake = self.next_wake();
            // Stop reading the mailbox while the link is stalled or too many
            // reliable remote events wait for their rate (review I11).
            let room = self.queue.has_room() && self.held.len() < self.shared.config.held_cap;
            tokio::select! {
                biased;
                msg = self.rx.recv(), if room => match msg {
                    Some(m) => self.handle(m).await,
                    None => return,
                },
                Some(done) = self.calls.join_next(), if !self.calls.is_empty() => self.call_done(done),
                r = tree_rx.changed() => {
                    if r.is_err() {
                        return;
                    }
                    self.tree_dirty = true;
                }
                Some(id) = self.log_wake.recv() => {
                    self.logs_dirty.insert(id);
                }
                () = tokio::time::sleep_until(wake) => {}
            }
        }
    }

    /// False when the client is gone. The queue keeps time on tokio's
    /// clock, the same one `next_wake` sleeps on.
    fn flush(&mut self) -> bool {
        let clients = self.shared.clients.clone();
        let now = Instant::now().into_std();
        !matches!(self.queue.flush(now, &mut |e| clients.send(e)), Flush::Down)
    }

    fn next_wake(&self) -> Instant {
        let now = Instant::now();
        if !self.queue.is_empty() {
            return self
                .queue
                .stalled_until()
                .map_or(now + FAR, Instant::from_std);
        }
        if self.tree_dirty || !self.logs_dirty.is_empty() {
            return now;
        }
        let mut t = now + FAR;
        for s in self.summaries.values() {
            t = t.min(s.due);
        }
        if let Some(h) = self.held.front() {
            t = t.min(h.due);
        }
        for h in self.latest.values() {
            t = t.min(h.due);
        }
        t
    }

    /// Queues an envelope to the client once the Warden admits it.
    fn send_checked(&mut self, kind: Kind, cause: MsgId, payload: Bytes) -> bool {
        let env = Envelope::new(
            kind,
            self.shared.config.address.clone(),
            self.client.clone(),
            payload,
        )
        .caused_by(cause);
        match self.shared.outbound.check(env, self.now_ms()) {
            Ok(c) => {
                self.queue.push(c.into_parts().0);
                true
            }
            Err(e) => {
                tracing::debug!(client = %self.client, error = %e, "the warden refused a send to a client");
                false
            }
        }
    }

    /// One stream item: a `stream_chunk` carrying `common.Reply { ok }`.
    fn push_event(&mut self, cause: MsgId, ev: g::ServerEvent) {
        if !self.send_checked(Kind::StreamChunk, cause, codec::encode(&codec::item(ev))) {
            self.close_local(cause);
        }
    }

    fn close_stream(&mut self, cause: MsgId, err: &GatewayError) {
        let _ = self.send_checked(
            Kind::StreamClose,
            cause,
            codec::encode(&codec::close(Some(err))),
        );
    }

    fn attach_failure(&mut self, err: &GatewayError) {
        if let Some((id, _)) = &self.attach {
            let id = *id;
            self.push_event(
                id,
                g::ServerEvent {
                    failure: Some(codec::failure(err)),
                    ..Default::default()
                },
            );
        }
    }

    fn reply(&mut self, cause: MsgId, result: Result<Vec<u8>, GatewayError>) {
        let body = codec::reply(result.as_ref().cloned());
        let _ = self.send_checked(Kind::Reply, cause, codec::encode(&body));
    }

    fn reply_service(
        &mut self,
        cause: MsgId,
        caller: Caller<'_>,
        result: Result<Vec<u8>, rt::ServiceError>,
    ) {
        let _ = self.send_checked(
            Kind::Reply,
            cause,
            codec::encode(&codec::service_reply_for(result, caller)),
        );
    }

    /// Names a stream it opened for `h7 debug`, until it closes.
    fn book(&self, id: MsgId, kind: &'static str, target: String, client_version: Option<String>) {
        let stream = OpenStream {
            kind,
            target,
            client_version,
        };
        self.shared.streams.open(&self.client, id, stream);
    }

    /// Forgets a subscription (the client cancelled it, or its sends are
    /// refused). Ending the attach stream removes the client's presence.
    fn close_local(&mut self, id: MsgId) {
        self.shared.streams.close(&self.client, id);
        self.trees.remove(&id);
        self.summaries.remove(&id);
        self.logs.remove(&id);
        self.logs_dirty.remove(&id);
        if self.attach.as_ref().is_some_and(|(a, _)| *a == id) {
            self.attach = None;
            let _ = self.shared.replicator.remove_ephemeral(&self.client);
        }
    }

    /// Builds output while the queue is empty: tree batches under a short
    /// read guard, one log page per dirty log, due summaries, held remotes.
    async fn pump(&mut self) {
        let budget = self.shared.config.control_queue.max(1);
        let page = self.shared.config.page;
        if self.tree_dirty {
            self.tree_dirty = false;
            let mut out = Vec::new();
            {
                let tree = self.shared.replicator.read();
                for (id, sub) in &mut self.trees {
                    while out.len() < budget {
                        match sub.next_batch(&tree, page) {
                            Some(b) => {
                                let live = b.live;
                                out.push((*id, b));
                                if live {
                                    break;
                                }
                            }
                            None => break,
                        }
                    }
                }
            }
            if out.len() >= budget || out.iter().any(|(_, b)| !b.live) {
                self.tree_dirty = true;
            }
            for (id, b) in out {
                let batch = codec::batch_to_pb(&b, &self.shared.types);
                self.push_event(
                    id,
                    g::ServerEvent {
                        tree: Some(batch),
                        ..Default::default()
                    },
                );
            }
        }
        if !self.logs_dirty.is_empty() {
            let ids: Vec<MsgId> = self.logs_dirty.drain().collect();
            for id in ids {
                if !self.queue.has_room() {
                    self.logs_dirty.insert(id);
                    continue;
                }
                let Some(entry) = self.logs.get_mut(&id) else {
                    continue;
                };
                match entry.sub.next().await {
                    Ok(Some(p)) => {
                        if !p.live {
                            self.logs_dirty.insert(id);
                        }
                        self.push_event(
                            id,
                            g::ServerEvent {
                                log: Some(codec::log_to_pb(&p)),
                                ..Default::default()
                            },
                        );
                    }
                    Ok(None) => {}
                    Err(e) => {
                        self.close_local(id);
                        self.close_stream(id, &e);
                    }
                }
            }
        }
        let now = Instant::now();
        let due: Vec<MsgId> = self
            .summaries
            .iter()
            .filter(|(_, s)| s.due <= now)
            .map(|(id, _)| *id)
            .collect();
        if !due.is_empty() {
            let mut fresh = Vec::new();
            {
                let tree = self.shared.replicator.read();
                for id in &due {
                    if let Some(s) = self.summaries.get(id) {
                        fresh.push((*id, summarize(&tree, &s.pattern)));
                    }
                }
            }
            for (id, sum) in fresh {
                let Some(s) = self.summaries.get_mut(&id) else {
                    continue;
                };
                s.due = now + s.every;
                if s.last.as_ref() != Some(&sum) {
                    s.last = Some(sum.clone());
                    self.push_event(
                        id,
                        g::ServerEvent {
                            summary: Some(codec::summary_to_pb(&sum)),
                            ..Default::default()
                        },
                    );
                }
            }
        }
        self.retry_held(now);
    }

    fn retry_held(&mut self, now: Instant) {
        while let Some(h) = self.held.front() {
            if h.due > now {
                break;
            }
            let (service, remote, rate) = (h.info.service, h.info.remote, rate_of(h.info));
            match self.limiters.check(service, remote, rate) {
                Ok(()) => {
                    if let Some(h) = self.held.pop_front() {
                        self.dispatch(h.info, h.args, h.outbound);
                    }
                }
                Err(wait) => {
                    if let Some(h) = self.held.front_mut() {
                        h.due = now + wait;
                    }
                    break;
                }
            }
        }
        let due: Vec<LatestKey> = self
            .latest
            .iter()
            .filter(|(_, h)| h.due <= now)
            .map(|(k, _)| *k)
            .collect();
        for key in due {
            let Some(h) = self.latest.remove(&key) else {
                continue;
            };
            match self
                .limiters
                .check(h.info.service, h.info.remote, rate_of(h.info))
            {
                Ok(()) => self.dispatch(h.info, h.args, h.outbound),
                Err(wait) => {
                    self.latest.insert(
                        key,
                        Held {
                            due: now + wait,
                            ..h
                        },
                    );
                }
            }
        }
    }

    /// Over the rate: an unreliable remote with `coalesce = "latest"` waits
    /// as the latest value, other unreliables drop, events wait in order.
    fn over_rate(
        &mut self,
        info: &'static RemoteInfo,
        args: Bytes,
        wait: Duration,
        outbound: bool,
    ) {
        let due = Instant::now() + wait;
        let held = Held {
            info,
            args,
            outbound,
            due,
        };
        match (info.kind, info.coalesce) {
            (RemoteKind::Unreliable, Some(Coalesce::Latest)) => {
                self.latest
                    .insert((info.service, info.remote, outbound), held);
            }
            (RemoteKind::Unreliable, _) => {}
            // `run` stops reading the mailbox once `held_cap` events wait.
            _ => self.held.push_back(held),
        }
    }

    /// Runs a remote on its service's task; a function's result answers
    /// `reply_to`.
    fn spawn_remote(
        &mut self,
        info: &'static RemoteInfo,
        args: Bytes,
        reply_to: Option<MsgId>,
        grant: Option<Arc<VerifiedGrant>>,
    ) -> Result<(), GatewayError> {
        let svc = self
            .shared
            .services
            .get(info.service)
            .ok_or_else(|| GatewayError::NoHandler(remote_id(info)))?;
        let grant = grant
            .or_else(|| self.attach.as_ref().map(|(_, held)| held.clone()))
            .ok_or(GatewayError::NotAttached)?;
        let ctx = RemoteCtx {
            client: self.client.clone(),
            grant,
            cause: reply_to,
        };
        let caller = codec::caller_of(info.service, info.remote);
        self.calls.spawn(async move {
            let result = match svc.dispatch(&ctx, info.remote, &args) {
                Ok(Dispatched::Unary(f)) => f.await,
                Ok(Dispatched::OneWay(f)) => {
                    f.await;
                    Ok(Vec::new())
                }
                Ok(Dispatched::Stream(_)) => {
                    Err(rt::ServiceError::bad_request("a remote never streams"))
                }
                Err(e) => Err(e),
            };
            (reply_to, caller, result)
        });
        Ok(())
    }

    fn dispatch(&mut self, info: &'static RemoteInfo, args: Bytes, outbound: bool) {
        if outbound {
            if let Some((id, _)) = &self.attach {
                let id = *id;
                let ev = codec::remote_event(info, args.to_vec());
                let _ = self.send_checked(Kind::Event, id, codec::encode(&ev));
            }
            return;
        }
        if info.service == "gateway" && info.remote == "presence" {
            self.presence(&args);
            return;
        }
        if info.service == "intents" {
            self.intent_remote(info, &args);
            return;
        }
        if info.service == "diagnostics" && info.remote == "report" {
            self.report(&args);
            return;
        }
        if let Err(e) = self.spawn_remote(info, args, None, None) {
            self.attach_failure(&e);
        }
    }

    /// `gateway.presence` writes the client's Presence node.
    fn presence(&mut self, args: &Bytes) {
        let Ok(p) = g::PresenceRemote::decode(args.clone()) else {
            self.attach_failure(&GatewayError::BadRequest("presence".into()));
            return;
        };
        let rep = &self.shared.replicator;
        let focus = p
            .focus
            .and_then(|f| f.parse::<Address>().ok())
            .map_or(Value::Null, Value::Addr);
        let _ = rep.set_ephemeral(&self.client, "focus", focus);
        let _ = rep.set_ephemeral(&self.client, "typing", Value::Bool(p.typing));
        if let Some(name) = p.name {
            let _ = rep.set_ephemeral(&self.client, "name", Value::Str(name));
        }
        let _ = rep.set_ephemeral(&self.client, "seen_ms", Value::Time(self.now_ms()));
    }

    /// Writes an intent into the attach stream. With no attach stream the
    /// window is gone and the intent goes nowhere.
    fn intent(&mut self, intent: i::Intent) {
        let Some((id, _)) = &self.attach else {
            tracing::debug!(client = %self.client, intent = %intent.id, "an intent for a window that is not attached");
            return;
        };
        let id = *id;
        if self.sent.len() >= SENT_CAP {
            self.sent.pop_front();
        }
        self.sent
            .push_back((intent.id.clone(), intent.from.clone()));
        self.push_event(
            id,
            g::ServerEvent {
                intent: Some(intent),
                ..Default::default()
            },
        );
    }

    /// `intents.decline` and `intents.closed`: the window tells the sender.
    fn intent_remote(&mut self, info: &'static RemoteInfo, args: &Bytes) {
        let listener = self.shared.delivery.listener();
        match info.remote {
            "decline" => {
                let Ok(d) = i::DeclineRemote::decode(args.clone()) else {
                    return self.attach_failure(&GatewayError::BadRequest("decline".into()));
                };
                self.declines += 1;
                self.shared.count_decline();
                let from = self
                    .sent
                    .iter()
                    .rev()
                    .find(|(id, _)| *id == d.intent)
                    .map(|(_, from)| from.clone());
                tracing::debug!(client = %self.client, intent = %d.intent, detail = %d.detail, "a window declined an intent");
                if let Some(l) = listener {
                    l.declined(Declined {
                        client: self.client.clone(),
                        reason: d.reason(),
                        intent: d.intent,
                        from,
                        detail: d.detail,
                        count: self.declines,
                    });
                }
            }
            "closed" => {
                let Some(view) = i::ClosedRemote::decode(args.clone())
                    .ok()
                    .and_then(|c| c.view)
                else {
                    return self.attach_failure(&GatewayError::BadRequest("closed".into()));
                };
                if let Some(l) = listener {
                    l.closed(&self.client, view);
                }
            }
            _ => self.attach_failure(&GatewayError::NoHandler(remote_id(info))),
        }
    }

    /// `diagnostics.report`: what this window could not read. A report
    /// about a plugin's output goes to that plugin's log; any other to
    /// server.log.
    fn report(&mut self, args: &Bytes) {
        let Ok(r) = d::ReportRemote::decode(args.clone()) else {
            return self.attach_failure(&GatewayError::BadRequest("report".into()));
        };
        match r.plugin.filter(|p| !p.is_empty()) {
            Some(plugin) => {
                if let Some(l) = self.shared.delivery.listener() {
                    l.reported(Reported {
                        client: self.client.clone(),
                        plugin,
                        kind: r.kind,
                        detail: r.detail,
                        address: r.address,
                    });
                }
            }
            None => {
                tracing::warn!(client = %self.client, kind = %r.kind, detail = %r.detail, address = ?r.address, "a window could not read what the server sent");
            }
        }
    }

    async fn handle(&mut self, msg: SessionMsg) {
        match msg {
            SessionMsg::ToClient(env) => self.queue.push(*env),
            SessionMsg::Intent(intent) => self.intent(*intent),
            SessionMsg::Fire { info, body } => self.fire(info, Bytes::from(body)),
            #[cfg(feature = "testing")]
            SessionMsg::Crash => panic!("a session crashed on purpose (test)"),
            SessionMsg::FromClient(c) => {
                let (env, admitted) = (*c).into_parts();
                match env.kind {
                    Kind::StreamOpen => self.open(env, admitted).await,
                    Kind::StreamChunk => self.chunk(&env),
                    Kind::Call => self.call(&env, admitted),
                    Kind::Cancel => {
                        if let Some(id) = env.cause {
                            self.close_local(id);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn fire(&mut self, info: &'static RemoteInfo, args: Bytes) {
        if !to_client(info) {
            return;
        }
        match self
            .limiters
            .check(info.service, info.remote, rate_of(info))
        {
            Ok(()) => self.dispatch(info, args, true),
            Err(wait) => self.over_rate(info, args, wait, true),
        }
    }

    async fn open(&mut self, env: Envelope, admitted: Option<Admitted>) {
        let id = env.id;
        let shared = self.shared.clone();
        let cfg = &shared.config;
        let open = match codec::decode_open(&env.payload, &self.client, cfg) {
            Ok(o) => o,
            Err(e) => return self.close_stream(id, &e),
        };
        let subs = self.trees.len() + self.summaries.len() + self.logs.len();
        match open {
            Open::Attach(a) => {
                if self.attach.is_some() {
                    return self.close_stream(id, &GatewayError::AlreadyAttached);
                }
                let Some(adm) = admitted else {
                    return self.close_stream(id, &GatewayError::NotGranted("attach".into()));
                };
                let now = self.now_ms();
                let (grant, grant_expires_ms) =
                    match shared.grants.token_with_expiry(&self.client, now) {
                        Ok((t, exp)) => (t.to_vec(), exp),
                        Err(e) => return self.close_stream(id, &e),
                    };
                self.attach = Some((id, adm.grant.clone()));
                let version = Some(a.client_version.clone()).filter(|v| !v.is_empty());
                self.book(id, "attach", a.name.clone(), version);
                let rep = &shared.replicator;
                let _ = rep.set_ephemeral(&self.client, "name", Value::Str(a.name));
                let _ = rep.set_ephemeral(&self.client, "seen_ms", Value::Time(now));
                let info = g::AttachInfo {
                    client: self.client.to_string(),
                    grant,
                    grant_expires_ms,
                    rules: rep.rules(),
                    mailbox: u32::try_from(cfg.mailbox).unwrap_or(u32::MAX),
                    server_version: env!("CARGO_PKG_VERSION").into(),
                    limits: crate::remotes::limits(),
                    features: cfg.features.clone(),
                    server_commit: cfg.server_commit.clone(),
                    server_channel: cfg.server_channel.clone(),
                };
                self.push_event(
                    id,
                    g::ServerEvent {
                        attach: Some(info),
                        ..Default::default()
                    },
                );
            }
            _ if subs >= cfg.max_subs => {
                self.close_stream(id, &GatewayError::TooManySubs(cfg.max_subs));
            }
            Open::Tree(t) => {
                self.book(id, "tree", t.pattern.to_string(), None);
                let ok = check_marks(&*shared.source, &t.marks).await;
                let rules = shared.replicator.rules();
                let valid = |th: &Address, m: &Mark| ok.contains(&(th.clone(), *m));
                let sub = {
                    let tree = shared.replicator.read();
                    TreeSub::open(&tree, rules, t, &valid)
                };
                self.trees.insert(id, sub);
                self.tree_dirty = true;
            }
            Open::Summary { pattern, every } => {
                self.book(id, "summary", pattern.to_string(), None);
                self.summaries.insert(
                    id,
                    SummarySub {
                        pattern,
                        every,
                        due: Instant::now(),
                        last: None,
                    },
                );
            }
            Open::Log { thread, from } => {
                self.book(id, "log", thread.to_string(), None);
                let mut signal = shared.replicator.log_signal(&thread);
                let wake = self.log_wake_tx.clone();
                let watcher = tokio::spawn(async move {
                    while signal.changed().await.is_ok() {
                        // Full means a wake is already queued: dropping this one is fine.
                        let _ = wake.try_send(id);
                    }
                })
                .abort_handle();
                let sub = LogSub::new(
                    thread,
                    from,
                    shared.filter.clone(),
                    shared.source.clone(),
                    cfg.log_page,
                );
                self.logs.insert(id, LogEntrySub { sub, watcher });
                self.logs_dirty.insert(id);
            }
        }
    }

    /// A client's remote event on the attach stream.
    fn chunk(&mut self, env: &Envelope) {
        let Some((attach_id, grant)) = self.attach.clone() else {
            return;
        };
        if env.cause != Some(attach_id) {
            return;
        }
        let (info, args) = match codec::decode_remote_event(&env.payload) {
            Ok(x) => x,
            Err(e) => return self.attach_failure(&e),
        };
        if info.kind == RemoteKind::Function || !from_client(info) {
            return self.attach_failure(&GatewayError::WrongDirection(remote_id(info)));
        }
        // The only grant check for a chunk: the Warden does not classify them.
        if !grant.effective.tools.allows(info.requires.tool) {
            return self.attach_failure(&GatewayError::NotGranted(info.requires.tool.into()));
        }
        match self
            .limiters
            .check(info.service, info.remote, rate_of(info))
        {
            Ok(()) => self.dispatch(info, args, false),
            Err(wait) => self.over_rate(info, args, wait, false),
        }
    }

    /// A client's call to the gateway: a remote function, or `grant`.
    fn call(&mut self, env: &Envelope, admitted: Option<Admitted>) {
        let id = env.id;
        let (info, args) = match codec::decode_call(&env.payload) {
            Ok(Inbound::Remote { info, args }) => (info, args),
            Ok(Inbound::Method { method, .. }) if method == "grant" => return self.renew_grant(id),
            Ok(Inbound::Method { method, .. }) => {
                return self.reply(
                    id,
                    Err(GatewayError::BadRequest(format!(
                        "the gateway has no call {method}"
                    ))),
                );
            }
            Err(e) => return self.reply(id, Err(e)),
        };
        if info.kind != RemoteKind::Function {
            return self.reply(id, Err(GatewayError::WrongDirection(remote_id(info))));
        }
        // Defence in depth: the Warden already checked this tool (decision 10).
        let Some(grant) = admitted
            .map(|a| a.grant)
            .filter(|gr| gr.effective.tools.allows(info.requires.tool))
        else {
            return self.reply(id, Err(GatewayError::NotGranted(info.requires.tool.into())));
        };
        if let Err(wait) = self
            .limiters
            .check(info.service, info.remote, rate_of(info))
        {
            return self.reply(id, Err(GatewayError::Busy { retry_after: wait }));
        }
        if info.service == "gateway" && info.remote == "answer_prompt" {
            let r = self.answer_prompt(&args);
            return self.reply(id, r);
        }
        if let Err(e) = self.spawn_remote(info, args, Some(id), Some(grant)) {
            self.reply(id, Err(e));
        }
    }

    /// A fresh client grant before the old one expires (review I17e).
    fn renew_grant(&mut self, id: MsgId) {
        let now = self.now_ms();
        let r = self
            .shared
            .grants
            .renew(&self.client, now)
            .map(|(grant, expires_ms)| {
                g::GrantReply {
                    grant: grant.to_vec(),
                    expires_ms,
                }
                .encode_to_vec()
            });
        self.reply(id, r);
    }

    fn answer_prompt(&mut self, args: &Bytes) -> Result<Vec<u8>, GatewayError> {
        let a = g::AnswerPromptRemote::decode(args.clone())
            .map_err(|e| GatewayError::BadRequest(e.to_string()))?;
        let prompt: Address = a
            .prompt
            .parse()
            .map_err(|_| GatewayError::PromptUnknown(a.prompt.clone()))?;
        // The tree before the desk's book, the order the desk's scan takes.
        let tree = self.shared.replicator.read();
        let r = self
            .shared
            .desk
            .answer(&prompt, &self.client, a.answer, self.now_ms(), |answer| {
                check_prompt_answer(&*tree, &prompt, answer)
            });
        drop(tree);
        match r.map_err(|e| GatewayError::BadRequest(e.to_string()))? {
            Answer::Won { .. } => Ok(g::AnswerPromptRemoteReply { won: true }.encode_to_vec()),
            Answer::AlreadyAnswered => Err(GatewayError::PromptAnswered),
            Answer::Expired => Err(GatewayError::PromptExpired),
            Answer::Unknown => Err(GatewayError::PromptUnknown(prompt.to_string())),
        }
    }

    fn call_done(&mut self, done: Result<CallResult, JoinError>) {
        match done {
            Ok((Some(id), caller, result)) => self.reply_service(id, caller, result),
            Ok((None, caller, Err(e))) => {
                if let Some((id, _)) = &self.attach {
                    let id = *id;
                    let f = codec::failure_for(e, caller);
                    self.push_event(
                        id,
                        g::ServerEvent {
                            failure: Some(f),
                            ..Default::default()
                        },
                    );
                }
            }
            Ok((None, _, Ok(_))) => {}
            Err(e) => self.shared.note_failure(format!(
                "{}: a remote of {} failed: {e}",
                h7_errors::codes::GATEWAY_SESSION_FAILED,
                self.client
            )),
        }
    }
}

/// A session that ends (its client left, or it failed) forgets the
/// streams it named for `h7 debug`.
impl Drop for Session {
    fn drop(&mut self) {
        let ids = self
            .trees
            .keys()
            .chain(self.summaries.keys())
            .chain(self.logs.keys());
        for id in ids.chain(self.attach.as_ref().map(|(id, _)| id)) {
            self.shared.streams.close(&self.client, *id);
        }
    }
}

/// Checks an answer against the Prompt node's `form`, `choices` and
/// `pattern` ([`check_answer`]). A paged ask's ids are not in the node.
fn check_prompt_answer(
    tree: &impl TreeRead,
    prompt: &Address,
    answer: &str,
) -> Result<(), BadAnswer> {
    let form = tree.get(prompt, "form").and_then(Value::as_i64);
    let pattern = tree.get(prompt, "pattern").and_then(Value::as_str);
    let choices: Vec<&str> = match tree.get(prompt, "choices") {
        Some(Value::List(ids)) => ids.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let paged = tree.get(prompt, "source").and_then(Value::as_str).is_some();
    check_answer(form, (!paged).then_some(&choices[..]), pattern, answer)
}
