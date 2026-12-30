#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `catalog.follow_route` (routes spec 6.5): a thread that moved another
//! way than `select` names its route, and `Selection` follows it.

use std::sync::Arc;

use h7_identity::Level;
use h7_services_api::pb::catalog as c;
use h7_services_api::pb::thread as t;
use h7_services_host::own_log::read_all;
use h7_services_host::testing::{FakeOutbound, TestEnv, unary};
use h7_services_host::{CallCtx, Hosted};
use h7_store::store::Store;
use h7_svc_catalog::{Builtins, Catalog, TomlSettings};
use prost::Message;

const THREAD: &str = "h7://you/laptop/thread/t1";

struct Fixture {
    env: TestEnv,
    store: Arc<Store>,
    svc: Catalog,
}

async fn fixture() -> Fixture {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Catalog::new(
        &env.node,
        Arc::clone(&store),
        Builtins::default(),
        Arc::new(TomlSettings::new(env.home())),
        None,
    )
    .unwrap();
    for (id, models) in [("claude", ["opus", "haiku"]), ("codex", ["gpt", "mini"])] {
        let models = models
            .iter()
            .enumerate()
            .map(|(n, m)| c::ModelEntry {
                id: (*m).into(),
                label: m.to_uppercase(),
                default: n == 1,
                ..Default::default()
            })
            .collect();
        let offer = c::ProviderSetEvent {
            id: id.into(),
            label: id.to_uppercase(),
            enabled: true,
            models,
            ..Default::default()
        };
        svc.offer_provider(offer).await.unwrap();
    }
    Fixture { env, store, svc }
}

fn route(backend: &str, model: Option<&str>) -> t::Route {
    t::Route {
        backend: backend.into(),
        model: model.map(Into::into),
        account: None,
    }
}

fn follow(r: t::Route, mode: Option<&str>, effort: Option<&str>) -> c::FollowRouteRequest {
    c::FollowRouteRequest {
        thread: THREAD.into(),
        route: Some(r),
        mode: mode.map(Into::into),
        effort: effort.map(Into::into),
    }
}

impl Fixture {
    async fn call(&self, ctx: &CallCtx, method: &str, req: impl Message) -> Result<(), String> {
        unary(self.svc.dispatch(ctx, method, &req.encode_to_vec()))
            .await
            .map(|_| ())
            .map_err(|e| e.code)
    }

    /// Every `catalog.selected`, oldest first.
    async fn selected(&self) -> Vec<c::SelectedEvent> {
        let log = read_all(&self.store, self.svc.log(), 10_000).await.unwrap();
        log.iter()
            .filter(|e| e.entry.kind == "catalog.selected")
            .map(|e| c::SelectedEvent::decode(e.entry.payload.as_ref()).unwrap())
            .collect()
    }

    async fn last(&self) -> c::SelectedEvent {
        self.selected().await.pop().expect("a selection")
    }
}

fn picked(s: &c::SelectedEvent) -> (String, String, Vec<(String, String)>) {
    let mut options: Vec<_> = s
        .options
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    options.sort();
    (s.provider.clone(), s.model.clone(), options)
}

fn want(
    provider: &str,
    model: &str,
    options: &[(&str, &str)],
) -> (String, String, Vec<(String, String)>) {
    let options = options
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    (provider.into(), model.into(), options)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_caller_moves_the_selection() {
    let f = fixture().await;
    let i0 = f.env.i0(&["catalog:follow"]);
    let req = follow(route("codex", Some("gpt")), Some("default"), Some("high"));
    f.call(&i0, "follow_route", req).await.unwrap();
    assert_eq!(
        picked(&f.last().await),
        want("codex", "gpt", &[("effort", "high"), ("mode", "default")])
    );
    // The same route again writes nothing.
    let req = follow(route("codex", Some("gpt")), None, None);
    f.call(&i0, "follow_route", req).await.unwrap();
    assert_eq!(f.selected().await.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_options_stay_with_the_model_and_go_with_a_new_provider() {
    let f = fixture().await;
    let to = route("claude", Some("opus"));
    f.svc
        .follow(follow(to.clone(), Some("plan"), Some("low")))
        .await
        .unwrap();
    // A mode alone: the effort stays.
    f.svc
        .follow(follow(to, Some("default"), None))
        .await
        .unwrap();
    assert_eq!(
        picked(&f.last().await),
        want("claude", "opus", &[("effort", "low"), ("mode", "default")])
    );
    // Another provider, no model: its default, and no options carried.
    f.svc
        .follow(follow(route("codex", None), None, None))
        .await
        .unwrap();
    assert_eq!(picked(&f.last().await), want("codex", "mini", &[]));
    let account = t::Route {
        account: Some("work".into()),
        ..route("codex", Some("mini"))
    };
    f.svc.follow(follow(account, None, None)).await.unwrap();
    assert_eq!(f.last().await.account.as_deref(), Some("work"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_route_follow_needs_a_route_and_a_thread() {
    let f = fixture().await;
    let mut req = follow(route("codex", None), None, None);
    req.route = None;
    let e = f.svc.follow(req).await.unwrap_err();
    assert_eq!(e.code, "h7/bad_argument");
    let mut req = follow(route("codex", None), None, None);
    req.thread = "not an address".into();
    let e = f.svc.follow(req).await.unwrap_err();
    assert_eq!(e.code, "h7/bad_argument");
    assert!(f.selected().await.is_empty());
}

/// A pick across providers on a busy thread: the thread keeps the route
/// waiting and answers `swapped`, so the model goes with it and no
/// `set_model` reaches the backend it is leaving.
#[tokio::test(flavor = "multi_thread")]
async fn a_pick_across_providers_on_a_busy_thread_sends_no_set_model() {
    let f = fixture().await;
    let out = FakeOutbound::answering(|_, method, _| match method {
        "swap_backend" => Ok(t::SwapBackendReply { swapped: true }.encode_to_vec()),
        _ => Ok(Vec::new()),
    });
    let tools = ["catalog:select", "thread:control"];
    let ctx = f.env.ctx_out(
        "thread/t1",
        f.env.limits(Level::I1, &tools, false),
        out.clone(),
    );
    let req = c::SelectRequest {
        thread: THREAD.into(),
        provider: Some("codex".into()),
        model: Some("gpt".into()),
        ..Default::default()
    };
    f.call(&ctx, "select", req).await.unwrap();
    let methods: Vec<String> = out.calls().into_iter().map(|(_, m, _)| m).collect();
    assert_eq!(methods, ["swap_backend"]);
}
