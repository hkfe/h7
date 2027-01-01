#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::support;

use std::sync::atomic::Ordering;

use bytes::Bytes;
use h7_backend_runtime::EngineError;
use h7_kernel::Presence;
use h7_kernel::store::NewEntry;
use h7_threads::codes;
use h7_threads::kinds::backend;
use h7_threads::msg::{Say, ThreadKind, ThreadMsg, ThreadReply, Tier};
use h7_threads::signals::TierEvent;
use h7_warden::budget_chain;
use support::{a, create, rig, root_chain};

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
    // The tokens land on the thread's own budget level (spec 8), not only
    // in the folded facts.
    let grant = r.deps.grants.cached(&t).expect("a grant");
    let level = *budget_chain(&grant.verified).last().expect("a level");
    assert_eq!(r.deps.budgets.tokens_used(&level.key), 120);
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
    // The chain fits the depth (two levels), so only the kind is wrong.
    let ThreadMsg::Create(mut c) = create("x") else {
        panic!("a create")
    };
    c.chain = vec![root_chain()[0].clone(), root_chain()[0].clone()];
    assert_eq!(c.kind, ThreadKind::Thread);
    let ThreadReply::Failed { code, .. } = r.call(&t, ThreadMsg::Create(c)).await else {
        panic!("refused")
    };
    assert_eq!(code, codes::THREAD_BAD_MESSAGE);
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
async fn a_reheat_on_the_default_model_keeps_the_model_unset() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/40");
    // The backend ran its default and reported the name it resolved.
    *r.host.seen.resolved.lock().unwrap() = Some("gpt-5.x".into());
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
    r.call(&t, say("two")).await;
    let starts = r.host.seen.starts.lock().unwrap().clone();
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[1].resume.as_deref(), Some("s-1"));
    // The route the session stamps on its entries has no model either.
    assert_eq!(starts[1].model, None);
    assert_eq!(starts[1].route().model, None);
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
async fn a_failed_write_does_not_leave_the_thread_busy() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/10");
    r.call(&t, create("x")).await;
    let ThreadReply::Failed { code, .. } = r.call(&t, say("gone")).await else {
        panic!("refused")
    };
    assert_eq!(code, EngineError::Gone.code());
    assert!(
        !r.tiers
            .has(|e| matches!(e, TierEvent::Busy { busy: true, .. })),
        "no turn started, so the keeper must not see a busy thread"
    );
}

#[tokio::test]
async fn a_newer_session_in_the_log_beats_a_stale_warm_state() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/11");
    r.call(&t, create("x")).await;
    r.call(&t, say("one")).await;
    r.until("turn one", || {
        r.tiers
            .has(|e| matches!(e, TierEvent::Busy { busy: false, .. }))
    })
    .await;
    // The snapshot keeps warm state for session s-1.
    r.call(&t, ThreadMsg::Cool).await;
    r.kernel.park(&t).await.unwrap();
    // Then the log names a newer session (as after a crash while hot).
    let started = serde_json::json!({"record": "event", "type": "started", "session_id": "s-2", "model": "m"});
    let entry = NewEntry::new(
        t.clone(),
        backend::SESSION_STARTED,
        Bytes::from(serde_json::to_vec(&started).unwrap()),
    );
    r.host.store.append(&t, &entry).await.unwrap();
    r.call(&t, say("two")).await;
    let starts = r.host.seen.starts.lock().unwrap().clone();
    assert_eq!(
        starts.last().unwrap().resume.as_deref(),
        Some("s-2"),
        "the log's session wins over the snapshot's warm state"
    );
}

#[tokio::test]
async fn a_failed_heat_keeps_the_warm_state_for_the_next_try() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/12");
    r.call(&t, create("x")).await;
    r.call(&t, say("one")).await;
    r.until("turn one", || {
        r.tiers
            .has(|e| matches!(e, TierEvent::Busy { busy: false, .. }))
    })
    .await;
    r.call(&t, ThreadMsg::Cool).await;
    r.host.fail.store(true, Ordering::SeqCst);
    assert!(matches!(
        r.call(&t, say("two")).await,
        ThreadReply::Failed { .. }
    ));
    r.host.fail.store(false, Ordering::SeqCst);
    assert_eq!(r.call(&t, say("three")).await, ThreadReply::Accepted);
    let starts = r.host.seen.starts.lock().unwrap().clone();
    assert_eq!(starts.len(), 3);
    assert_eq!(
        starts[2].resume.as_deref(),
        Some("s-1"),
        "the failed heat did not lose the warm state"
    );
}

#[tokio::test]
async fn cool_and_interrupt_answer_what_really_happened() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/13");
    for msg in [ThreadMsg::Cool, ThreadMsg::Interrupt] {
        let ThreadReply::Failed { code, .. } = r.call(&t, msg).await else {
            panic!("refused")
        };
        assert_eq!(code, codes::THREAD_NOT_CREATED);
    }
    r.call(&t, create("x")).await;
    assert_eq!(
        r.call(&t, ThreadMsg::Cool).await,
        ThreadReply::Cooled { warm: false },
        "a thread that never ran has no warm state"
    );
}

#[tokio::test]
async fn status_reads_are_not_activity_and_add_no_tier_entry() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/14");
    r.call(&t, create("x")).await;
    r.tiers.0.lock().unwrap().clear();
    r.call(&t, ThreadMsg::Status).await;
    assert!(
        !r.tiers.has(|e| matches!(e, TierEvent::Active { .. })),
        "polling status must not refresh the LRU"
    );
    let ghost = a("h7://you/laptop/thread/15");
    r.call(&ghost, ThreadMsg::Status).await;
    r.call(&ghost, say("hi")).await;
    assert!(
        !r.tiers.has(|e| match e {
            TierEvent::Woke { thread, .. } | TierEvent::Active { thread } => thread == &ghost,
            _ => false,
        }),
        "a thread never created is not counted"
    );
}

#[tokio::test]
async fn a_cool_that_races_an_exit_still_raises_the_notice() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/16");
    r.call(&t, create("x")).await;
    r.call(&t, say("exit")).await;
    // Usually ahead of the next tap tick, so the cool reads the exit.
    r.call(&t, ThreadMsg::Cool).await;
    r.until("the exit notice", || {
        r.notices.codes().contains(&codes::THREAD_SESSION_FAILED)
    })
    .await;
    let ThreadReply::Info(info) = r.call(&t, ThreadMsg::Status).await else {
        panic!("info")
    };
    assert_eq!(info.tier, Tier::Warm);
}

struct Empty;

impl h7_statetree::traits::TreeRead for Empty {
    fn get(&self, _addr: &h7_kernel::Address, _prop: &str) -> Option<&h7_statetree::Value> {
        None
    }
    fn exists(&self, _addr: &h7_kernel::Address) -> bool {
        false
    }
}

/// Contract 8.10: an actor that stops mid-turn (a crash, a server restart)
/// ends the turn `interrupted` when it starts again, so the thread reads
/// idle and not busy.
#[tokio::test]
async fn a_restart_mid_turn_ends_the_turn_interrupted() {
    use h7_services_api::pb;
    use h7_statetree::derive::{Deriver, Tx};
    use h7_store::catchup::CatchUp;
    use h7_threads::derive::ThreadDeriver;
    use h7_threads::facts::SchemaFacts;
    use prost::Message;

    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/17");
    r.call(&t, create("x")).await;
    r.call(&t, say("wait")).await;
    r.until("the turn to start", || {
        r.tiers
            .has(|e| matches!(e, TierEvent::Busy { busy: true, .. }))
    })
    .await;
    r.kernel.park(&t).await.unwrap();
    let ThreadReply::Info(info) = r.call(&t, ThreadMsg::Status).await else {
        panic!("info")
    };
    assert_eq!((info.status.as_str(), info.tier), ("idle", Tier::Warm));

    let CatchUp::Entries { entries, .. } = r
        .store
        .logs()
        .catch_up(&t, 0, h7_kernel::genesis_hash(&t), 10_000)
        .await
        .unwrap()
    else {
        panic!("entries")
    };
    let kinds: Vec<&str> = entries.iter().map(|e| e.entry.kind.as_str()).collect();
    let ended = kinds
        .iter()
        .position(|k| *k == "thread.turn_ended")
        .expect("a closing turn_ended");
    let tier = kinds
        .iter()
        .rposition(|k| *k == "thread.tier")
        .expect("the restart's tier");
    assert!(
        ended < tier,
        "the turn ends before the tier resets: {kinds:?}"
    );
    let ev = pb::thread::TurnEndedEvent::decode(entries[ended].entry.payload.as_ref()).unwrap();
    assert_eq!(ev.status, pb::thread::TurnStatus::Interrupted as i32);

    // What the tree shows of it.
    let d = ThreadDeriver::new(std::sync::Arc::new(SchemaFacts));
    let mut tx = Tx::new(&Empty);
    for e in entries
        .iter()
        .filter(|e| d.kinds().contains(&e.entry.kind.as_str()))
    {
        d.derive(&t, &e.entry, &mut tx).unwrap();
    }
    let state = pb::tree::ThreadState::Idle as i32;
    assert_eq!(
        tx.get(&t, "state"),
        Some(h7_statetree::Value::I64(i64::from(state)))
    );
    assert_eq!(tx.get(&t, "busy"), Some(h7_statetree::Value::Bool(false)));
    let reason = pb::thread::TurnStatus::Interrupted as i32;
    assert_eq!(
        tx.get(&t, "ended_reason"),
        Some(h7_statetree::Value::I64(i64::from(reason)))
    );

    // Once only: a second restart adds no second end.
    r.kernel.park(&t).await.unwrap();
    r.call(&t, ThreadMsg::Status).await;
    let ends = r
        .kinds(&t)
        .await
        .iter()
        .filter(|k| *k == "thread.turn_ended")
        .count();
    assert_eq!(ends, 1);
}
