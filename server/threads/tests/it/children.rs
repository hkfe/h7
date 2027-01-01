#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::support;

use h7_config::Level;
use h7_kernel::Address;
use h7_services_api::pb;
use h7_store::catchup::CatchUp;
use h7_threads::codes;
use h7_threads::kinds::backend::stored;
use h7_threads::kinds::thread as tk;
use h7_threads::msg::{ChildAsk, ChildDone, Say, SpawnChild, ThreadKind, ThreadMsg, ThreadReply};
use h7_threads::signals::TierEvent;
use prost::Message;
use support::{Rig, a, create, create_with, rig};

/// The `thread.child_done` entries the parent logged for one child.
async fn done_for(r: &Rig, parent: &Address, child: &Address) -> Vec<String> {
    let CatchUp::Entries { entries, .. } = r
        .store
        .logs()
        .catch_up(parent, 0, h7_kernel::genesis_hash(parent), 10_000)
        .await
        .unwrap()
    else {
        panic!("entries")
    };
    entries
        .iter()
        .filter(|e| e.entry.kind == tk::CHILD_DONE)
        .map(|e| pb::thread::ChildDoneEvent::decode(e.entry.payload.as_ref()).unwrap())
        .filter(|d| d.child == child.to_string())
        .map(|d| d.status)
        .collect()
}

/// Polls (at most 5 s) until `thread`'s log holds an entry of `kind`.
async fn wait_kind(r: &Rig, thread: &Address, kind: &str) {
    for _ in 0..500 {
        if r.kinds(thread).await.iter().any(|k| k == kind) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {kind} in {thread}");
}

fn spawn(id: &str, prompt: &str) -> ThreadMsg {
    ThreadMsg::Spawn(SpawnChild {
        kind: ThreadKind::Agent,
        id: id.into(),
        title: format!("helper {id}"),
        backend: "fake".into(),
        model: None,
        prompt: prompt.into(),
        ask: ChildAsk::default(),
    })
}

#[tokio::test]
async fn a_spawned_child_runs_and_reports_back() {
    let mut r = rig().await;
    let p = a("h7://you/laptop/thread/1");
    let c = a("h7://you/laptop/thread/1/agent/a1");
    r.call(&p, create("parent")).await;
    assert_eq!(
        r.call(&p, spawn("a1", "go")).await,
        ThreadReply::Spawned {
            child: c.clone(),
            queued: false
        }
    );
    r.until("the child's turn", || {
        r.host
            .seen
            .inputs
            .lock()
            .unwrap()
            .contains(&"go".to_string())
    })
    .await;
    wait_kind(&r, &p, tk::CHILD_DONE).await;
    let kinds = r.kinds(&p).await;
    assert!(kinds.contains(&tk::CHILD_SPAWNED.to_string()));
    assert_eq!(done_for(&r, &p, &c).await, ["done"]);
    let ThreadReply::Info(info) = r.call(&c, ThreadMsg::Status).await else {
        panic!("info")
    };
    assert_eq!(info.title, "helper a1");
}

#[tokio::test]
async fn spawns_over_the_cap_wait_for_a_finished_child() {
    let mut r = rig().await;
    let p = a("h7://you/laptop/thread/2");
    r.call(&p, create_with("parent", Some(1), Level::I0)).await;
    r.call(&p, spawn("a1", "")).await;
    let queued = r.call(&p, spawn("a2", "second")).await;
    assert_eq!(
        queued,
        ThreadReply::Spawned {
            child: a("h7://you/laptop/thread/2/agent/a2"),
            queued: true
        }
    );
    assert!(
        r.tiers
            .has(|e| matches!(e, TierEvent::SpawnsWaiting { waiting: 1, .. }))
    );
    // Only the child itself reports (review I2): sent from a1's address.
    let a1 = a("h7://you/laptop/thread/2/agent/a1");
    let done = ChildDone {
        child: a1.clone(),
        status: "done".into(),
        tokens: 5,
    };
    r.send_from(&a1, &p, ThreadMsg::ChildDone(done.clone()));
    r.until("the queued child to start", || {
        r.host
            .seen
            .inputs
            .lock()
            .unwrap()
            .contains(&"second".to_string())
    })
    .await;
    assert!(
        r.tiers
            .has(|e| matches!(e, TierEvent::SpawnsWaiting { waiting: 0, .. })),
        "the queue is empty once a2 starts"
    );
    r.send_from(&a1, &p, ThreadMsg::ChildDone(done));
    r.call(&p, ThreadMsg::Status).await;
    assert_eq!(
        done_for(&r, &p, &a1).await,
        ["done"],
        "a child is done once"
    );
}

/// Review I2: a `ChildDone` from anyone but the child is refused, and the
/// child keeps its slot.
#[tokio::test]
async fn only_the_child_reports_itself_done() {
    let mut r = rig().await;
    let p = a("h7://you/laptop/thread/10");
    let c = a("h7://you/laptop/thread/10/agent/a1");
    r.call(&p, create_with("parent", Some(1), Level::I0)).await;
    r.call(&p, spawn("a1", "")).await;
    let forged = ChildDone {
        child: c.clone(),
        status: "done".into(),
        tokens: 0,
    };
    let ThreadReply::Failed { code, .. } = r.call(&p, ThreadMsg::ChildDone(forged)).await else {
        panic!("a client's ChildDone is refused")
    };
    assert_eq!(code, codes::THREAD_BAD_MESSAGE);
    assert!(done_for(&r, &p, &c).await.is_empty(), "a1 is still open");
    assert_eq!(
        r.call(&p, spawn("a2", "")).await,
        ThreadReply::Spawned {
            child: a("h7://you/laptop/thread/10/agent/a2"),
            queued: true
        },
        "a1 still holds the only slot"
    );
}

/// Review I1: a child whose CLI exits before its first turn ends still
/// reports (`failed`), so its slot goes to the next spawn.
#[tokio::test]
async fn a_child_whose_cli_exits_early_reports_failed() {
    let mut r = rig().await;
    let p = a("h7://you/laptop/thread/11");
    let c1 = a("h7://you/laptop/thread/11/agent/a1");
    let c2 = a("h7://you/laptop/thread/11/agent/a2");
    r.call(&p, create_with("parent", Some(1), Level::I0)).await;
    r.call(&p, spawn("a1", "exit")).await;
    // Queued or started at once, depending on whether a1's report reached
    // the parent first: either way a2 is created.
    let ThreadReply::Spawned { child, .. } = r.call(&p, spawn("a2", "")).await else {
        panic!("spawned")
    };
    assert_eq!(child, c2);
    wait_kind(&r, &c2, tk::CREATED).await;
    wait_kind(&r, &p, tk::CHILD_DONE).await;
    assert_eq!(done_for(&r, &p, &c1).await, ["failed"]);
}

/// Review M2: a grant with `concurrency = 0` refuses spawns instead of
/// queueing them for a slot that never comes.
#[tokio::test]
async fn a_grant_without_child_slots_refuses_spawns() {
    let mut r = rig().await;
    let p = a("h7://you/laptop/thread/12");
    r.call(&p, create_with("parent", Some(0), Level::I0)).await;
    let ThreadReply::Failed { code, .. } = r.call(&p, spawn("a1", "")).await else {
        panic!("refused")
    };
    assert_eq!(code, codes::SPAWN_REFUSED);
    assert!(r.kinds(&p).await.iter().all(|k| k != tk::CHILD_SPAWNED));
}

#[tokio::test]
async fn a_child_is_never_looser_and_never_twice() {
    let mut r = rig().await;
    let p = a("h7://you/laptop/thread/3");
    r.call(&p, create_with("parent", None, Level::I1)).await;
    let mut loose = spawn("a1", "");
    if let ThreadMsg::Spawn(s) = &mut loose {
        s.ask.isolation = Some(Level::I0);
    }
    let ThreadReply::Failed { code, .. } = r.call(&p, loose).await else {
        panic!("refused")
    };
    assert_eq!(code, "h7/isolation_looser");
    r.call(&p, spawn("a2", "")).await;
    let ThreadReply::Failed { code, .. } = r.call(&p, spawn("a2", "")).await else {
        panic!("refused")
    };
    assert_eq!(code, codes::THREAD_EXISTS);
}

#[tokio::test]
async fn a_finished_child_id_is_not_spawned_again() {
    let mut r = rig().await;
    let p = a("h7://you/laptop/thread/9");
    let c = a("h7://you/laptop/thread/9/agent/a1");
    r.call(&p, create("parent")).await;
    r.call(&p, spawn("a1", "")).await;
    let done = ChildDone {
        child: c.clone(),
        status: "done".into(),
        tokens: 0,
    };
    r.send_from(&c, &p, ThreadMsg::ChildDone(done));
    r.call(&p, ThreadMsg::Status).await;
    assert_eq!(done_for(&r, &p, &c).await, ["done"]);
    let ThreadReply::Failed { code, .. } = r.call(&p, spawn("a1", "")).await else {
        panic!("the address is taken by the finished child")
    };
    assert_eq!(code, codes::THREAD_EXISTS);
}

#[tokio::test]
async fn a_cli_subagent_becomes_a_mirrored_child() {
    let mut r = rig().await;
    let p = a("h7://you/laptop/thread/4");
    let x = a("h7://you/laptop/thread/4/agent/x");
    r.call(&p, create_with("parent", Some(1), Level::I0)).await;
    r.call(
        &p,
        ThreadMsg::Say(Say {
            text: "sub".into(),
            images: vec![],
        }),
    )
    .await;
    wait_kind(&r, &x, tk::CREATED).await;
    let ThreadReply::Failed { code, .. } = r
        .call(
            &x,
            ThreadMsg::Say(Say {
                text: "hi".into(),
                images: vec![],
            }),
        )
        .await
    else {
        panic!("a mirrored child takes no messages")
    };
    assert_eq!(code, codes::THREAD_BAD_MESSAGE);
    assert_eq!(
        r.host.seen.heats.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "only the parent runs a backend"
    );
    assert_eq!(
        r.call(&p, spawn("a1", "")).await,
        ThreadReply::Spawned {
            child: a("h7://you/laptop/thread/4/agent/a1"),
            queued: false
        },
        "a mirrored child holds none of the parent's slots"
    );
}

/// Contract 8.10: a mirrored subagent's turn runs in its parent's CLI, so
/// a restart of its own actor does not end it.
#[tokio::test]
async fn a_restart_leaves_a_mirrored_childs_turn_open() {
    let mut r = rig().await;
    let p = a("h7://you/laptop/thread/14");
    let x = a("h7://you/laptop/thread/14/agent/x");
    r.call(&p, create_with("parent", Some(1), Level::I0)).await;
    r.call(
        &p,
        ThreadMsg::Say(Say {
            text: "sub".into(),
            images: vec![],
        }),
    )
    .await;
    wait_kind(&r, &x, tk::CREATED).await;
    // The parent's CLI starts the subagent's turn (as the mirror writes it).
    let started = serde_json::json!({"record": "event", "type": "turn_started"});
    let entry = h7_kernel::store::NewEntry::new(
        x.clone(),
        h7_threads::kinds::backend::TURN_STARTED,
        bytes::Bytes::from(serde_json::to_vec(&started).unwrap()),
    );
    r.host.store.append(&x, &entry).await.unwrap();
    r.kernel.park(&x).await.unwrap();
    r.call(&x, ThreadMsg::Status).await;
    assert!(
        !r.kinds(&x).await.iter().any(|k| k == stored::TURN_ENDED),
        "the parent's CLI still runs the turn"
    );
}

/// Contract 8.10: a spawned child that restarts mid-turn ends the turn
/// and tells its parent, so the parent frees the slot.
#[tokio::test]
async fn a_spawned_child_restarted_mid_turn_reports_stopped() {
    let mut r = rig().await;
    let p = a("h7://you/laptop/thread/15");
    let c = a("h7://you/laptop/thread/15/agent/a1");
    r.call(&p, create("parent")).await;
    r.call(&p, spawn("a1", "wait")).await;
    wait_kind(&r, &c, h7_threads::kinds::backend::TURN_STARTED).await;
    r.kernel.park(&c).await.unwrap();
    r.call(&c, ThreadMsg::Status).await;
    wait_kind(&r, &p, tk::CHILD_DONE).await;
    assert_eq!(done_for(&r, &p, &c).await, ["stopped"]);
}

#[tokio::test]
async fn a_client_cannot_create_a_child_itself() {
    let mut r = rig().await;
    let p = a("h7://you/laptop/thread/6");
    let c = a("h7://you/laptop/thread/6/agent/sneaky");
    r.call(&p, create("parent")).await;
    let mut chain = support::root_chain();
    chain.push(chain[0].clone());
    let forged = ThreadMsg::Create(h7_threads::msg::CreateThread {
        kind: ThreadKind::Agent,
        title: "x".into(),
        backend: "fake".into(),
        model: None,
        mode: None,
        cwd: std::env::temp_dir(),
        background: true,
        mirrored: false,
        chain,
        seen: Vec::new(),
    });
    let ThreadReply::Failed { code, .. } = r.call(&c, forged).await else {
        panic!("refused")
    };
    assert_eq!(code, codes::GRANT_WIDER, "only the parent creates a child");
    assert!(r.kinds(&c).await.is_empty());
}

#[tokio::test]
async fn a_workflows_children_are_swarm_workers() {
    let mut r = rig().await;
    let p = a("h7://you/laptop/thread/7");
    let w = a("h7://you/laptop/thread/7/workflow/w");
    let c = a("h7://you/laptop/thread/7/workflow/w/agent/a1");
    r.call(&p, create("parent")).await;
    let mut wf = spawn("w", "");
    if let ThreadMsg::Spawn(s) = &mut wf {
        s.kind = ThreadKind::Workflow;
    }
    r.call(&p, wf).await;
    wait_kind(&r, &w, tk::CREATED).await;
    assert_eq!(
        r.call(&w, spawn("a1", "")).await,
        ThreadReply::Spawned {
            child: c.clone(),
            queued: false
        }
    );
    let mut created = None;
    for _ in 0..500 {
        let CatchUp::Entries { entries, .. } = r
            .store
            .logs()
            .catch_up(&c, 0, h7_kernel::genesis_hash(&c), 10)
            .await
            .unwrap()
        else {
            panic!("entries")
        };
        if let Some(e) = entries.iter().find(|e| e.entry.kind == tk::CREATED) {
            created = Some(pb::thread::CreatedEvent::decode(e.entry.payload.as_ref()).unwrap());
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let last: h7_identity::Limits =
        serde_json::from_slice(created.unwrap().chain.last().unwrap()).unwrap();
    assert_eq!(last.isolation, Level::I2, "[isolation] swarm_workers");
}

#[tokio::test]
async fn queued_spawns_are_dropped_on_restart() {
    let mut r = rig().await;
    let p = a("h7://you/laptop/thread/5");
    r.call(&p, create_with("parent", Some(1), Level::I0)).await;
    r.call(&p, spawn("a1", "")).await;
    r.call(&p, spawn("a2", "later")).await;
    r.kernel.park(&p).await.unwrap();
    r.call(&p, ThreadMsg::Status).await;
    assert_eq!(
        done_for(&r, &p, &a("h7://you/laptop/thread/5/agent/a2")).await,
        ["dropped"]
    );
    assert!(
        done_for(&r, &p, &a("h7://you/laptop/thread/5/agent/a1"))
            .await
            .is_empty(),
        "a1 is still running"
    );
}

/// A child whose first turn cannot start answers its parent's `Say` with
/// a failure; the parent closes it as `failed` (spec 1.2: no silent
/// failures) and its slot goes to the next spawn.
#[tokio::test]
async fn a_child_that_cannot_start_frees_its_slot() {
    let mut r = rig().await;
    let p = a("h7://you/laptop/thread/8");
    let c1 = a("h7://you/laptop/thread/8/agent/a1");
    let c2 = a("h7://you/laptop/thread/8/agent/a2");
    r.call(&p, create_with("parent", Some(1), Level::I0)).await;
    r.host.fail.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        r.call(&p, spawn("a1", "go")).await,
        ThreadReply::Spawned {
            child: c1.clone(),
            queued: false
        }
    );
    // Queued or started at once, depending on whether a1's failure
    // reached the parent first: either way a2 runs.
    let ThreadReply::Spawned { child, .. } = r.call(&p, spawn("a2", "")).await else {
        panic!("spawned")
    };
    assert_eq!(child, c2);
    wait_kind(&r, &c2, tk::CREATED).await;
    wait_kind(&r, &p, tk::CHILD_DONE).await;
    assert_eq!(done_for(&r, &p, &c1).await, ["failed"]);
    assert!(r.notices.codes().contains(&"h7/backend_spawn_failed"));
}

/// The `h7/isolation_fell_back` warnings in `thread`'s conversation.
async fn fell_back_notices(r: &Rig, thread: &Address) -> Vec<pb::thread::NoticeEvent> {
    let CatchUp::Entries { entries, .. } = r
        .store
        .logs()
        .catch_up(thread, 0, h7_kernel::genesis_hash(thread), 10_000)
        .await
        .unwrap()
    else {
        panic!("entries")
    };
    entries
        .iter()
        .filter(|e| e.entry.kind == stored::NOTICE)
        .map(|e| pb::thread::NoticeEvent::decode(e.entry.payload.as_ref()).unwrap())
        .filter(|n| n.code.as_deref() == Some(codes::ISOLATION_FELL_BACK))
        .collect()
}

fn fell_back_count(r: &Rig) -> usize {
    r.notices
        .codes()
        .iter()
        .filter(|c| **c == codes::ISOLATION_FELL_BACK)
        .count()
}

#[tokio::test]
async fn a_thread_that_asks_for_i2_is_told_it_runs_as_i1() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/40");
    r.call(&t, create_with("strict", None, Level::I2)).await;
    let told = fell_back_notices(&r, &t).await;
    assert_eq!(told.len(), 1, "told once, when it is created");
    assert_eq!(told[0].level, pb::thread::Level::Warn as i32);
    // The envelope beside the old fields (error codes spec 9.3).
    assert_eq!(told[0].code.as_deref(), Some(codes::ISOLATION_FELL_BACK));
    let p = told[0]
        .problem
        .as_ref()
        .expect("the notice carries problem");
    assert_eq!(
        (p.code.as_str(), p.from.as_str()),
        (codes::ISOLATION_FELL_BACK, "server")
    );
    let text = &told[0].text;
    let want = "this thread asked for isolation I2 (its own worktree) but runs as I1";
    assert!(text.starts_with(want), "{text}");
    assert_eq!(
        told[0].next.as_deref(),
        Some(codes::next_step(codes::ISOLATION_FELL_BACK))
    );
    assert_eq!(fell_back_count(&r), 1, "and raised as a coded notice");
    // A thread that runs as asked hears nothing.
    let plain = a("h7://you/laptop/thread/41");
    r.call(&plain, create("plain")).await;
    let one = a("h7://you/laptop/thread/42");
    r.call(&one, create_with("scoped", None, Level::I1)).await;
    assert!(fell_back_notices(&r, &plain).await.is_empty());
    assert!(fell_back_notices(&r, &one).await.is_empty());
    assert_eq!(fell_back_count(&r), 1);
}

#[tokio::test]
async fn a_swarm_worker_running_as_i1_is_told_and_so_is_its_parent() {
    let mut r = rig().await;
    let p = a("h7://you/laptop/thread/43");
    let w = a("h7://you/laptop/thread/43/workflow/w");
    let c = a("h7://you/laptop/thread/43/workflow/w/agent/a1");
    r.call(&p, create("parent")).await;
    let mut wf = spawn("w", "");
    if let ThreadMsg::Spawn(s) = &mut wf {
        s.kind = ThreadKind::Workflow;
    }
    r.call(&p, wf).await;
    wait_kind(&r, &w, tk::CREATED).await;
    r.call(&w, spawn("a1", "")).await;
    let asked = fell_back_notices(&r, &w).await;
    assert_eq!(asked.len(), 1, "the workflow that asked is told");
    let text = &asked[0].text;
    let want = format!("child {c} asked for isolation I2");
    assert!(text.starts_with(&want), "{text}");
    wait_kind(&r, &c, stored::NOTICE).await;
    let own = fell_back_notices(&r, &c).await;
    assert_eq!(own.len(), 1, "the worker is told in its own conversation");
    let text = &own[0].text;
    assert!(text.starts_with("this thread asked"), "{text}");
    assert!(
        fell_back_notices(&r, &p).await.is_empty(),
        "the root runs as asked"
    );
    assert_eq!(fell_back_count(&r), 1, "one coded notice, from the worker");
}
