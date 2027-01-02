#![allow(clippy::expect_used, clippy::unwrap_used)]

use crate::support;

use bytes::Bytes;
use h7_errors::Coded;
use h7_kernel::{Address, Body, Envelope, Kind, Letter};
use h7_server::boot::boot;
use h7_server::error::codes;
use h7_server::node::Core;
use h7_server::systems::commands::COMMANDS_CLASSIFY;
use h7_server::systems::services::{HOSTED_ELSEWHERE, ServicesSystem, service_grant};
use h7_server::systems::{ChainClassify, System, all, is_unknown};
use h7_services_api::pb::common::{Call, Reply, call::Target, reply::Result as ReplyResult};
use h7_services_api::registry;
use h7_warden::{Action, Classify, Origin, Paths};
use prost::Message;
use std::collections::BTreeSet;
use support::paired_server;

/// Every schema service that has calls.
fn schema_services() -> BTreeSet<&'static str> {
    registry::METHODS.iter().map(|m| m.service).collect()
}

fn elsewhere(key: &str) -> bool {
    HOSTED_ELSEWHERE.iter().any(|(k, _)| *k == key)
}

#[tokio::test]
async fn every_plan_7_service_is_built_once_from_the_open_store() {
    let home = tempfile::tempdir().unwrap();
    let booted = boot(home.path(), false).unwrap();
    let sys = ServicesSystem::new();
    assert!(
        sys.keys().is_empty(),
        "nothing is built before the store is open"
    );
    assert!(!home.path().join("workspaces.toml").exists());
    let core = Core::open(&booted, |at, parts| sys.parts(at, parts)).unwrap();
    let keys = sys.keys();
    let mut sorted = keys.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), keys.len(), "a service is wired twice");
    assert_eq!(sys.followers().len(), 3, "search, usage and plan limits");
    assert!(sys.classify(&core).is_some());
    assert!(all(&booted).iter().any(|s| s.name() == "services"));
}

/// A schema service with calls is hosted by the services system or named in
/// `HOSTED_ELSEWHERE` with who answers it, never both and never neither, so
/// a service added to the schema cannot be left without a host.
#[tokio::test]
async fn every_schema_service_with_calls_has_exactly_one_host() {
    let home = tempfile::tempdir().unwrap();
    let booted = boot(home.path(), false).unwrap();
    let sys = ServicesSystem::new();
    let _core = Core::open(&booted, |at, parts| sys.parts(at, parts)).unwrap();
    let keys = sys.keys();
    let schema = schema_services();
    for key in &schema {
        let here = keys.contains(key);
        assert!(
            here != elsewhere(key),
            "{key}: hosted here {here}, named elsewhere {}",
            elsewhere(key)
        );
    }
    for key in keys.iter().chain(HOSTED_ELSEWHERE.iter().map(|(k, _)| k)) {
        assert!(
            schema.contains(key),
            "{key} is not a schema service with calls"
        );
    }
}

/// The catalog is hosted, its deriver shapes the tree, and the server can
/// reach it to offer providers.
#[tokio::test]
async fn the_catalog_is_hosted_with_its_deriver() {
    let home = tempfile::tempdir().unwrap();
    let booted = boot(home.path(), false).unwrap();
    let sys = ServicesSystem::new();
    assert!(sys.catalog().is_none());
    let _core = Core::open(&booted, |at, parts| sys.parts(at, parts)).unwrap();
    assert!(sys.catalog().is_some());
    let mut d = h7_statetree::derive::Derivers::new();
    sys.derivers(&mut d);
    for kind in h7_svc_catalog::KINDS {
        assert!(d.handles(kind), "{kind} has no deriver");
    }
}

#[tokio::test]
async fn parts_twice_is_a_coded_start_error() {
    let home = tempfile::tempdir().unwrap();
    let booted = boot(home.path(), false).unwrap();
    let sys = ServicesSystem::new();
    let _core = Core::open(&booted, |at, parts| sys.parts(at, parts)).unwrap();
    let again = tempfile::tempdir().unwrap();
    let booted2 = boot(again.path(), false).unwrap();
    let err = Core::open(&booted2, |at, parts| sys.parts(at, parts))
        .err()
        .expect("a second parts must fail");
    assert_eq!(err.code(), codes::SERVER_START, "{err}");
}

#[tokio::test]
async fn a_service_grant_verifies_and_is_i0_with_only_the_tools_named() {
    let home = tempfile::tempdir().unwrap();
    let booted = boot(home.path(), false).unwrap();
    let core = Core::open(&booted, |_, _| Ok(())).unwrap();
    let grant = service_grant(&core, &["thread:init"]).unwrap();
    let from = core.node.child("svc", "threads").unwrap();
    let to = core.node.child("thread", "t1").unwrap();
    // The node key is a trusted issuer, so the Warden accepts the grant.
    let caller = core
        .warden
        .caller(
            Origin::Local,
            &from,
            &to,
            &grant,
            h7_services_host::now_ms(),
        )
        .expect("a service grant verifies");
    assert!(caller.effective.tools.allows("thread:init"));
    assert!(!caller.effective.tools.allows("files:write"));
    assert_eq!(caller.effective.isolation, h7_identity::Level::I0);
    assert!(caller.effective.workspace.is_none());
}

fn call(to: &Address, method: &str) -> Letter {
    let body = Call {
        target: Some(Target::Method(method.into())),
        args: Vec::new(),
    };
    Envelope::new(
        Kind::Call,
        "h7://o/n/client/t".parse().unwrap(),
        to.clone(),
        Body::wire(Bytes::from(body.encode_to_vec())),
    )
}

#[tokio::test]
async fn the_services_classifier_judges_only_hosted_services() {
    let home = tempfile::tempdir().unwrap();
    let booted = boot(home.path(), false).unwrap();
    let sys = ServicesSystem::new();
    let core = Core::open(&booted, |at, parts| sys.parts(at, parts)).unwrap();
    let c = sys.classify(&core).unwrap();
    let at = |key: &str| core.node.child("svc", key).unwrap();

    let Action::Tool { name, paths, .. } = c.action(&call(&at("notices"), "list")) else {
        panic!("not a tool")
    };
    assert_eq!(name, "notices:read");
    assert!(matches!(paths, Paths::None));

    // Addresses other systems own are passed on, not judged here.
    for key in ["commands", "plugins", "h7_nothing"] {
        assert!(is_unknown(&c.action(&call(&at(key), "list"))), "{key}");
    }
    let thread = core.node.child("thread", "t1").unwrap();
    assert!(is_unknown(&c.action(&call(&thread, "send"))));

    // In the node's order, commands still decides its own calls.
    let chain = ChainClassify::new(vec![
        std::sync::Arc::new(COMMANDS_CLASSIFY) as std::sync::Arc<dyn Classify<Body>>,
        c,
    ]);
    let Action::Tool { name, .. } = chain.action(&call(&at("commands"), "run")) else {
        panic!("not a tool")
    };
    assert_eq!(name, "commands:run");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_client_reaches_a_hosted_service_through_the_warden() {
    let (_home, server, client) = paired_server(11).await;
    // threads (Plan 7 Task 14) is not merged yet: svc/notices `list` instead.
    let notices = server.node.child("svc", "notices").unwrap();
    let answer = client
        .call(
            &notices,
            "list",
            h7_services_api::pb::notices::ListRequest::default().encode_to_vec(),
        )
        .await;
    let reply = Reply::decode(answer.payload.as_ref()).unwrap();
    assert!(
        matches!(reply.result, Some(ReplyResult::Ok(_))),
        "{reply:?}"
    );
    server.stop().await;
}

/// A call to an unknown method, and the error it got back.
async fn probe(
    client: &support::Client,
    to: &Address,
) -> h7_services_api::pb::common::ServiceError {
    let id = client.send(Kind::Call, to, "h7_probe", Vec::new()).await;
    let answer = client.first(id).await;
    assert_eq!(answer.kind, Kind::Reply, "{to}: {answer:?}");
    match Reply::decode(answer.payload.as_ref()).unwrap().result {
        Some(ReplyResult::Error(e)) => e,
        other => panic!("{to}: {other:?}"),
    }
}

/// Every schema service not answered elsewhere has an actor at
/// `svc/<key>` on a running server: an unknown method reaches it and it
/// answers `h7/unknown_method` naming itself. An address nothing hosts is
/// refused by the Warden instead.
#[tokio::test(flavor = "multi_thread")]
async fn every_schema_service_answers_a_paired_client_on_a_running_server() {
    let (_home, server, client) = paired_server(12).await;
    for key in schema_services().into_iter().filter(|k| !elsewhere(k)) {
        let e = probe(&client, &server.node.child("svc", key).unwrap()).await;
        assert_eq!(e.code, "h7/unknown_method", "{key} is not hosted: {e:?}");
        assert!(e.message.contains(key), "{key}: {e:?}");
    }
    let e = probe(&client, &server.node.child("svc", "h7_nothing").unwrap()).await;
    assert_ne!(e.code, "h7/unknown_method", "{e:?}");
    server.stop().await;
}

/// H7's own settings follow the catalog's rules, so none is left out, and
/// the thinking summary, reduced motion, seed fill and the context cap
/// are among them.
#[test]
fn the_builtin_settings_are_published_whole() {
    use h7_server::systems::services::{MOTION_REDUCED, THINKING_SUMMARY, builtins};
    use h7_services_api::catalog_rules::{Place, partition_options};
    use h7_services_api::pb::catalog::OptionKind;
    let settings = builtins().settings;
    let (kept, faults) = partition_options(settings.clone(), Place::Settings);
    assert!(faults.is_empty(), "{faults:?}");
    assert_eq!(kept, settings);
    let summary = kept.iter().find(|o| o.id == THINKING_SUMMARY).unwrap();
    let values: Vec<&str> = summary.choices.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(values, ["visible", "off"]);
    assert_eq!(summary.default.as_deref(), Some("visible"));
    let reduced = kept.iter().find(|o| o.id == MOTION_REDUCED).unwrap();
    assert_eq!(reduced.kind, OptionKind::Toggle as i32);
    assert_eq!(reduced.default.as_deref(), Some("false"));
    // Routes spec 7.3 and 7.8: seed_fill is listed, claude_session_file
    // is config-only.
    let fill = kept.iter().find(|o| o.id == "seed_fill").unwrap();
    assert_eq!(fill.kind, OptionKind::Number as i32);
    assert_eq!(fill.default.as_deref(), Some("0.8"));
    assert!(!kept.iter().any(|o| o.id == "claude_session_file"));
    // Plugin API v3 23.3: the context cap is a number a thread may set.
    let cap = kept
        .iter()
        .find(|o| o.id == "context/max_per_turn")
        .unwrap();
    assert_eq!(cap.kind, OptionKind::Number as i32);
    assert_eq!(cap.default.as_deref(), Some("16"));
    assert!(
        cap.layers
            .iter()
            .any(|l| l.layer == h7_services_api::pb::catalog::SettingLayer::Thread as i32)
    );
}

/// A window that follows the tree sees a notice when it is raised, and sees
/// it go when it is cleared, on the running server.
#[tokio::test(flavor = "multi_thread")]
async fn a_notice_reaches_a_window_at_once_and_goes_when_cleared() {
    use h7_services_api::pb::gateway::{ServerEvent, TreeRequest};
    use h7_services_api::pb::notices as n;
    use std::time::Duration;

    let (_home, server, client) = paired_server(12).await;
    let notices = server.node.child("svc", "notices").unwrap();
    let gateway = server.node.child("gateway", "main").unwrap();
    let follow = TreeRequest {
        pattern: format!("{notices}/**"),
        ..TreeRequest::default()
    };
    let tree = client
        .send(Kind::StreamOpen, &gateway, "tree", follow.encode_to_vec())
        .await;
    assert_eq!(client.first(tree).await.kind, Kind::StreamChunk);

    // The nodes under the service that the window holds now.
    let shown = || {
        let mut nodes = std::collections::BTreeSet::new();
        for e in client.answers(tree) {
            let Some(ReplyResult::Ok(bytes)) = Reply::decode(e.payload.as_ref()).unwrap().result
            else {
                panic!("the tree stream failed: {e:?}")
            };
            let batch = ServerEvent::decode(bytes.as_slice()).unwrap().tree;
            for d in batch.into_iter().flat_map(|b| b.deltas) {
                if let Some(set) = d.set {
                    nodes.insert(set.node);
                }
                if let Some(gone) = d.removed {
                    nodes.remove(&gone.node);
                }
            }
        }
        nodes
    };
    let until = async |there: bool, node: &str| {
        for _ in 0..500 {
            if shown().contains(node) == there {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{node} shown: {}, in {:?}", !there, shown());
    };
    let ok = async |method: &str, args: Vec<u8>| {
        let answer = client.call(&notices, method, args).await;
        match Reply::decode(answer.payload.as_ref()).unwrap().result {
            Some(ReplyResult::Ok(bytes)) => bytes,
            other => panic!("{method}: {other:?}"),
        }
    };

    let raise = n::RaiseRequest {
        level: "warn".into(),
        code: "test/disk_slow".into(),
        message: "the disk is slow".into(),
        next: String::new(),
        problem: None,
    };
    let raised = ok("raise", raise.encode_to_vec()).await;
    let id = n::RaiseReply::decode(raised.as_slice()).unwrap().id;
    let node = notices.child("notice", &id).unwrap().to_string();
    until(true, &node).await;
    ok("clear", n::ClearRequest { id }.encode_to_vec()).await;
    until(false, &node).await;
    server.stop().await;
}
