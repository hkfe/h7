#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 8 Task 15: the node types generated from server/services/schema,
//! the tree's own log kinds, and the client-protocol Value.

use std::collections::BTreeMap;
use std::sync::Arc;

use bytes::Bytes;
use h7_gateway::kinds::{
    DEFAULT_PROMPT_TIMEOUT_MS, KINDS, TreeKinds, node_types, value_from_pb, value_to_pb,
};
use h7_kernel::Address;
use h7_services_api::{pb, registry};
use h7_statetree::derive::{Deriver, Derivers};
use h7_statetree::replicator::{Replicator, ReplicatorConfig};
use h7_statetree::schema::{Lifetime, Visibility};
use h7_statetree::testing::fake_entry_source;
use h7_statetree::traits::TreeRead;
use h7_statetree::{Value, ValueKind};
use prost::Message;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

/// Every node of every service has a node type, and the gateway's
/// lifetime rule holds: the tree is rebuilt from the logs, so every node
/// is Derived, except client, which lives only as long as its session.
#[test]
fn every_schema_node_has_a_node_type() {
    let t = node_types().unwrap();
    assert_eq!(
        t.iter().count(),
        registry::NODES.len(),
        "every service's nodes, not only tree's"
    );
    for n in registry::NODES {
        assert!(t.for_name(n.node).is_some(), "{} is missing", n.node);
    }
    // Presence, plugin UI mounts and accents (spec 9.6), and the server's
    // ready update are live.
    const LIVE: [&str; 4] = ["client", "ui", "accent", "server"];
    for kind in LIVE {
        assert_eq!(t.for_kind(kind).unwrap().lifetime, Lifetime::Ephemeral);
    }
    for n in t.iter().filter(|n| !LIVE.contains(&n.kind)) {
        assert_eq!(n.lifetime, Lifetime::Derived, "{} is not derived", n.name);
    }
}

/// A plugin's ask opens a live Prompt under its own Plugin node (contract
/// spec 5.4): the plugin host writes it with `set_ephemeral` and removes
/// it after. Under a thread a Prompt still comes from the log, and a live
/// write there is refused.
#[tokio::test]
async fn a_prompt_under_a_plugin_is_live_and_under_a_thread_is_derived() {
    let t = node_types().unwrap();
    let asked = a("h7://you/laptop/plugin/git/prompt/ask-1");
    let logged = a("h7://you/laptop/thread/1/prompt/p1");
    assert_eq!(t.for_addr(&asked).unwrap().lifetime, Lifetime::Ephemeral);
    assert_eq!(t.for_addr(&asked).unwrap().name, "Prompt");
    assert_eq!(t.for_addr(&logged).unwrap().lifetime, Lifetime::Derived);

    let rep = Replicator::new(
        t,
        Derivers::new(),
        fake_entry_source(),
        ReplicatorConfig::default(),
    );
    for (prop, value) in [
        ("question", Value::from("Sure?")),
        ("choices", Value::List(vec!["yes".into(), "no".into()])),
        ("form", Value::I64(1)),
        ("client", Value::Addr(a("h7://you/laptop/client/c1"))),
        ("deadline_ms", Value::Time(9)),
        ("status", Value::from("open")),
    ] {
        rep.set_ephemeral(&asked, prop, value).unwrap();
    }
    assert_eq!(rep.read().get(&asked, "status"), Some(&Value::from("open")));
    // Live state is never checkpointed.
    assert!(rep.image().nodes.iter().all(|n| n.addr != asked));
    rep.remove_ephemeral(&asked).unwrap();
    assert!(!rep.read().exists(&asked));
    assert!(
        rep.set_ephemeral(&logged, "status", Value::from("open"))
            .is_err()
    );
}

/// The gateway's build.rs turns schema props into node types. A prop is
/// server-only when it says so, else it takes its node's visibility, and
/// its coalesce flag passes through, and a dynamic `tree.Value` prop takes
/// any kind of value. A wrong visibility sends server-only data
/// (Thread.session_id) to every client; a wrong kind on a dynamic prop
/// makes the deriver refuse its writes.
#[test]
fn every_schema_prop_keeps_its_visibility_coalesce_and_dynamic_kind_in_the_tree() {
    let schema = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../services/schema");
    let ir = h7_services_gen::build::load_checked(&schema, &schema.join("fields.lock")).unwrap();
    let t = node_types().unwrap();
    let to_tree = |v: h7_services_gen::model::Visibility| match v {
        h7_services_gen::model::Visibility::Replicated => Visibility::Replicated,
        h7_services_gen::model::Visibility::ServerOnly => Visibility::ServerOnly,
    };
    let is_dynamic = |ty: &h7_services_gen::types::TypeRef| {
        matches!(ty, h7_services_gen::types::TypeRef::Named { service, name }
            if service.as_deref() == Some("tree") && name == "Value")
    };
    let (mut server_only, mut coalesced, mut dynamic) = (0, 0, 0);
    for svc in &ir.services {
        for node in &svc.nodes {
            let ty = t
                .for_name(&node.name)
                .unwrap_or_else(|| panic!("{} has no node type", node.name));
            assert_eq!(ty.visibility, to_tree(node.visibility), "{}", node.name);
            let msg = svc.message(&node.message).unwrap();
            assert_eq!(ty.props.len(), msg.fields.len(), "{}", node.name);
            for f in &msg.fields {
                let p = ty
                    .prop(&f.name)
                    .unwrap_or_else(|| panic!("{}.{} is missing", node.name, f.name));
                let want = to_tree(f.visibility.unwrap_or(node.visibility));
                assert_eq!(p.visibility, want, "{}.{} visibility", node.name, f.name);
                assert_eq!(p.coalesce, f.coalesce, "{}.{} coalesce", node.name, f.name);
                if is_dynamic(&f.ty.ty) {
                    assert_eq!(p.kind, ValueKind::Any, "{}.{} kind", node.name, f.name);
                    dynamic += 1;
                }
                server_only += usize::from(want == Visibility::ServerOnly);
                coalesced += usize::from(f.coalesce);
            }
        }
    }
    // The schema has each kind of prop, so every rule is exercised.
    assert!(server_only > 0 && coalesced > 0 && dynamic > 0);
}

/// The deriver's name is hashed into the tree's rules. A checkpoint with
/// other rules is dropped, so a changed name rebuilds the whole tree at
/// startup and invalidates every client mark.
#[test]
fn the_tree_kinds_identity_never_changes() {
    assert_eq!(TreeKinds.name(), "h7_gateway::kinds::TreeKinds");
}

#[test]
fn the_tree_kinds_are_plan_5_log_kinds() {
    assert_eq!(TreeKinds.kinds(), &KINDS[..]);
    for k in KINDS {
        let e =
            registry::event_by_log_kind(k).unwrap_or_else(|| panic!("{k} is not a logged event"));
        assert_eq!(e.service, "tree");
    }
}

#[test]
fn values_round_trip_through_the_client_protocol() {
    let mut m = BTreeMap::new();
    m.insert(
        "k".to_owned(),
        Value::List(vec![Value::U64(1), Value::Str("x".into())]),
    );
    for v in [
        Value::Null,
        Value::Bool(false),
        Value::I64(-3),
        Value::U64(0),
        Value::U64(3),
        Value::F64(0.5),
        Value::Str(String::new()),
        Value::Str("s".into()),
        Value::Bytes(Bytes::from_static(b"b")),
        Value::Addr(a("h7://you/laptop/thread/1")),
        Value::Time(9),
        Value::List(Vec::new()),
        Value::Map(BTreeMap::new()),
        Value::Map(m),
    ] {
        let pbv = value_to_pb(&v);
        let back = pb::tree::Value::decode(pbv.encode_to_vec().as_slice()).unwrap();
        assert_eq!(value_from_pb(&back), v);
    }
    let bad = pb::tree::Value {
        addr: Some("not an address".into()),
        ..Default::default()
    };
    assert_eq!(value_from_pb(&bad), Value::Null);
    let two = pb::tree::Value {
        flag: Some(true),
        int: Some(1),
        ..Default::default()
    };
    assert_eq!(
        value_from_pb(&two),
        Value::Bool(true),
        "the first field wins"
    );
    assert_eq!(
        value_from_pb(&pb::tree::Value::default()),
        Value::Null,
        "no field set is Null"
    );
}

async fn derived(entries: &[(&str, Vec<u8>, u64)]) -> Replicator {
    let src = fake_entry_source();
    let t = a("h7://you/laptop/thread/1");
    for (kind, payload, time) in entries {
        src.append(&t, kind, payload.clone(), *time);
    }
    let mut d = Derivers::new();
    d.add(Arc::new(TreeKinds));
    let rep = Replicator::new(node_types().unwrap(), d, src, ReplicatorConfig::default());
    rep.appended(&t);
    rep.drain().await.unwrap();
    assert_eq!(rep.stats().errors, 0, "{:?}", rep.stats().last_error);
    rep
}

#[tokio::test]
async fn prompts_open_and_close_from_the_log() {
    let open = pb::tree::PromptOpenEvent {
        id: "p1".into(),
        question: "Allow?".into(),
        choices: vec!["yes".into(), "no".into()],
        timeout_ms: None,
    };
    let closed = pb::tree::PromptClosedEvent {
        id: "p1".into(),
        outcome: "answered".into(),
        answer: Some("yes".into()),
        by: Some("h7://you/laptop/client/tui-1".into()),
    };
    let rep = derived(&[("tree.prompt_open", open.encode_to_vec(), 1000)]).await;
    let p = a("h7://you/laptop/thread/1/prompt/p1");
    {
        let tree = rep.read();
        assert_eq!(tree.get(&p, "status"), Some(&Value::from("open")));
        assert_eq!(
            tree.get(&p, "deadline_ms"),
            Some(&Value::Time(1000 + DEFAULT_PROMPT_TIMEOUT_MS))
        );
        assert_eq!(
            tree.get(&p, "choices"),
            Some(&Value::List(vec!["yes".into(), "no".into()]))
        );
    }
    let rep = derived(&[
        ("tree.prompt_open", open.encode_to_vec(), 1000),
        ("tree.prompt_closed", closed.encode_to_vec(), 2000),
    ])
    .await;
    let tree = rep.read();
    assert_eq!(tree.get(&p, "status"), Some(&Value::from("answered")));
    assert_eq!(tree.get(&p, "answer"), Some(&Value::from("yes")));
    assert_eq!(
        tree.get(&p, "answered_by"),
        Some(&Value::Addr(a("h7://you/laptop/client/tui-1")))
    );
}

#[tokio::test]
async fn a_prompt_timeout_sets_the_deadline() {
    let open = pb::tree::PromptOpenEvent {
        id: "p2".into(),
        question: "Go?".into(),
        choices: Vec::new(),
        timeout_ms: Some(30),
    };
    let rep = derived(&[("tree.prompt_open", open.encode_to_vec(), 100)]).await;
    let tree = rep.read();
    assert_eq!(
        tree.get(&a("h7://you/laptop/thread/1/prompt/p2"), "deadline_ms"),
        Some(&Value::Time(130))
    );
}

#[tokio::test]
async fn a_notice_node_carries_its_problem() {
    let problem = pb::problems::Problem {
        code: "h7/backend_limited".into(),
        message: "m".into(),
        from: "server".into(),
        ..Default::default()
    };
    let notice = pb::tree::NoticeEvent {
        id: "n1".into(),
        level: "warn".into(),
        code: "h7/limited".into(),
        message: "m".into(),
        next: String::new(),
        problem: Some(problem.clone()),
    };
    let rep = derived(&[("tree.notice", notice.encode_to_vec(), 5)]).await;
    let tree = rep.read();
    let node = a("h7://you/laptop/thread/1/notice/n1");
    assert_eq!(tree.get(&node, "code"), Some(&Value::from("h7/limited")));
    let Some(Value::Bytes(b)) = tree.get(&node, "problem") else {
        panic!("no problem prop")
    };
    assert_eq!(pb::problems::Problem::decode(b.as_ref()).unwrap(), problem);
}

#[tokio::test]
async fn notices_come_and_go() {
    let notice = pb::tree::NoticeEvent {
        id: "n1".into(),
        level: "warn".into(),
        code: "h7/x".into(),
        message: "m".into(),
        next: "do".into(),
        problem: None,
    };
    let cleared = pb::tree::NoticeClearedEvent { id: "n1".into() };
    let rep = derived(&[("tree.notice", notice.encode_to_vec(), 5)]).await;
    assert_eq!(
        rep.read()
            .get(&a("h7://you/laptop/thread/1/notice/n1"), "at_ms"),
        Some(&Value::Time(5))
    );
    let rep = derived(&[
        ("tree.notice", notice.encode_to_vec(), 5),
        ("tree.notice_cleared", cleared.encode_to_vec(), 6),
    ])
    .await;
    assert!(!rep.read().exists(&a("h7://you/laptop/thread/1/notice/n1")));
}

#[tokio::test]
async fn a_close_with_a_bad_by_leaves_answered_by_unset() {
    let open = pb::tree::PromptOpenEvent {
        id: "p3".into(),
        question: "Allow?".into(),
        choices: Vec::new(),
        timeout_ms: None,
    };
    let closed = pb::tree::PromptClosedEvent {
        id: "p3".into(),
        outcome: "answered".into(),
        answer: Some("yes".into()),
        by: Some("bad".into()),
    };
    let rep = derived(&[
        ("tree.prompt_open", open.encode_to_vec(), 1000),
        ("tree.prompt_closed", closed.encode_to_vec(), 2000),
    ])
    .await;
    let tree = rep.read();
    let p = a("h7://you/laptop/thread/1/prompt/p3");
    assert_eq!(tree.get(&p, "status"), Some(&Value::from("answered")));
    assert_eq!(tree.get(&p, "answer"), Some(&Value::from("yes")));
    assert_eq!(tree.get(&p, "answered_by"), None);
}
