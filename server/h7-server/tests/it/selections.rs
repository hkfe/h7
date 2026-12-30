//! The catalog's selection of a thread that moves (`systems::selections`).
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::Arc;

use h7_kernel::Address;
use h7_server::systems::selections::Selections;
use h7_server::systems::services::backend_manifests;
use h7_services_api::pb::{catalog as c, thread as t};
use h7_services_host::follow::Follower;
use h7_services_host::own_log::read_all;
use h7_services_host::testing::TestEnv;
use h7_store::log::NewEntry;
use h7_store::store::Store;
use h7_svc_catalog::{Builtins, Catalog, TomlSettings};
use prost::Message;

const WORK: &str = "claude.k7fm2q9x";

async fn append(store: &Store, thread: &Address, log: Vec<(&str, Vec<u8>)>) {
    for (kind, payload) in log {
        let entry = NewEntry::new(thread.clone(), kind, payload);
        store.logs().append(thread, entry).await.unwrap();
    }
}

fn swapped(from: &str, to: &str) -> (&'static str, Vec<u8>) {
    let ev = t::BackendSwappedEvent {
        from: from.into(),
        backend: to.into(),
        ..Default::default()
    };
    ("thread.backend_swapped", ev.encode_to_vec())
}

fn started(model: &str) -> (&'static str, Vec<u8>) {
    let ev = t::SessionStartedEvent {
        session_id: "s".into(),
        model: model.into(),
        ..Default::default()
    };
    ("thread.session_started", ev.encode_to_vec())
}

fn with_model(from: &str, to: &str, model: &str) -> (&'static str, Vec<u8>) {
    let ev = t::BackendSwappedEvent {
        from: from.into(),
        backend: to.into(),
        model: Some(model.into()),
        ..Default::default()
    };
    ("thread.backend_swapped", ev.encode_to_vec())
}

fn model_changed(model: &str, asked: Option<bool>) -> (&'static str, Vec<u8>) {
    let model = model.into();
    let ev = t::ModelChangedEvent { model, asked };
    ("thread.model_changed", ev.encode_to_vec())
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_move_the_label_is_the_model_the_new_account_reports() {
    let env = TestEnv::new();
    let store = env.store();
    let files = Arc::new(TomlSettings::new(env.home()));
    let catalog = Catalog::new(&env.node, store.clone(), Builtins::default(), files, None);
    let catalog = Arc::new(catalog.unwrap());
    let backends = h7_backend_services::catalog(&backend_manifests().unwrap());
    let sink = Selections::new(catalog.clone(), Arc::new(backends));
    let follower = Follower::new(env.node.clone(), store.clone(), sink);
    let thread = env.addr("thread/1");
    // (what its log says next, the model shown then and its label)
    let rows = [
        (started("claude-sonnet-5-5"), None),
        (swapped("claude", "claude"), None),
        (swapped("claude", WORK), Some(("", None))),
        (
            started("claude-opus-5-5[1m]"),
            Some(("claude-opus-5-5[1m]", Some("opus 5.5"))),
        ),
        // A new chat on the same account.
        (
            swapped(WORK, WORK),
            Some(("claude-opus-5-5[1m]", Some("opus 5.5"))),
        ),
        (swapped(WORK, "codex"), Some(("", None))),
        (started("gpt-x"), Some(("gpt-x", Some("gpt-x")))),
        // Chosen on the thread: what its backend reports then is not shown.
        (
            model_changed("gpt-y", Some(true)),
            Some(("gpt-y", Some("gpt-y"))),
        ),
        (model_changed("gpt-x", None), Some(("gpt-y", Some("gpt-y")))),
        // The model kept for the move is not on that plan: another is set.
        (with_model("codex", WORK, "old"), Some(("old", Some("old")))),
        (model_changed("new", Some(true)), Some(("new", Some("new")))),
        // A new chat on the same account, with a model of its own.
        (with_model(WORK, WORK, "own"), Some(("own", Some("own")))),
    ];
    for (n, (entry, want)) in rows.into_iter().enumerate() {
        append(&store, &thread, vec![entry]).await;
        follower.appended(&thread);
        follower.step().await.unwrap();
        let log = read_all(&store, catalog.log(), 100).await.unwrap();
        let shown = log
            .iter()
            .rfind(|e| e.entry.kind == "catalog.selected")
            .map(|e| c::SelectedEvent::decode(e.entry.payload.as_ref()).unwrap());
        let shown = shown
            .as_ref()
            .map(|s| (&*s.model, s.model_label.as_deref()));
        assert_eq!(shown, want, "entry {n}");
    }
}

/// The follower is new: at the first start after the upgrade it reads the
/// whole log of every thread, also what is older than the user's last pick.
#[tokio::test(flavor = "multi_thread")]
async fn a_pick_made_before_the_upgrade_stays() {
    let env = TestEnv::new();
    let store = env.store();
    let files = Arc::new(TomlSettings::new(env.home()));
    let catalog = Catalog::new(&env.node, store.clone(), Builtins::default(), files, None);
    let catalog = Arc::new(catalog.unwrap());
    let thread = env.addr("thread/1");
    let log = vec![
        started("claude-sonnet-5-5"),
        with_model("claude", "codex", "gpt-a"),
        started("gpt-a"),
        model_changed("gpt-b", None),
    ];
    append(&store, &thread, log).await;
    let pick = c::SelectedEvent {
        thread: thread.to_string(),
        provider: "codex".into(),
        model: "gpt-b".into(),
        options: [("effort".to_owned(), "high".to_owned())].into(),
        ..Default::default()
    };
    let old = vec![("catalog.selected", pick.encode_to_vec())];
    append(&store, catalog.log(), old).await;

    let backends = h7_backend_services::catalog(&backend_manifests().unwrap());
    let sink = Selections::new(catalog.clone(), Arc::new(backends));
    let follower = Follower::new(env.node.clone(), store.clone(), sink);
    follower.appended(&thread);
    follower.step().await.unwrap();
    let log = read_all(&store, catalog.log(), 100).await.unwrap();
    let last = log.iter().rfind(|e| e.entry.kind == "catalog.selected");
    let last = c::SelectedEvent::decode(last.unwrap().entry.payload.as_ref()).unwrap();
    assert_eq!((last.model, last.options), (pick.model, pick.options));
}
