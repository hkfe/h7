#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::support;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use h7_backend_contract::{Approval, Precheck};
use h7_kernel::store::BoxFuture;
use h7_kernel::{Address, Body};
use h7_services_api::pb;
use h7_services_api::pb::plugins::{HookAnswer, RunHookReply};
use h7_services_api::rt::{HookInfo, ServiceError};
use h7_store::catchup::CatchUp;
use h7_threads::approval::gate::{
    ApprovalHooks, GateRequest, Narrow, NoHooks, OfferChoice, Verdicts,
};
use h7_threads::approval::kept::KeptRules;
use h7_threads::approval::narrow::{ApprovalRules, RulesSource};
use h7_threads::approval::plugins::{GateHooks, PluginHooks};
use h7_threads::approve::tool_action;
use h7_threads::grants::IssuedGrant;
use h7_threads::hooks::HookChains;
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

pub(crate) async fn prompts(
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

const PHONE: &str = "h7://you/laptop/client/phone";

fn reply_call(prompt: &str, answer: Option<&str>, timed_out: bool) -> pb::common::Call {
    let args = pb::prompt::ReplyRequest {
        prompt: prompt.into(),
        answer: answer.map(str::to_owned),
        by: Some(PHONE.into()),
        timed_out,
    };
    pb::common::Call {
        target: Some(pb::common::call::Target::Method("reply".into())),
        args: args.encode_to_vec(),
    }
}

/// Sends `call` to thread `t` from `from` and decodes the `common.Reply`.
async fn send_call(
    r: &mut Rig,
    from: &Address,
    t: &Address,
    call: pb::common::Call,
) -> pb::common::Reply {
    let grant = r.grant.clone();
    let got = r
        .call_body_from(from, t, Body::wire(call.encode_to_vec()), grant)
        .await;
    pb::common::Reply::decode(got.as_wire().unwrap().as_ref()).unwrap()
}

pub(crate) async fn reply(
    r: &mut Rig,
    t: &Address,
    id: &str,
    answer: Option<&str>,
    timed_out: bool,
) {
    let call = reply_call(
        &t.child("prompt", id).unwrap().to_string(),
        answer,
        timed_out,
    );
    let reply = send_call(r, &Rig::client(), t, call).await;
    assert!(matches!(
        reply.result,
        Some(pb::common::reply::Result::Ok(_))
    ));
}

fn refused_code(reply: &pb::common::Reply) -> String {
    match &reply.result {
        Some(pb::common::reply::Result::Error(e)) => e.code.clone(),
        other => panic!("not refused: {other:?}"),
    }
}

async fn wait_closed(r: &Rig, t: &Address, n: usize) -> Vec<pb::tree::PromptClosedEvent> {
    for _ in 0..500 {
        let (_, closed) = prompts(r, t).await;
        if closed.len() >= n {
            return closed;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no prompt closed");
}

/// `tree.prompt_closed` is in the log at or before the head the fake CLI
/// saw when the answer reached it (spec 6: synced before a tool runs).
async fn closed_before_answer(r: &Rig, t: &Address) {
    let head = usize::try_from(r.host.seen.approval_heads.lock().unwrap()[0]).unwrap();
    let kinds = r.kinds(t).await;
    assert!(
        kinds[..head.min(kinds.len())].contains(&tree::PROMPT_CLOSED.to_string()),
        "the CLI was answered before the prompt was closed in the log: {kinds:?}, head {head}"
    );
}

pub(crate) async fn ask_and_wait(r: &mut Rig, t: &Address, tool: &str) -> String {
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
    closed_before_answer(&r, &t).await;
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
    closed_before_answer(&r, &t).await;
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

/// A plugin host with one `tool.check` guard that denies, counting runs.
struct Guard(Arc<AtomicUsize>);

impl HookChains for Guard {
    fn held(&self, _point: &str) -> usize {
        1
    }
    fn fail(&self, _point: &str) -> Option<String> {
        Some("ask".into())
    }
    fn run(
        &self,
        _point: &'static HookInfo,
        _input: Vec<u8>,
        _deadline: Duration,
    ) -> BoxFuture<'static, Result<RunHookReply, ServiceError>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Ok(RunHookReply {
                answers: vec![HookAnswer {
                    plugin: "guard".into(),
                    out: Some(pb::thread::HookVerdictOut {
                        verdict: pb::thread::HookVerdict::Deny as i32,
                        reason: Some("tests are red".into()),
                        ..Default::default()
                    }),
                    ms: 2,
                    code: None,
                    lost: false,
                }],
                ..Default::default()
            })
        })
    }
}

#[tokio::test]
async fn a_second_request_for_the_same_call_reuses_the_chains_verdict() {
    let runs = Arc::new(AtomicUsize::new(0));
    let guard = Arc::new(PluginHooks::new(Arc::new(Guard(runs.clone()))));
    let mut r =
        rig_with(|d| d.with_hooks(Arc::new(GateHooks::new(Arc::new(NoHooks), guard)))).await;
    let t = a("h7://you/laptop/thread/40");
    r.call(&t, create("x")).await;
    // The fake asks about tool use `tu1` each time, as a CLI asking twice
    // about one call would.
    for n in 1..=2 {
        r.call(&t, say("ask:Bash")).await;
        r.until("the deny", || {
            r.host.seen.approvals.lock().unwrap().len() == n
        })
        .await;
    }
    for (_, approval) in r.host.seen.approvals.lock().unwrap().iter() {
        let Approval::Deny(why) = approval else {
            panic!("deny")
        };
        assert!(why.contains("guard: tests are red"), "{why}");
    }
    assert_eq!(runs.load(Ordering::SeqCst), 1, "tool.check ran once");
    let CatchUp::Entries { entries, .. } = r
        .store
        .logs()
        .catch_up(&t, 0, h7_kernel::genesis_hash(&t), 10_000)
        .await
        .unwrap()
    else {
        panic!("entries")
    };
    let hooked: Vec<pb::thread::HookedEvent> = (entries.iter())
        .filter(|e| e.entry.kind == "thread.hooked")
        .map(|e| pb::thread::HookedEvent::decode(e.entry.payload.as_ref()).unwrap())
        .collect();
    assert_eq!(hooked.len(), 1, "the chain is logged once");
    assert_eq!(hooked[0].point, "tool.check");
    assert_eq!(hooked[0].plugin, "guard");
    assert_eq!(hooked[0].reason.as_deref(), Some("tests are red"));
    assert!(prompts(&r, &t).await.0.is_empty());
}

#[tokio::test]
async fn a_second_request_for_an_answered_call_gets_the_answer_without_a_card() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/41");
    r.call(&t, create("x")).await;
    let id = ask_and_wait(&mut r, &t, "Bash").await;
    reply(&mut r, &t, &id, Some("deny"), false).await;
    r.until("the deny", || {
        r.host.seen.approvals.lock().unwrap().len() == 1
    })
    .await;
    // The fake asks about tool use `tu1` again: the same call.
    r.call(&t, say("ask:Bash")).await;
    r.until("the second answer", || {
        r.host.seen.approvals.lock().unwrap().len() == 2
    })
    .await;
    let approvals = r.host.seen.approvals.lock().unwrap().clone();
    assert_eq!(approvals[0].1, approvals[1].1, "the person's answer again");
    assert!(matches!(approvals[1].1, Approval::Deny(_)));
    let (open, _) = prompts(&r, &t).await;
    assert_eq!(open.len(), 1, "one card per call");
}

/// One deny rule from the approvals service, for every folder.
struct DenyCargo;

impl RulesSource for DenyCargo {
    fn rules_for(&self, _folder: &Path) -> BoxFuture<'static, Option<Vec<pb::approvals::Rule>>> {
        Box::pin(async {
            Some(vec![pb::approvals::Rule {
                id: "r".into(),
                tool: "Bash".into(),
                pattern: "cargo *".into(),
                decision: "deny".into(),
                ..pb::approvals::Rule::default()
            }])
        })
    }
}

#[tokio::test]
async fn an_approvals_deny_rule_denies_what_a_kept_rule_would_allow() {
    // G8: the gate applies the approvals service's deny and ask rules.
    let mut r = rig_with(|d| {
        d.with_hooks(Arc::new(ApprovalRules::new(Arc::new(DenyCargo))))
            .with_kept(KeptRules::from_config(&["Bash(cargo test)".into()]).0)
    })
    .await;
    let t = a("h7://you/laptop/thread/7");
    r.call(&t, create("x")).await;
    r.call(&t, say("ask:Bash")).await;
    r.until("the deny", || {
        !r.host.seen.approvals.lock().unwrap().is_empty()
    })
    .await;
    let Approval::Deny(why) = r.host.seen.approvals.lock().unwrap()[0].1.clone() else {
        panic!("deny")
    };
    assert!(
        why.contains("approvals") && why.contains("matches Bash(cargo *)"),
        "{why}"
    );
    assert!(prompts(&r, &t).await.0.is_empty());
}

/// Rules that cannot be read.
struct Unreadable;

impl RulesSource for Unreadable {
    fn rules_for(&self, _folder: &Path) -> BoxFuture<'static, Option<Vec<pb::approvals::Rule>>> {
        Box::pin(async { None })
    }
}

#[tokio::test]
async fn unreadable_approvals_rules_ask_instead_of_letting_a_kept_rule_allow() {
    let mut r = rig_with(|d| {
        d.with_hooks(Arc::new(ApprovalRules::new(Arc::new(Unreadable))))
            .with_kept(KeptRules::from_config(&["Bash(cargo test)".into()]).0)
    })
    .await;
    let t = a("h7://you/laptop/thread/8");
    r.call(&t, create("x")).await;
    ask_and_wait(&mut r, &t, "Bash").await;
    assert!(
        r.host.seen.approvals.lock().unwrap().is_empty(),
        "asked, not allowed"
    );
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
        tool_action("Glob", &json!({"pattern": "src/**/*.rs"}), cwd),
        Action::Tool {
            name: "Glob".into(),
            paths: Paths::Listed(vec![PathAccess::read("/w")]),
            web: false
        },
        "a relative pattern reads under the folder"
    );
    assert_eq!(
        tool_action("Glob", &json!({"pattern": "*.rs", "path": "src"}), cwd),
        Action::Tool {
            name: "Glob".into(),
            paths: Paths::Listed(vec![PathAccess::read("/w/src")]),
            web: false
        }
    );
    for pattern in [
        "/home/you/.ssh/*",
        "../../**/.env",
        "src/../../x/*",
        "~/.aws/*",
        "C:/Users/*",
        "\\\\host\\share\\*",
    ] {
        assert_eq!(
            tool_action("Glob", &json!({"pattern": pattern, "path": "src"}), cwd),
            Action::Tool {
                name: "Glob".into(),
                paths: Paths::Unknown,
                web: false
            },
            "a pattern that leaves the folder cannot be listed: {pattern}"
        );
    }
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

#[tokio::test]
async fn a_persons_deny_has_a_code() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/10");
    r.call(&t, create("x")).await;
    let id = ask_and_wait(&mut r, &t, "Bash").await;
    reply(&mut r, &t, &id, Some("deny"), false).await;
    r.until("the deny", || {
        !r.host.seen.approvals.lock().unwrap().is_empty()
    })
    .await;
    let Approval::Deny(why) = r.host.seen.approvals.lock().unwrap()[0].1.clone() else {
        panic!("deny")
    };
    assert!(why.starts_with(h7_threads::codes::APPROVAL_DENIED), "{why}");
}

#[tokio::test]
async fn a_body_that_is_not_a_reply_for_this_thread_is_refused() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/11");
    r.call(&t, create("x")).await;
    let id = ask_and_wait(&mut r, &t, "Bash").await;
    let me = t.child("prompt", &id).unwrap().to_string();
    let bad = h7_threads::codes::THREAD_BAD_MESSAGE;

    let mut wrong_method = reply_call(&me, Some("allow"), false);
    wrong_method.target = Some(pb::common::call::Target::Method("open".into()));
    let got = send_call(&mut r, &Rig::client(), &t, wrong_method).await;
    assert_eq!(refused_code(&got), bad, "a method that is not reply");

    let mut no_args = reply_call(&me, Some("allow"), false);
    no_args.args = vec![0x0a, 0x05];
    let got = send_call(&mut r, &Rig::client(), &t, no_args).await;
    assert_eq!(refused_code(&got), bad, "args that do not decode");

    let other = a("h7://you/laptop/thread/99")
        .child("prompt", &id)
        .unwrap()
        .to_string();
    let got = send_call(
        &mut r,
        &Rig::client(),
        &t,
        reply_call(&other, Some("allow"), false),
    )
    .await;
    assert_eq!(refused_code(&got), bad, "a prompt of another thread");

    let got = send_call(&mut r, &Rig::client(), &t, pb::common::Call::default()).await;
    assert_eq!(refused_code(&got), bad, "an empty body");

    // An unknown prompt of this thread is fine and changes nothing.
    reply(&mut r, &t, "p999", Some("allow"), false).await;

    assert!(r.host.seen.approvals.lock().unwrap().is_empty());
    let (_, closed) = prompts(&r, &t).await;
    assert!(closed.is_empty(), "nothing closed: {closed:?}");
}

#[tokio::test]
async fn only_the_gateway_desk_may_say_who_answered() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/12");
    r.call(&t, create("x")).await;
    let id = ask_and_wait(&mut r, &t, "Bash").await;
    let long = "x".repeat(2_000);
    reply(&mut r, &t, &id, Some(&long), false).await;
    let closed = wait_closed(&r, &t, 1).await;
    assert_eq!(
        closed[0].by.as_deref(),
        Some(Rig::client().to_string().as_str()),
        "a client is recorded as itself, not as the name in its body"
    );
    assert_eq!(closed[0].answer.as_deref().map(str::len), Some(512));

    let t2 = a("h7://you/laptop/thread/13");
    r.call(&t2, create("x")).await;
    let id2 = ask_and_wait(&mut r, &t2, "Bash").await;
    let gateway = a("h7://you/laptop/gateway/main");
    let call = reply_call(
        &t2.child("prompt", &id2).unwrap().to_string(),
        Some("allow"),
        false,
    );
    let got = send_call(&mut r, &gateway, &t2, call).await;
    assert!(matches!(got.result, Some(pb::common::reply::Result::Ok(_))));
    let closed = wait_closed(&r, &t2, 1).await;
    assert_eq!(
        closed[0].by.as_deref(),
        Some(PHONE),
        "the desk names the person"
    );
}

#[tokio::test]
async fn a_cancelled_ask_closes_its_prompt() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/14");
    r.call(&t, create("x")).await;
    r.call(&t, say("askcancel")).await;
    let closed = wait_closed(&r, &t, 1).await;
    assert_eq!(closed[0].outcome, "cancelled");
    let (open, _) = prompts(&r, &t).await;
    assert_eq!(open.len(), 1);
    assert_eq!(closed[0].id, open[0].id);
    assert!(r.host.seen.approvals.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_exit_cancels_open_prompts() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/15");
    r.call(&t, create("x")).await;
    r.call(&t, say("askexit")).await;
    let closed = wait_closed(&r, &t, 1).await;
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].outcome, "cancelled");
}

#[tokio::test]
async fn a_restart_closes_prompts_an_earlier_run_left_open() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/16");
    r.call(&t, create("x")).await;
    let id = ask_and_wait(&mut r, &t, "Bash").await;
    r.kernel.park(&t).await.unwrap();
    r.call(&t, ThreadMsg::Status).await;
    let closed = wait_closed(&r, &t, 1).await;
    assert_eq!(closed[0].id, id);
    assert_eq!(closed[0].outcome, "cancelled");
}

#[tokio::test]
async fn always_folder_and_global_write_the_rules_file() {
    let mut r = rig().await;
    let cwd = std::env::temp_dir();
    let t = a("h7://you/laptop/thread/17");
    r.call(&t, create("x")).await;
    let id = ask_and_wait(&mut r, &t, "Bash").await;
    let (open, _) = prompts(&r, &t).await;
    assert!(open[0].choices.contains(&"always:folder".to_string()));
    assert!(open[0].choices.contains(&"always:global".to_string()));
    reply(&mut r, &t, &id, Some("always:folder"), false).await;
    r.until("the folder allow", || {
        r.host.seen.approvals.lock().unwrap().len() == 1
    })
    .await;
    assert!(!r.deps.rules.scoped(&cwd).0.is_empty(), "a folder rule");
    assert!(r.dir.path().join("threads/rules.json").exists());

    // A fresh home: the folder rule above would answer Bash without a prompt.
    let mut r = rig().await;
    let t2 = a("h7://you/laptop/thread/18");
    r.call(&t2, create("x")).await;
    let id2 = ask_and_wait(&mut r, &t2, "Bash").await;
    reply(&mut r, &t2, &id2, Some("always:global"), false).await;
    r.until("the global allow", || {
        r.host.seen.approvals.lock().unwrap().len() == 1
    })
    .await;
    let (folder, global) = r.deps.rules.scoped(&cwd);
    assert!(
        folder.is_empty() && !global.is_empty(),
        "a global rule only"
    );
    assert!(
        !r.kinds(&t2)
            .await
            .contains(&"thread.rule_added".to_string())
    );
}

#[tokio::test]
async fn always_for_a_scope_not_offered_keeps_nothing() {
    let mut r = rig_with(|mut d| {
        d.keep_rules = false;
        d
    })
    .await;
    let cwd = std::env::temp_dir();
    let t = a("h7://you/laptop/thread/19");
    r.call(&t, create("x")).await;
    let id = ask_and_wait(&mut r, &t, "Bash").await;
    let (open, _) = prompts(&r, &t).await;
    assert!(!open[0].choices.contains(&"always:folder".to_string()));
    reply(&mut r, &t, &id, Some("always:folder"), false).await;
    r.until("the allow", || {
        !r.host.seen.approvals.lock().unwrap().is_empty()
    })
    .await;
    let (folder, global) = r.deps.rules.scoped(&cwd);
    assert!(folder.is_empty() && global.is_empty());
    assert!(!r.dir.path().join("threads/rules.json").exists());
    assert!(!r.kinds(&t).await.contains(&"thread.rule_added".to_string()));
}

#[tokio::test]
async fn an_ask_read_while_cooling_is_denied_without_a_prompt() {
    // The ask reaches the tap with the say; the cool usually reads it
    // before the 50 ms drain tick does. When the tick wins the prompt opens
    // the normal way, so try a few fresh rigs.
    for attempt in 0..10 {
        let mut r = rig().await;
        let t = a(&format!("h7://you/laptop/thread/{}", 30 + attempt));
        r.call(&t, create("x")).await;
        r.call(&t, say("ask:Bash")).await;
        r.call(&t, ThreadMsg::Cool).await;
        if !prompts(&r, &t).await.0.is_empty() {
            continue;
        }
        let approvals = r.host.seen.approvals.lock().unwrap().clone();
        assert_eq!(approvals.len(), 1, "{approvals:?}");
        let Approval::Deny(why) = approvals[0].1.clone() else {
            panic!("deny")
        };
        assert!(why.starts_with(h7_threads::codes::APPROVAL_DENIED), "{why}");
        return;
    }
    panic!("every ask read by the cool opened a prompt");
}

/// A Warden that passes every call and counts what it is told will run.
#[derive(Default)]
struct Marks(AtomicUsize);

impl ToolCheck for Marks {
    fn check_tool(
        &self,
        _t: &Address,
        _g: Option<&IssuedGrant>,
        _tool: &str,
        _i: &Value,
        _now: u64,
    ) -> Result<(), ToolRefusal> {
        Ok(())
    }

    fn will_run(&self, _t: &Address, _tool: &str, _i: &Value) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn a_precheck_read_while_cooling_is_still_told_to_the_warden() {
    // A stopping session passes a precheck without the gate. The call
    // may still write an agent-written plugin, so the server hears of it
    // first (plugin API v3 17.5). As above, the cool usually reads the
    // precheck before the drain tick does; either way it is told.
    for attempt in 0..10 {
        let marks = Arc::new(Marks::default());
        let m = marks.clone();
        let mut r = rig_with(move |d| d.with_tools(m)).await;
        let t = a(&format!("h7://you/laptop/thread/{}", 60 + attempt));
        r.call(&t, create("x")).await;
        r.call(&t, say("pre:Edit")).await;
        r.call(&t, ThreadMsg::Cool).await;
        r.until("the precheck", || {
            !r.host.seen.prechecks.lock().unwrap().is_empty()
        })
        .await;
        let told = marks.0.load(Ordering::SeqCst);
        assert!(told >= 1, "attempt {attempt}: told {told} times");
    }
}

/// A shield whose one login folder is `src` in the threads' folder, with
/// `file` as the login in it. The fake CLI's asks name `src/a.rs`.
fn login_in_src(file: &str) -> Arc<h7_accounts::Shield> {
    let provider = h7_accounts::Provider {
        backend: "fake".into(),
        login_files: vec![file.into()],
        login_folders: vec![],
        main: vec![std::env::temp_dir().join("src")],
    };
    let nowhere = std::env::temp_dir().join("h7-no-such-home");
    Arc::new(h7_accounts::Shield::new(&nowhere, vec![provider]))
}

#[tokio::test]
async fn a_login_is_refused_whatever_was_allowed() {
    let kept = KeptRules::from_config(&["Read(src)".into()]).0;
    let mut r = rig_with(|d| d.with_kept(kept).with_shield(login_in_src("a.rs"))).await;
    let t = a("h7://you/laptop/thread/41");
    r.call(&t, create("x")).await;
    r.call(&t, say("ask:Read")).await;
    r.until("the deny", || {
        !r.host.seen.approvals.lock().unwrap().is_empty()
    })
    .await;
    let Approval::Deny(why) = r.host.seen.approvals.lock().unwrap()[0].1.clone() else {
        panic!("deny")
    };
    assert!(why.contains("h7/account_login_protected"), "{why}");
    assert!(prompts(&r, &t).await.0.is_empty());
}

/// Claude asks before it decides (`PreToolUse`), also where its own mode
/// would allow the call.
#[tokio::test]
async fn a_login_is_refused_before_the_backend_decides() {
    let mut r = rig_with(|d| d.with_shield(login_in_src("a.rs"))).await;
    let t = a("h7://you/laptop/thread/41");
    r.call(&t, create("x")).await;
    r.call(&t, say("pre:Read")).await;
    r.until("the precheck", || {
        !r.host.seen.prechecks.lock().unwrap().is_empty()
    })
    .await;
    let Precheck::Deny(why) = r.host.seen.prechecks.lock().unwrap()[0].1.clone() else {
        panic!("deny")
    };
    assert!(why.contains("h7/account_login_protected"), "{why}");
}

#[tokio::test]
async fn a_change_in_a_login_folder_is_asked_every_time_with_no_rule_to_keep() {
    let kept = || KeptRules::from_config(&["Write(src)".into()]).0;
    let mut r = rig_with(|d| d.with_kept(kept()).with_shield(login_in_src("login"))).await;
    let t = a("h7://you/laptop/thread/42");
    r.call(&t, create("x")).await;
    ask_and_wait(&mut r, &t, "Write").await;
    let (open, _) = prompts(&r, &t).await;
    assert_eq!(open[0].choices, ["allow", "deny"]);
    // The same rule without the login folder answers it.
    let mut r = rig_with(|d| d.with_kept(kept())).await;
    r.call(&t, create("x")).await;
    r.call(&t, say("ask:Write")).await;
    r.until("the allow", || {
        !r.host.seen.approvals.lock().unwrap().is_empty()
    })
    .await;
    assert!(prompts(&r, &t).await.0.is_empty());
}

#[test]
fn what_each_tool_touches_of_the_logins() {
    use h7_threads::approval::logins::{Touch, touches};
    let tmp = tempfile::tempdir().unwrap();
    let (login, repo) = (tmp.path().join("login"), tmp.path().join("repo"));
    std::fs::create_dir_all(&login).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    let provider = h7_accounts::Provider {
        backend: "fake".into(),
        login_files: vec!["key.json".into()],
        login_folders: vec![],
        main: vec![login.clone()],
    };
    let home = tmp.path().join("h7");
    std::fs::create_dir(&home).unwrap();
    let shield = h7_accounts::Shield::new(&home, vec![provider]);
    let key = login.join("key.json");
    let other = login.join("notes.md");
    let list = home.join("accounts.toml");
    let above = tmp.path();
    for (tool, input, want) in [
        ("Read", json!({ "file_path": key }), Touch::Login),
        (
            "Read",
            json!({ "file_path": "../login/key.json" }),
            Touch::Login,
        ),
        (
            "NotebookRead",
            json!({ "notebook_path": key }),
            Touch::Login,
        ),
        ("Edit", json!({ "file_path": key }), Touch::Login),
        ("Read", json!({ "file_path": other }), Touch::None),
        ("Read", json!({ "file_path": "a.rs" }), Touch::None),
        ("Write", json!({ "file_path": other }), Touch::Ask),
        ("Write", json!({ "file_path": list }), Touch::Ask),
        ("Write", json!({ "file_path": "a.rs" }), Touch::None),
        (
            "NotebookEdit",
            json!({ "notebook_path": other }),
            Touch::Ask,
        ),
        ("Grep", json!({ "pattern": "x", "path": key }), Touch::Login),
        (
            "Grep",
            json!({ "pattern": "x", "path": login }),
            Touch::Login,
        ),
        ("Grep", json!({ "pattern": "x", "path": above }), Touch::Ask),
        ("Grep", json!({ "pattern": "x" }), Touch::None),
        // Names only.
        (
            "Glob",
            json!({ "pattern": "*", "path": login }),
            Touch::None,
        ),
        (
            "Patch",
            json!({ "changes": [{ "path": "a.rs" }] }),
            Touch::None,
        ),
        (
            "Patch",
            json!({ "changes": [{ "path": "a.rs" }, { "path": other }] }),
            Touch::Ask,
        ),
        (
            "Patch",
            json!({ "changes": [{ "path": "a.rs", "kind": { "move_path": key } }] }),
            Touch::Login,
        ),
        // Not judged: see the module.
        (
            "Bash",
            json!({ "command": "cat ../login/key.json" }),
            Touch::None,
        ),
    ] {
        assert_eq!(
            touches(&shield, tool, &input, &repo),
            want,
            "{tool} {input}"
        );
    }
}
