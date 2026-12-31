//! The kernel behaviour behind every service address.
//!
//! `handle` never waits on a call. The kernel hands it one letter at a time,
//! so a `handle` that waited for a free slot would hold back the `Reply`
//! letters the running calls are waiting for (their own `ctx.call`s), and
//! every busy burst would end in call timeouts. Instead an accepted call is
//! queued (up to `HostConfig::backlog`), and a pump task starts queued calls
//! as `max_calls` slots free. A call beyond the backlog is answered
//! `h7/svc_busy`, which `KernelOutbound` retries until its deadline (spec
//! 10.1: waiting, not refusing).

use std::collections::{HashMap, VecDeque};
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::{FutureExt, StreamExt};
use h7_kernel::store::BoxFuture;
use h7_kernel::{
    ActorFault, AddrPattern, Address, AddressError, Behaviour, Body, Ctx, Factory, Grant, Kernel,
    Kind, Letter, MsgId, SendError,
};
use h7_services_api::{pb, registry, rt};
use h7_warden::{Taint, Warden};
use prost::Message;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, oneshot};
use tokio::task::AbortHandle;
use tokio::time::Instant;

use crate::ctx::{Answered, CallCtx, NoOutbound, Outbound};
use crate::error::{codes, internal};
use crate::hosted::{Hosted, admit_call, admit_subscribe};
use crate::subscribe::{self, Subscriptions};

const REPLY_PATIENCE: Duration = Duration::from_secs(60);

pub struct HostConfig {
    pub warden: Arc<Warden>,
    /// The service's own grant, for the calls it makes to other actors.
    pub grant: Grant,
    /// Calls running at once.
    pub max_calls: usize,
    /// Calls accepted and waiting for a free slot; beyond it a call is
    /// answered `h7/svc_busy` (retried by the caller, so it waits).
    pub backlog: usize,
    /// How long the service waits for another actor's answer, sending
    /// included (`h7/svc_call_timeout` after it).
    pub call_timeout: Duration,
    /// How long one of the service's own unary or one-way methods may run
    /// (`h7/svc_call_timeout` after it). Streams are not timed: a watch
    /// waits for changes, and the caller's `Cancel` ends it.
    pub method_timeout: Option<Duration>,
    pub clock: fn() -> u64,
    /// The node's event subscriptions (Plan 10 decision 10). `new` makes a
    /// fresh one; the server binary shares one across every service and the
    /// plugin host. `register` attaches the kernel's router to it.
    pub subs: Arc<Subscriptions>,
}

impl HostConfig {
    pub fn new(warden: Arc<Warden>, grant: Grant) -> HostConfig {
        HostConfig {
            warden,
            grant,
            max_calls: 64,
            backlog: 256,
            call_timeout: Duration::from_secs(30),
            method_timeout: Some(Duration::from_secs(300)),
            clock: now_ms,
            subs: Arc::default(),
        }
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub fn service_address(node: &Address, key: &str) -> Result<Address, AddressError> {
    node.child("svc", key)
}

/// Registers a service at `svc/<key>` under `node`, and gives `cfg.subs` the
/// kernel's router (the first router wins).
pub fn register(
    kernel: &Kernel,
    node: &Address,
    svc: Arc<dyn Hosted>,
    cfg: Arc<HostConfig>,
) -> Result<Address, AddressError> {
    let addr = service_address(node, svc.key())?;
    cfg.subs.attach(kernel.router());
    kernel.register(
        AddrPattern::exact(&addr),
        Arc::new(ServiceFactory::new(svc, cfg)),
    );
    Ok(addr)
}

pub struct ServiceFactory {
    svc: Arc<dyn Hosted>,
    cfg: Arc<HostConfig>,
}

impl ServiceFactory {
    pub fn new(svc: Arc<dyn Hosted>, cfg: Arc<HostConfig>) -> ServiceFactory {
        ServiceFactory { svc, cfg }
    }
}

impl Factory for ServiceFactory {
    fn make(&self, _addr: &Address) -> Box<dyn Behaviour> {
        Box::new(ServiceBehaviour::new(
            Arc::clone(&self.svc),
            Arc::clone(&self.cfg),
        ))
    }
}

type Waiters = Arc<Mutex<HashMap<MsgId, oneshot::Sender<Answered>>>>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An admitted call waiting for a slot.
struct Pending {
    cctx: CallCtx,
    method: String,
    args: Vec<u8>,
    letter: Letter,
    stream: bool,
}

/// What `handle`, the pump and the call tasks share. Lock order: `running`
/// before `queue`.
struct Shared {
    svc: Arc<dyn Hosted>,
    cfg: Arc<HostConfig>,
    queue: Mutex<VecDeque<Pending>>,
    wake: Notify,
    running: Mutex<HashMap<MsgId, AbortHandle>>,
    permits: Arc<Semaphore>,
}

struct ServiceBehaviour {
    shared: Arc<Shared>,
    out: Option<Arc<KernelOutbound>>,
    waiters: Waiters,
    pump: Option<AbortHandle>,
}

impl Drop for ServiceBehaviour {
    fn drop(&mut self) {
        if let Some(pump) = self.pump.take() {
            pump.abort();
        }
    }
}

impl ServiceBehaviour {
    fn new(svc: Arc<dyn Hosted>, cfg: Arc<HostConfig>) -> ServiceBehaviour {
        let permits = Arc::new(Semaphore::new(cfg.max_calls.max(1)));
        let shared = Arc::new(Shared {
            svc,
            cfg,
            queue: Mutex::new(VecDeque::new()),
            wake: Notify::new(),
            running: Mutex::new(HashMap::new()),
            permits,
        });
        ServiceBehaviour {
            shared,
            out: None,
            waiters: Waiters::default(),
            pump: None,
        }
    }

    /// Admits a call and queues it; never waits (see the module doc).
    fn accept(&self, ctx: &Ctx, mut letter: Letter) {
        let stream = letter.kind == Kind::StreamOpen;
        let key = self.shared.svc.key();
        let body = std::mem::replace(&mut letter.payload, Body::wire(bytes::Bytes::new()));
        let call = match decode_call(body) {
            Ok(call) => call,
            Err(e) => return answer_soon(ctx, letter, stream, e),
        };
        let method = match call.target {
            Some(pb::common::call::Target::Method(m)) => m,
            Some(pb::common::call::Target::Remote(remote)) => {
                return answer_soon(
                    ctx,
                    letter,
                    stream,
                    rt::ServiceError::unknown_remote(key, &remote),
                );
            }
            None => {
                return answer_soon(
                    ctx,
                    letter,
                    stream,
                    rt::ServiceError::bad_request("a call names no method"),
                );
            }
        };
        if stream && method == subscribe::SUBSCRIBE && registry::method(key, &method).is_none() {
            return self.subscribe(ctx, letter, &call.args);
        }
        let cctx = match self.admit(ctx, &letter, &method, stream) {
            Ok(cctx) => cctx,
            Err(e) => return answer_soon(ctx, letter, stream, e),
        };
        let backlog = self.shared.cfg.backlog.max(1);
        let mut queue = lock(&self.shared.queue);
        if queue.len() >= backlog {
            drop(queue);
            let e = rt::ServiceError::new(
                codes::BUSY,
                format!("{key} has {backlog} calls waiting"),
                "try again later; the service is busy",
            );
            return answer_soon(ctx, letter, stream, e);
        }
        queue.push_back(Pending {
            cctx,
            method,
            args: call.args,
            letter,
            stream,
        });
        drop(queue);
        self.shared.wake.notify_one();
    }

    fn admit(
        &self,
        ctx: &Ctx,
        letter: &Letter,
        method: &str,
        stream: bool,
    ) -> Result<CallCtx, rt::ServiceError> {
        let cfg = &self.shared.cfg;
        let now = (cfg.clock)();
        let (grant, runs_as) = admit_call(
            &cfg.warden,
            letter,
            self.shared.svc.key(),
            method,
            stream,
            now,
        )?;
        let web = self.shared.svc.web(method);
        let out: Arc<dyn Outbound> = match &self.out {
            Some(out) => Arc::clone(out) as Arc<dyn Outbound>,
            None => Arc::new(NoOutbound),
        };
        let cctx = CallCtx::new(
            letter.from.clone(),
            ctx.addr().clone(),
            grant,
            runs_as,
            letter.id,
            now,
            Arc::clone(&cfg.warden),
            out,
        )
        .with_trace(letter.trace());
        if web {
            cctx.mark(Taint::WEB);
        }
        Ok(cctx)
    }

    /// Keeps a subscription open (Plan 10 decision 10). Nothing is answered
    /// while it lasts: each event comes back as a `Kind::Event` caused by
    /// the open (`Subscriptions::publish`). A refusal closes it at once.
    fn subscribe(&self, ctx: &Ctx, letter: Letter, args: &[u8]) {
        let cfg = &self.shared.cfg;
        let key = self.shared.svc.key();
        match admit_subscribe(&cfg.warden, &letter, key, args, (cfg.clock)()) {
            Ok(event) => cfg
                .subs
                .add(ctx.addr(), &event, letter.from.clone(), letter.id),
            Err(e) => answer_soon(ctx, letter, true, e),
        }
    }

    fn answered(&self, letter: Letter) {
        let Some(cause) = letter.cause else { return };
        let Some(waiter) = lock(&self.waiters).remove(&cause) else {
            return;
        };
        let _ = waiter.send(decode_reply(letter.payload));
    }

    /// Ends a subscription or a running call, or drops a queued one (the
    /// caller gave up). The Warden closed the open on this `Cancel`, so
    /// nothing more is sent for it.
    fn cancel(&self, letter: &Letter) {
        let Some(cause) = letter.cause else { return };
        if self.shared.cfg.subs.remove_from(&letter.from, cause) {
            return;
        }
        let mut running = lock(&self.shared.running);
        if let Some(handle) = running.remove(&cause) {
            handle.abort();
            return;
        }
        lock(&self.shared.queue).retain(|p| p.letter.id != cause);
    }
}

impl Behaviour for ServiceBehaviour {
    fn start<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            ctx.set_grant(self.shared.cfg.grant.clone());
            self.out = Some(Arc::new(KernelOutbound {
                ctx: ctx.clone(),
                waiters: Arc::clone(&self.waiters),
                timeout: self.shared.cfg.call_timeout,
            }));
            if let Some(old) = self.pump.take() {
                old.abort();
            }
            self.pump =
                Some(tokio::spawn(pump(ctx.clone(), Arc::clone(&self.shared))).abort_handle());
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
                Kind::Call | Kind::StreamOpen => self.accept(ctx, letter),
                Kind::Reply => self.answered(letter),
                Kind::Cancel => self.cancel(&letter),
                other => {
                    tracing::debug!(service = self.shared.svc.key(), kind = ?other, "a service ignored a letter")
                }
            }
            Ok(())
        })
    }
}

/// Starts queued calls as slots free.
async fn pump(kctx: Ctx, shared: Arc<Shared>) {
    loop {
        let Ok(mut permit) = Arc::clone(&shared.permits).acquire_owned().await else {
            return;
        };
        loop {
            match start_next(&kctx, &shared, permit) {
                Ok(()) => break,
                Err(unused) => {
                    permit = unused;
                    shared.wake.notified().await;
                }
            }
        }
    }
}

/// Spawns the next queued call with `permit`; hands the permit back when
/// nothing is queued. Holding `running` while popping means a `Cancel`
/// finds the call either queued or running, never in between.
fn start_next(
    kctx: &Ctx,
    shared: &Arc<Shared>,
    permit: OwnedSemaphorePermit,
) -> Result<(), OwnedSemaphorePermit> {
    let mut running = lock(&shared.running);
    let popped = lock(&shared.queue).pop_front();
    let Some(next) = popped else {
        return Err(permit);
    };
    let id = next.letter.id;
    let (kctx, task_shared) = (kctx.clone(), Arc::clone(shared));
    let task = tokio::spawn(async move {
        let _permit = permit;
        run_guarded(&kctx, &task_shared, next).await;
        lock(&task_shared.running).remove(&id);
    });
    running.insert(id, task.abort_handle());
    Ok(())
}

/// Runs a call; a panic in the service's method is answered `h7/internal`
/// (a failed call is answered, never dropped).
async fn run_guarded(kctx: &Ctx, shared: &Shared, call: Pending) {
    let Pending {
        cctx,
        method,
        args,
        letter,
        stream,
    } = call;
    let svc = shared.svc.as_ref();
    let run = AssertUnwindSafe(run_call(
        kctx,
        svc,
        &cctx,
        &method,
        &args,
        &letter,
        stream,
        shared.cfg.method_timeout,
    ))
    .catch_unwind();
    if run.await.is_err() {
        tracing::error!(service = svc.key(), method = %method, "a service method panicked");
        answer_error(
            kctx,
            &letter,
            stream,
            internal(format!("{}.{method} panicked", svc.key())),
        )
        .await;
    }
}

/// Answers from `handle` without waiting there: `deliver` may wait on a
/// busy caller.
fn answer_soon(ctx: &Ctx, letter: Letter, stream: bool, e: rt::ServiceError) {
    let kctx = ctx.clone();
    tokio::spawn(async move { answer_error(&kctx, &letter, stream, e).await });
}

fn decode_call(body: Body) -> Result<pb::common::Call, rt::ServiceError> {
    match body.take::<pb::common::Call>() {
        Ok(call) => Ok(call),
        Err(body) => match body.as_wire() {
            Some(bytes) => {
                pb::common::Call::decode(bytes.as_ref()).map_err(rt::ServiceError::bad_request)
            }
            None => Err(rt::ServiceError::bad_request(
                "the payload is not an h7.svc.common.Call",
            )),
        },
    }
}

/// The answer and the taint its frame carries. A frame that does not decode
/// carries nothing we can read, so it counts as clean.
fn decode_reply(body: Body) -> Answered {
    let reply = match body.take::<pb::common::Reply>() {
        Ok(reply) => reply,
        Err(body) => match body.as_wire() {
            Some(bytes) => match pb::common::Reply::decode(bytes.as_ref()) {
                Ok(reply) => reply,
                Err(e) => return Answered::clean(Err(rt::ServiceError::bad_request(e))),
            },
            None => {
                return Answered::clean(Err(rt::ServiceError::bad_request(
                    "the answer is not an h7.svc.common.Reply",
                )));
            }
        },
    };
    let taint = Taint(reply.taint);
    let result = match reply.result {
        Some(pb::common::reply::Result::Ok(bytes)) => Ok(bytes),
        Some(pb::common::reply::Result::Error(e)) => Err(e.into()),
        None => Err(rt::ServiceError::bad_request("an empty answer")),
    };
    Answered { result, taint }
}

fn method_timed_out(svc: &dyn Hosted, method: &str, limit: Duration) -> rt::ServiceError {
    rt::ServiceError::new(
        codes::CALL_TIMEOUT,
        format!("{}.{method} did not answer within {limit:?}", svc.key()),
        "try again later; it may be busy",
    )
}

#[allow(clippy::too_many_arguments)]
async fn run_call(
    kctx: &Ctx,
    svc: &dyn Hosted,
    cctx: &CallCtx,
    method: &str,
    args: &[u8],
    letter: &Letter,
    stream: bool,
    limit: Option<Duration>,
) {
    match svc.dispatch(cctx, method, args) {
        Err(e) => answer_error(kctx, letter, stream, e).await,
        Ok(rt::Dispatched::Unary(answer)) => {
            let result = match limit {
                Some(limit) => tokio::time::timeout(limit, answer)
                    .await
                    .unwrap_or_else(|_| Err(method_timed_out(svc, method, limit))),
                None => answer.await,
            };
            let mut reply = rt::reply(result);
            // The caller (Plan 9's thread actor) stamps this on its tool_result entry.
            reply.taint = cctx.taint().bits();
            deliver(kctx, kctx.reply(letter, Body::wire(reply.encode_to_vec()))).await;
        }
        Ok(rt::Dispatched::Stream(mut items)) => {
            while let Some(item) = items.next().await {
                match item {
                    Ok(bytes) => {
                        let mut reply = rt::reply(Ok(bytes));
                        reply.taint = cctx.taint().bits();
                        let chunk = Body::wire(reply.encode_to_vec());
                        deliver(
                            kctx,
                            kctx.follow(letter.from.clone(), Kind::StreamChunk, letter.id, chunk),
                        )
                        .await;
                    }
                    Err(e) => return close(kctx, letter, Some(e), cctx.taint()).await,
                }
            }
            close(kctx, letter, None, cctx.taint()).await;
        }
        Ok(rt::Dispatched::OneWay(done)) => match limit {
            Some(limit) => {
                if tokio::time::timeout(limit, done).await.is_err() {
                    tracing::warn!(
                        service = svc.key(),
                        method,
                        "a one-way service call ran past its method timeout and was stopped"
                    );
                }
            }
            None => done.await,
        },
    }
}

async fn close(kctx: &Ctx, letter: &Letter, error: Option<rt::ServiceError>, taint: Taint) {
    let mut frame = rt::stream_close(error);
    frame.taint = taint.bits();
    let body = Body::wire(frame.encode_to_vec());
    deliver(
        kctx,
        kctx.follow(letter.from.clone(), Kind::StreamClose, letter.id, body),
    )
    .await;
}

async fn answer_error(kctx: &Ctx, letter: &Letter, stream: bool, e: rt::ServiceError) {
    if stream {
        close(kctx, letter, Some(e), Taint::NONE).await;
    } else {
        deliver(
            kctx,
            kctx.reply(letter, Body::wire(rt::reply(Err(e)).encode_to_vec())),
        )
        .await;
    }
}

/// Resends an answer the router handed back `Busy`, for up to 60 s.
async fn deliver(kctx: &Ctx, first: Result<MsgId, SendError>) {
    let deadline = Instant::now() + REPLY_PATIENCE;
    let mut result = first;
    loop {
        match result {
            Ok(_) => return,
            Err(SendError::Busy {
                retry_after,
                letter,
            }) if Instant::now() < deadline => {
                tokio::time::sleep(retry_after).await;
                result = kctx.send_letter(*letter);
            }
            Err(e) => {
                tracing::warn!(error = %e, "a service answer could not be delivered");
                return;
            }
        }
    }
}

struct KernelOutbound {
    ctx: Ctx,
    waiters: Waiters,
    /// One deadline for the whole call: sending, `h7/svc_busy` retries and
    /// waiting for the answer.
    timeout: Duration,
}

impl KernelOutbound {
    fn timed_out(&self, to: &Address) -> Answered {
        Answered::clean(Err(rt::ServiceError::new(
            codes::CALL_TIMEOUT,
            format!("{to} did not answer within {} s", self.timeout.as_secs()),
            "try again later; it may be busy",
        )))
    }

    async fn call_once(
        &self,
        to: &Address,
        method: &str,
        args: Vec<u8>,
        cause: Option<MsgId>,
        deadline: Instant,
    ) -> Answered {
        let call = pb::common::Call {
            target: Some(pb::common::call::Target::Method(method.to_owned())),
            args,
        };
        let mut letter = self
            .ctx
            .letter(to.clone(), Kind::Call, Body::wire(call.encode_to_vec()));
        if let Some(cause) = cause {
            letter = letter.caused_by(cause);
        }
        let id = letter.id;
        let (tx, rx) = oneshot::channel();
        lock(&self.waiters).insert(id, tx);
        match send_waiting(&self.ctx, letter, deadline).await {
            Ok(()) => {}
            Err(SendError::Busy { .. }) => {
                lock(&self.waiters).remove(&id);
                return self.timed_out(to);
            }
            Err(e) => {
                lock(&self.waiters).remove(&id);
                return Answered::clean(Err(rt::ServiceError::new(
                    codes::CALL_FAILED,
                    format!("could not call {to}: {e}"),
                    "try again; if it keeps failing, see /log",
                )));
            }
        }
        match tokio::time::timeout_at(deadline, rx).await {
            Ok(Ok(answered)) => answered,
            Ok(Err(_)) => Answered::clean(Err(rt::ServiceError::new(
                codes::CALL_FAILED,
                format!("{to} did not answer before the service restarted"),
                "try again",
            ))),
            Err(_) => {
                lock(&self.waiters).remove(&id);
                self.timed_out(to)
            }
        }
    }
}

impl Outbound for KernelOutbound {
    fn call<'a>(
        &'a self,
        to: Address,
        method: &'a str,
        args: Vec<u8>,
        cause: Option<MsgId>,
    ) -> rt::BoxFuture<'a, Answered> {
        Box::pin(async move {
            let deadline = Instant::now() + self.timeout;
            let mut pause = Duration::from_millis(20);
            loop {
                let answered = self
                    .call_once(&to, method, args.clone(), cause, deadline)
                    .await;
                match &answered.result {
                    Err(e) if e.code == codes::BUSY => {
                        if Instant::now() + pause >= deadline {
                            return self.timed_out(&to);
                        }
                        tokio::time::sleep(pause).await;
                        pause = (pause * 2).min(Duration::from_secs(1));
                    }
                    _ => return answered,
                }
            }
        })
    }
}

async fn send_waiting(ctx: &Ctx, letter: Letter, deadline: Instant) -> Result<(), SendError> {
    let mut result = ctx.send_letter(letter).map(|_| ());
    loop {
        match result {
            Ok(()) => return Ok(()),
            Err(SendError::Busy {
                retry_after,
                letter,
            }) if Instant::now() + retry_after < deadline => {
                tokio::time::sleep(retry_after).await;
                result = ctx.send_letter(*letter).map(|_| ());
            }
            Err(e) => return Err(e),
        }
    }
}
