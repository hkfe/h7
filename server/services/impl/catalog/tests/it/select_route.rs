#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `catalog.select` moves a thread through `thread.set_route` (routes spec
//! 6.2): one call with the whole route, the picked mode and effort, and
//! the caller. The thread names the route back with `follow_route`, so a
//! pick that moves the thread writes no `selected` of its own. Also the
//! built-in setting `seed_fill` (spec 7.3).

use std::sync::Arc;

use h7_identity::Level;
use h7_services_api::pb::catalog as c;
use h7_services_api::pb::catalog::{Option as CatOption, OptionKind};
use h7_services_api::pb::intents::Caller;
use h7_services_api::pb::thread as t;
use h7_services_api::rt::ServiceError;
use h7_services_host::own_log::read_all;
use h7_services_host::testing::{FakeOutbound, TestEnv, unary};
use h7_services_host::{CallCtx, Hosted};
use h7_store::store::Store;
use h7_svc_catalog::{Builtins, Catalog, SEED_FILL, TomlSettings, seed_fill};
use prost::Message;

const THREAD: &str = "h7://you/laptop/thread/t1";

struct Fixture {
    env: TestEnv,
    store: Arc<Store>,
    svc: Catalog,
}

fn choice(value: &str) -> c::Choice {
    c::Choice {
        value: value.into(),
        label: value.into(),
        ..Default::default()
    }
}

fn option(id: &str, values: &[&str], default: Option<&str>) -> CatOption {
    CatOption {
        id: id.into(),
        label: id.into(),
        kind: OptionKind::Choice as i32,
        choices: values.iter().map(|v| choice(v)).collect(),
        default: default.map(Into::into),
        enabled: true,
        ..Default::default()
    }
}

/// Claude and Codex, each with two models that take a mode, an effort
/// and a style.
async fn fixture(builtins: Builtins) -> Fixture {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Catalog::new(
        &env.node,
        Arc::clone(&store),
        builtins,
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
                default: n == 0,
                options: vec![
                    option("mode", &["default", "plan"], Some("default")),
                    option("effort", &["low", "high"], None),
                    option("style", &["short", "long"], None),
                ],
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

/// A thread that answers `set_route` with `reply` and every other call
/// with nothing.
fn answering(reply: t::SetRouteReply) -> Arc<FakeOutbound> {
    FakeOutbound::answering(move |_, method, _| match method {
        "set_route" => Ok(reply.encode_to_vec()),
        _ => Ok(Vec::new()),
    })
}

fn route(backend: &str, model: &str) -> t::Route {
    t::Route {
        backend: backend.into(),
        model: Some(model.into()),
        account: None,
    }
}

fn select(
    provider: Option<&str>,
    model: Option<&str>,
    options: &[(&str, &str)],
) -> c::SelectRequest {
    c::SelectRequest {
        thread: THREAD.into(),
        provider: provider.map(Into::into),
        model: model.map(Into::into),
        options: options
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
        account: None,
        caller: None,
        keep_login: None,
    }
}

/// The calls the thread got, each with its `set_route` request when it
/// is one.
fn calls(out: &FakeOutbound) -> Vec<(String, Option<t::SetRouteRequest>)> {
    out.calls()
        .into_iter()
        .map(|(to, method, args)| {
            assert_eq!(to.to_string(), THREAD);
            let req = (method == "set_route")
                .then(|| t::SetRouteRequest::decode(args.as_slice()).unwrap());
            (method, req)
        })
        .collect()
}

fn methods(out: &FakeOutbound) -> Vec<String> {
    calls(out).into_iter().map(|(m, _)| m).collect()
}

impl Fixture {
    fn ctx(&self, out: Arc<FakeOutbound>) -> CallCtx {
        self.ctx_with(out, &["catalog:select", "catalog:set", "thread:control"])
    }

    /// A caller holding `tools`.
    fn ctx_with(&self, out: Arc<FakeOutbound>, tools: &[&str]) -> CallCtx {
        self.env
            .ctx_out("thread/t1", self.env.limits(Level::I1, tools, false), out)
    }

    async fn call<R: Message + Default>(
        &self,
        ctx: &CallCtx,
        method: &str,
        req: impl Message,
    ) -> Result<R, ServiceError> {
        let reply = unary(self.svc.dispatch(ctx, method, &req.encode_to_vec())).await?;
        Ok(R::decode(reply.as_slice()).unwrap())
    }

    async fn select(&self, ctx: &CallCtx, req: c::SelectRequest) -> c::SelectReply {
        self.call(ctx, "select", req).await.unwrap()
    }

    /// Every `catalog.selected`, oldest first.
    async fn selected(&self) -> Vec<c::SelectedEvent> {
        let log = read_all(&self.store, self.svc.log(), 10_000).await.unwrap();
        log.iter()
            .filter(|e| e.entry.kind == "catalog.selected")
            .map(|e| c::SelectedEvent::decode(e.entry.payload.as_ref()).unwrap())
            .collect()
    }

    /// The provider `id` as the catalog's last `provider_set` left it.
    async fn provider(&self, id: &str) -> c::ProviderSetEvent {
        let log = read_all(&self.store, self.svc.log(), 10_000).await.unwrap();
        log.iter()
            .rev()
            .filter(|e| e.entry.kind == "catalog.provider_set")
            .map(|e| c::ProviderSetEvent::decode(e.entry.payload.as_ref()).unwrap())
            .find(|p| p.id == id)
            .unwrap()
    }

    /// The thread names the route it runs or waits for, as a thread does
    /// after `set_route` answered.
    async fn follow(&self, r: t::Route, mode: Option<&str>, effort: Option<&str>) {
        let req = c::FollowRouteRequest {
            thread: THREAD.into(),
            route: Some(r),
            mode: mode.map(Into::into),
            effort: effort.map(Into::into),
        };
        self.svc.follow(req).await.unwrap();
    }
}

fn reply(changed: bool, pending: bool, asked: bool) -> t::SetRouteReply {
    t::SetRouteReply {
        changed,
        pending,
        asked,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pick_across_providers_is_one_set_route_with_the_whole_route() {
    let f = fixture(Builtins::default()).await;
    f.follow(route("claude", "opus"), Some("plan"), Some("high"))
        .await;
    let before = f.selected().await.len();
    let out = answering(reply(true, false, false));
    let ctx = f.ctx(out.clone());
    let caller = Caller {
        token: "w1".into(),
        ..Default::default()
    };
    let req = c::SelectRequest {
        caller: Some(caller.clone()),
        ..select(Some("codex"), Some("mini"), &[])
    };
    let got = f.select(&ctx, req).await;
    assert_eq!((got.pending, got.asked), (Some(false), Some(false)));
    let calls = calls(&out);
    let [(method, Some(sent))] = calls.as_slice() else {
        panic!("one set_route: {calls:?}")
    };
    assert_eq!(method, "set_route");
    assert_eq!(sent.route, Some(route("codex", "mini")));
    // The mode and effort picked go with the route, and so does the caller.
    assert_eq!(
        (sent.mode.as_deref(), sent.effort.as_deref()),
        (Some("plan"), Some("high"))
    );
    assert_eq!(sent.caller, Some(caller));
    // The thread names the route back; the catalog writes no pick itself.
    assert_eq!(f.selected().await.len(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pick_on_a_busy_thread_answers_pending_and_the_selection_follows() {
    let f = fixture(Builtins::default()).await;
    f.follow(route("claude", "opus"), None, None).await;
    let out = answering(reply(false, true, false));
    let ctx = f.ctx(out.clone());
    let got = f.select(&ctx, select(Some("codex"), None, &[])).await;
    assert_eq!((got.pending, got.asked), (Some(true), Some(false)));
    assert_eq!(methods(&out), ["set_route"]);
    // The thread then names the waiting route, and Selection shows it.
    f.follow(route("codex", "gpt"), None, None).await;
    let last = f.selected().await.pop().unwrap();
    assert_eq!(
        (last.provider.as_str(), last.model.as_str()),
        ("codex", "gpt")
    );
    // A hook that asks the person answers asked.
    let out = answering(reply(false, true, true));
    let got = f
        .select(&f.ctx(out), select(Some("claude"), None, &[]))
        .await;
    assert_eq!((got.pending, got.asked), (Some(true), Some(true)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mode_pick_while_a_route_waits_goes_to_set_route() {
    let f = fixture(Builtins::default()).await;
    // Selection holds the waiting route, as follow_route left it.
    f.follow(route("codex", "gpt"), None, Some("high")).await;
    let before = f.selected().await.len();
    let out = answering(reply(false, true, false));
    let ctx = f.ctx(out.clone());
    let got = f
        .select(&ctx, select(None, None, &[("mode", "plan")]))
        .await;
    assert_eq!(got.pending, Some(true));
    let calls = calls(&out);
    let [(_, Some(sent))] = calls.as_slice() else {
        panic!("only set_route: {calls:?}")
    };
    assert_eq!(sent.route, Some(route("codex", "gpt")));
    // The waiting request is replaced whole: the effort stays with it.
    assert_eq!(
        (sent.mode.as_deref(), sent.effort.as_deref()),
        (Some("plan"), Some("high"))
    );
    assert_eq!(f.selected().await.len(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mode_pick_on_the_running_route_goes_as_before() {
    let f = fixture(Builtins::default()).await;
    f.follow(route("claude", "opus"), Some("default"), None)
        .await;
    // The thread runs this route and none waits.
    let out = answering(reply(false, false, false));
    let ctx = f.ctx(out.clone());
    let got = f
        .select(
            &ctx,
            select(None, None, &[("mode", "plan"), ("effort", "low")]),
        )
        .await;
    assert_eq!(got.pending, Some(false));
    assert_eq!(methods(&out), ["set_route", "set_effort", "set_mode"]);
    let last = f.selected().await.pop().unwrap();
    assert_eq!(last.options.get("mode").map(String::as_str), Some("plan"));
    assert_eq!(last.options.get("effort").map(String::as_str), Some("low"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pick_the_thread_refuses_is_not_recorded() {
    let f = fixture(Builtins::default()).await;
    f.follow(route("claude", "opus"), None, None).await;
    let before = f.selected().await.len();
    let out = FakeOutbound::answering(|_, _, _| {
        Err(ServiceError::new(
            "h7/thread_route_child",
            "only a top-level thread can move to another backend or account",
            "start a new thread on that backend",
        ))
    });
    let got = f
        .call::<c::SelectReply>(&f.ctx(out), "select", select(Some("codex"), None, &[]))
        .await;
    assert_eq!(got.unwrap_err().code, "h7/thread_route_child");
    assert_eq!(f.selected().await.len(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn seed_fill_outside_its_range_is_refused() {
    let f = fixture(Builtins {
        commands: Vec::new(),
        settings: vec![seed_fill()],
    })
    .await;
    let ctx = f.ctx(answering(reply(false, false, false)));
    let set = |value: &str| c::SetRequest {
        id: SEED_FILL.into(),
        value: value.into(),
        ..Default::default()
    };
    for value in ["0.5", "0.75", "0.9", ""] {
        f.call::<c::SetReply>(&ctx, "set", set(value))
            .await
            .unwrap_or_else(|e| panic!("{value:?}: {e:?}"));
    }
    for value in ["0.49", "0.95", "1", "abc"] {
        let e = f
            .call::<c::SetReply>(&ctx, "set", set(value))
            .await
            .unwrap_err();
        assert_eq!(e.code, "h7/catalog_bad_value", "{value:?}");
    }
    f.call::<c::SetReply>(&ctx, "set", set("0.6"))
        .await
        .unwrap();
    let fill = f.svc.seed_fill().await.unwrap();
    assert!((fill - 0.6).abs() < 1e-9, "{fill}");
}

/// A route with no model: the backend's default.
fn on_default(backend: &str) -> t::Route {
    t::Route {
        backend: backend.into(),
        model: None,
        account: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mode_pick_keeps_a_thread_on_its_backends_default_model() {
    let f = fixture(Builtins::default()).await;
    // The thread names no model; Selection shows the default, opus.
    f.follow(on_default("claude"), Some("default"), None).await;
    assert_eq!(f.selected().await.pop().unwrap().model, "opus");
    let out = answering(reply(false, false, false));
    let got = f
        .select(&f.ctx(out.clone()), select(None, None, &[("mode", "plan")]))
        .await;
    assert_eq!(got.pending, Some(false));
    let calls = calls(&out);
    let Some((_, Some(sent))) = calls.first() else {
        panic!("set_route first: {calls:?}")
    };
    // The route goes as the thread named it, so the pick is no move.
    assert_eq!(sent.route, Some(on_default("claude")));
    assert_eq!(methods(&out), ["set_route", "set_mode"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_keeps_the_other_options_picked_with_it() {
    let f = fixture(Builtins::default()).await;
    f.follow(route("claude", "opus"), None, None).await;
    let out = answering(reply(true, false, false));
    f.select(
        &f.ctx(out),
        select(Some("codex"), Some("mini"), &[("style", "long")]),
    )
    .await;
    // The thread names the route with its mode and effort only.
    f.follow(route("codex", "mini"), Some("default"), None)
        .await;
    let last = f.selected().await.pop().unwrap();
    assert_eq!(
        (last.provider.as_str(), last.model.as_str()),
        ("codex", "mini")
    );
    assert_eq!(last.options.get("style").map(String::as_str), Some("long"));
    // A later follow for another route does not take them.
    f.follow(route("claude", "haiku"), None, None).await;
    let last = f.selected().await.pop().unwrap();
    assert_eq!(last.options.get("style"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_takes_the_window_its_last_turn_ran_with() {
    let f = fixture(Builtins::default()).await;
    let window = |p: &c::ProviderSetEvent, model: &str| {
        p.models
            .iter()
            .find(|m| m.id == model)
            .and_then(|m| m.context_window)
    };
    f.svc
        .window_reported("codex", Some("mini"), 258_400)
        .await
        .unwrap();
    // No model named: the provider's default, gpt.
    f.svc.window_reported("codex", None, 400_000).await.unwrap();
    let codex = f.provider("codex").await;
    assert_eq!(window(&codex, "mini"), Some(258_400));
    assert_eq!(window(&codex, "gpt"), Some(400_000));
    // A later offer keeps them, and a window the provider names wins.
    let mut offer = codex.clone();
    for m in &mut offer.models {
        m.context_window = (m.id == "gpt").then_some(1_000);
    }
    f.svc.offer_provider(offer).await.unwrap();
    let codex = f.provider("codex").await;
    assert_eq!(window(&codex, "mini"), Some(258_400));
    assert_eq!(window(&codex, "gpt"), Some(1_000));
    // Another turn's window does not replace one the provider names.
    f.svc
        .window_reported("codex", Some("gpt"), 5)
        .await
        .unwrap();
    assert_eq!(window(&f.provider("codex").await, "gpt"), Some(1_000));
}

/// `select` of `account` on the provider the thread runs.
fn select_account(account: &str) -> c::SelectRequest {
    c::SelectRequest {
        account: Some(account.into()),
        ..select(None, None, &[])
    }
}

/// Changing a thread's account needs accounts:use besides
/// thread:control (owner decision, 31 Dec): a plugin or agent with
/// thread:control is refused before the thread is asked, and the
/// person's window, which names accounts:use, is not.
#[tokio::test(flavor = "multi_thread")]
async fn a_pick_of_another_account_needs_thread_account() {
    let f = fixture(Builtins::default()).await;
    f.follow(route("claude", "opus"), None, None).await;
    let before = f.selected().await.len();
    let out = answering(reply(true, false, false));
    let got = f
        .call::<c::SelectReply>(&f.ctx(out.clone()), "select", select_account("work"))
        .await;
    let e = got.unwrap_err();
    assert_eq!(e.code, "h7/thread_route_account");
    assert!(e.message.contains("accounts:use"), "{}", e.message);
    assert!(methods(&out).is_empty(), "the thread is not asked");
    assert_eq!(f.selected().await.len(), before);

    // A wildcard grant leaves it out too.
    let got = f
        .call::<c::SelectReply>(
            &f.ctx_with(out.clone(), &["*"]),
            "select",
            select_account("work"),
        )
        .await;
    assert_eq!(got.unwrap_err().code, "h7/thread_route_account");
    assert!(methods(&out).is_empty());

    let tools = ["catalog:select", "thread:control", "accounts:use"];
    let got = f
        .select(&f.ctx_with(out.clone(), &tools), select_account("work"))
        .await;
    assert_eq!(got.pending, Some(false));
    let calls = calls(&out);
    let [(_, Some(sent))] = calls.as_slice() else {
        panic!("one set_route: {calls:?}")
    };
    let want = t::Route {
        account: Some("work".into()),
        ..route("claude", "opus")
    };
    assert_eq!(sent.route, Some(want));
}

/// A pick of a model or options keeps the account, so thread:control
/// alone is enough, also for a thread on an account.
#[tokio::test(flavor = "multi_thread")]
async fn a_pick_that_keeps_the_account_needs_only_thread_control() {
    let f = fixture(Builtins::default()).await;
    let on_work = t::Route {
        account: Some("work".into()),
        ..route("claude", "opus")
    };
    f.follow(on_work, None, None).await;
    let out = answering(reply(true, false, false));
    let got = f
        .select(&f.ctx(out.clone()), select(None, Some("haiku"), &[]))
        .await;
    assert_eq!(got.pending, Some(false));
    let calls = calls(&out);
    let [(_, Some(sent))] = calls.as_slice() else {
        panic!("one set_route: {calls:?}")
    };
    // The pick names no account, so nor does the route: the thread keeps
    // its own. This caller may not change it.
    assert_eq!(sent.route, Some(route("claude", "haiku")));
    assert_eq!(sent.keep_account, Some(true));
    // Nor does it name an agent, so the thread keeps its login.
    assert_eq!(sent.keep_login, Some(true));
    // Back to the default login is another account too.
    let got = f
        .call::<c::SelectReply>(&f.ctx(out.clone()), "select", select_account(""))
        .await;
    assert_eq!(got.unwrap_err().code, "h7/thread_route_account");
    // Who may change it names it, though the name is empty.
    let tools = ["catalog:select", "thread:control", "accounts:use"];
    f.select(&f.ctx_with(out.clone(), &tools), select_account(""))
        .await;
    let calls = self::calls(&out);
    let Some((_, Some(sent))) = calls.last() else {
        panic!("a set_route: {calls:?}")
    };
    assert_eq!(sent.route.as_ref().unwrap().account.as_deref(), Some(""));
    assert_eq!(sent.keep_account, None);
    assert_eq!(sent.keep_login, None);
    // Naming the agent is a word on the login, unless the caller says not.
    for keep_login in [None, Some(true)] {
        let req = c::SelectRequest {
            keep_login,
            ..select(Some("claude"), Some("haiku"), &[])
        };
        f.select(&f.ctx_with(out.clone(), &tools), req).await;
        let calls = self::calls(&out);
        let Some((_, Some(sent))) = calls.last() else {
            panic!("a set_route: {calls:?}")
        };
        assert_eq!(sent.keep_login, keep_login);
    }
}
