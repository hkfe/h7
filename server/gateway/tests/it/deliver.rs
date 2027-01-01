#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Contract plan (a) task A3: `gateway.deliver` sends an intent to the
//! windows its target names, in order, and what a window says back
//! (decline, closed, its session ending) reaches the sender. Every test
//! runs on tokio's paused clock.

use crate::warden_support;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use h7_gateway::codec::{GatewayClassify, encode, pb};
use h7_gateway::deliver::{Declined, IntentListener, Reported};
use h7_gateway::gateway::{Gateway, GatewayDeps};
use h7_gateway::grants::{ClientGrants, gateway_limits};
use h7_gateway::kinds::{TreeKinds, node_types};
use h7_gateway::link::{ClientLink, LinkError, ServerLink};
use h7_gateway::remotes::RemoteServices;
use h7_gateway::{GatewayConfig, GatewayError};
use h7_identity::Tools;
use h7_kernel::{Address, Envelope, Kind, MsgId};
use h7_statetree::Value;
use h7_statetree::derive::Derivers;
use h7_statetree::replicator::{Replicator, ReplicatorConfig, TracingNotices};
use h7_statetree::source::MemSource;
use h7_statetree::traits::TreeRead;
use h7_warden::Origin;
use prost::Message;
use warden_support::*;

use pb::common as c;
use pb::gateway as g;
use pb::intents as i;

const OTHER: &str = "h7://you/laptop/client/desk-1";
const COMMANDS: &str = "h7://you/laptop/svc/commands";

#[derive(Default)]
struct Link {
    got: Mutex<Vec<Envelope>>,
}

impl ClientLink for Link {
    fn send(&self, env: Envelope) -> Result<(), LinkError> {
        self.got.lock().unwrap().push(env);
        Ok(())
    }
}

struct NoServer;

impl ServerLink for NoServer {
    fn send(&self, _env: Envelope) -> Result<(), LinkError> {
        Ok(())
    }
}

/// The plugin host's side: what the gateway told it.
#[derive(Default)]
struct Heard {
    declined: Mutex<Vec<Declined>>,
    closed: Mutex<Vec<(Address, i::View)>>,
    ended: Mutex<Vec<Address>>,
    reported: Mutex<Vec<Reported>>,
}

impl IntentListener for Heard {
    fn declined(&self, d: Declined) {
        self.declined.lock().unwrap().push(d);
    }
    fn closed(&self, client: &Address, view: i::View) {
        self.closed.lock().unwrap().push((client.clone(), view));
    }
    fn ended(&self, client: &Address) {
        self.ended.lock().unwrap().push(client.clone());
    }
    fn reported(&self, r: Reported) {
        self.reported.lock().unwrap().push(r);
    }
}

struct H {
    gw: Gateway,
    w: W,
    rep: Replicator,
    link: Arc<Link>,
    heard: Arc<Heard>,
    clock: Arc<AtomicU64>,
    grants: Arc<ClientGrants>,
    classify: GatewayClassify,
}

fn harness() -> H {
    let w = warden();
    let src = MemSource::new();
    let mut d = Derivers::new();
    d.add(Arc::new(TreeKinds));
    let rep = Replicator::new(
        node_types().unwrap(),
        d,
        src.clone(),
        ReplicatorConfig::default(),
    );
    rep.spawn();
    let clock = Arc::new(AtomicU64::new(NOW_MS));
    let cl = clock.clone();
    let grants = Arc::new(grants(&w, Tools::All));
    let link = Arc::new(Link::default());
    let gw = Gateway::new(GatewayDeps {
        config: GatewayConfig::new(&a("h7://you/laptop")).unwrap(),
        replicator: rep.clone(),
        source: src,
        warden: w.warden.clone(),
        clients: link.clone(),
        server: Arc::new(NoServer),
        grants: grants.clone(),
        own_grant: Arc::new(ClientGrants::new(
            w.node_key.clone(),
            gateway_limits(OWNER),
            Duration::from_secs(3600),
        )),
        services: RemoteServices::new(),
        notices: Arc::new(TracingNotices),
        clock: Arc::new(move || cl.load(Ordering::SeqCst)),
    })
    .unwrap();
    gw.spawn();
    let heard = Arc::new(Heard::default());
    gw.set_intent_listener(heard.clone());
    let classify = gw.classify();
    H {
        gw,
        w,
        rep,
        link,
        heard,
        clock,
        grants,
        classify,
    }
}

async fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    for _ in 0..500 {
        if let Some(x) = f() {
            return x;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

/// Lets every session drain its mailbox.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(50)).await;
}

fn intent(id: &str, kind: i::IntentKind, from: &str) -> i::Intent {
    i::Intent {
        id: id.into(),
        kind: kind as i32,
        from: from.into(),
        reply: Some(i::Reply {
            text: id.into(),
            tone: i::Tone::Normal as i32,
            code: None,
            next: None,
            problem: None,
        }),
        ..Default::default()
    }
}

fn to_caller(token: &str) -> i::Target {
    i::Target {
        caller: Some(token.into()),
        all: false,
    }
}

fn to_default() -> i::Target {
    i::Target::default()
}

impl H {
    fn now(&self) -> u64 {
        self.clock.load(Ordering::SeqCst)
    }

    fn send(&self, from: &str, kind: Kind, payload: Bytes, cause: Option<MsgId>) -> MsgId {
        let mut env = Envelope::new(kind, a(from), a(GATEWAY), payload);
        if let Some(c) = cause {
            env = env.caused_by(c);
        }
        let id = env.id;
        let env = self.grants.stamp(env, self.now()).unwrap();
        let checked = self
            .w
            .warden
            .check_envelope(env, Origin::Local, &self.classify, self.now())
            .unwrap();
        self.gw.deliver(checked).unwrap();
        id
    }

    /// A caller token for `client`'s live session, minted the way a
    /// window's `commands.run` gets one on its way to the router.
    fn token(&self, client: &str) -> String {
        let run = pb::commands::RunRequest {
            line: "/manager".into(),
            ..Default::default()
        };
        let call = c::Call {
            target: Some(c::call::Target::Method("run".into())),
            args: run.encode_to_vec(),
        };
        let env = Envelope::new(Kind::Call, a(client), a(COMMANDS), encode(&call));
        let env = self.gw.stamp_caller(env);
        let args = c::Call::decode(env.payload.as_ref()).unwrap().args;
        let run = pb::commands::RunRequest::decode(args.as_slice()).unwrap();
        run.caller.expect("a live session gets a caller").token
    }

    /// Attaches `client` and waits for its Presence node.
    async fn attach(&self, client: &str) -> MsgId {
        let call = c::Call {
            target: Some(c::call::Target::Method("attach".into())),
            args: g::AttachRequest {
                name: "tui".into(),
                client_version: "0.6.0".into(),
            }
            .encode_to_vec(),
        };
        let id = self.send(client, Kind::StreamOpen, encode(&call), None);
        until("presence", || {
            self.rep.read().exists(&a(client)).then_some(())
        })
        .await;
        id
    }

    fn chunk(&self, from: &str, attach: MsgId, remote: &str, body: Vec<u8>) {
        let ev = c::Event {
            name: Some(c::event::Name::Remote(remote.into())),
            body,
        };
        self.send(from, Kind::StreamChunk, encode(&ev), Some(attach));
    }

    /// The intent ids written into a window's attach stream, in order.
    fn intents(&self, to: &str, attach: MsgId) -> Vec<String> {
        self.link
            .got
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.kind == Kind::StreamChunk && e.to == a(to) && e.cause == Some(attach))
            .filter_map(
                |e| match c::Reply::decode(e.payload.clone()).unwrap().result {
                    Some(c::reply::Result::Ok(b)) => g::ServerEvent::decode(b.as_slice())
                        .unwrap()
                        .intent
                        .map(|i| i.id),
                    _ => None,
                },
            )
            .collect()
    }
}

#[tokio::test(start_paused = true)]
async fn a_caller_token_reaches_only_its_window() {
    let h = harness();
    let mine = h.attach(CLIENT).await;
    let other = h.attach(OTHER).await;
    let tok = h.token(CLIENT);
    let sent =
        h.gw.deliver_intent(
            intent("i1", i::IntentKind::Reply, "plugin:manager"),
            to_caller(&tok),
        )
        .unwrap();
    assert_eq!(sent, 1);
    until("the intent", || {
        (h.intents(CLIENT, mine) == ["i1"]).then_some(())
    })
    .await;
    settle().await;
    assert!(h.intents(OTHER, other).is_empty());
}

#[tokio::test(start_paused = true)]
async fn all_reaches_every_window() {
    let h = harness();
    let mine = h.attach(CLIENT).await;
    let other = h.attach(OTHER).await;
    let all = i::Target {
        caller: None,
        all: true,
    };
    let sent =
        h.gw.deliver_intent(intent("i1", i::IntentKind::Open, "server"), all)
            .unwrap();
    assert_eq!(sent, 2);
    until("both windows", || {
        (h.intents(CLIENT, mine) == ["i1"] && h.intents(OTHER, other) == ["i1"]).then_some(())
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn no_target_picks_the_most_recently_seen_window() {
    let h = harness();
    let mine = h.attach(CLIENT).await;
    h.clock.fetch_add(1_000, Ordering::SeqCst);
    let other = h.attach(OTHER).await;
    h.gw.deliver_intent(intent("i1", i::IntentKind::Open, "server"), to_default())
        .unwrap();
    until("the newer window", || {
        (h.intents(OTHER, other) == ["i1"]).then_some(())
    })
    .await;
    // Presence from the older window makes it the newest.
    h.clock.fetch_add(1_000, Ordering::SeqCst);
    let typing = g::PresenceRemote {
        focus: None,
        typing: true,
        name: None,
    };
    h.chunk(CLIENT, mine, "gateway.presence", typing.encode_to_vec());
    until("presence", || {
        (h.rep.read().get(&a(CLIENT), "typing") == Some(&Value::Bool(true))).then_some(())
    })
    .await;
    h.gw.deliver_intent(intent("i2", i::IntentKind::Open, "server"), to_default())
        .unwrap();
    until("the window seen last", || {
        (h.intents(CLIENT, mine) == ["i2"]).then_some(())
    })
    .await;
    assert_eq!(h.intents(OTHER, other), ["i1"]);
}

#[tokio::test(start_paused = true)]
async fn a_notify_with_no_target_reaches_every_window() {
    let h = harness();
    let mine = h.attach(CLIENT).await;
    let other = h.attach(OTHER).await;
    let sent =
        h.gw.deliver_intent(
            intent("n1", i::IntentKind::Notify, "plugin:telemetry"),
            to_default(),
        )
        .unwrap();
    assert_eq!(sent, 2);
    until("both windows", || {
        (h.intents(CLIENT, mine) == ["n1"] && h.intents(OTHER, other) == ["n1"]).then_some(())
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_gone_window_fails_intent_caller_gone() {
    let h = harness();
    // No window at all.
    let err =
        h.gw.deliver_intent(intent("i0", i::IntentKind::Open, "server"), to_default())
            .unwrap_err();
    assert_eq!(err.code(), "h7/intent_caller_gone");
    // A token whose window closed, even after the same client reconnects.
    h.attach(CLIENT).await;
    let tok = h.token(CLIENT);
    h.gw.client_gone(&a(CLIENT));
    until("the session to end", || {
        (h.gw.stats().ended == 1).then_some(())
    })
    .await;
    h.attach(CLIENT).await;
    let err =
        h.gw.deliver_intent(
            intent("i1", i::IntentKind::Reply, "plugin:manager"),
            to_caller(&tok),
        )
        .unwrap_err();
    assert_eq!(
        err,
        GatewayError::CallerGone("no window has this caller".into())
    );
    assert_eq!(err.code(), "h7/intent_caller_gone");
    // A token nobody minted.
    let err =
        h.gw.deliver_intent(
            intent("i2", i::IntentKind::Reply, "plugin:manager"),
            to_caller("made-up"),
        )
        .unwrap_err();
    assert_eq!(err.code(), "h7/intent_caller_gone");
}

#[tokio::test(start_paused = true)]
async fn a_window_gets_its_intents_in_order() {
    let h = harness();
    let mine = h.attach(CLIENT).await;
    let tok = h.token(CLIENT);
    let ids: Vec<String> = (0..40).map(|n| format!("i{n}")).collect();
    for id in &ids {
        h.gw.deliver_intent(
            intent(id, i::IntentKind::Reply, "plugin:manager"),
            to_caller(&tok),
        )
        .unwrap();
    }
    until("every intent", || {
        (h.intents(CLIENT, mine) == ids).then_some(())
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_decline_reaches_the_sender_and_is_counted() {
    let h = harness();
    let mine = h.attach(CLIENT).await;
    let tok = h.token(CLIENT);
    h.gw.deliver_intent(
        intent("i1", i::IntentKind::Open, "plugin:manager"),
        to_caller(&tok),
    )
    .unwrap();
    until("the intent", || {
        (h.intents(CLIENT, mine) == ["i1"]).then_some(())
    })
    .await;
    for id in ["i1", "from-a-reply"] {
        let d = i::DeclineRemote {
            intent: id.into(),
            reason: i::DeclineReason::NoRoom as i32,
            detail: "80 columns".into(),
        };
        h.chunk(CLIENT, mine, "intents.decline", d.encode_to_vec());
    }
    let got = until("both declines", || {
        let d = h.heard.declined.lock().unwrap().clone();
        (d.len() == 2).then_some(d)
    })
    .await;
    assert_eq!(
        got[0],
        Declined {
            client: a(CLIENT),
            intent: "i1".into(),
            from: Some("plugin:manager".into()),
            reason: i::DeclineReason::NoRoom,
            detail: "80 columns".into(),
            count: 1,
        }
    );
    // An intent this gateway did not deliver (one in a command reply):
    // its sender knows the id.
    assert_eq!(got[1].from, None);
    assert_eq!(got[1].count, 2);
    assert_eq!(h.gw.stats().declined, 2);
}

#[tokio::test(start_paused = true)]
async fn a_report_about_a_plugin_reaches_the_host() {
    let h = harness();
    let mine = h.attach(CLIENT).await;
    let mount = "h7://you/laptop/plugin/manager/ui/panel";
    let refused = pb::diagnostics::ReportRemote {
        kind: "unknown_ui_component".into(),
        detail: "sparkline".into(),
        address: Some(mount.into()),
        plugin: Some("manager".into()),
    };
    // Not about a plugin: it goes to server.log, not to the host.
    let other = pb::diagnostics::ReportRemote {
        kind: "unknown_enum".into(),
        detail: "ThreadState:7".into(),
        address: None,
        plugin: None,
    };
    h.chunk(CLIENT, mine, "diagnostics.report", other.encode_to_vec());
    h.chunk(CLIENT, mine, "diagnostics.report", refused.encode_to_vec());
    let got = until("the report", || {
        h.heard.reported.lock().unwrap().first().cloned()
    })
    .await;
    assert_eq!(
        got,
        Reported {
            client: a(CLIENT),
            plugin: "manager".into(),
            kind: "unknown_ui_component".into(),
            detail: "sparkline".into(),
            address: Some(mount.into()),
        }
    );
    settle().await;
    assert_eq!(h.heard.reported.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_closed_view_reaches_the_host() {
    let h = harness();
    let mine = h.attach(CLIENT).await;
    let view = i::View {
        kind: i::ViewKind::Mount as i32,
        plugin: Some("manager".into()),
        mount: Some("panel.plugins".into()),
        ..Default::default()
    };
    let closed = i::ClosedRemote {
        view: Some(view.clone()),
    };
    h.chunk(CLIENT, mine, "intents.closed", closed.encode_to_vec());
    let got = until("the close", || {
        h.heard.closed.lock().unwrap().first().cloned()
    })
    .await;
    assert_eq!(got, (a(CLIENT), view));
}

#[tokio::test(start_paused = true)]
async fn a_session_end_reaches_the_host() {
    let h = harness();
    h.attach(CLIENT).await;
    h.attach(OTHER).await;
    h.gw.client_gone(&a(CLIENT));
    until("the end", || {
        (h.heard.ended.lock().unwrap().as_slice() == [a(CLIENT)]).then_some(())
    })
    .await;
    // A quick reconnect keeps the window: no end is reported for it.
    h.gw.client_gone(&a(OTHER));
    h.attach(OTHER).await;
    until("the old session to end", || {
        (h.gw.stats().ended == 2).then_some(())
    })
    .await;
    settle().await;
    assert_eq!(h.heard.ended.lock().unwrap().as_slice(), [a(CLIENT)]);
}
