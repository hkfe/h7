#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use h7_gateway::GatewayError;
use h7_gateway::link::{ClientLink, LinkError, ServerLink};
use h7_kernel::gate::Gate;
use h7_kernel::store::BoxFuture;
use h7_kernel::{
    ActorFault, AddrPattern, Address, Behaviour, Body, Ctx, Envelope, Kernel, KernelConfig, Kind,
    Letter,
};
use h7_server::clients::{Route, RouterLink, ToClients, encode_body, gone, refusal, route};
use h7_services_api::pb::common::{Reply, StreamClose, reply::Result as ReplyResult};
use prost::Message;
use tokio::sync::mpsc;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn env(kind: Kind, from: &str, to: &str) -> Envelope {
    Envelope::new(kind, a(from), a(to), Bytes::new())
}

#[test]
fn envelopes_to_the_gateway_go_to_it_and_the_rest_to_the_router() {
    let gw = a("h7://o/n/gateway/main");
    assert_eq!(
        route(
            &gw,
            &env(
                Kind::StreamOpen,
                "h7://o/n/client/t",
                "h7://o/n/gateway/main"
            )
        ),
        Route::Gateway
    );
    assert_eq!(
        route(
            &gw,
            &env(Kind::Call, "h7://o/n/client/t", "h7://o/n/svc/commands")
        ),
        Route::Router
    );
    assert_eq!(
        route(
            &gw,
            &env(Kind::Call, "h7://o/n/client/t", "h7://o/n/thread/1")
        ),
        Route::Router
    );
}

#[test]
fn refusals_answer_calls_and_opens_with_the_code() {
    let err = GatewayError::Refused {
        code: "h7/grant_missing",
        message: "no grant".into(),
    };
    let call = env(Kind::Call, "h7://o/n/client/t", "h7://o/n/svc/commands");
    let ans = refusal(&call, &err).unwrap();
    assert_eq!(
        (ans.kind, ans.cause, &ans.to, &ans.from),
        (Kind::Reply, Some(call.id), &call.from, &call.to)
    );
    let Some(ReplyResult::Error(e)) = Reply::decode(ans.payload.as_ref()).unwrap().result else {
        panic!("not an error")
    };
    assert_eq!(e.code, "h7/grant_missing");
    let open = env(
        Kind::StreamOpen,
        "h7://o/n/client/t",
        "h7://o/n/gateway/main",
    );
    let ans = refusal(&open, &err).unwrap();
    assert_eq!(ans.kind, Kind::StreamClose);
    assert_eq!(
        StreamClose::decode(ans.payload.as_ref())
            .unwrap()
            .error
            .unwrap()
            .code,
        "h7/grant_missing"
    );
    assert!(
        refusal(
            &env(Kind::Cancel, "h7://o/n/client/t", "h7://o/n/svc/x"),
            &err
        )
        .is_none()
    );
}

#[test]
fn bodies_encode_wire_and_framing_values_only() {
    assert_eq!(
        encode_body(&Body::wire(Bytes::from_static(b"abc"))).unwrap(),
        Bytes::from_static(b"abc")
    );
    let r = Reply {
        result: Some(ReplyResult::Ok(vec![1, 2])),
        ..Default::default()
    };
    assert_eq!(
        encode_body(&Body::local(r.clone())).unwrap(),
        Bytes::from(r.encode_to_vec())
    );
    let err = encode_body(&Body::local(42u32)).unwrap_err();
    assert_eq!(h7_errors::Coded::code(&err), "h7/server_unencodable");
}

#[test]
fn a_client_link_without_a_node_is_down() {
    let link = ToClients::new();
    assert_eq!(
        link.send(env(Kind::Reply, "h7://o/n/svc/x", "h7://o/n/client/t")),
        Err(LinkError::Down)
    );
}

#[test]
fn gone_reports_each_vanished_client_once() {
    let mut seen = BTreeSet::new();
    assert!(gone(&mut seen, &[]).is_empty());
    seen.insert(a("h7://o/n/client/t"));
    seen.insert(a("h7://o/n/client/u"));
    assert_eq!(
        gone(&mut seen, &[]),
        vec![a("h7://o/n/client/t"), a("h7://o/n/client/u")]
    );
    assert!(gone(&mut seen, &[]).is_empty());
}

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

#[tokio::test]
async fn the_server_link_is_the_router() {
    let home = tempfile::tempdir().unwrap();
    let store = h7_store::store::Store::open(h7_store::StoreConfig::new(home.path())).unwrap();
    let kernel = Kernel::start(KernelConfig::new(
        Arc::new(store.logs().clone()),
        Arc::new(AllowAll),
    ))
    .unwrap();
    let thread = a("h7://o/n/thread/7");
    let (tx, mut rx) = mpsc::unbounded_channel();
    kernel.register(
        AddrPattern::exact(&thread),
        Arc::new(move |_: &Address| -> Box<dyn Behaviour> { Box::new(Probe(tx.clone())) }),
    );
    let link = RouterLink::new(kernel.router());
    let mut e = env(Kind::Call, "h7://o/n/gateway/main", "h7://o/n/thread/7");
    e.payload = Bytes::from_static(b"\x0a\x01x");
    link.send(e.clone()).unwrap();
    let got = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.id, e.id);
    assert_eq!(got.payload.as_wire().unwrap(), &e.payload);
    assert_eq!(
        link.send(env(
            Kind::Call,
            "h7://o/n/gateway/main",
            "h7://o/n/nowhere/1"
        )),
        Err(LinkError::Down)
    );
}

/// Takes every envelope the gateway sends a client.
struct Sink;
impl ClientLink for Sink {
    fn send(&self, _env: Envelope) -> Result<(), LinkError> {
        Ok(())
    }
}

/// Contract spec 5.3: a window's `commands.run` reaches the router with
/// the caller the gateway built, never the one the client sent.
#[tokio::test]
async fn a_call_to_the_router_carries_the_gateways_caller() {
    use h7_gateway::GatewayConfig;
    use h7_gateway::codec::encode;
    use h7_gateway::gateway::{Gateway, GatewayDeps};
    use h7_gateway::grants::{ClientGrants, client_limits, gateway_limits};
    use h7_gateway::kinds::{TreeKinds, node_types};
    use h7_gateway::remotes::RemoteServices;
    use h7_identity::{KeyKind, Keypair, Keyring, Tools, TrustedIssuers};
    use h7_server::clients::{ToGateway, system_clock};
    use h7_services_api::pb;
    use h7_statetree::derive::Derivers;
    use h7_statetree::replicator::{Replicator, ReplicatorConfig, TracingNotices};
    use h7_statetree::source::MemSource;
    use h7_statetree::traits::TreeRead;
    use h7_warden::{MemoryBudgets, NullAudit, StaticWorkspaces, Warden, WardenConfig};
    use h7_wire::inbox::Deliver;

    const CLIENT: &str = "h7://you/laptop/client/tui-1";
    const COMMANDS: &str = "h7://you/laptop/svc/commands";

    let (home, keys) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let node_key = Arc::new(Keypair::from_seed(KeyKind::Node, &[7; 32]));
    let mut issuers = TrustedIssuers::new();
    issuers.trust(node_key.public());
    let warden = Arc::new(Warden::new(
        issuers,
        Keyring::open(keys.path()).unwrap(),
        Arc::new(StaticWorkspaces::new()),
        Arc::new(MemoryBudgets::new()),
        Arc::new(NullAudit),
        WardenConfig::default(),
    ));
    let ttl = Duration::from_secs(3600);
    let grants = Arc::new(ClientGrants::new(
        node_key.clone(),
        client_limits("you", Tools::All),
        ttl,
    ));

    // The router stub: a kernel whose only actor is the commands service.
    let store = h7_store::store::Store::open(h7_store::StoreConfig::new(home.path())).unwrap();
    let kernel = Kernel::start(KernelConfig::new(
        Arc::new(store.logs().clone()),
        Arc::new(AllowAll),
    ))
    .unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    kernel.register(
        AddrPattern::exact(&a(COMMANDS)),
        Arc::new(move |_: &Address| -> Box<dyn Behaviour> { Box::new(Probe(tx.clone())) }),
    );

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
    let config = GatewayConfig::new(&a("h7://you/laptop")).unwrap();
    let address = config.address.clone();
    let gw = Gateway::new(GatewayDeps {
        config,
        replicator: rep.clone(),
        source: src,
        warden: warden.clone(),
        clients: Arc::new(Sink),
        server: Arc::new(RouterLink::new(kernel.router())),
        grants: grants.clone(),
        own_grant: Arc::new(ClientGrants::new(
            node_key.clone(),
            gateway_limits("you"),
            ttl,
        )),
        services: RemoteServices::new(),
        notices: Arc::new(TracingNotices),
        clock: system_clock(),
    })
    .unwrap();
    gw.spawn();
    let to_gw = ToGateway::new(
        warden,
        grants,
        kernel.router(),
        Arc::new(ToClients::new()),
        system_clock(),
    );
    assert!(to_gw.set_gateway(gw.clone(), address.clone()));

    // The window attaches, so it has a live session.
    let attach = pb::common::Call {
        target: Some(pb::common::call::Target::Method("attach".into())),
        args: pb::gateway::AttachRequest {
            name: "tui".into(),
            client_version: "0.6.0".into(),
        }
        .encode_to_vec(),
    };
    let open = Envelope::new(Kind::StreamOpen, a(CLIENT), address, encode(&attach));
    assert!(to_gw.try_deliver(open).is_ok());
    for _ in 0..500 {
        if rep.read().exists(&a(CLIENT)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(rep.read().exists(&a(CLIENT)), "the window attached");

    // Its commands.run names another window's caller and a guessed token.
    let run = pb::commands::RunRequest {
        line: "/help".into(),
        caller: Some(pb::intents::Caller {
            kind: pb::intents::CallerKind::Window as i32,
            client: Some("h7://you/laptop/client/desk-1".into()),
            thread: None,
            token: "guessed".into(),
        }),
        ..Default::default()
    };
    let call = pb::common::Call {
        target: Some(pb::common::call::Target::Method("run".into())),
        args: run.encode_to_vec(),
    };
    let env = Envelope::new(Kind::Call, a(CLIENT), a(COMMANDS), encode(&call));
    assert!(to_gw.try_deliver(env).is_ok());

    let got = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();
    let call = pb::common::Call::decode(got.payload.as_wire().unwrap().clone()).unwrap();
    let caller = pb::commands::RunRequest::decode(call.args.as_slice())
        .unwrap()
        .caller
        .unwrap();
    assert_eq!(caller.client.as_deref(), Some(CLIENT));
    assert_ne!(caller.token, "guessed");
    assert_eq!(gw.resolve_caller(&caller.token).unwrap().client, a(CLIENT));
    to_gw.detach();
}
