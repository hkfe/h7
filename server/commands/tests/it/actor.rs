#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use h7_commands::actor::{CommandsFactory, address};
use h7_commands::{About, Commands};
use h7_kernel::gate::Gate;
use h7_kernel::store::BoxFuture;
use h7_kernel::{
    ActorFault, AddrPattern, Address, Behaviour, Body, Ctx, Envelope, Grant, Kernel, KernelConfig,
    Kind, Letter,
};
use h7_services_api::pb::commands::{RunReply, RunRequest};
use h7_services_api::pb::common::{Call, Reply, call::Target, reply::Result as ReplyResult};
use prost::Message;
use tokio::sync::mpsc;

struct AllowAll;
impl Gate<Body> for AllowAll {
    fn admit(
        &self,
        env: Letter,
        _remote: Option<(u64, [u8; 32])>,
    ) -> Result<Letter, (&'static str, String)> {
        Ok(env)
    }
}

/// Forwards every letter it gets to the test.
struct Probe(mpsc::UnboundedSender<Letter>);
impl Behaviour for Probe {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }
    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        let _ = self.0.send(letter);
        Box::pin(async { Ok(()) })
    }
}

/// A fake plugins service: answers `list` with one plugin, and reports
/// the grant each call carried.
struct FakePlugins(mpsc::UnboundedSender<Grant>);
impl Behaviour for FakePlugins {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }
    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        let _ = self.0.send(letter.grant.clone());
        let _ = ctx.reply(&letter, one_plugin());
        Box::pin(async { Ok(()) })
    }
}

/// A plugins service that holds each call and hands it to the test, which
/// replies when it chooses (through the actor's own `Ctx`).
struct Holder(mpsc::UnboundedSender<(Ctx, Letter)>);
impl Behaviour for Holder {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }
    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        let _ = self.0.send((ctx.clone(), letter));
        Box::pin(async { Ok(()) })
    }
}

/// The fake plugins service's answer. The plugins schema (Plan 10) is not
/// merged yet, so the body is any encoded message: a commands `RunReply`.
const LISTED: &str = "manager 1.2.0 running";

fn one_plugin() -> Body {
    let list = RunReply {
        text: LISTED.into(),
        action: 0,
        reply: None,
    };
    Body::wire(
        Reply {
            result: Some(ReplyResult::Ok(list.encode_to_vec())),
            taint: 0,
        }
        .encode_to_vec(),
    )
}

struct Fx {
    kernel: Kernel,
    node: Address,
    probe: Address,
    replies: mpsc::UnboundedReceiver<Letter>,
    /// The commands actor's shared `Pending`.
    pending: h7_commands::calls::Pending,
    _store: h7_store::store::Store,
    home: tempfile::TempDir,
}

async fn start(timeout: Duration) -> Fx {
    start_with(timeout, h7_commands::actor::DEFAULT_MAX_RUNNING).await
}

async fn start_with(timeout: Duration, max_running: usize) -> Fx {
    let home = tempfile::tempdir().unwrap();
    let store = h7_store::store::Store::open(h7_store::StoreConfig::new(home.path())).unwrap();
    let kernel = Kernel::start(KernelConfig::new(
        Arc::new(store.logs().clone()),
        Arc::new(AllowAll),
    ))
    .unwrap();
    let node = Address::new("o", "n").unwrap();
    let svc = Arc::new(Commands::new(
        About::of_this_build("0.6.0"),
        home.path().join("logs"),
    ));
    let commands = address(&node).unwrap();
    let factory = CommandsFactory::new(svc)
        .with_call_timeout(timeout)
        .with_max_running(max_running);
    let pending = factory.pending();
    kernel.register(AddrPattern::exact(&commands), Arc::new(factory));
    let probe = node.child("client", "probe").unwrap();
    let (tx, replies) = mpsc::unbounded_channel();
    kernel.register(
        AddrPattern::exact(&probe),
        Arc::new(move |_: &Address| -> Box<dyn Behaviour> { Box::new(Probe(tx.clone())) }),
    );
    Fx {
        kernel,
        node,
        probe,
        replies,
        pending,
        _store: store,
        home,
    }
}

fn call(fx: &Fx, method: &str, args: Vec<u8>, grant: Grant) -> h7_kernel::MsgId {
    let body = Call {
        target: Some(Target::Method(method.into())),
        args,
    };
    let letter = Envelope::new(
        Kind::Call,
        fx.probe.clone(),
        address(&fx.node).unwrap(),
        Body::wire(body.encode_to_vec()),
    )
    .with_grant(grant);
    let id = letter.id;
    fx.kernel.router().send(letter).unwrap();
    id
}

async fn reply_to(fx: &mut Fx, id: h7_kernel::MsgId) -> Reply {
    let letter = fx.replies.recv().await.unwrap();
    assert_eq!(letter.kind, Kind::Reply);
    assert_eq!(letter.cause, Some(id));
    Reply::decode(letter.payload.as_wire().unwrap().as_ref()).unwrap()
}

fn run_args(line: &str) -> Vec<u8> {
    RunRequest {
        line: line.into(),
        thread: None,
        client: None,
        caller: None,
    }
    .encode_to_vec()
}

#[tokio::test]
async fn a_call_gets_a_framed_reply() {
    let mut fx = start(Duration::from_secs(5)).await;
    let id = call(
        &fx,
        "run",
        run_args("/version"),
        Grant::Token(Bytes::from_static(b"client")),
    );
    let Some(ReplyResult::Ok(bytes)) = reply_to(&mut fx, id).await.result else {
        panic!("not ok")
    };
    let reply = RunReply::decode(bytes.as_slice()).unwrap();
    assert!(reply.text.starts_with("H7 0.6.0"));
}

#[tokio::test]
async fn errors_and_bad_frames_are_coded_replies() {
    let mut fx = start(Duration::from_secs(5)).await;
    let id = call(&fx, "run", run_args("/nope"), Grant::None);
    let Some(ReplyResult::Error(e)) = reply_to(&mut fx, id).await.result else {
        panic!("not an error")
    };
    assert_eq!(e.code, "h7/command_unknown");
    let id = call(&fx, "run", vec![0xff, 0xff, 0xff], Grant::None);
    let Some(ReplyResult::Error(e)) = reply_to(&mut fx, id).await.result else {
        panic!("not an error")
    };
    assert_eq!(e.code, "h7/bad_request");
    let id = call(&fx, "explode", Vec::new(), Grant::None);
    let Some(ReplyResult::Error(e)) = reply_to(&mut fx, id).await.result else {
        panic!("not an error")
    };
    assert_eq!(e.code, "h7/unknown_method");
}

#[tokio::test]
async fn a_remote_is_refused() {
    let mut fx = start(Duration::from_secs(5)).await;
    let body = Call {
        target: Some(Target::Remote("commands.x".into())),
        args: Vec::new(),
    };
    let letter = Envelope::new(
        Kind::Call,
        fx.probe.clone(),
        address(&fx.node).unwrap(),
        Body::wire(body.encode_to_vec()),
    );
    let id = letter.id;
    fx.kernel.router().send(letter).unwrap();
    let Some(ReplyResult::Error(e)) = reply_to(&mut fx, id).await.result else {
        panic!("not an error")
    };
    assert_eq!(e.code, "h7/unknown_method");
}

#[tokio::test]
async fn a_service_that_never_answers_times_out_coded() {
    use h7_commands::calls::{LetterCaller, Pending};
    use h7_commands::service::Caller;
    let fx = start(Duration::from_millis(200)).await;
    // A route that swallows every letter.
    let silent = fx.node.child("svc", "silent").unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    fx.kernel.register(
        AddrPattern::exact(&silent),
        Arc::new(move |_: &Address| -> Box<dyn Behaviour> { Box::new(Probe(tx.clone())) }),
    );
    let err = LetterCaller::detached(
        fx.kernel.router(),
        fx.probe.clone(),
        Grant::None,
        Pending::default(),
        Duration::from_millis(200),
    )
    .call("silent", "list", Vec::new())
    .await
    .unwrap_err();
    assert_eq!(err.code, "h7/command_failed");
    assert_eq!(err.message, "silent.list did not answer");
}

#[tokio::test]
async fn calls_out_carry_the_callers_grant_and_get_their_reply() {
    use h7_commands::calls::{LetterCaller, Pending};
    use h7_commands::service::Caller;
    let mut fx = start(Duration::from_secs(5)).await;
    let (gtx, mut grants) = mpsc::unbounded_channel();
    let plugins = fx.node.child("svc", "plugins").unwrap();
    fx.kernel.register(
        AddrPattern::exact(&plugins),
        Arc::new(move |_: &Address| -> Box<dyn Behaviour> { Box::new(FakePlugins(gtx.clone())) }),
    );
    let pending = Pending::default();
    let caller = LetterCaller::detached(
        fx.kernel.router(),
        fx.probe.clone(),
        Grant::Token(Bytes::from_static(b"alice")),
        pending.clone(),
        Duration::from_secs(5),
    );
    let call = tokio::spawn(async move { caller.call("plugins", "list", Vec::new()).await });
    // The reply goes to the probe (the `from`); hand it to the caller as the actor would.
    let letter = fx.replies.recv().await.unwrap();
    assert!(pending.complete(letter.cause.unwrap(), letter.payload));
    let bytes = call.await.unwrap().unwrap();
    assert_eq!(RunReply::decode(bytes.as_slice()).unwrap().text, LISTED);
    assert_eq!(
        grants.recv().await.unwrap(),
        Grant::Token(Bytes::from_static(b"alice"))
    );
    assert_eq!(pending.len(), 0);
}

#[tokio::test]
async fn past_the_cap_a_call_is_answered_busy() {
    let mut fx = start_with(Duration::from_secs(5), 0).await;
    let id = call(&fx, "run", run_args("/version"), Grant::None);
    let Some(ReplyResult::Error(e)) = reply_to(&mut fx, id).await.result else {
        panic!("not an error")
    };
    assert_eq!(e.code, "h7/busy");
}

#[tokio::test]
async fn a_finished_call_frees_its_slot() {
    let mut fx = start_with(Duration::from_secs(5), 1).await;
    for _ in 0..3 {
        let id = call(&fx, "run", run_args("/version"), Grant::None);
        let Some(ReplyResult::Ok(_)) = reply_to(&mut fx, id).await.result else {
            panic!("not ok")
        };
    }
}

#[tokio::test]
async fn a_dropped_call_leaves_no_waiter() {
    use h7_commands::calls::{LetterCaller, Pending};
    use h7_commands::service::Caller;
    let fx = start(Duration::from_secs(5)).await;
    let silent = fx.node.child("svc", "silent").unwrap();
    let (tx, mut seen) = mpsc::unbounded_channel();
    fx.kernel.register(
        AddrPattern::exact(&silent),
        Arc::new(move |_: &Address| -> Box<dyn Behaviour> { Box::new(Probe(tx.clone())) }),
    );
    let pending = Pending::default();
    let caller = LetterCaller::detached(
        fx.kernel.router(),
        fx.probe.clone(),
        Grant::None,
        pending.clone(),
        Duration::from_secs(30),
    );
    {
        let fut = caller.call("silent", "list", Vec::new());
        tokio::pin!(fut);
        // Drive it until the call is out and waiting, then drop it.
        tokio::select! {
            _ = &mut fut => panic!("the silent service answered"),
            got = seen.recv() => assert!(got.is_some()),
        }
        assert_eq!(pending.len(), 1);
    }
    assert!(pending.is_empty());
}

#[tokio::test]
async fn the_actor_hands_its_calls_their_replies_only_from_the_callee_and_across_a_park() {
    use h7_commands::calls::LetterCaller;
    use h7_commands::service::Caller;
    let mut fx = start(Duration::from_secs(10)).await;
    let commands = address(&fx.node).unwrap();
    let (htx, mut held) = mpsc::unbounded_channel();
    let plugins = fx.node.child("svc", "plugins").unwrap();
    fx.kernel.register(
        AddrPattern::exact(&plugins),
        Arc::new(move |_: &Address| -> Box<dyn Behaviour> { Box::new(Holder(htx.clone())) }),
    );
    // Wake svc/commands, so there is an incarnation to park later.
    let id = call(&fx, "run", run_args("/version"), Grant::None);
    let Some(ReplyResult::Ok(_)) = reply_to(&mut fx, id).await.result else {
        panic!("not ok")
    };

    // A call out from the actor's address, as a command makes it for a
    // client's letter: the client's grant, caused by the client's letter.
    let client_letter = h7_kernel::MsgId::generate();
    let caller = LetterCaller::detached(
        fx.kernel.router(),
        commands.clone(),
        Grant::Token(Bytes::from_static(b"alice")),
        fx.pending.clone(),
        Duration::from_secs(10),
    )
    .caused_by(client_letter);
    let out = tokio::spawn(async move { caller.call("plugins", "list", Vec::new()).await });
    let (pctx, letter) = held.recv().await.unwrap();
    assert_eq!(letter.kind, Kind::Call);
    assert_eq!(letter.from, commands);
    assert_eq!(letter.grant, Grant::Token(Bytes::from_static(b"alice")));
    assert_eq!(letter.cause, Some(client_letter));
    assert_eq!(fx.pending.len(), 1);

    // A reply with the right cause from someone else is ignored.
    let spoof = Envelope::new(
        Kind::Reply,
        fx.probe.clone(),
        commands.clone(),
        Body::wire(Vec::new()),
    )
    .caused_by(letter.id);
    fx.kernel.router().send(spoof).unwrap();
    // The actor handles its mailbox in order, so once a later call is
    // answered the spoof has been handled.
    let id = call(&fx, "run", run_args("/version"), Grant::None);
    let Some(ReplyResult::Ok(_)) = reply_to(&mut fx, id).await.result else {
        panic!("not ok")
    };
    assert_eq!(fx.pending.len(), 1);
    assert!(!out.is_finished());

    // Park svc/commands mid-call; the real reply wakes a new incarnation,
    // which shares the waiting call.
    let _ = fx.kernel.park(&commands).await.unwrap();
    pctx.reply(&letter, one_plugin()).unwrap();
    let bytes = out.await.unwrap().unwrap();
    assert_eq!(RunReply::decode(bytes.as_slice()).unwrap().text, LISTED);
    assert!(fx.pending.is_empty());
}

#[tokio::test]
async fn log_runs_through_the_actor_on_the_blocking_pool() {
    let mut fx = start(Duration::from_secs(5)).await;
    let logs = fx.home.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(
        logs.join("server.log"),
        "2026-12-25T10:00:00.000001Z  INFO h7_server_06: h7-server-06 0.6.0 listening\n",
    )
    .unwrap();
    let id = call(&fx, "run", run_args("/log"), Grant::None);
    let Some(ReplyResult::Ok(bytes)) = reply_to(&mut fx, id).await.result else {
        panic!("not ok")
    };
    let text = RunReply::decode(bytes.as_slice()).unwrap().text;
    assert!(text.contains("0.6.0 listening"), "{text}");
}
