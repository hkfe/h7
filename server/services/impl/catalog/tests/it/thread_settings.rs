#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The thread layer of settings (plugin API v3 spec 11.2): `catalog.set`
//! with `layer = thread` keeps a value in the thread's Selection.options,
//! the value stays when the thread's route changes and a fork starts with
//! it. The settings list says which layers may set each setting and where
//! its value comes from.

use std::collections::BTreeMap;
use std::sync::Arc;

use h7_identity::Level;
use h7_services_api::pb::catalog as c;
use h7_services_api::pb::catalog::{LayerValue, Option as CatOption, OptionKind, SettingLayer};
use h7_services_api::pb::thread as t;
use h7_services_host::own_log::read_all;
use h7_services_host::testing::{FakeOutbound, TestEnv, unary};
use h7_services_host::{CallCtx, Hosted};
use h7_store::store::Store;
use h7_svc_catalog::{Builtins, Catalog, MAX_PER_TURN, PluginOffer, TomlSettings, max_per_turn};
use prost::Message;

const T1: &str = "h7://you/laptop/thread/t1";
const T2: &str = "h7://you/laptop/thread/t2";
const STYLE: &str = "notes/style";
const DAYS: &str = "notes/days";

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

fn layer(l: SettingLayer, value: Option<&str>) -> LayerValue {
    LayerValue {
        layer: l as i32,
        value: value.map(Into::into),
    }
}

/// Claude with two models, and the plugin notes: `style` a thread may
/// set, `days` it may not.
async fn fixture() -> Fixture {
    fixture_with(Builtins::default()).await
}

/// [`fixture`], with H7's own `builtins`.
async fn fixture_with(builtins: Builtins) -> Fixture {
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
    let models = ["opus", "haiku"]
        .iter()
        .enumerate()
        .map(|(n, m)| c::ModelEntry {
            id: (*m).into(),
            label: m.to_uppercase(),
            default: n == 0,
            options: vec![CatOption {
                id: "mode".into(),
                label: "mode".into(),
                kind: OptionKind::Choice as i32,
                choices: vec![choice("default"), choice("plan")],
                default: Some("default".into()),
                enabled: true,
                ..Default::default()
            }],
            ..Default::default()
        })
        .collect();
    let provider = c::ProviderSetEvent {
        id: "claude".into(),
        label: "Claude".into(),
        enabled: true,
        models,
        ..Default::default()
    };
    svc.offer_provider(provider).await.unwrap();
    let style = CatOption {
        id: "style".into(),
        label: "Style".into(),
        kind: OptionKind::Choice as i32,
        choices: vec![choice("short"), choice("long")],
        default: Some("short".into()),
        enabled: true,
        layers: vec![layer(SettingLayer::Thread, None)],
        ..Default::default()
    };
    let days = CatOption {
        id: "days".into(),
        label: "Days".into(),
        kind: OptionKind::Number as i32,
        enabled: true,
        ..Default::default()
    };
    let offer = PluginOffer {
        options: vec![style, days],
        ..Default::default()
    };
    svc.offer_plugins(BTreeMap::from([("notes".to_owned(), offer)]))
        .await
        .unwrap();
    Fixture { env, store, svc }
}

fn set(id: &str, value: &str, l: Option<SettingLayer>, thread: Option<&str>) -> c::SetRequest {
    c::SetRequest {
        id: id.into(),
        value: value.into(),
        layer: l.map(|l| l as i32),
        thread: thread.map(Into::into),
    }
}

impl Fixture {
    fn person(&self) -> CallCtx {
        self.caller(&["catalog:set", "thread:control"])
    }

    fn caller(&self, grants: &[&str]) -> CallCtx {
        let out = FakeOutbound::answering(|_, _, _| Ok(Vec::new()));
        self.env
            .ctx_out("thread/t9", self.env.limits(Level::I1, grants, false), out)
    }

    async fn set(&self, req: c::SetRequest) -> Result<(), String> {
        self.set_as(&self.person(), req).await
    }

    async fn set_as(&self, ctx: &CallCtx, req: c::SetRequest) -> Result<(), String> {
        unary(self.svc.dispatch(ctx, "set", &req.encode_to_vec()))
            .await
            .map(|_| ())
            .map_err(|e| e.code)
    }

    /// The thread names a route, as a thread does when it starts.
    async fn follow(&self, thread: &str, model: &str) {
        let req = c::FollowRouteRequest {
            thread: thread.into(),
            route: Some(t::Route {
                backend: "claude".into(),
                model: Some(model.into()),
                account: None,
            }),
            mode: None,
            effort: None,
        };
        self.svc.follow(req).await.unwrap();
    }

    /// The options of `thread`'s Selection.
    async fn options(&self, thread: &str) -> BTreeMap<String, String> {
        self.svc
            .selection(thread)
            .await
            .unwrap()
            .map(|s| s.options)
            .unwrap_or_default()
    }

    /// The setting `id` as the last settings list has it.
    async fn setting(&self, id: &str) -> CatOption {
        let log = read_all(&self.store, self.svc.log(), 10_000).await.unwrap();
        let e = log
            .iter()
            .rev()
            .find(|e| e.entry.kind == "catalog.settings_set")
            .unwrap();
        let s = c::SettingsSetEvent::decode(e.entry.payload.as_ref()).unwrap();
        s.settings.into_iter().find(|o| o.id == id).unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_value_wins_only_in_that_thread() {
    let f = fixture().await;
    f.follow(T1, "opus").await;
    f.follow(T2, "opus").await;
    f.set(set(STYLE, "short", None, None)).await.unwrap();
    f.set(set(STYLE, "long", Some(SettingLayer::Thread), Some(T1)))
        .await
        .unwrap();
    assert_eq!(
        f.options(T1).await.get(STYLE).map(String::as_str),
        Some("long")
    );
    assert_eq!(f.options(T2).await.get(STYLE), None);
    // The global value is untouched.
    assert_eq!(f.setting(STYLE).await.value.as_deref(), Some("short"));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_setting_that_allows_it_is_set_for_a_thread() {
    let f = fixture().await;
    f.follow(T1, "opus").await;
    let got = f
        .set(set(DAYS, "7", Some(SettingLayer::Thread), Some(T1)))
        .await;
    assert_eq!(got.unwrap_err(), "h7/catalog_disabled");
    // The folder layer is the repo's file: H7 never writes it.
    let got = f
        .set(set(STYLE, "long", Some(SettingLayer::Folder), Some(T1)))
        .await;
    assert_eq!(got.unwrap_err(), "h7/catalog_disabled");
    // A thread with no Selection yet, and no thread at all.
    let got = f
        .set(set(STYLE, "long", Some(SettingLayer::Thread), Some(T2)))
        .await;
    assert_eq!(got.unwrap_err(), "h7/catalog_disabled");
    let got = f
        .set(set(STYLE, "long", Some(SettingLayer::Thread), None))
        .await;
    assert_eq!(got.unwrap_err(), "h7/bad_argument");
    // A value the setting does not take.
    let got = f
        .set(set(STYLE, "huge", Some(SettingLayer::Thread), Some(T1)))
        .await;
    assert_eq!(got.unwrap_err(), "h7/catalog_bad_value");
    assert_eq!(f.options(T1).await.get(STYLE), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_value_needs_thread_control() {
    let f = fixture().await;
    f.follow(T1, "opus").await;
    // catalog:set alone sets the global value, never a thread's.
    let plugin = f.caller(&["catalog:set"]);
    let got = f
        .set_as(
            &plugin,
            set(STYLE, "long", Some(SettingLayer::Thread), Some(T1)),
        )
        .await;
    assert_eq!(got.unwrap_err(), "h7/denied");
    assert_eq!(f.options(T1).await.get(STYLE), None);
    f.set_as(&plugin, set(STYLE, "long", None, None))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_value_stays_when_the_route_changes() {
    let f = fixture().await;
    f.follow(T1, "opus").await;
    f.set(set(STYLE, "long", Some(SettingLayer::Thread), Some(T1)))
        .await
        .unwrap();
    f.follow(T1, "haiku").await;
    let options = f.options(T1).await;
    assert_eq!(options.get(STYLE).map(String::as_str), Some("long"));
    assert_eq!(f.svc.selection(T1).await.unwrap().unwrap().model, "haiku");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fork_starts_with_its_threads_values() {
    let f = fixture().await;
    f.follow(T1, "opus").await;
    f.set(set(STYLE, "long", Some(SettingLayer::Thread), Some(T1)))
        .await
        .unwrap();
    // Forked before the fork names its route: its first Selection takes them.
    f.svc.forked(T2, T1).await.unwrap();
    f.follow(T2, "opus").await;
    assert_eq!(
        f.options(T2).await.get(STYLE).map(String::as_str),
        Some("long")
    );
    // Forked after: its Selection takes them at once, and a value of its
    // own is kept.
    let t3 = "h7://you/laptop/thread/t3";
    f.follow(t3, "opus").await;
    f.svc.forked(t3, T1).await.unwrap();
    assert_eq!(
        f.options(t3).await.get(STYLE).map(String::as_str),
        Some("long")
    );
    f.set(set(STYLE, "short", Some(SettingLayer::Thread), Some(t3)))
        .await
        .unwrap();
    f.svc.forked(t3, T1).await.unwrap();
    assert_eq!(
        f.options(t3).await.get(STYLE).map(String::as_str),
        Some("short")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_settings_list_says_where_each_value_comes_from() {
    let f = fixture().await;
    let style = f.setting(STYLE).await;
    assert_eq!(
        style.layers,
        [
            layer(SettingLayer::Thread, None),
            layer(SettingLayer::Global, None)
        ]
    );
    // The default applies: no origin.
    assert_eq!(style.origin, None);
    f.set(set(STYLE, "long", None, None)).await.unwrap();
    let style = f.setting(STYLE).await;
    assert_eq!(style.origin, Some(SettingLayer::Global as i32));
    assert_eq!(
        style.layers,
        [
            layer(SettingLayer::Thread, None),
            layer(SettingLayer::Global, Some("long"))
        ]
    );
    // A setting no thread may set lists only global.
    let days = f.setting(DAYS).await;
    assert_eq!(days.layers, [layer(SettingLayer::Global, None)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn reset_clears_one_layer() {
    let f = fixture().await;
    f.follow(T1, "opus").await;
    f.set(set(STYLE, "long", None, None)).await.unwrap();
    f.set(set(STYLE, "short", Some(SettingLayer::Thread), Some(T1)))
        .await
        .unwrap();
    f.set(set(STYLE, "", Some(SettingLayer::Thread), Some(T1)))
        .await
        .unwrap();
    assert_eq!(f.options(T1).await.get(STYLE), None);
    assert_eq!(f.setting(STYLE).await.value.as_deref(), Some("long"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_context_cap_reads_the_thread_then_the_global_value() {
    let f = fixture_with(Builtins {
        commands: Vec::new(),
        settings: vec![max_per_turn()],
    })
    .await;
    f.follow(T1, "opus").await;
    f.follow(T2, "opus").await;
    assert_eq!(f.svc.max_per_turn(T1).await.unwrap(), 16, "the default");
    for bad in ["0", "257", "2.5", "many"] {
        let e = f.set(set(MAX_PER_TURN, bad, None, None)).await.unwrap_err();
        assert_eq!(e, "h7/catalog_bad_value", "{bad:?}");
    }
    f.set(set(MAX_PER_TURN, "4", None, None)).await.unwrap();
    f.set(set(
        MAX_PER_TURN,
        "32",
        Some(SettingLayer::Thread),
        Some(T1),
    ))
    .await
    .unwrap();
    assert_eq!(f.svc.max_per_turn(T1).await.unwrap(), 32);
    assert_eq!(f.svc.max_per_turn(T2).await.unwrap(), 4);
}
