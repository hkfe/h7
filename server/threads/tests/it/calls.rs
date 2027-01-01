#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The thread service's calls a thread serves over the wire: send, steer,
//! interrupt, approve, answer_question, init, close, rename, pin and fork
//! (thread.toml).

use crate::support;

use h7_backend_contract::Approval;
use h7_kernel::{Address, Body};
use h7_services_api::pb;
use h7_threads::kinds::thread as tk;
use h7_threads::msg::{Say, ThreadMsg, ThreadReply};
use h7_threads::signals::TierEvent;
use h7_threads::state::ThreadState;
use prost::Message;
use support::{Rig, a, create, rig};

/// A wire call of `method` with `args`, as a client sends it.
fn call(method: &str, args: Vec<u8>) -> Body {
    Body::wire(
        pb::common::Call {
            target: Some(pb::common::call::Target::Method(method.into())),
            args,
        }
        .encode_to_vec(),
    )
}

/// The reply's ok bytes, or its error.
fn result(body: Body) -> Result<Vec<u8>, pb::common::ServiceError> {
    let reply = pb::common::Reply::decode(body.as_wire().expect("a wire reply").as_ref()).unwrap();
    match reply.result.expect("a result") {
        pb::common::reply::Result::Ok(bytes) => Ok(bytes),
        pb::common::reply::Result::Error(e) => Err(e),
    }
}

async fn rename(
    r: &mut Rig,
    t: &Address,
    title: &str,
) -> Result<Vec<u8>, pb::common::ServiceError> {
    let args = pb::thread::RenameRequest {
        title: title.into(),
    };
    result(r.call_body(t, call("rename", args.encode_to_vec())).await)
}

async fn pin(r: &mut Rig, t: &Address, pinned: bool) -> Result<Vec<u8>, pb::common::ServiceError> {
    let args = pb::thread::PinRequest { pinned };
    result(r.call_body(t, call("pin", args.encode_to_vec())).await)
}

async fn fork(
    r: &mut Rig,
    t: &Address,
    at_seq: Option<u64>,
) -> Result<pb::thread::ForkReply, pb::common::ServiceError> {
    let args = pb::thread::ForkRequest {
        at_seq,
        title: None,
    };
    result(r.call_body(t, call("fork", args.encode_to_vec())).await)
        .map(|b| pb::thread::ForkReply::decode(b.as_slice()).unwrap())
}

fn say(text: &str) -> ThreadMsg {
    ThreadMsg::Say(Say {
        text: text.into(),
        images: vec![],
    })
}

/// A thread on `backend` that ran one turn and was cooled: its warm
/// state holds session `s-1` (the fake host's).
async fn cooled(r: &mut Rig, t: &Address, backend: &str) {
    let ThreadMsg::Create(mut c) = create("fix the bug") else {
        panic!("a create")
    };
    c.backend = backend.into();
    r.call(t, ThreadMsg::Create(c)).await;
    r.call(t, say("one")).await;
    r.until("the turn to end", || {
        r.tiers
            .has(|e| matches!(e, TierEvent::Busy { busy: false, .. }))
    })
    .await;
    r.call(t, ThreadMsg::Cool).await;
}

/// The thread's state folded from its log.
async fn state(r: &Rig, t: &Address) -> ThreadState {
    let mut s = ThreadState::new(t);
    let got = r
        .store
        .logs()
        .catch_up(t, 0, h7_kernel::genesis_hash(t), 10_000)
        .await
        .unwrap();
    let h7_store::catchup::CatchUp::Entries { entries, .. } = got else {
        panic!("entries")
    };
    for e in entries {
        s.apply(t, &e.entry, e.hash, &h7_threads::facts::JsonFacts);
    }
    s
}

#[tokio::test]
async fn rename_logs_the_new_title_as_one_line() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/1");
    r.call(&t, create("old")).await;
    rename(&mut r, &t, "  new\n name ").await.unwrap();
    let ThreadReply::Info(info) = r.call(&t, ThreadMsg::Status).await else {
        panic!("info")
    };
    assert_eq!(info.title, "new name");
    assert!(r.kinds(&t).await.contains(&tk::RENAMED.to_string()));
}

#[tokio::test]
async fn an_empty_title_is_a_bad_argument() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/2");
    r.call(&t, create("old")).await;
    let e = rename(&mut r, &t, " \n ").await.unwrap_err();
    assert_eq!(e.code, "h7/bad_argument");
    assert!(!r.kinds(&t).await.contains(&tk::RENAMED.to_string()));
}

#[tokio::test]
async fn pin_logs_only_a_change() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/3");
    r.call(&t, create("x")).await;
    pin(&mut r, &t, true).await.unwrap();
    pin(&mut r, &t, true).await.unwrap();
    assert!(state(&r, &t).await.pinned);
    pin(&mut r, &t, false).await.unwrap();
    let kinds = r.kinds(&t).await;
    assert_eq!(kinds.iter().filter(|k| *k == tk::PINNED).count(), 2);
    assert!(!state(&r, &t).await.pinned);
}

#[tokio::test]
async fn rename_and_pin_need_a_created_thread() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/4");
    let renamed = rename(&mut r, &t, "x").await.unwrap_err();
    let pinned = pin(&mut r, &t, true).await.unwrap_err();
    assert_eq!(
        (renamed.code.as_str(), pinned.code.as_str()),
        ("h7/thread_not_created", "h7/thread_not_created")
    );
}

#[tokio::test]
async fn a_fork_is_a_new_thread_that_forks_the_session_on_its_first_message() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/5");
    cooled(&mut r, &t, "fake").await;
    let head = state(&r, &t).await.head_seq;
    let child = fork(&mut r, &t, None).await.unwrap().thread;
    let child: Address = child.parse().unwrap();
    assert_ne!(child, t);
    let forked = state(&r, &child).await;
    let created = forked.created.expect("the fork is created");
    assert_eq!(created.fork_session.as_deref(), Some("s-1"));
    assert_eq!(forked.title, "fork: fix the bug");
    let first = r.kinds(&child).await;
    assert_eq!(first[0], tk::CREATED);
    let ev = {
        let got = r
            .store
            .logs()
            .catch_up(&child, 0, h7_kernel::genesis_hash(&child), 1)
            .await
            .unwrap();
        let h7_store::catchup::CatchUp::Entries { entries, .. } = got else {
            panic!("entries")
        };
        pb::thread::CreatedEvent::decode(entries[0].entry.payload.as_ref()).unwrap()
    };
    assert_eq!(
        (ev.forked_from.as_deref(), ev.from_seq),
        (Some(t.to_string().as_str()), Some(head))
    );
    assert_eq!(r.call(&child, say("two")).await, ThreadReply::Accepted);
    let starts = r.host.seen.starts.lock().unwrap().clone();
    let last = starts.last().expect("the fork heated");
    assert_eq!((last.resume.as_deref(), last.fork), (Some("s-1"), true));
}

#[tokio::test]
async fn a_fork_is_refused_with_a_coded_reason() {
    let mut r = rig().await;
    // A backend that cannot fork.
    let nofork = a("h7://you/laptop/thread/6");
    cooled(&mut r, &nofork, "nofork").await;
    // No session yet: created, never sent to.
    let fresh = a("h7://you/laptop/thread/7");
    r.call(&fresh, create("x")).await;
    // An entry before the last turn.
    let early = a("h7://you/laptop/thread/8");
    cooled(&mut r, &early, "fake").await;
    // Not created.
    let none = a("h7://you/laptop/thread/9");
    let cases = [
        (&nofork, None, "h7/thread_cannot_fork"),
        (&fresh, None, "h7/thread_cannot_fork"),
        (&early, Some(1), "h7/thread_cannot_fork"),
        (&early, Some(u64::MAX), "h7/thread_cannot_fork"),
        (&none, None, "h7/thread_not_created"),
    ];
    for (t, at, code) in cases {
        let e = fork(&mut r, t, at).await.unwrap_err();
        assert_eq!(e.code, code, "{t} at {at:?}: {}", e.message);
        assert!(!e.next.is_empty(), "{t}: a next step");
    }
}

/// `method` with `args`, from a client.
async fn ask(
    r: &mut Rig,
    t: &Address,
    method: &str,
    args: impl Message,
) -> Result<Vec<u8>, pb::common::ServiceError> {
    result(r.call_body(t, call(method, args.encode_to_vec())).await)
}

fn message(text: &str) -> pb::thread::SendRequest {
    pb::thread::SendRequest {
        text: text.into(),
        images: vec![],
    }
}

fn approve(decision: &str) -> pb::thread::ApproveRequest {
    pb::thread::ApproveRequest {
        request_id: "r1".into(),
        decision: decision.into(),
        ..Default::default()
    }
}

/// A new thread that waits for an answer to `text` (`ask:Bash`, `question`).
async fn waiting(r: &mut Rig, id: &str, text: &str) -> Address {
    let t = a(&format!("h7://you/laptop/thread/{id}"));
    r.call(&t, create("x")).await;
    ask(r, &t, "send", message(text)).await.unwrap();
    for _ in 0..500 {
        if r.kinds(&t).await.contains(&"tree.prompt_open".to_string()) {
            return t;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("nothing was asked")
}

fn sent(bytes: &[u8]) -> pb::thread::SendReply {
    pb::thread::SendReply::decode(bytes).unwrap()
}

fn inputs(r: &Rig) -> Vec<String> {
    r.host.seen.inputs.lock().unwrap().clone()
}

#[tokio::test]
async fn send_answers_with_the_entry_the_session_logged() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/s1");
    let early = ask(&mut r, &t, "send", message("hi")).await.unwrap_err();
    assert_eq!(early.code, h7_threads::codes::THREAD_NOT_CREATED);
    r.call(&t, create("x")).await;
    let empty = ask(&mut r, &t, "send", message(" ")).await.unwrap_err();
    assert_eq!(empty.code, "h7/bad_argument");

    let got = sent(&ask(&mut r, &t, "send", message("hi")).await.unwrap());
    assert_eq!(got.queued, None);
    assert_eq!(inputs(&r), ["hi"]);
    let kinds = r.kinds(&t).await;
    let at = usize::try_from(got.seq).unwrap() - 1;
    assert_eq!(kinds[at], "thread.user_message", "{kinds:?}");
    let logged = kinds.iter().filter(|k| *k == "thread.user_message").count();
    assert_eq!(logged, 1, "one entry per message: {kinds:?}");
}

#[tokio::test]
async fn a_send_during_a_turn_is_queued_and_a_steer_is_not() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/s8");
    r.call(&t, create("x")).await;
    ask(&mut r, &t, "send", message("wait")).await.unwrap();
    let later = sent(&ask(&mut r, &t, "send", message("later")).await.unwrap());
    assert_eq!((later.seq, later.queued.as_deref()), (0, Some("q1")));
    let steer = pb::thread::SteerRequest { text: "now".into() };
    ask(&mut r, &t, "steer", steer).await.unwrap();
    assert_eq!(inputs(&r), ["wait", "now"]);
    let queued: Vec<String> = state(&r, &t)
        .await
        .queue
        .items()
        .iter()
        .map(|i| i.text.clone())
        .collect();
    assert_eq!(queued, ["later"]);
}

#[tokio::test]
async fn interrupt_stops_the_turn_and_pauses_the_queue() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/s7");
    let none = pb::thread::InterruptRequest {};
    let e = ask(&mut r, &t, "interrupt", none).await.unwrap_err();
    assert_eq!(e.code, h7_threads::codes::THREAD_NOT_CREATED);
    r.call(&t, create("x")).await;
    // No turn: nothing to stop.
    ask(&mut r, &t, "interrupt", none).await.unwrap();
    ask(&mut r, &t, "send", message("wait")).await.unwrap();
    ask(&mut r, &t, "send", message("later")).await.unwrap();
    ask(&mut r, &t, "interrupt", none).await.unwrap();
    let seen = r.host.seen.clone();
    r.until("the interrupt", || {
        seen.interrupts.load(std::sync::atomic::Ordering::SeqCst) == 1
    })
    .await;
    assert!(state(&r, &t).await.queue.is_paused());
    // The turn the interrupt ended does not send the paused queue.
    r.call(&t, ThreadMsg::Status).await;
    assert_eq!(inputs(&r), ["wait"]);
}

/// The threads service, which alone calls `init`.
fn threads_service() -> Address {
    a("h7://you/laptop/svc/threads")
}

fn init(limits: &h7_identity::Limits) -> pb::thread::InitRequest {
    pb::thread::InitRequest {
        title: Some("fix\nthe bug".into()),
        backend: "fake".into(),
        cwd: "/w".into(),
        creator: Rig::client().to_string(),
        creator_limits: serde_json::to_string(limits).unwrap(),
        ..Default::default()
    }
}

async fn init_from(
    r: &mut Rig,
    from: &Address,
    t: &Address,
    req: &pb::thread::InitRequest,
) -> Result<Vec<u8>, pb::common::ServiceError> {
    let grant = r.grant.clone();
    let body = call("init", req.encode_to_vec());
    result(r.call_body_from(from, t, body, grant).await)
}

fn creator_limits() -> h7_identity::Limits {
    h7_threads::grants::root_limits("you", None, &support::iso(), support::now_secs()).unwrap()
}

#[tokio::test]
async fn init_creates_the_thread_with_the_creators_limits() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/i1");
    let limits = creator_limits();
    init_from(&mut r, &threads_service(), &t, &init(&limits))
        .await
        .unwrap();
    let s = state(&r, &t).await;
    let created = s.created.expect("created");
    assert_eq!(s.title, "fix the bug");
    assert_eq!(created.backend, "fake");
    assert_eq!(created.chain.len(), 1);
    let mut kept = created.chain[0].clone();
    kept.expires_at = limits.expires_at;
    assert_eq!(kept, limits, "the creator's limits, renewed");
    // The new thread takes messages.
    ask(&mut r, &t, "send", message("hi")).await.unwrap();
    assert_eq!(inputs(&r), ["hi"]);
}

#[tokio::test]
async fn init_is_refused_with_a_coded_reason() {
    let mut r = rig().await;
    let limits = creator_limits();
    let made = a("h7://you/laptop/thread/i2");
    init_from(&mut r, &threads_service(), &made, &init(&limits))
        .await
        .unwrap();
    let mut other = limits.clone();
    other.owner = "someone".into();
    let mut child = init(&limits);
    child.parent = Some(made.to_string());
    let mut bad = init(&limits);
    bad.creator_limits = "not json".into();
    let mut no_backend = init(&limits);
    no_backend.backend = String::new();
    let fresh = a("h7://you/laptop/thread/i3");
    let cases = [
        (
            Rig::client(),
            &fresh,
            init(&limits),
            "h7/thread_bad_message",
        ),
        (threads_service(), &made, init(&limits), "h7/thread_exists"),
        (threads_service(), &fresh, init(&other), "h7/grant_wider"),
        (threads_service(), &fresh, child, "h7/bad_argument"),
        (threads_service(), &fresh, bad, "h7/bad_argument"),
        (threads_service(), &fresh, no_backend, "h7/bad_argument"),
    ];
    for (from, t, req, code) in cases {
        let e = init_from(&mut r, &from, t, &req).await.unwrap_err();
        assert_eq!(e.code, code, "{from} to {t}: {}", e.message);
    }
    assert!(state(&r, &fresh).await.created.is_none());
}

#[tokio::test]
async fn close_ends_the_session_and_a_later_send_continues_the_thread() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/c1");
    let req = pb::thread::CloseRequest { reason: None };
    let e = ask(&mut r, &t, "close", req.clone()).await.unwrap_err();
    assert_eq!(e.code, h7_threads::codes::THREAD_NOT_CREATED);
    r.call(&t, create("x")).await;
    ask(&mut r, &t, "send", message("hi")).await.unwrap();
    ask(&mut r, &t, "close", req).await.unwrap();
    assert_eq!(
        r.host.seen.stops.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the backend stopped"
    );
    assert!(r.kinds(&t).await.contains(&tk::CLOSED.to_string()));
    ask(&mut r, &t, "send", message("again")).await.unwrap();
    assert_eq!(inputs(&r), ["hi", "again"]);
}

#[tokio::test]
async fn an_image_needs_a_known_format() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/s2");
    r.call(&t, create("x")).await;
    let mut req = message("look");
    req.images = vec![b"\x89PNG\r\n\x1a\n".to_vec()];
    ask(&mut r, &t, "send", req.clone()).await.unwrap();
    req.images = vec![b"<svg/>".to_vec()];
    let e = ask(&mut r, &t, "send", req).await.unwrap_err();
    assert_eq!(e.code, "h7/bad_argument");
    assert_eq!(r.host.seen.inputs.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_approval_is_answered_once_and_closed_first() {
    let mut r = rig().await;
    let t = waiting(&mut r, "s3", "ask:Bash").await;
    // always: takes only a scope the prompt offers; config never is.
    for bad in ["always:config", "always:", "always", "yes", ""] {
        let e = ask(&mut r, &t, "approve", approve(bad)).await.unwrap_err();
        assert_eq!(e.code, "h7/bad_argument", "{bad:?}");
    }
    let mut mode = approve("allow");
    mode.mode = Some("bypassPermissions".into());
    let e = ask(&mut r, &t, "approve", mode).await.unwrap_err();
    assert_eq!(e.code, "h7/bad_argument");
    assert!(r.host.seen.approvals.lock().unwrap().is_empty());

    ask(&mut r, &t, "approve", approve("allow")).await.unwrap();
    assert_eq!(
        *r.host.seen.approvals.lock().unwrap(),
        [("r1".to_string(), Approval::Allow)]
    );
    let head = usize::try_from(r.host.seen.approval_heads.lock().unwrap()[0]).unwrap();
    let kinds = r.kinds(&t).await;
    assert!(
        kinds[..head].contains(&"tree.prompt_closed".to_string()),
        "{kinds:?}"
    );
    let e = ask(&mut r, &t, "approve", approve("allow"))
        .await
        .unwrap_err();
    assert_eq!(e.code, "h7/thread_no_request");
}

#[tokio::test]
async fn an_always_answer_allows_and_keeps_the_rule() {
    let mut r = rig().await;
    let t = waiting(&mut r, "s9", "ask:Bash").await;
    ask(&mut r, &t, "approve", approve("always:session"))
        .await
        .unwrap();
    assert_eq!(
        *r.host.seen.approvals.lock().unwrap(),
        [("r1".to_string(), Approval::Allow)]
    );
    assert!(r.kinds(&t).await.contains(&"thread.rule_added".to_string()));
}

#[tokio::test]
async fn an_edited_input_and_a_reason_reach_the_backend() {
    let mut r = rig().await;
    let t = waiting(&mut r, "s4", "ask:Bash").await;
    let mut req = approve("allow");
    req.edited_json = Some("{".into());
    let e = ask(&mut r, &t, "approve", req.clone()).await.unwrap_err();
    assert_eq!(e.code, "h7/bad_argument");
    req.edited_json = Some(r#"{"command":"ls"}"#.into());
    ask(&mut r, &t, "approve", req).await.unwrap();

    let t = waiting(&mut r, "s5", "ask:Bash").await;
    let mut req = approve("deny");
    req.reason = Some("not here".into());
    ask(&mut r, &t, "approve", req).await.unwrap();
    let got = r.host.seen.approvals.lock().unwrap().clone();
    assert_eq!(
        got[0].1,
        Approval::AllowEdited(serde_json::json!({"command": "ls"}))
    );
    assert_eq!(got[1].1, Approval::Deny("not here".into()));
}

#[tokio::test]
async fn a_question_takes_answers_to_what_was_asked() {
    let mut r = rig().await;
    let t = waiting(&mut r, "s6", "question").await;
    let question = match support::fake_question() {
        h7_backend_contract::EventBody::Question { questions, .. } => questions[0].question.clone(),
        other => panic!("{other:?}"),
    };
    let answer = |q: &str| pb::thread::AnswerQuestionRequest {
        request_id: "q1".into(),
        answers: [(q.to_string(), "yes".to_string())].into_iter().collect(),
    };
    let mut wrong = approve("allow");
    wrong.request_id = "q1".into();
    let e = ask(&mut r, &t, "approve", wrong).await.unwrap_err();
    assert_eq!(e.code, "h7/thread_no_request", "a question is not approved");
    let e = ask(&mut r, &t, "answer_question", answer("other?"))
        .await
        .unwrap_err();
    assert_eq!(e.code, "h7/bad_argument");
    ask(&mut r, &t, "answer_question", answer(&question))
        .await
        .unwrap();
    let got = r.host.seen.answers.lock().unwrap().clone();
    assert_eq!(got[0].0, "q1");
    assert_eq!(got[0].1[&question], "yes");
}
