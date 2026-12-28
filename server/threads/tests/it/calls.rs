#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The thread service's calls a thread serves over the wire: init, send, steer,
//! interrupt, approve, answer_question, rename, pin and fork (thread.toml).

use crate::support;

use h7_backend_contract::Approval;
use h7_identity::{Level, Limits, Tools, WorkspaceScope};
use h7_kernel::{Address, Body};
use h7_services_api::pb;
use h7_threads::kinds::thread as tk;
use h7_threads::msg::{Say, ThreadMsg, ThreadReply};
use h7_threads::signals::TierEvent;
use h7_threads::state::ThreadState;
use prost::Message;
use support::{Rig, a, create, rig, root_chain};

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

/// The threads service's address, and its grant with `tools` at `level`.
fn service(r: &Rig, tools: &[&str], level: Level) -> (Address, h7_kernel::Grant) {
    let svc = a("h7://you/laptop/svc/threads");
    let limits = Limits {
        tools: Tools::only(tools.iter().copied()),
        isolation: level,
        ..root_chain().remove(0)
    };
    let issued = r.deps.grants.issue(&svc, &limits).unwrap();
    let token = issued.token.as_bytes().to_vec();
    (svc, h7_kernel::Grant::Token(token.into()))
}

/// What a client with a folder lends the thread it asks for.
fn lent() -> Limits {
    Limits {
        tools: Tools::only(["Read", "Edit"]),
        workspace: Some(WorkspaceScope::new("ws://you/laptop/proj", "", false).unwrap()),
        isolation: Level::I1,
        token_budget: Some(5_000),
        expires_at: 1,
        ..root_chain().remove(0)
    }
}

fn init(lent: &Limits) -> pb::thread::InitRequest {
    pb::thread::InitRequest {
        title: Some("fix\nthe bug".into()),
        backend: "fake".into(),
        cwd: std::env::temp_dir().to_string_lossy().into_owned(),
        workspace: lent.workspace.as_ref().map(|w| w.handle.to_string()),
        creator: "h7://you/laptop/plugin/notes".into(),
        creator_limits: serde_json::to_string(lent).unwrap(),
        ..Default::default()
    }
}

/// `init` as the threads service sends it: the error's code, or `ok`.
async fn init_as(
    r: &mut Rig,
    t: &Address,
    (from, grant): (Address, h7_kernel::Grant),
    req: &pb::thread::InitRequest,
) -> String {
    let body = call("init", req.encode_to_vec());
    match result(r.call_body_from(&from, t, body, grant).await) {
        Ok(_) => "ok".into(),
        Err(e) => e.code,
    }
}

#[tokio::test]
async fn init_makes_a_thread_no_looser_than_what_was_lent() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/t1");
    let svc = service(&r, &["thread:init"], Level::I0);
    let lent = lent();
    assert_eq!(init_as(&mut r, &t, svc.clone(), &init(&lent)).await, "ok");
    let made = state(&r, &t).await.created.unwrap();
    assert_eq!(made.title, "fix the bug");
    assert_eq!(made.chain.len(), 1);
    let got = &made.chain[0];
    assert_eq!(got.tools, lent.tools);
    assert_eq!(got.workspace, lent.workspace);
    assert_eq!(got.isolation, Level::I1, "the node's own default is I0");
    assert_eq!(got.token_budget, Some(5_000));
    // It outlives the grant it was asked with.
    assert!(got.expires_at > support::now_secs() + 86_400);
    assert_eq!(
        init_as(&mut r, &t, svc, &init(&lent)).await,
        "h7/thread_exists"
    );
    // And it is a thread like any other.
    result(
        r.call_body(&t, call("send", message("hi").encode_to_vec()))
            .await,
    )
    .unwrap();
}

/// A person's own thread runs at the node's default level (I0 here).
#[tokio::test]
async fn a_thread_a_client_starts_runs_at_the_nodes_default_level() {
    let client = "h7://you/laptop/client/app";
    let below_a_plugin = "h7://you/laptop/plugin/notes/client/app";
    for (i, (creator, level, runs_at)) in [
        (client, Level::I1, Level::I0),
        (client, Level::I2, Level::I2),
        (below_a_plugin, Level::I1, Level::I1),
        ("h7://you/laptop/thread/t9", Level::I1, Level::I1),
    ]
    .into_iter()
    .enumerate()
    {
        let mut r = rig().await;
        let t = a(&format!("h7://you/laptop/thread/t{i}"));
        let svc = service(&r, &["thread:init"], Level::I0);
        let lent = Limits {
            isolation: level,
            ..lent()
        };
        let mut req = init(&lent);
        req.creator = creator.into();
        assert_eq!(init_as(&mut r, &t, svc, &req).await, "ok");
        let made = state(&r, &t).await.created.unwrap();
        assert_eq!(made.chain[0].isolation, runs_at, "{creator} at {level}");
        // The rest stays as lent.
        assert_eq!(made.chain[0].tools, lent.tools);
        assert_eq!(made.chain[0].workspace, lent.workspace);
    }
}

#[tokio::test]
async fn init_is_for_the_threads_service_alone() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/t1");
    let req = init(&lent());
    let (svc, good) = service(&r, &["thread:init"], Level::I0);
    let (_, strict) = service(&r, &["thread:init"], Level::I1);
    let (_, other) = service(&r, &["thread:send"], Level::I0);
    let wide = r.grant.clone();
    for (from, grant) in [
        (Rig::client(), wide),
        (Rig::client(), good),
        (svc.clone(), strict),
        (svc.clone(), other),
        (svc, h7_kernel::Grant::None),
    ] {
        assert_eq!(
            init_as(&mut r, &t, (from.clone(), grant), &req).await,
            "h7/denied",
            "{from}"
        );
    }
    assert!(state(&r, &t).await.created.is_none());
}

#[tokio::test]
async fn init_refuses_what_it_cannot_make() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/t1");
    let svc = service(&r, &["thread:init"], Level::I0);
    let good = init(&lent());
    let foreign = init(&Limits {
        owner: "eve".into(),
        ..lent()
    });
    let cases = [
        ("no limits", {
            let mut q = good.clone();
            q.creator_limits.clear();
            q
        }),
        ("another owner", foreign),
        ("another workspace", {
            let mut q = good.clone();
            q.workspace = Some("ws://you/laptop/other".into());
            q
        }),
        ("a relative folder", {
            let mut q = good.clone();
            q.cwd = "proj".into();
            q
        }),
        ("no backend", {
            let mut q = good.clone();
            q.backend.clear();
            q
        }),
        ("a child", {
            let mut q = good.clone();
            q.parent = Some("h7://you/laptop/thread/t0".into());
            q
        }),
    ];
    for (what, req) in cases {
        assert_eq!(
            init_as(&mut r, &t, svc.clone(), &req).await,
            "h7/bad_argument",
            "{what}"
        );
    }
    let child = a("h7://you/laptop/thread/t1/agent/a1");
    assert_eq!(init_as(&mut r, &child, svc, &good).await, "h7/bad_argument");
    assert!(state(&r, &t).await.created.is_none());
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

#[tokio::test]
async fn send_logs_the_message_first_and_answers_with_its_entry() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/s1");
    let early = ask(&mut r, &t, "send", message("hi")).await.unwrap_err();
    assert_eq!(early.code, h7_threads::codes::THREAD_NOT_CREATED);
    r.call(&t, create("x")).await;
    let empty = ask(&mut r, &t, "send", message(" ")).await.unwrap_err();
    assert_eq!(empty.code, "h7/bad_argument");

    let got = ask(&mut r, &t, "send", message("hi")).await.unwrap();
    let seq = pb::thread::SendReply::decode(got.as_slice()).unwrap().seq;
    let steer = pb::thread::SteerRequest {
        text: "more".into(),
    };
    ask(&mut r, &t, "steer", steer).await.unwrap();
    assert_eq!(*r.host.seen.inputs.lock().unwrap(), ["hi", "more"]);
    let kinds = r.kinds(&t).await;
    let at = usize::try_from(seq).unwrap() - 1;
    assert_eq!(kinds[at], "thread.user_message", "{kinds:?}");
    let turn = kinds.iter().position(|k| k == "turn_started").unwrap();
    assert!(at < turn, "the message comes before its turn: {kinds:?}");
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
    for bad in ["always:global", "yes", ""] {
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

#[tokio::test]
async fn interrupt_needs_a_thread_and_no_turn() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/s7");
    let none = pb::thread::InterruptRequest {};
    let e = ask(&mut r, &t, "interrupt", none).await.unwrap_err();
    assert_eq!(e.code, h7_threads::codes::THREAD_NOT_CREATED);
    r.call(&t, create("x")).await;
    ask(&mut r, &t, "interrupt", none).await.unwrap();
}
