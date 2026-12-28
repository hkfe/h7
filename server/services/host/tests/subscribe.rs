#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Event subscriptions through a real kernel whose gate is the Warden
//! (Plan 10 decision 10): the open is checked as the tool
//! `<key>:subscribe`, and each event is admitted because its cause is that
//! open.

use std::sync::Arc;
use std::time::Duration;

use h7_identity::Level;
use h7_kernel::store::BoxFuture;
use h7_kernel::{
    ActorFault, AddrPattern, Address, Behaviour, Body, ChainHead, Ctx, Envelope, Grant, Hash,
    Kernel, KernelConfig, Kind, Letter, MsgId, SendError,
};
use h7_services_api::{pb, rt};
use h7_services_host::own_log::{append_and_publish, read_all};
use h7_services_host::testing::TestEnv;
use h7_services_host::{
    CallCtx, HostClassify, HostConfig, Hosted, ThreadEvents, codes, register, thread_events,
};
use h7_store::store::Store;
use h7_warden::WardenGate;
use prost::Message;
use tokio::sync::mpsc;

/// The schema's `config` event this file subscribes to.
const EVENT: &str = "plugin_settings_saved";

/// Answers nothing itself: only subscriptions reach it here.
struct FakeService(&'static str);
impl Hosted for FakeService {
    fn key(&self) -> &'static str {
        self.0
    }
    fn dispatch<'a>(
        &'a self,
        _: &'a CallCtx,
        method: &str,
        _: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        Err(rt::ServiceError::unknown_method(self.0, method))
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

struct World {
    env: TestEnv,
    store: Arc<Store>,
    kernel: Kernel,
    cfg: Arc<HostConfig>,
    svc: Address,
    sub: Address,
    inbox: mpsc::UnboundedReceiver<Letter>,
}

fn world() -> World {
    world_of("config")
}

/// A world whose one service is a fake `key`.
fn world_of(key: &'static str) -> World {
    let env = TestEnv::new();
    let store = env.store();
    let config: Arc<dyn Hosted> = Arc::new(FakeService(key));
    let classify = Arc::new(HostClassify::new().with(Arc::clone(&config)));
    let gate = WardenGate::<Body>::new(env.warden.clone(), classify);
    let kernel = Kernel::start(KernelConfig::new(
        Arc::new(store.logs().clone()),
        Arc::new(gate),
    ))
    .unwrap();
    let cfg = Arc::new(HostConfig::new(env.warden.clone(), Grant::None));
    let svc = register(&kernel, &env.node, config, cfg.clone()).unwrap();
    let (tx, inbox) = mpsc::unbounded_channel();
    let sub = env.addr("client/sub");
    kernel.register(
        AddrPattern::exact(&sub),
        Arc::new(move |_: &Address| Box::new(Inbox(tx.clone())) as Box<dyn Behaviour>),
    );
    World {
        env,
        store,
        kernel,
        cfg,
        svc,
        sub,
        inbox,
    }
}

impl World {
    fn grant(&self, tools: &[&str]) -> Grant {
        self.env.grant(&self.env.limits(Level::I1, tools, false))
    }

    /// Sends the subscribe open for `event` under `grant`; its id.
    fn open(&self, event: &str, grant: Grant) -> Result<MsgId, SendError> {
        let call = pb::common::Call {
            target: Some(pb::common::call::Target::Method("subscribe".into())),
            args: event.as_bytes().to_vec(),
        };
        let open = Envelope::new(
            Kind::StreamOpen,
            self.sub.clone(),
            self.svc.clone(),
            Body::wire(call.encode_to_vec()),
        )
        .with_grant(grant);
        let id = open.id;
        self.kernel.router().send(open)?;
        Ok(id)
    }

    async fn until_count(&self, want: usize) {
        self.until_count_of(EVENT, want).await;
    }

    async fn until_count_of(&self, event: &str, want: usize) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while self.cfg.subs.count(&self.svc, event) != want {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the subscription count never reached {want}"));
    }

    async fn next(&mut self) -> Letter {
        tokio::time::timeout(Duration::from_secs(10), self.inbox.recv())
            .await
            .expect("nothing came back")
            .unwrap()
    }

    /// Lets the kernel settle, then checks nothing more came back.
    async fn nothing_more(&mut self) {
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(self.inbox.try_recv().is_err(), "a letter came back");
    }
}

fn event_of(l: &Letter) -> pb::common::Event {
    pb::common::Event::decode(l.payload.as_wire().unwrap().as_ref()).unwrap()
}

fn close_code(l: &Letter) -> Option<String> {
    pb::common::StreamClose::decode(l.payload.as_wire().unwrap().as_ref())
        .unwrap()
        .error
        .map(|e| e.code)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscriber_gets_one_event_per_publish_caused_by_its_open() {
    let mut w = world();
    let open = w.open(EVENT, w.grant(&["config:subscribe"])).unwrap();
    w.until_count(1).await;
    for body in [b"a", b"b"] {
        assert_eq!(w.cfg.subs.publish(&w.svc, EVENT, body), 1);
    }
    for want in [b"a", b"b"] {
        let l = w.next().await;
        assert_eq!(l.kind, Kind::Event);
        assert_eq!(l.cause, Some(open));
        assert_eq!(l.from, w.svc);
        let ev = event_of(&l);
        assert_eq!(ev.name, Some(pb::common::event::Name::Event(EVENT.into())));
        assert_eq!(ev.body, want);
    }
    w.nothing_more().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_event_closes_the_open_at_once() {
    let mut w = world();
    let open = w
        .open("no_such_event", w.grant(&["config:subscribe"]))
        .unwrap();
    let l = w.next().await;
    assert_eq!(l.kind, Kind::StreamClose);
    assert_eq!(l.cause, Some(open));
    assert_eq!(close_code(&l).as_deref(), Some(codes::UNKNOWN_EVENT));
    assert_eq!(w.cfg.subs.count(&w.svc, "no_such_event"), 0);
    assert_eq!(w.cfg.subs.publish(&w.svc, "no_such_event", b"x"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_grant_without_the_subscribe_tool_is_refused_at_the_gate() {
    let w = world();
    match w.open(EVENT, w.grant(&["config:read"])) {
        Err(SendError::Refused { code, .. }) => assert_eq!(code, "h7/tool_not_granted"),
        other => panic!("the gate let it through: {other:?}"),
    }
    match w.open(EVENT, Grant::None) {
        Err(SendError::Refused { code, .. }) => assert_eq!(code, "h7/grant_missing"),
        other => panic!("the gate let it through: {other:?}"),
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(w.cfg.subs.count(&w.svc, EVENT), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_caused_by_the_open_ends_it() {
    let mut w = world();
    let open = w.open(EVENT, w.grant(&["config:subscribe"])).unwrap();
    w.until_count(1).await;
    let cancel = Envelope::new(
        Kind::Cancel,
        w.sub.clone(),
        w.svc.clone(),
        Body::wire(bytes::Bytes::new()),
    )
    .caused_by(open);
    w.kernel.router().send(cancel).unwrap();
    w.until_count(0).await;
    assert_eq!(w.cfg.subs.publish(&w.svc, EVENT, b"x"), 0);
    // The Warden closed the open on the Cancel; nothing more is sent for it.
    w.nothing_more().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn append_and_publish_logs_the_event_and_sends_it() {
    let mut w = world();
    let open = w.open(EVENT, w.grant(&["config:subscribe"])).unwrap();
    w.until_count(1).await;
    let saved = pb::config::PluginSettingsSavedEvent {
        plugin: "notes".into(),
        rev: "r2".into(),
    };
    append_and_publish(
        &w.store,
        &w.cfg.subs,
        &w.svc,
        &w.svc,
        "config.plugin_settings_saved",
        &saved,
        None,
        0,
    )
    .await
    .unwrap();
    let all = read_all(&w.store, &w.svc, 10).await.unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].entry.kind, "config.plugin_settings_saved");
    let l = w.next().await;
    assert_eq!(l.kind, Kind::Event);
    assert_eq!(l.cause, Some(open));
    let got = pb::config::PluginSettingsSavedEvent::decode(event_of(&l).body.as_slice()).unwrap();
    assert_eq!(got, saved);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_open_from_the_same_subscriber_replaces_the_old_one() {
    let mut w = world();
    let grant = w.grant(&["config:subscribe"]);
    let first = w.open(EVENT, grant.clone()).unwrap();
    w.until_count(1).await;
    let second = w.open(EVENT, grant).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            assert_eq!(w.cfg.subs.publish(&w.svc, EVENT, b"x"), 1);
            let l = w.next().await;
            if l.cause == Some(second) {
                return;
            }
            assert_eq!(l.cause, Some(first));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(w.cfg.subs.count(&w.svc, EVENT), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_threads_subscriber_hears_each_thread_entry_by_thread_seq_kind_and_position() {
    let mut w = world_of("threads");
    let open = w
        .open(thread_events::APPENDED, w.grant(&["threads:subscribe"]))
        .unwrap();
    w.until_count_of(thread_events::APPENDED, 1).await;
    let events = ThreadEvents::new(&w.env.node, w.cfg.subs.clone()).unwrap();
    let thread = w.env.addr("thread/t1");
    let from = ChainHead {
        seq: 6,
        hash: Hash([6; 32]),
    };
    assert_eq!(events.appended(&thread, from, 7, "thread.turn_ended"), 1);
    let l = w.next().await;
    assert_eq!(l.kind, Kind::Event);
    assert_eq!(l.cause, Some(open));
    assert_eq!(l.from, w.svc);
    let ev = event_of(&l);
    assert_eq!(
        ev.name,
        Some(pb::common::event::Name::Event(
            thread_events::APPENDED.into()
        ))
    );
    // The thread, seq, kind and the position before it: no entry content.
    let got = pb::threads::AppendedEvent::decode(ev.body.as_slice()).unwrap();
    assert_eq!(
        got,
        pb::threads::AppendedEvent {
            thread: thread.to_string(),
            seq: 7,
            kind: "thread.turn_ended".into(),
            from_seq: 6,
            from_hash: vec![6; 32],
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn only_thread_logs_of_this_node_make_threads_events() {
    let w = world_of("threads");
    w.open(thread_events::APPENDED, w.grant(&["threads:subscribe"]))
        .unwrap();
    w.until_count_of(thread_events::APPENDED, 1).await;
    let events = ThreadEvents::new(&w.env.node, w.cfg.subs.clone()).unwrap();
    let other: Address = "h7://someone/elsewhere/thread/t1".parse().unwrap();
    for log in [w.svc.clone(), w.env.addr("plugin/notes"), other] {
        assert!(!events.wants(&log), "{log} is not a thread here");
        assert_eq!(events.appended(&log, ChainHead::genesis(&log), 1, "x.y"), 0);
    }
    let sub = w.env.addr("thread/t1/agent/2");
    assert!(events.wants(&sub));
    assert_eq!(events.appended(&sub, ChainHead::genesis(&sub), 1, "x.y"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_entry_the_transcript_never_shows_makes_no_threads_event() {
    let w = world_of("threads");
    w.open(thread_events::APPENDED, w.grant(&["threads:subscribe"]))
        .unwrap();
    w.until_count_of(thread_events::APPENDED, 1).await;
    let events = ThreadEvents::new(&w.env.node, w.cfg.subs.clone()).unwrap();
    let thread = w.env.addr("thread/t1");
    let from = ChainHead::genesis(&thread);
    // thread.hook is a server-only event: threads.transcript skips it.
    assert_eq!(events.appended(&thread, from, 1, "thread.hook"), 0);
    assert_eq!(events.appended(&thread, from, 1, "thread.text"), 1);
}
