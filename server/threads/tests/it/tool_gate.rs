#![allow(clippy::unwrap_used, clippy::expect_used)]

//! A plugin tool call from the MCP endpoint passes the thread's gate as a
//! tool call of the thread (plugin API v3 14.1), decided once per call
//! (8.6): when the backend asked about the call first, its answer stands
//! and `tool.check` does not run again.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use h7_backend_contract::Approval;
use h7_kernel::store::BoxFuture;
use h7_kernel::{Address, Body};
use h7_services_api::pb;
use h7_store::catchup::CatchUp;
use h7_threads::approval::gate::{ApprovalHooks, GateRequest, Narrow, OfferChoice, Verdicts};
use h7_threads::kinds::tree;
use h7_threads::msg::{GateTool, Gated, Say, ThreadMsg, ThreadReply};
use prost::Message;
use serde_json::{Value, json};

use crate::approve::{ask_and_wait, reply};
use crate::set_route::{swap, wait_on};
use crate::settings::created_on;
use crate::support::{Rig, a, create, rig, rig_with};

/// A guard that denies every call, counting how often it was asked.
struct Guard {
    runs: Arc<AtomicUsize>,
}

impl ApprovalHooks for Guard {
    fn active(&self, _cwd: &Path) -> bool {
        true
    }

    fn decide(&self, _req: GateRequest, _deadline: Duration) -> BoxFuture<'static, Verdicts> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Verdicts {
                answers: vec![(
                    "guard".into(),
                    Narrow::Deny {
                        reason: "not today".into(),
                    },
                    OfferChoice::default(),
                )],
                ..Verdicts::default()
            }
        })
    }
}

async fn guarded() -> (Rig, Arc<AtomicUsize>) {
    let runs = Arc::new(AtomicUsize::new(0));
    let hooks = Arc::new(Guard { runs: runs.clone() });
    let r = rig_with(move |d| d.with_hooks(hooks)).await;
    (r, runs)
}

fn say(text: &str) -> ThreadMsg {
    ThreadMsg::Say(Say {
        text: text.into(),
        images: vec![],
    })
}

/// The input the fake backend asks about with `ask:<tool>`.
fn asked_input() -> Value {
    json!({"command": "cargo test", "file_path": "src/a.rs"})
}

/// The endpoint's call of `tool` with `input`: the thread's reply, then
/// its decision.
async fn gate(
    r: &mut Rig,
    t: &Address,
    tool: &str,
    input: Value,
    call: Option<&str>,
) -> (ThreadReply, Option<Gated>) {
    let (msg, decided) = GateTool::new(tool.into(), input, call.map(str::to_owned));
    let reply = r.call_body(t, Body::local(msg)).await;
    let reply = reply.take::<ThreadReply>().unwrap();
    let gated = decided.await.ok();
    (reply, gated)
}

/// The backend asked about `tool` and got its answer.
async fn backend_asked(r: &mut Rig, t: &Address, tool: &str) {
    r.call(t, say(&format!("ask:{tool}"))).await;
    r.until("the backend's answer", || {
        !r.host.seen.approvals.lock().unwrap().is_empty()
    })
    .await;
}

fn denied(gated: &Option<Gated>) -> String {
    match gated {
        Some(Gated::Deny { why }) => why.clone(),
        other => panic!("not denied: {other:?}"),
    }
}

#[tokio::test]
async fn an_mcp_call_the_backend_asked_about_takes_its_answer() {
    let (mut r, runs) = guarded().await;
    let t = a("h7://you/laptop/thread/1");
    r.call(&t, create("x")).await;
    backend_asked(&mut r, &t, "mcp__h7__notes_search").await;
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    let (reply, gated) = gate(&mut r, &t, "notes.search", asked_input(), None).await;
    assert_eq!(reply, ThreadReply::Accepted);
    assert!(denied(&gated).contains("not today"), "{gated:?}");
    assert_eq!(runs.load(Ordering::SeqCst), 1, "tool.check ran once");
    assert_eq!(r.host.seen.approvals.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_mcp_call_with_the_backends_tool_use_id_is_decided_once() {
    let (mut r, runs) = guarded().await;
    let t = a("h7://you/laptop/thread/2");
    r.call(&t, create("x")).await;
    // The fake backend asks with tool use id `tu1`.
    backend_asked(&mut r, &t, "mcp__h7__notes_search").await;
    // Another input, so only the id ties the two.
    let (_, gated) = gate(&mut r, &t, "notes.search", json!({}), Some("tu1")).await;
    assert!(denied(&gated).contains("not today"), "{gated:?}");
    assert_eq!(runs.load(Ordering::SeqCst), 1, "tool.check ran once");
}

#[tokio::test]
async fn an_mcp_call_nobody_asked_about_passes_the_gate_once() {
    let (mut r, runs) = guarded().await;
    let t = a("h7://you/laptop/thread/3");
    r.call(&t, create("x")).await;
    let (reply, gated) = gate(&mut r, &t, "notes.search", json!({"q": "tea"}), None).await;
    assert_eq!(reply, ThreadReply::Accepted);
    assert!(denied(&gated).contains("guard: not today"), "{gated:?}");
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    // A second call is another call: asked again.
    gate(&mut r, &t, "notes.search", json!({"q": "tea"}), None).await;
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    assert!(
        r.host.seen.approvals.lock().unwrap().is_empty(),
        "the decision goes to the endpoint, not the backend"
    );
}

/// The ids of the cards open in thread `t`.
async fn open_cards(r: &Rig, t: &Address) -> Vec<String> {
    let CatchUp::Entries { entries, .. } = r
        .store
        .logs()
        .catch_up(t, 0, h7_kernel::genesis_hash(t), 10_000)
        .await
        .unwrap()
    else {
        panic!("entries")
    };
    (entries.iter())
        .filter(|e| e.entry.kind == tree::PROMPT_OPEN)
        .map(|e| pb::tree::PromptOpenEvent::decode(e.entry.payload.as_ref()).unwrap())
        .map(|open| open.id)
        .collect()
}

#[tokio::test]
async fn the_persons_answer_on_the_card_decides_the_mcp_call() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/4");
    r.call(&t, create("x")).await;
    let (msg, decided) = GateTool::new("notes.search".into(), json!({"q": "tea"}), None);
    let reply = r.call_body(&t, Body::local(msg)).await;
    assert_eq!(reply.take::<ThreadReply>().unwrap(), ThreadReply::Accepted);
    // No rule covers it: a card opens, as for any tool call, before the
    // thread answers the endpoint.
    let cards = open_cards(&r, &t).await;
    assert_eq!(cards.len(), 1, "one card");
    let args = pb::prompt::ReplyRequest {
        prompt: t.child("prompt", &cards[0]).unwrap().to_string(),
        answer: Some("allow".into()),
        by: None,
        timed_out: false,
    };
    let call = pb::common::Call {
        target: Some(pb::common::call::Target::Method("reply".into())),
        args: args.encode_to_vec(),
    };
    r.call_body(&t, Body::wire(call.encode_to_vec())).await;
    let gated = decided.await.unwrap();
    assert_eq!(gated, Gated::Allow { input: None });
    assert!(r.host.seen.approvals.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_thread_never_created_takes_no_mcp_call() {
    let (mut r, runs) = guarded().await;
    let t = a("h7://you/laptop/thread/5");
    let (reply, gated) = gate(&mut r, &t, "notes.search", json!({}), None).await;
    assert!(matches!(reply, ThreadReply::Failed { .. }), "{reply:?}");
    assert_eq!(gated, None, "no decision: the endpoint denies");
    assert_eq!(runs.load(Ordering::SeqCst), 0);
}

#[test]
fn a_backend_answer_reads_as_the_gates_decision() {
    assert_eq!(Gated::of(&Approval::Allow), Gated::Allow { input: None });
    let edited = json!({"q": "tea"});
    assert_eq!(
        Gated::of(&Approval::AllowEdited(edited.clone())),
        Gated::Allow {
            input: Some(edited)
        }
    );
    assert_eq!(
        Gated::of(&Approval::Deny("no".into())),
        Gated::Deny { why: "no".into() }
    );
}

/// One plugin tool call gets one look from the gate on every backend
/// (plan: decided once per backend; spec 14.1.6). Each look here is a
/// `tool.check` run, as a card would be.
///
/// - `all` (Claude): the backend's own ask is the look. The endpoint does
///   not gate the call on such a backend (h7-server's endpoint tests).
/// - `asked`, the agent asks first (Codex, OpenCode): its ask is the look,
///   and the endpoint's call takes its answer.
/// - `asked`, the agent does not ask: the endpoint's call is the look.
#[tokio::test]
async fn a_plugin_tool_call_gets_one_look_on_each_coverage() {
    // `all`: the backend asks; no endpoint call reaches the thread.
    let (mut r, runs) = guarded().await;
    let t = a("h7://you/laptop/thread/10");
    r.call(&t, create("x")).await;
    backend_asked(&mut r, &t, "mcp__h7__notes_search").await;
    assert_eq!(runs.load(Ordering::SeqCst), 1, "all: one look");

    // `asked`, with the agent's ask: the endpoint's call takes its answer.
    let (mut r, runs) = guarded().await;
    let t = a("h7://you/laptop/thread/11");
    r.call(&t, create("x")).await;
    backend_asked(&mut r, &t, "mcp__h7__notes_search").await;
    let (_, gated) = gate(&mut r, &t, "notes.search", asked_input(), Some("tu1")).await;
    assert!(denied(&gated).contains("not today"), "{gated:?}");
    assert_eq!(
        runs.load(Ordering::SeqCst),
        1,
        "asked, agent asked: one look"
    );

    // `asked`, no ask: the endpoint's call is the one look.
    let (mut r, runs) = guarded().await;
    let t = a("h7://you/laptop/thread/12");
    r.call(&t, create("x")).await;
    let (_, gated) = gate(&mut r, &t, "notes.search", json!({"q": "tea"}), None).await;
    assert!(denied(&gated).contains("not today"), "{gated:?}");
    assert_eq!(runs.load(Ordering::SeqCst), 1, "asked, no ask: one look");
    assert!(r.host.seen.approvals.lock().unwrap().is_empty());
}

/// "Always allow" on the Claude-shaped backend's own ask about a plugin
/// tool is kept by the tool's H7 name, so after the thread moves to a
/// Codex-shaped backend the endpoint's call of it passes the gate with no
/// second card (plugin API v3 14.1).
#[tokio::test]
async fn always_allow_made_on_claude_holds_for_the_endpoint_after_a_swap_to_codex() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/13");
    created_on(&mut r, &t, "launch").await;
    let id = ask_and_wait(&mut r, &t, "mcp__h7__notes_search").await;
    reply(&mut r, &t, &id, Some("always:session"), false).await;
    r.until("the backend's answer", || {
        r.host.seen.approvals.lock().unwrap().len() == 1
    })
    .await;
    assert!(swap(&mut r, &t, "turn").await);
    wait_on(&r, &t, "turn").await;
    // Another input, so only the kept rule can allow it.
    let call = gate(&mut r, &t, "notes.search", json!({"q": "other"}), None);
    let (accepted, gated) = tokio::time::timeout(Duration::from_secs(5), call)
        .await
        .expect("decided by the kept rule, not a second card");
    assert_eq!(accepted, ThreadReply::Accepted);
    assert_eq!(gated, Some(Gated::Allow { input: None }));
    assert_eq!(open_cards(&r, &t).await.len(), 1, "only the first card");
}
