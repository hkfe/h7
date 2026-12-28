#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use futures::stream;
use h7_identity::Level;
use h7_kernel::gate::Gate;
use h7_kernel::store::BoxFuture;
use h7_kernel::{
    ActorFault, AddrPattern, Address, Behaviour, Body, Ctx, Envelope, Grant, Kernel, KernelConfig,
    Kind, Letter,
};
use h7_services_api::{pb, rt};
use h7_services_host::testing::{FakeOutbound, TestEnv};
use h7_services_host::{CallCtx, HostConfig, Hosted, register};
use h7_warden::Taint;
use prost::Message;
use tokio::sync::{Semaphore, mpsc};

struct AllowAll;
impl Gate<Body> for AllowAll {
    fn admit(
        &self,
        env: Envelope<Body>,
        _: Option<(u64, [u8; 32])>,
    ) -> Result<Envelope<Body>, (&'static str, String)> {
        Ok(env)
    }
}

/// Forwards every letter to the test.
struct Inbox(mpsc::UnboundedSender<Letter>);
impl Behaviour for Inbox {
    fn start<'a>(&'a mut self, _: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }
    fn handle<'a>(
        &'a mut self,
        _: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        let _ = self.0.send(letter);
        Box::pin(async { Ok(()) })
    }
}

/// A thread actor that answers init with an empty reply, marked WEB (as an
/// agent that fetched a page would).
struct FakeThread;
impl Behaviour for FakeThread {
    fn start<'a>(&'a mut self, _: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }
    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            let mut reply = rt::reply(Ok(pb::thread::InitReply {}.encode_to_vec()));
            reply.taint = Taint::WEB.bits();
            let _ = ctx.reply(&letter, Body::wire(reply.encode_to_vec()));
            Ok(())
        })
    }
}

struct FakeFiles;
impl Hosted for FakeFiles {
    fn key(&self) -> &'static str {
        "files"
    }
    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        _: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        match method {
            "exists" => {
                let from_client = ctx.caller().to_string().ends_with("client/c1");
                ctx.mark(Taint::OUTSIDE_WORKSPACE);
                Ok(rt::Dispatched::Unary(Box::pin(async move {
                    Ok(pb::files::ExistsReply {
                        exists: true,
                        dir: from_client,
                    }
                    .encode_to_vec())
                })))
            }
            other => Err(rt::ServiceError::unknown_method("files", other)),
        }
    }
}

struct FakeGit;
impl Hosted for FakeGit {
    fn key(&self) -> &'static str {
        "git"
    }
    fn dispatch<'a>(
        &'a self,
        _: &'a CallCtx,
        _: &str,
        _: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        let items = vec![
            Ok(pb::git::WatchReply { status: None }.encode_to_vec()),
            Ok(pb::git::WatchReply { status: None }.encode_to_vec()),
        ];
        Ok(rt::Dispatched::Stream(Box::pin(stream::iter(items))))
    }
}

struct FakeThreads;
impl Hosted for FakeThreads {
    fn key(&self) -> &'static str {
        "threads"
    }
    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        _: &str,
        _: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        Ok(rt::Dispatched::Unary(Box::pin(async move {
            let thread = ctx.node().child("thread", "t9").unwrap();
            ctx.call(
                thread.clone(),
                "init",
                pb::thread::InitRequest::default().encode_to_vec(),
            )
            .await?;
            Ok(pb::threads::CreateReply {
                thread: thread.to_string(),
            }
            .encode_to_vec())
        })))
    }
}

struct World {
    env: TestEnv,
    kernel: Kernel,
    inbox: mpsc::UnboundedReceiver<Letter>,
    client: Address,
}

async fn world() -> World {
    world_with(
        |_| {},
        vec![
            Arc::new(FakeFiles) as Arc<dyn Hosted>,
            Arc::new(FakeGit),
            Arc::new(FakeThreads),
        ],
    )
    .await
}

async fn world_with(tune: impl FnOnce(&mut HostConfig), services: Vec<Arc<dyn Hosted>>) -> World {
    let env = TestEnv::new();
    let store = env.store();
    let kernel = Kernel::start(KernelConfig::new(
        Arc::new(store.logs().clone()),
        Arc::new(AllowAll),
    ))
    .unwrap();
    let mut cfg = HostConfig::new(env.warden.clone(), Grant::None);
    tune(&mut cfg);
    let cfg = Arc::new(cfg);
    for svc in services {
        register(&kernel, &env.node, svc, cfg.clone()).unwrap();
    }
    let (tx, inbox) = mpsc::unbounded_channel();
    let client = env.addr("client/c1");
    kernel.register(
        AddrPattern::exact(&client),
        Arc::new(move |_: &Address| Box::new(Inbox(tx.clone())) as Box<dyn Behaviour>),
    );
    kernel.register(
        AddrPattern::exact(&env.addr("thread/t9")),
        Arc::new(|_: &Address| Box::new(FakeThread) as Box<dyn Behaviour>),
    );
    World {
        env,
        kernel,
        inbox,
        client,
    }
}

fn letter(w: &World, kind: Kind, key: &str, method: &str, grant: Grant) -> Letter {
    let call = pb::common::Call {
        target: Some(pb::common::call::Target::Method(method.into())),
        args: vec![],
    };
    Envelope::new(
        kind,
        w.client.clone(),
        w.env.addr(&format!("svc/{key}")),
        Body::wire(call.encode_to_vec()),
    )
    .with_grant(grant)
}

async fn next(w: &mut World) -> Letter {
    w.inbox.recv().await.unwrap()
}

fn reply_of(l: Letter) -> Result<Vec<u8>, String> {
    let r = pb::common::Reply::decode(l.payload.as_wire().unwrap().as_ref()).unwrap();
    match r.result.unwrap() {
        pb::common::reply::Result::Ok(b) => Ok(b),
        pb::common::reply::Result::Error(e) => Err(e.code),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_granted_call_is_answered_with_the_callers_address_known() {
    let mut w = world().await;
    let g = w
        .env
        .grant(&w.env.limits(Level::I1, &["files:read"], false));
    w.kernel
        .router()
        .send(letter(&w, Kind::Call, "files", "exists", g))
        .unwrap();
    let l = next(&mut w).await;
    assert_eq!(l.kind, Kind::Reply);
    let frame = pb::common::Reply::decode(l.payload.as_wire().unwrap().as_ref()).unwrap();
    assert_eq!(
        frame.taint,
        Taint::OUTSIDE_WORKSPACE.bits(),
        "the call's taint rides the reply frame"
    );
    let r = pb::files::ExistsReply::decode(reply_of(l).unwrap().as_slice()).unwrap();
    assert!(r.exists && r.dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn refusals_are_answered_not_dropped() {
    let mut w = world().await;
    w.kernel
        .router()
        .send(letter(&w, Kind::Call, "files", "exists", Grant::None))
        .unwrap();
    assert_eq!(
        reply_of(next(&mut w).await).unwrap_err(),
        "h7/grant_missing"
    );
    let narrow = w.env.grant(&w.env.limits(Level::I1, &["git:read"], false));
    w.kernel
        .router()
        .send(letter(&w, Kind::Call, "files", "exists", narrow.clone()))
        .unwrap();
    assert_eq!(
        reply_of(next(&mut w).await).unwrap_err(),
        "h7/tool_not_granted"
    );
    w.kernel
        .router()
        .send(letter(
            &w,
            Kind::Call,
            "files",
            "no_such_call",
            narrow.clone(),
        ))
        .unwrap();
    assert_eq!(
        reply_of(next(&mut w).await).unwrap_err(),
        "h7/unknown_method"
    );
    w.kernel
        .router()
        .send(letter(&w, Kind::Call, "git", "watch", narrow))
        .unwrap();
    assert_eq!(reply_of(next(&mut w).await).unwrap_err(), "h7/bad_request");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_is_chunks_then_one_close() {
    let mut w = world().await;
    let g = w.env.grant(&w.env.limits(Level::I1, &["git:read"], false));
    let open = letter(&w, Kind::StreamOpen, "git", "watch", g);
    let open_id = open.id;
    w.kernel.router().send(open).unwrap();
    let kinds: Vec<Kind> = [next(&mut w).await, next(&mut w).await, next(&mut w).await]
        .iter()
        .map(|l| {
            assert_eq!(l.cause, Some(open_id));
            l.kind
        })
        .collect();
    assert_eq!(
        kinds,
        [Kind::StreamChunk, Kind::StreamChunk, Kind::StreamClose]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_calls_another_actor_and_gets_its_answer() {
    let mut w = world().await;
    let g = w
        .env
        .grant(&w.env.limits(Level::I1, &["threads:create"], false));
    w.kernel
        .router()
        .send(letter(&w, Kind::Call, "threads", "create", g))
        .unwrap();
    let l = next(&mut w).await;
    let frame = pb::common::Reply::decode(l.payload.as_wire().unwrap().as_ref()).unwrap();
    assert!(
        Taint(frame.taint).contains(Taint::WEB),
        "the callee's taint reaches the caller's answer"
    );
    let r = pb::threads::CreateReply::decode(reply_of(l).unwrap().as_slice()).unwrap();
    assert!(r.thread.ends_with("/thread/t9"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_outbound_answer_marks_the_call() {
    let env = TestEnv::new();
    let out = FakeOutbound::answering_tainted(Taint::WEB, |_, _, _| Ok(vec![]));
    let ctx = env.ctx_out("thread/t1", env.limits(Level::I1, &["*"], false), out);
    assert!(ctx.taint().is_clean());
    ctx.call(env.addr("svc/net"), "fetch", vec![])
        .await
        .unwrap();
    assert!(ctx.taint().contains(Taint::WEB));
}

/// `files.exists` that holds until the test lets it go, or panics.
struct Held {
    entered: mpsc::UnboundedSender<()>,
    gate: Arc<Semaphore>,
    panics: bool,
}
impl Hosted for Held {
    fn key(&self) -> &'static str {
        "files"
    }
    fn dispatch<'a>(
        &'a self,
        _: &'a CallCtx,
        _: &str,
        _: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        if self.panics {
            panic!("a test panic in a service method");
        }
        Ok(rt::Dispatched::Unary(Box::pin(async move {
            let _ = self.entered.send(());
            let _permit = self.gate.acquire().await.unwrap();
            Ok(pb::files::ExistsReply {
                exists: true,
                dir: false,
            }
            .encode_to_vec())
        })))
    }
}

fn held(panics: bool) -> (Arc<Held>, mpsc::UnboundedReceiver<()>, Arc<Semaphore>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let gate = Arc::new(Semaphore::new(0));
    (
        Arc::new(Held {
            entered: tx,
            gate: gate.clone(),
            panics,
        }),
        rx,
        gate,
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_backlog_does_not_hold_back_outbound_answers() {
    let mut w = world_with(
        |cfg| {
            cfg.max_calls = 1;
            cfg.backlog = 1;
            // Held-back answers would end in h7/svc_call_timeout, not Ok.
            cfg.call_timeout = Duration::from_secs(10);
        },
        vec![Arc::new(FakeThreads) as Arc<dyn Hosted>],
    )
    .await;
    let g = w
        .env
        .grant(&w.env.limits(Level::I1, &["threads:create"], false));
    w.kernel
        .router()
        .send(letter(&w, Kind::Call, "threads", "create", g.clone()))
        .unwrap();
    // Let the first call take the one slot, so the second is queued, not busy.
    // test-rules: allow(sleep): no signal says the pump took the first call off the queue
    tokio::time::sleep(Duration::from_millis(50)).await;
    w.kernel
        .router()
        .send(letter(&w, Kind::Call, "threads", "create", g))
        .unwrap();
    for _ in 0..2 {
        assert_eq!(
            reply_of(next(&mut w).await),
            Ok(pb::threads::CreateReply {
                thread: w.env.addr("thread/t9").to_string()
            }
            .encode_to_vec())
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_beyond_the_backlog_is_answered_busy() {
    let (svc, mut entered, gate) = held(false);
    let mut w = world_with(
        |cfg| {
            cfg.max_calls = 1;
            cfg.backlog = 1;
        },
        vec![svc as Arc<dyn Hosted>],
    )
    .await;
    let g = w
        .env
        .grant(&w.env.limits(Level::I1, &["files:read"], false));
    w.kernel
        .router()
        .send(letter(&w, Kind::Call, "files", "exists", g.clone()))
        .unwrap();
    entered.recv().await.unwrap();
    w.kernel
        .router()
        .send(letter(&w, Kind::Call, "files", "exists", g.clone()))
        .unwrap();
    w.kernel
        .router()
        .send(letter(&w, Kind::Call, "files", "exists", g))
        .unwrap();
    assert_eq!(
        reply_of(next(&mut w).await).unwrap_err(),
        "h7/svc_busy",
        "one running, one queued, the third waits outside"
    );
    gate.add_permits(2);
    assert!(reply_of(next(&mut w).await).is_ok());
    assert!(reply_of(next(&mut w).await).is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_method_that_runs_too_long_is_answered_with_a_timeout() {
    let (svc, _entered, _gate) = held(false);
    let mut w = world_with(
        |cfg| cfg.method_timeout = Some(Duration::from_millis(100)),
        vec![svc as Arc<dyn Hosted>],
    )
    .await;
    let g = w
        .env
        .grant(&w.env.limits(Level::I1, &["files:read"], false));
    w.kernel
        .router()
        .send(letter(&w, Kind::Call, "files", "exists", g))
        .unwrap();
    assert_eq!(
        reply_of(next(&mut w).await).unwrap_err(),
        "h7/svc_call_timeout"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panicking_method_is_answered_not_dropped() {
    let (svc, _entered, _gate) = held(true);
    let mut w = world_with(|_| {}, vec![svc as Arc<dyn Hosted>]).await;
    let g = w
        .env
        .grant(&w.env.limits(Level::I1, &["files:read"], false));
    w.kernel
        .router()
        .send(letter(&w, Kind::Call, "files", "exists", g.clone()))
        .unwrap();
    assert_eq!(reply_of(next(&mut w).await).unwrap_err(), "h7/internal");
    w.kernel
        .router()
        .send(letter(&w, Kind::Call, "files", "exists", g))
        .unwrap();
    assert_eq!(
        reply_of(next(&mut w).await).unwrap_err(),
        "h7/internal",
        "the service still answers after a panic"
    );
}
