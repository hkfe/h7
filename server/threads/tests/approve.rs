#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use h7_backend_contract::Approval;
use h7_kernel::store::BoxFuture;
use h7_kernel::{Address, Body};
use h7_services_api::pb;
use h7_store::catchup::CatchUp;
use h7_threads::approval::gate::{ApprovalHooks, GateRequest, Narrow, OfferChoice, Verdicts};
use h7_threads::approval::kept::KeptRules;
use h7_threads::approve::tool_action;
use h7_threads::grants::IssuedGrant;
use h7_threads::kinds::tree;
use h7_threads::msg::{Say, ThreadMsg};
use h7_threads::session::{ToolCheck, ToolRefusal};
use h7_warden::{Action, PathAccess, Paths};
use prost::Message;
use serde_json::{Value, json};
use support::{Rig, a, create, rig, rig_with};

fn say(text: &str) -> ThreadMsg {
    ThreadMsg::Say(Say {
        text: text.into(),
        images: vec![],
    })
}

async fn prompts(
    r: &Rig,
    t: &Address,
) -> (
    Vec<pb::tree::PromptOpenEvent>,
    Vec<pb::tree::PromptClosedEvent>,
) {
    let CatchUp::Entries { entries, .. } = r
        .store
        .logs()
        .catch_up(t, 0, h7_kernel::genesis_hash(t), 10_000)
        .await
        .unwrap()
    else {
        panic!("entries")
    };
    let mut open = Vec::new();
    let mut closed = Vec::new();
    for e in entries {
        match e.entry.kind.as_str() {
            tree::PROMPT_OPEN => {
                open.push(pb::tree::PromptOpenEvent::decode(e.entry.payload.as_ref()).unwrap())
            }
            tree::PROMPT_CLOSED => {
                closed.push(pb::tree::PromptClosedEvent::decode(e.entry.payload.as_ref()).unwrap())
            }
            _ => {}
        }
    }
    (open, closed)
}

async fn reply(r: &mut Rig, t: &Address, id: &str, answer: Option<&str>, timed_out: bool) {
    let args = pb::prompt::ReplyRequest {
        prompt: t.child("prompt", id).unwrap().to_string(),
        answer: answer.map(str::to_owned),
        by: Some("h7://you/laptop/client/phone".into()),
        timed_out,
    };
    let call = pb::common::Call {
        target: Some(pb::common::call::Target::Method("reply".into())),
        args: args.encode_to_vec(),
    };
    let got = r.call_body(t, Body::wire(call.encode_to_vec())).await;
    let reply = pb::common::Reply::decode(got.as_wire().unwrap().as_ref()).unwrap();
    assert!(matches!(
        reply.result,
        Some(pb::common::reply::Result::Ok(_))
    ));
}

async fn ask_and_wait(r: &mut Rig, t: &Address, tool: &str) -> String {
    r.call(t, say(&format!("ask:{tool}"))).await;
    for _ in 0..500 {
        let (open, _) = prompts(r, t).await;
        if let Some(p) = open.last() {
            return p.id.clone();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no prompt opened");
}

#[tokio::test]
async fn an_ask_opens_a_prompt_and_the_first_reply_answers() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/1");
    r.call(&t, create("x")).await;
    let id = ask_and_wait(&mut r, &t, "Bash").await;
    let (open, _) = prompts(&r, &t).await;
    assert!(open[0].question.contains("Bash"));
    assert_eq!(&open[0].choices[..2], ["allow", "deny"]);
    assert!(open[0].choices.contains(&"always:session".to_string()));
    reply(&mut r, &t, &id, Some("allow"), false).await;
    reply(&mut r, &t, &id, Some("deny"), false).await;
    r.until("the CLI to be answered", || {
        !r.host.seen.approvals.lock().unwrap().is_empty()
    })
    .await;
    let approvals = r.host.seen.approvals.lock().unwrap().clone();
    assert_eq!(approvals.len(), 1, "a second reply changes nothing");
    assert_eq!(approvals[0].0, "r1");
    assert!(matches!(approvals[0].1, Approval::Allow));
    let (_, closed) = prompts(&r, &t).await;
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].id, id);
    assert_eq!(closed[0].outcome, "answered");
    assert_eq!(closed[0].answer.as_deref(), Some("allow"));
}

#[tokio::test]
async fn always_session_keeps_the_rule_for_the_next_ask() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/2");
    r.call(&t, create("x")).await;
    let id = ask_and_wait(&mut r, &t, "Bash").await;
    reply(&mut r, &t, &id, Some("always:session"), false).await;
    r.until("first answer", || {
        r.host.seen.approvals.lock().unwrap().len() == 1
    })
    .await;
    r.call(&t, say("ask:Bash")).await;
    r.until("second answer", || {
        r.host.seen.approvals.lock().unwrap().len() == 2
    })
    .await;
    assert!(matches!(
        r.host.seen.approvals.lock().unwrap()[1].1,
        Approval::Allow
    ));
    let (open, _) = prompts(&r, &t).await;
    assert_eq!(open.len(), 1, "the kept rule answered the second ask");
    assert!(r.kinds(&t).await.contains(&"thread.rule_added".to_string()));
}

#[tokio::test]
async fn a_timeout_denies() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/3");
    r.call(&t, create("x")).await;
    let id = ask_and_wait(&mut r, &t, "Bash").await;
    reply(&mut r, &t, &id, None, true).await;
    r.until("the deny", || {
        !r.host.seen.approvals.lock().unwrap().is_empty()
    })
    .await;
    let Approval::Deny(why) = r.host.seen.approvals.lock().unwrap()[0].1.clone() else {
        panic!("deny")
    };
    assert!(why.contains(h7_threads::codes::APPROVAL_TIMED_OUT), "{why}");
    let (_, closed) = prompts(&r, &t).await;
    assert_eq!(closed[0].outcome, "timed_out");
}

#[tokio::test]
async fn an_unanswered_prompt_denies_at_its_own_deadline() {
    let mut r = rig_with(|d| d.with_prompt_timeout(Duration::from_millis(200))).await;
    let t = a("h7://you/laptop/thread/9");
    r.call(&t, create("x")).await;
    ask_and_wait(&mut r, &t, "Bash").await;
    let (open, _) = prompts(&r, &t).await;
    assert_eq!(
        open[0].timeout_ms,
        Some(200),
        "the desk gets the same deadline"
    );
    r.until("the timeout deny", || {
        !r.host.seen.approvals.lock().unwrap().is_empty()
    })
    .await;
    let Approval::Deny(why) = r.host.seen.approvals.lock().unwrap()[0].1.clone() else {
        panic!("deny")
    };
    assert!(why.contains(h7_threads::codes::APPROVAL_TIMED_OUT), "{why}");
    let (_, closed) = prompts(&r, &t).await;
    assert_eq!(closed[0].outcome, "timed_out");
}

struct DenyTools;

impl ToolCheck for DenyTools {
    fn check_tool(
        &self,
        _t: &Address,
        _g: Option<&IssuedGrant>,
        tool: &str,
        _i: &Value,
        _now: u64,
    ) -> Result<(), ToolRefusal> {
        Err(ToolRefusal {
            code: "h7/tool_not_granted",
            reason: format!("{tool} is not granted"),
        })
    }
}

#[tokio::test]
async fn a_warden_refusal_denies_without_a_prompt() {
    let mut r = rig_with(|d| d.with_tools(Arc::new(DenyTools))).await;
    let t = a("h7://you/laptop/thread/4");
    r.call(&t, create("x")).await;
    r.call(&t, say("ask:Bash")).await;
    r.until("the deny", || {
        !r.host.seen.approvals.lock().unwrap().is_empty()
    })
    .await;
    let Approval::Deny(why) = r.host.seen.approvals.lock().unwrap()[0].1.clone() else {
        panic!("deny")
    };
    assert!(why.contains("h7/tool_not_granted"), "{why}");
    assert!(prompts(&r, &t).await.0.is_empty());
}

struct NoEnv;

impl ApprovalHooks for NoEnv {
    fn active(&self, _cwd: &Path) -> bool {
        true
    }
    fn decide(&self, _req: GateRequest, _deadline: Duration) -> BoxFuture<'static, Verdicts> {
        Box::pin(async {
            Verdicts {
                answers: vec![(
                    "guard".into(),
                    Narrow::Deny {
                        reason: "no .env".into(),
                    },
                    OfferChoice::default(),
                )],
                ..Verdicts::default()
            }
        })
    }
}

#[tokio::test]
async fn a_plugin_hook_can_deny_but_never_allow() {
    let mut r = rig_with(|d| {
        d.with_hooks(Arc::new(NoEnv))
            .with_kept(KeptRules::from_config(&["Bash(cargo test)".into()]).0)
    })
    .await;
    let t = a("h7://you/laptop/thread/5");
    r.call(&t, create("x")).await;
    r.call(&t, say("ask:Bash")).await;
    r.until("the deny", || {
        !r.host.seen.approvals.lock().unwrap().is_empty()
    })
    .await;
    let Approval::Deny(why) = r.host.seen.approvals.lock().unwrap()[0].1.clone() else {
        panic!("deny")
    };
    assert!(why.contains("guard") && why.contains("no .env"), "{why}");
    assert!(prompts(&r, &t).await.0.is_empty());
}

#[tokio::test]
async fn a_config_rule_allows_without_asking() {
    let mut r =
        rig_with(|d| d.with_kept(KeptRules::from_config(&["Bash(cargo test)".into()]).0)).await;
    let t = a("h7://you/laptop/thread/6");
    r.call(&t, create("x")).await;
    r.call(&t, say("ask:Bash")).await;
    r.until("the allow", || {
        !r.host.seen.approvals.lock().unwrap().is_empty()
    })
    .await;
    assert!(matches!(
        r.host.seen.approvals.lock().unwrap()[0].1,
        Approval::Allow
    ));
    assert!(prompts(&r, &t).await.0.is_empty());
}

#[tokio::test]
async fn a_question_offers_its_options_and_sends_the_answer() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/7");
    r.call(&t, create("x")).await;
    r.call(&t, say("question")).await;
    let mut id = String::new();
    for _ in 0..500 {
        if let Some(p) = prompts(&r, &t).await.0.last() {
            assert_eq!(p.choices, ["A", "B"]);
            id = p.id.clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!id.is_empty(), "no prompt opened");
    reply(&mut r, &t, &id, Some("B"), false).await;
    r.until("the answer", || {
        !r.host.seen.answers.lock().unwrap().is_empty()
    })
    .await;
    let (rid, answers) = r.host.seen.answers.lock().unwrap()[0].clone();
    assert_eq!(rid, "q1");
    assert_eq!(answers.get("Which?").map(String::as_str), Some("B"));
}

#[tokio::test]
async fn cooling_cancels_open_prompts() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/8");
    r.call(&t, create("x")).await;
    let id = ask_and_wait(&mut r, &t, "Bash").await;
    r.call(&t, ThreadMsg::Cool).await;
    let (_, closed) = prompts(&r, &t).await;
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].id, id);
    assert_eq!(closed[0].outcome, "cancelled");
}

#[test]
fn tool_paths_follow_the_tool() {
    let cwd = Path::new("/w");
    assert_eq!(
        tool_action("Edit", &json!({"file_path": "src/a.rs"}), cwd),
        Action::Tool {
            name: "Edit".into(),
            paths: Paths::Listed(vec![PathAccess::write("/w/src/a.rs")]),
            web: false
        }
    );
    assert_eq!(
        tool_action("Read", &json!({"file_path": "/etc/x"}), cwd),
        Action::Tool {
            name: "Read".into(),
            paths: Paths::Listed(vec![PathAccess::read("/etc/x")]),
            web: false
        }
    );
    assert_eq!(
        tool_action("Bash", &json!({"command": "ls"}), cwd),
        Action::Tool {
            name: "Bash".into(),
            paths: Paths::Unknown,
            web: false
        }
    );
    assert_eq!(
        tool_action("WebFetch", &json!({"url": "https://x"}), cwd),
        Action::Tool {
            name: "WebFetch".into(),
            paths: Paths::None,
            web: true
        }
    );
    assert_eq!(
        tool_action(
            "Patch",
            &json!({"changes": [{"path": "a.rs"}, {"path": "b/c.rs"}]}),
            cwd
        ),
        Action::Tool {
            name: "Patch".into(),
            paths: Paths::Listed(vec![
                PathAccess::write("/w/a.rs"),
                PathAccess::write("/w/b/c.rs")
            ]),
            web: false
        }
    );
    assert_eq!(
        tool_action("Write", &json!({}), cwd),
        Action::Tool {
            name: "Write".into(),
            paths: Paths::Unknown,
            web: false
        },
        "a write with no path cannot be listed"
    );
}
