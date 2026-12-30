#![allow(clippy::unwrap_used, clippy::expect_used)]

//! A thread's model, mode and effort (thread.toml `set_model`, `set_mode`,
//! `set_effort`): logged when the thread does not run, sent live when the
//! backend takes it live, and a restart before the next message when it
//! takes it only at launch. The fake host's backends: `launch` (effort at
//! launch), `turn` (effort per turn), `noeffort`; all take `low` and
//! `high` and the modes `default` and `bypassPermissions` (bypass).

use crate::support;

use std::sync::atomic::Ordering;

use h7_kernel::{Address, Body};
use h7_services_api::pb;
use h7_threads::facts::SchemaFacts;
use h7_threads::kinds::backend::stored;
use h7_threads::kinds::thread as tk;
use h7_threads::msg::{Say, ThreadMsg, ThreadReply};
use h7_threads::signals::TierEvent;
use h7_threads::state::ThreadState;
use prost::Message;
use support::{Rig, a, create, create_with, rig};

pub(crate) fn call(method: &str, args: Vec<u8>) -> Body {
    Body::wire(
        pb::common::Call {
            target: Some(pb::common::call::Target::Method(method.into())),
            args,
        }
        .encode_to_vec(),
    )
}

/// One setting call; `Err` is the service error's code.
async fn set(r: &mut Rig, t: &Address, what: &str, value: &str) -> Result<(), String> {
    let args = match what {
        "model" => pb::thread::SetModelRequest {
            model: value.into(),
        }
        .encode_to_vec(),
        "mode" => pb::thread::SetModeRequest { mode: value.into() }.encode_to_vec(),
        "effort" => pb::thread::SetEffortRequest {
            effort: value.into(),
        }
        .encode_to_vec(),
        other => panic!("no setting {other}"),
    };
    let body = r.call_body(t, call(&format!("set_{what}"), args)).await;
    let reply = pb::common::Reply::decode(body.as_wire().expect("a wire reply").as_ref()).unwrap();
    match reply.result.expect("a result") {
        pb::common::reply::Result::Ok(_) => Ok(()),
        pb::common::reply::Result::Error(e) => {
            assert!(!e.next.is_empty(), "{}: a next step", e.code);
            Err(e.code)
        }
    }
}

pub(crate) async fn created_on(r: &mut Rig, t: &Address, backend: &str) {
    let ThreadMsg::Create(mut c) = create("x") else {
        panic!("a create")
    };
    c.backend = backend.into();
    assert!(matches!(
        r.call(t, ThreadMsg::Create(c)).await,
        ThreadReply::Created { .. }
    ));
}

/// Sends one message and waits for its turn to end.
pub(crate) async fn turn(r: &mut Rig, t: &Address, text: &str) {
    let ended = |r: &Rig| {
        r.tiers
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|e| matches!(e, TierEvent::Busy { busy: false, .. }))
            .count()
    };
    let before = ended(r);
    let say = ThreadMsg::Say(Say {
        text: text.into(),
        images: vec![],
    });
    assert_eq!(r.call(t, say).await, ThreadReply::Accepted);
    let r: &Rig = r;
    r.until("the turn to end", || ended(r) > before).await;
}

pub(crate) async fn state(r: &Rig, t: &Address) -> ThreadState {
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
        s.apply(t, &e.entry, e.hash, &SchemaFacts);
    }
    s
}

fn last_start(r: &Rig) -> h7_backend_runtime::SessionStart {
    r.host.seen.starts.lock().unwrap().last().cloned().unwrap()
}

#[tokio::test]
async fn settings_of_a_thread_not_running_are_logged_and_its_next_session_starts_with_them() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/1");
    created_on(&mut r, &t, "launch").await;
    set(&mut r, &t, "model", "opus").await.unwrap();
    set(&mut r, &t, "mode", "default").await.unwrap();
    set(&mut r, &t, "effort", "high").await.unwrap();
    let kinds = r.kinds(&t).await;
    // A model is a route (routes spec 6.2).
    for kind in [tk::ROUTE_CHANGED, stored::MODE_CHANGED, tk::EFFORT_CHANGED] {
        assert!(kinds.contains(&kind.to_string()), "{kind}");
    }
    let s = state(&r, &t).await;
    assert_eq!(
        (s.model.as_deref(), s.mode.as_deref(), s.effort.as_deref()),
        (Some("opus"), Some("default"), Some("high"))
    );
    turn(&mut r, &t, "one").await;
    let start = last_start(&r);
    assert_eq!(
        (
            start.model.as_deref(),
            start.mode.as_deref(),
            start.effort.as_deref()
        ),
        (Some("opus"), Some("default"), Some("high"))
    );
}

#[tokio::test]
async fn a_running_session_takes_what_its_backend_changes_live() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/2");
    created_on(&mut r, &t, "turn").await;
    turn(&mut r, &t, "one").await;
    set(&mut r, &t, "model", "m2").await.unwrap();
    set(&mut r, &t, "mode", "default").await.unwrap();
    set(&mut r, &t, "effort", "low").await.unwrap();
    assert_eq!(
        r.host.seen.settings.lock().unwrap().clone(),
        ["model:m2", "mode:default", "effort:low"]
    );
    assert_eq!(state(&r, &t).await.effort.as_deref(), Some("low"));
    assert_eq!(r.host.seen.stops.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn an_effort_taken_at_launch_restarts_the_session_before_the_next_message() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/3");
    created_on(&mut r, &t, "launch").await;
    turn(&mut r, &t, "one").await;
    set(&mut r, &t, "effort", "high").await.unwrap();
    // Nothing happens to the session until the next message.
    assert_eq!(r.host.seen.stops.load(Ordering::SeqCst), 0);
    assert!(r.host.seen.settings.lock().unwrap().is_empty());
    turn(&mut r, &t, "two").await;
    assert_eq!(r.host.seen.stops.load(Ordering::SeqCst), 1);
    assert_eq!(r.host.seen.heats.load(Ordering::SeqCst), 2);
    let start = last_start(&r);
    assert_eq!(
        (start.resume.as_deref(), start.effort.as_deref()),
        (Some("s-1"), Some("high"))
    );
    assert_eq!(r.host.seen.inputs.lock().unwrap().clone(), ["one", "two"]);
}

/// The conversation's notices (`thread.notice`), oldest first.
pub(crate) async fn notices(r: &Rig, t: &Address) -> Vec<String> {
    let got = r
        .store
        .logs()
        .catch_up(t, 0, h7_kernel::genesis_hash(t), 10_000)
        .await
        .unwrap();
    let h7_store::catchup::CatchUp::Entries { entries, .. } = got else {
        panic!("entries")
    };
    entries
        .iter()
        .filter(|e| e.entry.kind == stored::NOTICE)
        .map(|e| {
            pb::thread::NoticeEvent::decode(e.entry.payload.as_ref())
                .unwrap()
                .text
        })
        .collect()
}

#[tokio::test]
async fn a_restart_for_a_setting_is_told() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/30");
    created_on(&mut r, &t, "launch").await;
    turn(&mut r, &t, "one").await;
    set(&mut r, &t, "effort", "high").await.unwrap();
    turn(&mut r, &t, "two").await;
    assert_eq!(
        notices(&r, &t).await,
        ["Restarting launch for the new setting…"]
    );
}

#[tokio::test]
async fn a_restart_waits_for_running_agents_and_says_so_once() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/31");
    let ThreadMsg::Create(mut c) = create_with("x", Some(1), h7_config::Level::I0) else {
        panic!("a create")
    };
    c.backend = "launch".into();
    r.call(&t, ThreadMsg::Create(c)).await;
    // The CLI starts a subagent that runs on after the turn.
    turn(&mut r, &t, "sub").await;
    set(&mut r, &t, "effort", "high").await.unwrap();
    turn(&mut r, &t, "two").await;
    turn(&mut r, &t, "three").await;
    assert_eq!(r.host.seen.stops.load(Ordering::SeqCst), 0, "no restart");
    assert_eq!(
        notices(&r, &t).await,
        ["The new setting applies to the first message after the running agents finish."]
    );
}

#[tokio::test]
async fn default_clears_the_effort() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/4");
    created_on(&mut r, &t, "turn").await;
    set(&mut r, &t, "effort", "high").await.unwrap();
    set(&mut r, &t, "effort", "default").await.unwrap();
    assert_eq!(state(&r, &t).await.effort, None);
    turn(&mut r, &t, "one").await;
    assert_eq!(last_start(&r).effort, None);
}

#[tokio::test]
async fn a_value_the_thread_cannot_take_is_refused_and_not_logged() {
    let mut r = rig().await;
    let launch = a("h7://you/laptop/thread/5");
    created_on(&mut r, &launch, "launch").await;
    let none = a("h7://you/laptop/thread/6");
    created_on(&mut r, &none, "noeffort").await;
    let missing = a("h7://you/laptop/thread/7");
    let cases = [
        (&launch, "mode", "bypassPermissions", "h7/bad_argument"),
        (&launch, "mode", "nosuch", "h7/bad_argument"),
        (&launch, "mode", " ", "h7/bad_argument"),
        (&launch, "model", " ", "h7/bad_argument"),
        (&launch, "effort", "max", "h7/bad_argument"),
        (&none, "effort", "high", "h7/bad_argument"),
        (&missing, "model", "opus", "h7/thread_not_created"),
    ];
    for (t, what, value, code) in cases {
        let got = set(&mut r, t, what, value).await;
        assert_eq!(got, Err(code.to_string()), "{what} {value:?} on {t}");
    }
    for t in [&launch, &none] {
        let kinds = r.kinds(t).await;
        for kind in [
            stored::MODEL_CHANGED,
            tk::ROUTE_CHANGED,
            stored::MODE_CHANGED,
            tk::EFFORT_CHANGED,
        ] {
            assert!(!kinds.contains(&kind.to_string()), "{t}: {kind}");
        }
    }
}

#[tokio::test]
async fn a_change_the_running_session_refuses_is_the_calls_error() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/8");
    created_on(&mut r, &t, "turn").await;
    turn(&mut r, &t, "one").await;
    assert!(set(&mut r, &t, "model", "refused").await.is_err());
    let s = state(&r, &t).await;
    assert_ne!(s.model.as_deref(), Some("refused"));
}

/// `swap_backend`: `Ok(swapped)`, or the error's code and next step.
async fn swap(
    r: &mut Rig,
    t: &Address,
    backend: &str,
    model: Option<&str>,
) -> Result<bool, (String, String)> {
    let args = pb::thread::SwapBackendRequest {
        backend: backend.into(),
        model: model.map(Into::into),
    };
    let body = r
        .call_body(t, call("swap_backend", args.encode_to_vec()))
        .await;
    let reply = pb::common::Reply::decode(body.as_wire().expect("a wire reply").as_ref()).unwrap();
    match reply.result.expect("a result") {
        pb::common::reply::Result::Ok(b) => Ok(pb::thread::SwapBackendReply::decode(b.as_slice())
            .unwrap()
            .swapped),
        pb::common::reply::Result::Error(e) => Err((e.code, e.next)),
    }
}

/// Writes what a session records of one exchange: a turn that completed.
async fn exchange(r: &Rig, t: &Address, user: &str, agent: &str) {
    use bytes::Bytes;
    use h7_kernel::store::NewEntry;
    let entries = [
        (
            stored::USER_MESSAGE,
            pb::thread::UserMessageEvent {
                text: user.into(),
                images: 0,
            }
            .encode_to_vec(),
        ),
        (
            stored::TURN_STARTED,
            pb::thread::TurnStartedEvent::default().encode_to_vec(),
        ),
        (
            stored::TEXT,
            pb::thread::TextEvent {
                text: agent.into(),
                origin: None,
            }
            .encode_to_vec(),
        ),
        (
            stored::TURN_ENDED,
            pb::thread::TurnEndedEvent {
                status: pb::thread::TurnStatus::Completed as i32,
                ..Default::default()
            }
            .encode_to_vec(),
        ),
    ];
    for (kind, payload) in entries {
        let e = NewEntry::new(t.clone(), kind, Bytes::from(payload));
        r.host.store.append(t, &e).await.unwrap();
    }
}

#[tokio::test]
async fn a_swap_moves_the_thread_and_its_first_message_there_carries_the_conversation() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/20");
    created_on(&mut r, &t, "launch").await;
    set(&mut r, &t, "mode", "default").await.unwrap();
    set(&mut r, &t, "effort", "high").await.unwrap();
    turn(&mut r, &t, "one").await;
    exchange(&r, &t, "fix the parser", "done: the parser is fixed").await;
    assert_eq!(swap(&mut r, &t, "turn", Some("gpt")).await, Ok(true));
    assert_eq!(
        r.host.seen.stops.load(Ordering::SeqCst),
        1,
        "the old session stops"
    );
    // `swap_backend` is an alias of `set_route`.
    assert!(r.kinds(&t).await.contains(&tk::ROUTE_CHANGED.to_string()));
    turn(&mut r, &t, "now the tests").await;
    let start = last_start(&r);
    assert_eq!(
        (
            start.backend.as_str(),
            start.resume.as_deref(),
            start.model.as_deref(),
            start.mode.as_deref(),
            start.effort.as_deref()
        ),
        ("turn", None, Some("gpt"), Some("default"), None)
    );
    let sent = r.host.seen.inputs.lock().unwrap().last().cloned().unwrap();
    assert!(sent.starts_with("<h7-handoff>\n"), "{sent}");
    assert!(sent.contains("User: fix the parser"), "{sent}");
    assert!(sent.contains("Agent: done: the parser is fixed"), "{sent}");
    assert!(sent.ends_with("</h7-handoff>\n\nnow the tests"), "{sent}");
    assert_eq!(
        notices(&r, &t).await,
        [
            "This thread is on turn now. Your next message also sends the conversation so far to \
          turn's provider."
        ]
    );
}

/// Writes what a session records when it starts, and of one tool call.
async fn record(r: &Rig, t: &Address, kind: &str, payload: Vec<u8>) {
    let e = h7_kernel::store::NewEntry::new(t.clone(), kind, bytes::Bytes::from(payload));
    r.host.store.append(t, &e).await.unwrap();
}

async fn session_started(r: &Rig, t: &Address, id: &str) {
    let ev = pb::thread::SessionStartedEvent {
        session_id: id.into(),
        ..Default::default()
    };
    record(r, t, stored::SESSION_STARTED, ev.encode_to_vec()).await;
}

async fn tool(r: &Rig, t: &Address, command: &str, output: &str) {
    let call = pb::thread::ToolCallEvent {
        id: "c1".into(),
        name: "Bash".into(),
        input_json: serde_json::json!({ "command": command }).to_string(),
        view: None,
        origin: None,
    };
    record(r, t, stored::TOOL_CALL, call.encode_to_vec()).await;
    let result = pb::thread::ToolResultEvent {
        id: "c1".into(),
        output: output.into(),
        is_error: true,
        origin: None,
    };
    record(r, t, stored::TOOL_RESULT, result.encode_to_vec()).await;
}

#[tokio::test]
async fn a_swap_back_resumes_the_earlier_chat_and_hands_only_what_it_missed() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/22");
    created_on(&mut r, &t, "launch").await;
    turn(&mut r, &t, "one").await;
    session_started(&r, &t, "s-launch").await;
    exchange(&r, &t, "fix the parser", "done: the parser is fixed").await;
    assert_eq!(swap(&mut r, &t, "turn", None).await, Ok(true));
    turn(&mut r, &t, "now the tests").await;
    session_started(&r, &t, "s-turn").await;
    exchange(&r, &t, "add a test", "added one").await;
    tool(
        &r,
        &t,
        "cargo test",
        "\nerror[E0425]: cannot find value\nmore",
    )
    .await;

    assert_eq!(swap(&mut r, &t, "launch", None).await, Ok(true));
    let s = state(&r, &t).await;
    assert_eq!(s.session_id(), Some("s-launch"));
    assert_eq!(
        s.native
            .iter()
            .map(|(key, n)| (key.as_str(), n.session_id.as_str()))
            .collect::<Vec<_>>(),
        [("launch", "s-launch"), ("turn", "s-turn")]
    );
    turn(&mut r, &t, "go on").await;
    assert_eq!(last_start(&r).resume.as_deref(), Some("s-launch"));
    let sent = r.host.seen.inputs.lock().unwrap().last().cloned().unwrap();
    assert!(
        sent.contains("You worked on this conversation earlier"),
        "{sent}"
    );
    assert!(sent.contains("User: now the tests"), "{sent}");
    assert!(sent.contains("User: add a test"), "{sent}");
    assert!(sent.contains("Tool: Run cargo test"), "{sent}");
    assert!(
        sent.contains("Result: failed, error[E0425]: cannot find value\n"),
        "{sent}"
    );
    assert!(
        !sent.contains("fix the parser"),
        "it saw that already: {sent}"
    );
    assert!(sent.ends_with("</h7-handoff>\n\ngo on"), "{sent}");
    assert_eq!(
        notices(&r, &t).await,
        [
            "This thread is on turn now. Your next message also sends the conversation so far \
             to turn's provider.",
            "This thread is on launch now. It goes on in its earlier chat, and your next \
             message also sends what it missed since then to launch's provider.",
        ]
    );
    // Settled again: the chat it went on in is its current one.
    session_started(&r, &t, "s-launch").await;
    let s = state(&r, &t).await;
    assert!(!s.handoff());
    assert_eq!(s.seed_due, None);
    assert_eq!(
        s.native.keys().map(String::as_str).collect::<Vec<_>>(),
        ["launch", "turn"]
    );
}

#[tokio::test]
async fn a_swap_back_with_nothing_said_since_hands_nothing() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/23");
    created_on(&mut r, &t, "launch").await;
    turn(&mut r, &t, "one").await;
    session_started(&r, &t, "s-launch").await;
    assert_eq!(swap(&mut r, &t, "turn", None).await, Ok(true));
    assert_eq!(swap(&mut r, &t, "launch", None).await, Ok(true));
    turn(&mut r, &t, "two").await;
    assert_eq!(last_start(&r).resume.as_deref(), Some("s-launch"));
    assert_eq!(r.host.seen.inputs.lock().unwrap().last().unwrap(), "two");
    assert_eq!(
        notices(&r, &t).await.last().unwrap(),
        "This thread is on launch now. It goes on in its earlier chat and missed nothing since."
    );
}

#[tokio::test]
async fn a_mode_that_could_allow_more_is_not_carried() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/21");
    let ThreadMsg::Create(mut c) = create("x") else {
        panic!("a create")
    };
    c.backend = "launch".into();
    c.mode = Some("auto".into());
    r.call(&t, ThreadMsg::Create(c)).await;
    assert_eq!(swap(&mut r, &t, "turn", None).await, Ok(true));
    let s = state(&r, &t).await;
    assert_eq!((s.mode, s.model), (None, None));
}

#[tokio::test]
async fn a_swap_to_the_backend_the_thread_is_on_only_changes_the_model() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/22");
    created_on(&mut r, &t, "launch").await;
    assert_eq!(swap(&mut r, &t, "launch", Some("m2")).await, Ok(false));
    assert_eq!(swap(&mut r, &t, "launch", None).await, Ok(false));
    let s = state(&r, &t).await;
    assert_eq!(s.model.as_deref(), Some("m2"));
    let kinds = r.kinds(&t).await;
    let changes = kinds.iter().filter(|k| *k == tk::ROUTE_CHANGED).count();
    assert_eq!(changes, 1, "only the model changed: {kinds:?}");
    assert!(!kinds.contains(&tk::BACKEND_SWAPPED.to_string()));
}

#[tokio::test]
async fn a_swap_the_server_cannot_run_is_refused_with_how_to_fix_it() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/23");
    created_on(&mut r, &t, "launch").await;
    let (code, next) = swap(&mut r, &t, "offbackend", None).await.unwrap_err();
    assert_eq!(code, "h7/thread_session_failed");
    assert!(
        next.contains("enabled = true under [backends.offbackend]"),
        "{next}"
    );
    for (backend, code) in [
        ("missing", "h7/thread_session_failed"),
        (" ", "h7/bad_argument"),
    ] {
        let got = swap(&mut r, &t, backend, None).await.unwrap_err();
        assert_eq!(got.0, code, "{backend:?}");
    }
    let none = a("h7://you/laptop/thread/24");
    let got = swap(&mut r, &none, "turn", None).await.unwrap_err();
    assert_eq!(got.0, "h7/thread_not_created");
    let kinds = r.kinds(&t).await;
    for kind in [tk::ROUTE_CHANGED, tk::ROUTE_REQUESTED] {
        assert!(!kinds.contains(&kind.to_string()), "{kind}");
    }
}
