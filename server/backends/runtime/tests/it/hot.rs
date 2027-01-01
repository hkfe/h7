#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_backend_contract::{
    AgentId, Approval, BackendEvent, EventBody, SubagentKind, SubagentStatus, TurnStatus, Usage,
};
use h7_backend_runtime::hot::{
    BackendSession, Children, Exit, SessionError, SessionParts, SessionStatus,
};
use h7_backend_runtime::mirror::kinds;
use h7_backend_runtime::testing::{JsonCodec, MemStore};
use h7_backend_runtime::{
    Address, BoxFuture, Engine, EngineError, Input, MsgId, RunEnd, SessionEvent, SessionStart,
};
use tokio::sync::mpsc;

/// An engine that answers each user message with scripted events.
struct FakeEngine {
    tx: Mutex<Option<mpsc::Sender<SessionEvent>>>,
    script: Mutex<VecDeque<Vec<BackendEvent>>>,
}

impl Engine for FakeEngine {
    fn send(&self, input: Input) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            let tx = self.tx.lock().unwrap().clone().ok_or(EngineError::Gone)?;
            if let Input::User { .. } = input {
                let events = self.script.lock().unwrap().pop_front().unwrap_or_default();
                for event in events {
                    tx.send(SessionEvent::Backend(event))
                        .await
                        .map_err(|_| EngineError::Gone)?;
                }
            }
            Ok(())
        })
    }

    fn stop(self: Box<Self>, _grace: Duration) -> BoxFuture<'static, RunEnd> {
        let tx = self.tx.lock().unwrap().take();
        Box::pin(async move {
            if let Some(tx) = tx {
                let _ = tx
                    .send(SessionEvent::Exited {
                        code: Some(0),
                        expected: true,
                        stderr_tail: String::new(),
                    })
                    .await;
            }
            RunEnd {
                session_id: Some("s-1".into()),
                ..RunEnd::default()
            }
        })
    }
}

#[derive(Default)]
struct SeenChildren(Mutex<Vec<(Address, Address, bool)>>);

impl Children for SeenChildren {
    fn opened(&self, child: &Address, parent: &Address, opaque: bool) {
        self.0
            .lock()
            .unwrap()
            .push((child.clone(), parent.clone(), opaque));
    }
}

fn root() -> Address {
    "h7://you/laptop/thread/3".parse().unwrap()
}

fn child() -> Address {
    root().child("agent", "toolu_1").unwrap()
}

fn ended() -> EventBody {
    EventBody::TurnEnded {
        status: TurnStatus::Completed,
        usage: Usage::default(),
        context_tokens: 0,
        context_window: 0,
        cost_usd: None,
        duration_ms: 0,
    }
}

fn user(text: &str) -> Input {
    Input::User {
        text: text.into(),
        images: vec![],
    }
}

fn subagent_turn() -> Vec<BackendEvent> {
    let id = AgentId::new("toolu_1");
    vec![
        BackendEvent::main(EventBody::TurnStarted),
        BackendEvent::main(EventBody::SubagentSpawned {
            id: id.clone(),
            kind: SubagentKind::Task,
            description: "audit".into(),
            subagent_type: None,
            background: false,
            implicit: false,
        }),
        BackendEvent::sub(
            id.clone(),
            EventBody::ApprovalNeeded {
                request_id: "r1".into(),
                tool: "Bash".into(),
                input: serde_json::json!({}),
                tool_use_id: None,
            },
        ),
        BackendEvent::sub(
            id.clone(),
            EventBody::Text {
                text: "fine".into(),
            },
        ),
        BackendEvent::main(EventBody::SubagentFinished {
            id,
            status: SubagentStatus::Completed,
            result: "fine".into(),
        }),
        BackendEvent::main(EventBody::Text {
            text: "done".into(),
        }),
        BackendEvent::main(ended()),
    ]
}

fn parts(store: &Arc<MemStore>) -> SessionParts {
    SessionParts::new(root(), store.clone(), Arc::new(JsonCodec))
}

/// A session on a fake engine; also returns a sender for unscripted events.
fn session_with(
    script: Vec<Vec<BackendEvent>>,
    parts: SessionParts,
) -> (BackendSession, mpsc::Sender<SessionEvent>) {
    let (tx, rx) = mpsc::channel(64);
    let engine = FakeEngine {
        tx: Mutex::new(Some(tx.clone())),
        script: Mutex::new(script.into()),
    };
    (
        BackendSession::start(Box::new(engine), rx, SessionStart::new("fake", "/w"), parts),
        tx,
    )
}

fn session(
    store: &Arc<MemStore>,
    script: Vec<Vec<BackendEvent>>,
    tap: Option<mpsc::Sender<SessionEvent>>,
) -> BackendSession {
    let mut p = parts(store);
    p.tap = tap;
    let (s, tx) = session_with(script, p);
    drop(tx);
    s
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(50)).await;
}

#[tokio::test]
async fn a_subagent_turn_is_mirrored_into_both_threads_with_its_cause() {
    let store = Arc::new(MemStore::default());
    let seen = Arc::new(SeenChildren::default());
    let mut p = parts(&store);
    p.children = seen.clone();
    let (s, tx) = session_with(vec![subagent_turn()], p);
    drop(tx);
    let cause = MsgId::from_u128(9);
    s.send(user("audit"), Some(cause)).await.unwrap();
    settle().await;
    assert_eq!(
        store.kinds(&root()),
        [
            kinds::USER_MESSAGE,
            kinds::TURN_STARTED,
            kinds::AGENT_STARTED,
            kinds::AGENT_ENDED,
            kinds::TEXT,
            kinds::TURN_ENDED
        ]
    );
    assert_eq!(
        store.kinds(&child()),
        [
            kinds::AGENT_STARTED,
            kinds::APPROVAL_NEEDED,
            kinds::TEXT,
            kinds::AGENT_ENDED
        ]
    );
    assert!(store.all().iter().all(|(_, e)| e.cause == Some(cause)));
    assert!(
        store.entries(&child()).iter().all(|e| e.actor == child()),
        "a subagent is the actor of its own entries"
    );
    assert_eq!(
        *seen.0.lock().unwrap(),
        [(child(), root(), false)],
        "the child is registered before its first entry"
    );
    let mut flushed = store.flushes();
    flushed.sort_by_key(|a| a.to_string());
    assert_eq!(
        flushed,
        [root(), child()],
        "the main turn's end flushes both"
    );
    let warm = s.stop(Duration::from_secs(1)).await.unwrap();
    assert_eq!(warm.session_id.as_deref(), Some("s-1"));
    let (id, entry) = &warm.mirror.agents[0];
    assert_eq!(
        (id.as_str(), &entry.address, entry.open),
        ("toolu_1", &child(), false)
    );
}

#[tokio::test]
async fn the_cause_is_pinned_when_the_turn_starts_and_approvals_are_flushed_first() {
    let store = Arc::new(MemStore::default());
    let asks = vec![
        BackendEvent::main(EventBody::TurnStarted),
        BackendEvent::main(EventBody::ApprovalNeeded {
            request_id: "r1".into(),
            tool: "Bash".into(),
            input: serde_json::json!({}),
            tool_use_id: None,
        }),
    ];
    let (s, tx) = session_with(vec![asks], parts(&store));
    let (a, b) = (MsgId::from_u128(1), MsgId::from_u128(2));
    s.send(user("go"), Some(a)).await.unwrap();
    settle().await;
    assert!(store.flushes().is_empty());
    s.send(
        Input::Approval {
            request_id: "r1".into(),
            approval: Approval::Allow,
            mode: None,
        },
        Some(b),
    )
    .await
    .unwrap();
    assert_eq!(
        store.flushes(),
        [root()],
        "flushed before the engine got the approval"
    );
    tx.send(SessionEvent::Backend(BackendEvent::main(EventBody::Text {
        text: "after".into(),
    })))
    .await
    .unwrap();
    tx.send(SessionEvent::Backend(BackendEvent::main(ended())))
        .await
        .unwrap();
    settle().await;
    let entries = store.entries(&root());
    let got: Vec<(String, Option<MsgId>)> =
        entries.iter().map(|e| (e.kind.clone(), e.cause)).collect();
    let want: Vec<(String, Option<MsgId>)> = [
        (kinds::USER_MESSAGE, Some(a)),
        (kinds::TURN_STARTED, Some(a)),
        (kinds::APPROVAL_NEEDED, Some(a)),
        (kinds::APPROVAL, Some(b)),
        (kinds::TEXT, Some(a)),
        (kinds::TURN_ENDED, Some(a)),
    ]
    .into_iter()
    .map(|(k, c)| (k.to_owned(), c))
    .collect();
    assert_eq!(got, want);
    s.stop(Duration::from_secs(1)).await.unwrap();
}

#[tokio::test]
async fn a_message_is_recorded_without_a_swap_handoff() {
    let store = Arc::new(MemStore::default());
    let s = session(&store, Vec::new(), None);
    let framed = format!(
        "{}fix it",
        h7_backend_runtime::handoff::frame("earlier talk")
    );
    s.send(user(&framed), None).await.unwrap();
    let entries = store.entries(&root());
    let v: serde_json::Value = serde_json::from_slice(&entries[0].payload).unwrap();
    assert_eq!(
        (entries[0].kind.as_str(), &v["text"]),
        (kinds::USER_MESSAGE, &serde_json::json!("fix it"))
    );
}

#[tokio::test]
async fn a_marked_message_is_recorded_with_its_taint() {
    let store = Arc::new(MemStore::default());
    let s = session(&store, Vec::new(), None);
    let plugin = h7_kernel::taint::PLUGIN;
    s.send_marked(user("fix it, please"), None, plugin)
        .await
        .unwrap();
    s.send(user("thanks"), None).await.unwrap();
    let entries = store.entries(&root());
    let marks: Vec<(&str, u32)> = (entries.iter())
        .map(|e| (e.kind.as_str(), e.taint))
        .collect();
    assert_eq!(
        marks[..2],
        [
            (kinds::USER_MESSAGE, plugin),
            (kinds::USER_MESSAGE, h7_kernel::taint::CLEAN)
        ]
    );
}

#[tokio::test]
async fn a_message_is_recorded_without_a_seed() {
    let store = Arc::new(MemStore::default());
    let s = session(&store, Vec::new(), None);
    let framed = format!(
        "{}fix it",
        h7_backend_runtime::handoff::history_frame("1-3", "2-3", "earlier talk")
    );
    s.send(user(&framed), None).await.unwrap();
    let entries = store.entries(&root());
    let v: serde_json::Value = serde_json::from_slice(&entries[0].payload).unwrap();
    assert_eq!(
        (entries[0].kind.as_str(), &v["text"]),
        (kinds::USER_MESSAGE, &serde_json::json!("fix it"))
    );
}

#[tokio::test]
async fn the_tap_sees_every_event_first() {
    let store = Arc::new(MemStore::default());
    let (tap, mut seen) = mpsc::channel(64);
    let s = session(&store, vec![subagent_turn()], Some(tap));
    s.send(user("go"), None).await.unwrap();
    let mut asked = false;
    for _ in 0..7 {
        if let Some(SessionEvent::Backend(e)) = seen.recv().await {
            asked |= matches!(e.body, EventBody::ApprovalNeeded { .. });
        }
    }
    assert!(asked);
    s.stop(Duration::from_secs(1)).await.unwrap();
    assert!(matches!(
        seen.recv().await,
        Some(SessionEvent::Exited { expected: true, .. })
    ));
}

#[tokio::test]
async fn send_and_stop_return_when_nobody_reads_the_tap() {
    let store = Arc::new(MemStore::default());
    let (tap, _unread) = mpsc::channel(1);
    let s = session(&store, vec![subagent_turn(), subagent_turn()], Some(tap));
    tokio::time::timeout(Duration::from_secs(2), s.send(user("one"), None))
        .await
        .unwrap()
        .unwrap();
    settle().await;
    tokio::time::timeout(Duration::from_secs(2), s.send(user("two"), None))
        .await
        .expect("send never waits on the tap")
        .unwrap();
    let warm = tokio::time::timeout(Duration::from_secs(2), s.stop(Duration::from_secs(1)))
        .await
        .expect("stop never waits on the tap");
    warm.unwrap();
    assert_eq!(
        store
            .kinds(&root())
            .iter()
            .filter(|k| *k == kinds::TURN_ENDED)
            .count(),
        2,
        "the log has everything the tap dropped"
    );
}

#[tokio::test]
async fn a_restored_mirror_reopens_a_known_agent() {
    let store = Arc::new(MemStore::default());
    let first = session(&store, vec![subagent_turn()], None);
    first.send(user("a"), None).await.unwrap();
    settle().await;
    let warm = first.stop(Duration::from_secs(1)).await.unwrap();
    let (tx, rx) = mpsc::channel(64);
    let again = vec![BackendEvent::sub(
        AgentId::new("toolu_1"),
        EventBody::Text {
            text: "back".into(),
        },
    )];
    let engine = FakeEngine {
        tx: Mutex::new(Some(tx)),
        script: Mutex::new(vec![again].into()),
    };
    let mut p = parts(&store);
    p.mirror = Some(warm.mirror.clone());
    let second = BackendSession::start(Box::new(engine), rx, warm.resume_start(), p);
    second.send(user("b"), None).await.unwrap();
    settle().await;
    assert!(
        store
            .kinds(&child())
            .ends_with(&[kinds::AGENT_REOPENED.to_owned(), kinds::TEXT.to_owned()])
    );
    second.stop(Duration::from_secs(1)).await.unwrap();
}

#[tokio::test]
async fn a_record_failure_shows_in_status_and_in_stop() {
    let store = Arc::new(MemStore::default());
    store.set_fail(true);
    let s = session(&store, vec![subagent_turn()], None);
    let mut status = s.status();
    let refused = s.send(user("x"), None).await.unwrap_err();
    assert!(
        matches!(refused, EngineError::Unrecorded),
        "an unrecorded input is not sent"
    );
    assert_eq!(refused.code(), h7_backend_runtime::codes::RECORD_FAILED);
    tokio::time::timeout(
        Duration::from_secs(2),
        status.wait_for(|s| matches!(s, SessionStatus::RecordFailed { .. })),
    )
    .await
    .unwrap()
    .unwrap();
    let err = s.stop(Duration::from_secs(1)).await.unwrap_err();
    assert!(matches!(err, SessionError::Record(_)));
    assert_eq!(err.code(), h7_backend_runtime::codes::RECORD_FAILED);
}

#[tokio::test]
async fn an_unexpected_exit_shows_in_status() {
    let store = Arc::new(MemStore::default());
    let (s, tx) = session_with(vec![], parts(&store));
    let mut status = s.status();
    tx.send(SessionEvent::Exited {
        code: Some(137),
        expected: false,
        stderr_tail: String::new(),
    })
    .await
    .unwrap();
    let now = tokio::time::timeout(
        Duration::from_secs(2),
        status.wait_for(|s| *s != SessionStatus::Running),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();
    assert_eq!(
        now,
        SessionStatus::Exited {
            code: Some(137),
            expected: false
        }
    );
}

/// A turn that ends while its background agent still runs.
fn background_turn() -> Vec<BackendEvent> {
    let id = AgentId::new("toolu_1");
    vec![
        BackendEvent::main(EventBody::TurnStarted),
        BackendEvent::main(EventBody::SubagentSpawned {
            id: id.clone(),
            kind: SubagentKind::Task,
            description: "watch".into(),
            subagent_type: None,
            background: true,
            implicit: false,
        }),
        BackendEvent::sub(id, EventBody::Text { text: "on".into() }),
        BackendEvent::main(ended()),
    ]
}

/// The statuses of the `agent_ended` entries in the log of `thread`.
fn ends(store: &MemStore, thread: &Address) -> Vec<serde_json::Value> {
    store
        .entries(thread)
        .iter()
        .filter(|e| e.kind == kinds::AGENT_ENDED)
        .map(|e| {
            let body: serde_json::Value = serde_json::from_slice(&e.payload).unwrap();
            body["status"].clone()
        })
        .collect()
}

#[tokio::test]
async fn an_agent_still_open_when_the_session_stops_is_ended_in_both_threads() {
    let store = Arc::new(MemStore::default());
    let s = session(&store, vec![background_turn()], None);
    s.send(user("go"), None).await.unwrap();
    settle().await;
    assert!(
        ends(&store, &child()).is_empty(),
        "a background agent outlives the turn"
    );
    let warm = s.stop(Duration::from_secs(1)).await.unwrap();
    assert_eq!(ends(&store, &child()), ["stopped"], "once, with its status");
    assert_eq!(ends(&store, &root()), ["stopped"]);
    assert!(!warm.mirror.agents[0].1.open);
}

#[tokio::test]
async fn an_agent_still_open_when_the_cli_crashes_is_ended_before_the_exit_shows() {
    let store = Arc::new(MemStore::default());
    let (s, tx) = session_with(vec![background_turn()], parts(&store));
    let mut status = s.status();
    s.send(user("go"), None).await.unwrap();
    tx.send(SessionEvent::Exited {
        code: Some(137),
        expected: false,
        stderr_tail: String::new(),
    })
    .await
    .unwrap();
    tokio::time::timeout(
        Duration::from_secs(2),
        status.wait_for(|s| *s != SessionStatus::Running),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(ends(&store, &child()), ["interrupted"]);
    assert_eq!(ends(&store, &root()), ["interrupted"]);
    s.stop(Duration::from_secs(1)).await.unwrap();
    assert_eq!(
        ends(&store, &child()).len(),
        1,
        "a stop ends it no second time"
    );
}

fn input_name(input: &Input) -> &'static str {
    match input {
        Input::User { .. } => "user",
        Input::Approval { .. } => "approval",
        Input::Answer { .. } => "answer",
        Input::Precheck { .. } => "precheck",
        Input::ToolResult { .. } => "tool_result",
        Input::Interrupt => "interrupt",
        Input::SetModel { .. } | Input::SetMode { .. } | Input::SetEffort { .. } => "setting",
    }
}

/// A fake engine that also notes every input it was given.
struct Seeing {
    inner: FakeEngine,
    got: Arc<Mutex<Vec<&'static str>>>,
}

impl Engine for Seeing {
    fn send(&self, input: Input) -> BoxFuture<'_, Result<(), EngineError>> {
        self.got.lock().unwrap().push(input_name(&input));
        self.inner.send(input)
    }

    fn stop(self: Box<Self>, grace: Duration) -> BoxFuture<'static, RunEnd> {
        Box::new(self.inner).stop(grace)
    }
}

type Got = Arc<Mutex<Vec<&'static str>>>;

fn seeing(
    script: Vec<Vec<BackendEvent>>,
    parts: SessionParts,
) -> (BackendSession, mpsc::Sender<SessionEvent>, Got) {
    let (tx, rx) = mpsc::channel(64);
    let got = Got::default();
    let inner = FakeEngine {
        tx: Mutex::new(Some(tx.clone())),
        script: Mutex::new(script.into()),
    };
    let engine = Seeing {
        inner,
        got: got.clone(),
    };
    (
        BackendSession::start(Box::new(engine), rx, SessionStart::new("fake", "/w"), parts),
        tx,
        got,
    )
}

/// An engine that never reports its exit: on stop it sends `parting` and
/// closes its channel.
struct Silent {
    tx: Mutex<Option<mpsc::Sender<SessionEvent>>>,
    parting: Vec<BackendEvent>,
}

impl Engine for Silent {
    fn send(&self, _input: Input) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async { Ok(()) })
    }

    fn stop(self: Box<Self>, _grace: Duration) -> BoxFuture<'static, RunEnd> {
        let tx = self.tx.lock().unwrap().take();
        let parting = self.parting;
        Box::pin(async move {
            if let Some(tx) = tx {
                for event in parting {
                    let _ = tx.send(SessionEvent::Backend(event)).await;
                }
            }
            RunEnd::default()
        })
    }
}

fn causes(store: &MemStore, thread: &Address) -> Vec<(String, Option<MsgId>)> {
    store
        .entries(thread)
        .iter()
        .map(|e| (e.kind.clone(), e.cause))
        .collect()
}

fn want(list: &[(&str, Option<MsgId>)]) -> Vec<(String, Option<MsgId>)> {
    list.iter().map(|(k, c)| ((*k).to_owned(), *c)).collect()
}

#[tokio::test]
async fn a_message_sent_while_the_tap_is_full_does_not_take_the_running_turn() {
    let store = Arc::new(MemStore::default());
    let (tap, _unread) = mpsc::channel(1);
    // The tap is already full, so the first TurnStarted waits on it.
    tap.try_send(SessionEvent::Backend(BackendEvent::main(EventBody::Text {
        text: "old".into(),
    })))
    .unwrap();
    let mut p = parts(&store);
    p.tap = Some(tap);
    let first = vec![
        BackendEvent::main(EventBody::TurnStarted),
        BackendEvent::main(EventBody::Text { text: "one".into() }),
        BackendEvent::main(ended()),
    ];
    let second = vec![
        BackendEvent::main(EventBody::TurnStarted),
        BackendEvent::main(ended()),
    ];
    let (s, tx) = session_with(vec![first, second], p);
    drop(tx);
    let (c1, c2) = (MsgId::from_u128(1), MsgId::from_u128(2));
    s.send(user("one"), Some(c1)).await.unwrap();
    settle().await;
    tokio::time::timeout(Duration::from_secs(2), s.send(user("two"), Some(c2)))
        .await
        .expect("send never waits on the tap")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), s.stop(Duration::from_secs(1)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        causes(&store, &root()),
        want(&[
            (kinds::USER_MESSAGE, Some(c1)),
            (kinds::USER_MESSAGE, Some(c2)),
            (kinds::TURN_STARTED, Some(c1)),
            (kinds::TEXT, Some(c1)),
            (kinds::TURN_ENDED, Some(c1)),
            (kinds::TURN_STARTED, Some(c2)),
            (kinds::TURN_ENDED, Some(c2)),
        ])
    );
}

#[tokio::test]
async fn an_approval_that_could_not_be_made_durable_never_reaches_the_engine() {
    let store = Arc::new(MemStore::default());
    let asks = vec![
        BackendEvent::main(EventBody::TurnStarted),
        BackendEvent::main(EventBody::ApprovalNeeded {
            request_id: "r1".into(),
            tool: "Bash".into(),
            input: serde_json::json!({}),
            tool_use_id: None,
        }),
    ];
    let (s, tx, got) = seeing(vec![asks], parts(&store));
    drop(tx);
    s.send(user("go"), None).await.unwrap();
    settle().await;
    store.set_flush_fail(Some(root()));
    let approval = Input::Approval {
        request_id: "r1".into(),
        approval: Approval::Allow,
        mode: None,
    };
    let err = s.send(approval, None).await.unwrap_err();
    assert!(matches!(err, EngineError::Unrecorded));
    assert_eq!(err.code(), h7_backend_runtime::codes::RECORD_FAILED);
    let answer = Input::Answer {
        request_id: "r1".into(),
        answers: Default::default(),
    };
    assert!(
        matches!(s.send(answer, None).await, Err(EngineError::Unrecorded)),
        "nor does any later recorded input"
    );
    assert!(matches!(
        s.send(user("again"), None).await,
        Err(EngineError::Unrecorded)
    ));
    s.send(Input::Interrupt, None).await.unwrap();
    assert_eq!(
        *got.lock().unwrap(),
        ["user", "interrupt"],
        "the engine only gets inputs that record nothing"
    );
    assert!(!store.kinds(&root()).contains(&kinds::APPROVAL.to_owned()));
    assert!(s.stop(Duration::from_secs(1)).await.is_err());
}

#[tokio::test]
async fn an_input_is_not_sent_when_the_recorder_is_gone() {
    let store = Arc::new(MemStore::default());
    let (tx, rx) = mpsc::channel(4);
    let got = Got::default();
    let inner = FakeEngine {
        tx: Mutex::new(None),
        script: Mutex::new(VecDeque::new()),
    };
    let s = BackendSession::start(
        Box::new(Seeing {
            inner,
            got: got.clone(),
        }),
        rx,
        SessionStart::new("fake", "/w"),
        parts(&store),
    );
    let mut status = s.status();
    // The engine's channel closes without an exit event: the pump ends.
    drop(tx);
    let now = tokio::time::timeout(
        Duration::from_secs(2),
        status.wait_for(|s| *s != SessionStatus::Running),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();
    assert_eq!(
        now,
        SessionStatus::Exited {
            code: None,
            expected: false
        }
    );
    settle().await;
    assert!(matches!(
        s.send(user("late"), None).await,
        Err(EngineError::Unrecorded)
    ));
    assert!(got.lock().unwrap().is_empty());
    assert!(store.all().is_empty());
}

#[tokio::test]
async fn events_sent_while_stopping_are_recorded_and_a_silent_close_is_an_expected_exit() {
    let store = Arc::new(MemStore::default());
    let (tx, rx) = mpsc::channel(64);
    let parting = vec![BackendEvent::main(EventBody::Text { text: "bye".into() })];
    let engine = Silent {
        tx: Mutex::new(Some(tx)),
        parting,
    };
    let s = BackendSession::start(
        Box::new(engine),
        rx,
        SessionStart::new("fake", "/w"),
        parts(&store),
    );
    let status = s.status();
    tokio::time::timeout(Duration::from_secs(2), s.stop(Duration::from_secs(1)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(store.kinds(&root()), [kinds::TEXT]);
    assert_eq!(
        *status.borrow(),
        SessionStatus::Exited {
            code: None,
            expected: true
        }
    );
}

#[tokio::test]
async fn a_record_failure_is_told_to_the_tap_once_with_a_plain_text() {
    let store = Arc::new(MemStore::default());
    store.set_fail(true);
    let (tap, mut seen) = mpsc::channel(16);
    let mut p = parts(&store);
    p.tap = Some(tap);
    let (s, tx) = session_with(vec![], p);
    assert!(s.send(user("x"), None).await.is_err());
    tx.send(SessionEvent::Backend(BackendEvent::main(EventBody::Text {
        text: "t".into(),
    })))
    .await
    .unwrap();
    tx.send(SessionEvent::Backend(BackendEvent::main(ended())))
        .await
        .unwrap();
    settle().await;
    let mut notices = Vec::new();
    while let Ok(event) = seen.try_recv() {
        if let SessionEvent::Backend(BackendEvent {
            body: EventBody::Notice { code, text, .. },
            ..
        }) = event
        {
            notices.push((code, text));
        }
    }
    assert_eq!(
        notices,
        [(
            Some(h7_backend_runtime::codes::RECORD_FAILED.to_owned()),
            "recording stopped: could not write to the log of h7://you/laptop/thread/3".to_owned()
        )]
    );
    drop(tx);
    assert!(s.stop(Duration::from_secs(1)).await.is_err());
}

#[tokio::test]
async fn a_crash_after_a_record_failure_still_shows() {
    let store = Arc::new(MemStore::default());
    store.set_fail(true);
    let (s, tx) = session_with(vec![], parts(&store));
    let mut status = s.status();
    assert!(s.send(user("x"), None).await.is_err());
    tx.send(SessionEvent::Exited {
        code: Some(137),
        expected: false,
        stderr_tail: String::new(),
    })
    .await
    .unwrap();
    let now = tokio::time::timeout(
        Duration::from_secs(2),
        status.wait_for(|s| matches!(s, SessionStatus::RecordFailed { exit: Some(_), .. })),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();
    assert_eq!(
        now,
        SessionStatus::RecordFailed {
            code: h7_backend_runtime::codes::RECORD_FAILED,
            exit: Some(Exit {
                code: Some(137),
                expected: false
            })
        }
    );
}

#[tokio::test]
async fn an_approval_goes_to_the_thread_that_asked_unless_it_was_withdrawn() {
    let store = Arc::new(MemStore::default());
    let id = AgentId::new("toolu_1");
    let ask = |r: &str| {
        BackendEvent::sub(
            id.clone(),
            EventBody::ApprovalNeeded {
                request_id: r.into(),
                tool: "Bash".into(),
                input: serde_json::json!({}),
                tool_use_id: None,
            },
        )
    };
    let script = vec![
        BackendEvent::main(EventBody::TurnStarted),
        BackendEvent::main(EventBody::SubagentSpawned {
            id: id.clone(),
            kind: SubagentKind::Task,
            description: "audit".into(),
            subagent_type: None,
            background: false,
            implicit: false,
        }),
        ask("r1"),
        ask("r2"),
        BackendEvent::sub(
            id.clone(),
            EventBody::ApprovalCancelled {
                request_id: "r2".into(),
            },
        ),
    ];
    let (s, tx) = session_with(vec![script], parts(&store));
    drop(tx);
    s.send(user("go"), None).await.unwrap();
    settle().await;
    for r in ["r1", "r2"] {
        s.send(
            Input::Approval {
                request_id: r.into(),
                approval: Approval::Allow,
                mode: None,
            },
            None,
        )
        .await
        .unwrap();
    }
    let approvals = |thread: &Address| {
        store
            .kinds(thread)
            .iter()
            .filter(|k| *k == kinds::APPROVAL)
            .count()
    };
    assert_eq!(
        approvals(&child()),
        1,
        "r1 is answered in the child that asked it"
    );
    assert_eq!(
        approvals(&root()),
        1,
        "a withdrawn r2 is no longer the child's"
    );
    s.stop(Duration::from_secs(1)).await.unwrap();
}

/// Stores each record with the route the recorder handed the codec.
struct RouteCodec;

impl h7_backend_runtime::codec::EntryCodec for RouteCodec {
    fn encode(
        &self,
        body: &h7_backend_runtime::mirror::RecordBody,
    ) -> Result<bytes::Bytes, h7_backend_runtime::codec::CodecError> {
        let v = serde_json::json!({ "body": body, "route": null });
        Ok(bytes::Bytes::from(v.to_string()))
    }

    fn encode_on(
        &self,
        _record_kind: &'static str,
        body: &h7_backend_runtime::mirror::RecordBody,
        _cwd: &std::path::Path,
        route: &h7_backend_runtime::SessionRoute,
    ) -> Result<bytes::Bytes, h7_backend_runtime::codec::CodecError> {
        let v = serde_json::json!({ "body": body, "route": route });
        Ok(bytes::Bytes::from(v.to_string()))
    }
}

/// Each entry of `kind` in `thread`: its route's model, or "-" for none.
fn models_of(store: &MemStore, thread: &Address, kind: &str) -> Vec<String> {
    store
        .entries(thread)
        .into_iter()
        .filter(|e| e.kind == kind)
        .map(|e| {
            let v: serde_json::Value = serde_json::from_slice(&e.payload).unwrap();
            assert_eq!(v["route"]["backend"], "fake", "{v}");
            assert_eq!(v["route"]["account"], "work", "{v}");
            v["route"]["model"].as_str().unwrap_or("-").to_owned()
        })
        .collect()
}

#[tokio::test]
async fn every_entry_is_written_with_the_sessions_route_and_its_model_changes() {
    let store = Arc::new(MemStore::default());
    let mut start = SessionStart::new("fake", "/w");
    start.model = Some("m1".into());
    start.account = Some("work".into());
    let text = |t: &str| BackendEvent::main(EventBody::Text { text: t.into() });
    let first = vec![
        BackendEvent::main(EventBody::TurnStarted),
        text("a"),
        // A subagent's model is not the session's.
        BackendEvent::sub(
            AgentId::new("toolu_1"),
            EventBody::ModelChanged {
                model: "small".into(),
            },
        ),
        BackendEvent::main(EventBody::ModelChanged { model: "m2".into() }),
        text("b"),
        BackendEvent::main(ended()),
    ];
    // A live change moves the route once the backend reports it, as the
    // drivers do.
    let second = vec![
        BackendEvent::main(EventBody::ModelChanged { model: "m3".into() }),
        BackendEvent::main(EventBody::TurnStarted),
        text("c"),
        BackendEvent::main(ended()),
    ];
    let (tx, rx) = mpsc::channel(64);
    let engine = FakeEngine {
        tx: Mutex::new(Some(tx)),
        script: Mutex::new(vec![first, second].into()),
    };
    let parts = SessionParts::new(root(), store.clone(), Arc::new(RouteCodec));
    let s = BackendSession::start(Box::new(engine), rx, start, parts);
    s.send(user("one"), None).await.unwrap();
    settle().await;
    s.send(Input::SetModel { model: "m3".into() }, None)
        .await
        .unwrap();
    s.send(user("two"), None).await.unwrap();
    settle().await;
    s.stop(Duration::from_secs(1)).await.unwrap();
    assert_eq!(models_of(&store, &root(), kinds::TEXT), ["m1", "m2", "m3"]);
    assert_eq!(
        models_of(&store, &root(), kinds::TURN_STARTED),
        ["m1", "m3"]
    );
}

fn record_of(e: &h7_kernel::store::NewEntry) -> serde_json::Value {
    serde_json::from_slice(&e.payload).unwrap()
}

#[tokio::test]
async fn a_summary_turn_logs_its_start_and_not_its_prompt_or_text() {
    let store = Arc::new(MemStore::default());
    let (tap, mut seen) = mpsc::channel(64);
    let summary = vec![
        BackendEvent::main(EventBody::TurnStarted),
        BackendEvent::main(EventBody::Text {
            text: "Goal: ship it".into(),
        }),
        BackendEvent::main(ended()),
    ];
    let next = vec![
        BackendEvent::main(EventBody::TurnStarted),
        BackendEvent::main(EventBody::Text {
            text: "done".into(),
        }),
        BackendEvent::main(ended()),
    ];
    let s = session(&store, vec![summary, next], Some(tap));
    s.send_summary("Write a summary.".into()).await.unwrap();
    // The tap still gets the summary's text: the thread logs it.
    let mut texts = Vec::new();
    for _ in 0..3 {
        if let Some(SessionEvent::Backend(e)) = seen.recv().await
            && let EventBody::Text { text } = e.body
        {
            texts.push(text);
        }
    }
    assert_eq!(texts, ["Goal: ship it"]);
    s.send(user("go on"), None).await.unwrap();
    for _ in 0..3 {
        seen.recv().await.unwrap();
    }
    settle().await;
    let log: Vec<(String, serde_json::Value)> = store
        .entries(&root())
        .iter()
        .map(|e| (e.kind.clone(), record_of(e)))
        .collect();
    let kinds_of: Vec<&str> = log.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        kinds_of,
        [
            kinds::TURN_STARTED,
            kinds::TURN_ENDED,
            kinds::USER_MESSAGE,
            kinds::TURN_STARTED,
            kinds::TEXT,
            kinds::TURN_ENDED,
        ]
    );
    assert_eq!(log[0].1["record"], "summary_turn");
    // The next turn is the person's again.
    assert_ne!(log[3].1["record"], "summary_turn");
    assert!(log[4].1.to_string().contains("done"), "{:?}", log[4]);
    assert!(!log.iter().any(|(_, v)| v.to_string().contains("ship it")));
    s.stop(Duration::from_secs(1)).await.unwrap();
}
