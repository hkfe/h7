#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::atomic::Ordering;

use h7_kernel::Presence;
use h7_threads::codes;
use h7_threads::msg::{Say, ThreadKind, ThreadMsg, ThreadReply, Tier};
use h7_threads::signals::TierEvent;
use support::{a, create, rig};

fn say(text: &str) -> ThreadMsg {
    ThreadMsg::Say(Say {
        text: text.into(),
        images: vec![],
    })
}

#[tokio::test]
async fn create_then_say_runs_a_turn_and_counts_tokens() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/1");
    assert_eq!(
        r.call(&t, create("fix")).await,
        ThreadReply::Created { thread: t.clone() }
    );
    assert_eq!(r.call(&t, say("hello")).await, ThreadReply::Accepted);
    r.until("the turn to end", || {
        r.tiers
            .has(|e| matches!(e, TierEvent::Busy { busy: false, .. }))
    })
    .await;
    let ThreadReply::Info(info) = r.call(&t, ThreadMsg::Status).await else {
        panic!("info")
    };
    assert_eq!(
        (info.status.as_str(), info.tokens, info.tier),
        ("idle", 120, Tier::Hot)
    );
    assert_eq!(r.host.seen.inputs.lock().unwrap().as_slice(), ["hello"]);
    let kinds = r.kinds(&t).await;
    assert_eq!(kinds[0], "thread.created");
    assert!(kinds.contains(&"thread.tier".to_string()));
    assert!(r.tiers.has(|e| matches!(
        e,
        TierEvent::Heated {
            pid: Some(4242),
            ..
        }
    )));
}

#[tokio::test]
async fn a_thread_cannot_be_created_twice_or_used_before_creation() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/2");
    let ThreadReply::Failed { code, .. } = r.call(&t, say("hi")).await else {
        panic!("refused")
    };
    assert_eq!(code, codes::THREAD_NOT_CREATED);
    r.call(&t, create("x")).await;
    let ThreadReply::Failed { code, .. } = r.call(&t, create("x")).await else {
        panic!("refused")
    };
    assert_eq!(code, codes::THREAD_EXISTS);
}

#[tokio::test]
async fn the_kind_must_match_the_address() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/3/agent/1");
    let ThreadReply::Failed { code, .. } = r.call(&t, create("x")).await else {
        panic!("refused")
    };
    assert_eq!(code, codes::THREAD_BAD_MESSAGE);
    let _ = ThreadKind::Agent;
}

#[tokio::test]
async fn cooling_keeps_the_session_and_the_next_say_resumes_it() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/4");
    r.call(&t, create("x")).await;
    r.call(&t, say("one")).await;
    r.until("turn one", || {
        r.tiers
            .has(|e| matches!(e, TierEvent::Busy { busy: false, .. }))
    })
    .await;
    assert_eq!(
        r.call(&t, ThreadMsg::Cool).await,
        ThreadReply::Cooled { warm: true }
    );
    assert_eq!(r.host.seen.stops.load(Ordering::SeqCst), 1);
    assert!(r.tiers.has(|e| matches!(e, TierEvent::Cooled { .. })));
    r.call(&t, say("two")).await;
    let starts = r.host.seen.starts.lock().unwrap().clone();
    assert_eq!(starts.len(), 2);
    assert_eq!(
        starts[1].resume.as_deref(),
        Some("s-1"),
        "warm state resumes the session"
    );
}

#[tokio::test]
async fn a_parked_thread_wakes_from_its_log_and_snapshot() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/5");
    r.call(&t, create("keep me")).await;
    r.call(&t, say("one")).await;
    r.until("turn one", || {
        r.tiers
            .has(|e| matches!(e, TierEvent::Busy { busy: false, .. }))
    })
    .await;
    r.call(&t, ThreadMsg::Cool).await;
    r.kernel.park(&t).await.unwrap();
    assert!(matches!(
        r.kernel.presence(&t),
        Presence::Parked | Presence::Cold { .. }
    ));
    let ThreadReply::Info(info) = r.call(&t, ThreadMsg::Status).await else {
        panic!("info")
    };
    assert_eq!(
        (info.title.as_str(), info.tokens, info.tier),
        ("keep me", 120, Tier::Warm)
    );
    r.call(&t, say("two")).await;
    let starts = r.host.seen.starts.lock().unwrap().clone();
    assert_eq!(
        starts.last().unwrap().resume.as_deref(),
        Some("s-1"),
        "the snapshot kept the warm state"
    );
}

#[tokio::test]
async fn a_failed_heat_is_answered_with_the_backends_code() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/6");
    r.call(&t, create("x")).await;
    r.host.fail.store(true, Ordering::SeqCst);
    let ThreadReply::Failed { code, .. } = r.call(&t, say("hi")).await else {
        panic!("refused")
    };
    assert_eq!(code, "h7/backend_spawn_failed");
}

#[tokio::test]
async fn an_unexpected_exit_is_a_coded_notice_and_the_thread_goes_warm() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/7");
    r.call(&t, create("x")).await;
    r.call(&t, say("exit")).await;
    r.until("the exit notice", || {
        r.notices.codes().contains(&codes::THREAD_SESSION_FAILED)
    })
    .await;
    let ThreadReply::Info(info) = r.call(&t, ThreadMsg::Status).await else {
        panic!("info")
    };
    assert_eq!(info.tier, Tier::Warm);
}

#[tokio::test]
async fn a_create_needs_a_verified_grant_and_may_not_widen_it() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/9");
    let body = r
        .call_body_as(
            &t,
            h7_kernel::Body::local(create("x")),
            h7_kernel::Grant::None,
        )
        .await;
    let ThreadReply::Failed { code, .. } = body.take::<ThreadReply>().unwrap() else {
        panic!("refused")
    };
    assert_eq!(code, codes::GRANT_WIDER, "no grant, no thread");
    let narrow = r
        .deps
        .grants
        .issue(
            &support::Rig::client(),
            &h7_identity::Limits {
                token_budget: Some(10),
                ..support::root_chain()[0].clone()
            },
        )
        .unwrap();
    let narrow = h7_kernel::Grant::Token(bytes::Bytes::from(narrow.token.as_bytes().to_vec()));
    let body = r
        .call_body_as(&t, h7_kernel::Body::local(create("x")), narrow)
        .await;
    let ThreadReply::Failed { code, .. } = body.take::<ThreadReply>().unwrap() else {
        panic!("refused")
    };
    assert_eq!(
        code,
        codes::GRANT_WIDER,
        "a root wider than its sender's grant"
    );
    assert!(r.kinds(&t).await.is_empty(), "nothing was logged");
    assert_eq!(
        r.call(&t, create("x")).await,
        ThreadReply::Created { thread: t.clone() },
        "the rig's wide grant may create it"
    );
}

#[tokio::test]
async fn a_prompt_path_under_a_thread_is_not_a_thread() {
    let mut r = rig().await;
    let ThreadReply::Failed { code, .. } = r
        .call(&a("h7://you/laptop/thread/1/prompt/p3"), ThreadMsg::Status)
        .await
    else {
        panic!("refused")
    };
    assert_eq!(code, codes::THREAD_BAD_MESSAGE);
}

#[tokio::test]
async fn approvals_are_denied_until_the_gate_is_wired() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/8");
    r.call(&t, create("x")).await;
    r.call(&t, say("ask:Bash")).await;
    r.until("an answer to the CLI", || {
        !r.host.seen.approvals.lock().unwrap().is_empty()
    })
    .await;
    let (id, approval) = r.host.seen.approvals.lock().unwrap()[0].clone();
    assert_eq!(id, "r1");
    assert!(matches!(approval, h7_backend_contract::Approval::Deny(_)));
}
