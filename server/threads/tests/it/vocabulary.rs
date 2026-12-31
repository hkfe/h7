#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 9 Task 1: facts read from Plan 6B records, the Warden action of a
//! thread message, the append hook, and error codes.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use h7_backend_contract::{SubagentKind, SubagentStatus, TurnStatus};
use h7_identity::{Level, Limits, Tools};
use h7_kernel::store::{ActorStore, BoxFuture, NewEntry, Since, StoreFault};
use h7_kernel::{Address, Body, ChainHead};
use h7_threads::facts::{Fact, JsonFacts, RecordFacts};
use h7_threads::kinds::backend;
use h7_threads::msg::{ChildAsk, CreateThread, Say, SpawnChild, ThreadKind, ThreadMsg, action_of};
use h7_threads::signals::{AppendHook, NotifyingStore};
use h7_threads::{ThreadError, codes};
use h7_warden::Action;
use serde_json::json;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn facts(kind: &str, v: serde_json::Value) -> Option<Fact> {
    JsonFacts.facts(kind, &serde_json::to_vec(&v).unwrap())
}

#[test]
fn turn_records_become_facts() {
    assert_eq!(
        facts(
            backend::TURN_STARTED,
            json!({"record": "event", "type": "turn_started"})
        ),
        Some(Fact::TurnStarted)
    );
    let ended = json!({"record": "event", "type": "turn_ended", "status": "completed",
        "usage": {"input_tokens": 100, "output_tokens": 20, "cache_read_tokens": 0, "cache_write_tokens": 0, "raw": null},
        "context_tokens": 120, "context_window": 1000, "cost_usd": 0.5, "duration_ms": 9});
    assert_eq!(
        facts(backend::TURN_ENDED, ended),
        Some(Fact::TurnEnded {
            status: TurnStatus::Completed,
            tokens: 120,
            cost_usd: Some(0.5),
            context_tokens: 120,
            context_window: 1000,
        })
    );
    let started = json!({"record": "event", "type": "started", "session_id": "s1", "model": "m",
        "cwd": "/w", "mode": "default", "tools": [], "mcp_servers": [], "slash_commands": []});
    assert_eq!(
        facts(backend::SESSION_STARTED, started),
        Some(Fact::SessionStarted {
            session_id: "s1".into(),
            model: "m".into(),
            backend: None,
            account: None,
        })
    );
    assert_eq!(
        facts(
            backend::USAGE,
            json!({"record": "event", "type": "usage", "output_tokens": 7})
        ),
        Some(Fact::Usage { output_tokens: 7 })
    );
    assert_eq!(
        facts(
            backend::APPROVAL_NEEDED,
            json!({"record": "event", "type": "approval_needed"})
        ),
        Some(Fact::Waiting)
    );
    assert_eq!(
        facts(
            backend::APPROVAL,
            json!({"record": "approval", "request_id": "r", "decision": "allow"})
        ),
        Some(Fact::Resumed)
    );
    assert_eq!(
        facts(
            backend::MODEL_CHANGED,
            json!({"record": "event", "type": "model_changed", "model": "x"})
        ),
        Some(Fact::ModelChanged {
            model: "x".into(),
            asked: Some(false)
        })
    );
}

#[test]
fn agent_records_become_facts() {
    let started = json!({"record": "agent_started", "child": "h7://t/n/thread/1/workflow/w1", "parent": "h7://t/n/thread/1",
        "kind": "workflow", "description": "build", "subagent_type": null, "background": true, "implicit": false, "opaque": true});
    assert_eq!(
        facts(backend::AGENT_STARTED, started),
        Some(Fact::AgentStarted {
            child: a("h7://t/n/thread/1/workflow/w1"),
            parent: a("h7://t/n/thread/1"),
            description: "build".into(),
            kind: SubagentKind::Workflow,
            opaque: true,
        })
    );
    let ended = json!({"record": "agent_ended", "child": "h7://t/n/thread/1/agent/a1", "status": "failed", "result": ""});
    assert_eq!(
        facts(backend::AGENT_ENDED, ended),
        Some(Fact::AgentEnded {
            child: a("h7://t/n/thread/1/agent/a1"),
            status: SubagentStatus::Failed,
            result: String::new(),
        })
    );
    let usage = json!({"record": "event", "type": "subagent_usage", "id": "a1", "total_tokens": 900, "duration_ms": 3});
    assert_eq!(
        facts(backend::AGENT_USAGE, usage),
        Some(Fact::AgentUsage { total_tokens: 900 })
    );
    let progress =
        json!({"record": "event", "type": "subagent_progress", "id": "a1", "summary": "step 2"});
    assert_eq!(
        facts(backend::AGENT_PROGRESS, progress),
        Some(Fact::AgentProgress {
            summary: "step 2".into()
        })
    );
}

#[test]
fn unknown_kinds_and_bad_payloads_give_no_fact() {
    assert_eq!(
        facts(
            "text",
            json!({"record": "event", "type": "text", "text": "hi"})
        ),
        None
    );
    assert_eq!(JsonFacts.facts(backend::TURN_ENDED, b"not json"), None);
    assert_eq!(
        facts(
            backend::TURN_ENDED,
            json!({"record": "event", "type": "turn_ended"})
        ),
        None,
        "no status"
    );
}

fn limits(owner: &str) -> Limits {
    Limits {
        owner: owner.into(),
        tools: Tools::All,
        workspace: None,
        token_budget: None,
        wall_budget_ms: None,
        concurrency: None,
        isolation: Level::I0,
        expires_at: u64::MAX / 2,
    }
}

fn create(levels: usize) -> ThreadMsg {
    ThreadMsg::Create(CreateThread {
        kind: ThreadKind::Thread,
        title: "t".into(),
        backend: "fake".into(),
        model: None,
        mode: None,
        cwd: "/w".into(),
        background: false,
        mirrored: false,
        chain: (0..levels).map(|_| limits("t")).collect(),
        seen: Vec::new(),
    })
}

fn mirrored_create() -> ThreadMsg {
    let ThreadMsg::Create(mut c) = create(2) else {
        unreachable!()
    };
    c.mirrored = true;
    ThreadMsg::Create(c)
}

#[test]
fn a_child_create_is_a_spawn_and_everything_else_a_call() {
    assert_eq!(action_of(&Body::local(create(1))), Some(Action::Call));
    assert_eq!(action_of(&Body::local(create(2))), Some(Action::Spawn));
    assert_eq!(
        action_of(&Body::local(mirrored_create())),
        Some(Action::Call),
        "a mirrored child holds no spawn slot"
    );
    assert_eq!(
        action_of(&Body::local(ThreadMsg::Say(Say {
            text: "hi".into(),
            images: vec![]
        }))),
        Some(Action::Call)
    );
    let spawn = ThreadMsg::Spawn(SpawnChild {
        kind: ThreadKind::Agent,
        id: "a1".into(),
        title: "helper".into(),
        backend: "fake".into(),
        model: None,
        prompt: "go".into(),
        ask: ChildAsk::default(),
    });
    assert_eq!(
        action_of(&Body::local(spawn)),
        Some(Action::Call),
        "the parent's Create to the child is the spawn"
    );
    assert_eq!(action_of(&Body::local(42_u32)), None);
}

#[test]
fn kinds_name_addresses() {
    assert_eq!(
        ThreadKind::of(&a("h7://t/n/thread/1")),
        Some(ThreadKind::Thread)
    );
    assert_eq!(
        ThreadKind::of(&a("h7://t/n/thread/1/agent/2")),
        Some(ThreadKind::Agent)
    );
    assert_eq!(
        ThreadKind::of(&a("h7://t/n/thread/1/workflow/2")),
        Some(ThreadKind::Workflow)
    );
    assert_eq!(ThreadKind::of(&a("h7://t/n/plugin/x")), None);
}

#[derive(Default)]
struct Store {
    fail: bool,
    appends: Mutex<Vec<Address>>,
}

impl ActorStore for Store {
    fn append<'a>(
        &'a self,
        addr: &'a Address,
        _entry: &'a NewEntry,
    ) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move {
            if self.fail {
                return Err(StoreFault::Busy {
                    retry_after: std::time::Duration::from_millis(1),
                });
            }
            self.appends.lock().unwrap().push(addr.clone());
            Ok(ChainHead::genesis(addr))
        })
    }
    fn head<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move { Ok(ChainHead::genesis(addr)) })
    }
    fn since<'a>(
        &'a self,
        _addr: &'a Address,
        _have: ChainHead,
        _max: usize,
    ) -> BoxFuture<'a, Result<Since, StoreFault>> {
        Box::pin(async move {
            Ok(Since::Entries {
                entries: vec![],
                more: false,
            })
        })
    }
    fn flush<'a>(&'a self, _addr: &'a Address) -> BoxFuture<'a, Result<(), StoreFault>> {
        Box::pin(async move { Ok(()) })
    }
    fn evict(&self, _addr: &Address) -> bool {
        false
    }
}

#[derive(Default)]
struct Hook(AtomicUsize);

impl AppendHook for Hook {
    fn appended(&self, _thread: &Address) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn the_hook_runs_after_each_successful_append_only() {
    let hook = Arc::new(Hook::default());
    let ok = NotifyingStore::new(Arc::new(Store::default()), hook.clone());
    let t = a("h7://t/n/thread/1");
    let e = NewEntry::new(t.clone(), "thread.titled", Bytes::from_static(b"x"));
    ok.append(&t, &e).await.unwrap();
    ok.append(&t, &e).await.unwrap();
    assert_eq!(hook.0.load(Ordering::SeqCst), 2);
    let failing = NotifyingStore::new(
        Arc::new(Store {
            fail: true,
            ..Store::default()
        }),
        hook.clone(),
    );
    assert!(failing.append(&t, &e).await.is_err());
    assert_eq!(
        hook.0.load(Ordering::SeqCst),
        2,
        "no hook for a failed append"
    );
}

/// Records `entry` calls; wants them only when `want` is set.
#[derive(Default)]
struct Entries {
    want: bool,
    seen: Mutex<Vec<(Address, ChainHead, ChainHead, String)>>,
}

impl AppendHook for Entries {
    fn appended(&self, _thread: &Address) {}
    fn wants_entry(&self, _log: &Address) -> bool {
        self.want
    }
    fn entry(&self, thread: &Address, from: ChainHead, at: ChainHead, kind: &str) {
        self.seen
            .lock()
            .unwrap()
            .push((thread.clone(), from, at, kind.to_owned()));
    }
}

#[tokio::test]
async fn the_hook_hears_each_entry_with_the_head_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let opened = h7_store::store::Store::open(h7_store::StoreConfig::new(dir.path())).unwrap();
    let logs = opened.logs().clone();
    let hook = Arc::new(Entries {
        want: true,
        ..Entries::default()
    });
    let store = NotifyingStore::new(Arc::new(logs), hook.clone());
    let t = a("h7://t/n/thread/1");
    let mut heads = vec![ChainHead::genesis(&t)];
    for kind in ["thread.turn_started", "thread.turn_ended"] {
        let e = NewEntry::new(t.clone(), kind, Bytes::from_static(b"x"));
        heads.push(store.append(&t, &e).await.unwrap());
    }
    assert_eq!(
        *hook.seen.lock().unwrap(),
        vec![
            (
                t.clone(),
                heads[0],
                heads[1],
                "thread.turn_started".to_owned()
            ),
            (t, heads[1], heads[2], "thread.turn_ended".to_owned()),
        ]
    );
}

#[tokio::test]
async fn a_hook_that_wants_no_entries_hears_none() {
    let hook = Arc::new(Entries::default());
    let store = NotifyingStore::new(Arc::new(Store::default()), hook.clone());
    let t = a("h7://t/n/thread/1");
    let e = NewEntry::new(t.clone(), "thread.text", Bytes::from_static(b"x"));
    store.append(&t, &e).await.unwrap();
    assert!(hook.seen.lock().unwrap().is_empty());
}

#[test]
fn errors_carry_codes_and_next_steps() {
    let t = a("h7://t/n/thread/1");
    let e = ThreadError::NotCreated { addr: t.clone() };
    assert_eq!(e.code(), codes::THREAD_NOT_CREATED);
    assert_eq!(e.next_step(), "create the thread first, then send to it");
    let s = ThreadError::Session {
        addr: t,
        code: "h7/backend_spawn_failed",
        source: ThreadError::source_of(std::io::Error::other("x")),
    };
    assert_eq!(
        s.code(),
        "h7/backend_spawn_failed",
        "a session failure keeps its backend's code"
    );
    for code in codes::ALL {
        assert!(
            code.starts_with("h7/")
                && code[3..]
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c == '_'),
            "{code}"
        );
        assert_ne!(
            codes::next_step(code),
            "h7 log shows the cause",
            "{code} has its own next step"
        );
    }
    let mut sorted = codes::ALL.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), codes::ALL.len(), "codes are unique");
}
