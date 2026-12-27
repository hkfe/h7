#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use h7_backend_contract::{EventBody, TurnStatus, Usage};
use h7_backend_runtime::codec::{CodecError, EntryCodec};
use h7_backend_runtime::mirror::{Record, RecordBody, Routed, kinds};
use h7_backend_runtime::record::{LiveEvent, RecordError, Recorder};
use h7_backend_runtime::testing::{JsonCodec, MemStore};
use h7_backend_runtime::{Address, MsgId, codes, taint};
use serde_json::{Value, json};
use tokio::sync::mpsc;

fn root() -> Address {
    "h7://you/laptop/thread/7".parse().unwrap()
}

fn child() -> Address {
    "h7://you/laptop/thread/7/agent/toolu_1".parse().unwrap()
}

fn log(thread: Address, kind: &'static str, body: EventBody, taint: u32) -> Routed {
    Routed::Log(Record {
        thread,
        kind,
        body: RecordBody::Event(body),
        taint,
    })
}

fn recorder(store: &Arc<MemStore>) -> Recorder {
    Recorder::new(store.clone(), Arc::new(JsonCodec), root())
        .with_max_wait(Duration::from_millis(200))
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

#[tokio::test]
async fn a_log_record_is_appended_with_its_header_and_encoded_body() {
    let store = Arc::new(MemStore::default());
    let mut r = recorder(&store);
    let cause = MsgId::from_u128(1);
    let seq = r
        .record(
            log(
                child(),
                kinds::TEXT,
                EventBody::Text { text: "hi".into() },
                taint::OTHER_AGENT,
            ),
            Some(cause),
        )
        .await
        .unwrap();
    assert_eq!(seq, Some(1));
    let entry = &store.entries(&child())[0];
    assert_eq!(
        entry.actor,
        child(),
        "a subagent is the actor of its own thread's entries"
    );
    assert_eq!(entry.kind, "text");
    assert_eq!(entry.taint, taint::OTHER_AGENT);
    assert_eq!(entry.cause, Some(cause));
    let payload: Value = serde_json::from_slice(&entry.payload).unwrap();
    assert_eq!(
        payload,
        json!({"record": "event", "type": "text", "text": "hi"})
    );
}

#[tokio::test]
async fn a_tool_call_is_flushed_before_the_tool_runs() {
    let store = Arc::new(MemStore::default());
    let mut r = recorder(&store);
    r.record(
        log(
            child(),
            kinds::TEXT,
            EventBody::Text { text: "x".into() },
            0,
        ),
        None,
    )
    .await
    .unwrap();
    assert!(store.flushes().is_empty());
    r.record(
        log(
            child(),
            kinds::TOOL_CALL,
            EventBody::ToolCall {
                id: "c".into(),
                name: "Bash".into(),
                input: json!({}),
            },
            0,
        ),
        None,
    )
    .await
    .unwrap();
    assert_eq!(store.flushes(), [child()]);
    r.flush(&root()).await.unwrap();
    assert_eq!(
        store.flushes(),
        [child(), root()],
        "the session can flush a thread itself"
    );
}

#[tokio::test]
async fn the_main_turns_end_flushes_every_thread_it_touched() {
    let store = Arc::new(MemStore::default());
    let mut r = recorder(&store);
    r.record(
        log(
            child(),
            kinds::TEXT,
            EventBody::Text { text: "a".into() },
            0,
        ),
        None,
    )
    .await
    .unwrap();
    r.record(
        log(root(), kinds::TEXT, EventBody::Text { text: "b".into() }, 0),
        None,
    )
    .await
    .unwrap();
    // A child's turn end is not the main turn's.
    r.record(log(child(), kinds::TURN_ENDED, ended(), 0), None)
        .await
        .unwrap();
    assert!(store.flushes().is_empty());
    r.record(log(root(), kinds::TURN_ENDED, ended(), 0), None)
        .await
        .unwrap();
    let mut flushed = store.flushes();
    flushed.sort_by_key(|a| a.to_string());
    assert_eq!(flushed, [root(), child()]);
    r.flush_dirty().await.unwrap();
    assert_eq!(
        store.flushes().len(),
        2,
        "nothing dirty after the turn's flush"
    );
}

#[tokio::test]
async fn busy_is_waited_out_up_to_the_limit() {
    let store = Arc::new(MemStore::default());
    store.set_busy(3);
    let mut r = recorder(&store);
    assert_eq!(
        r.record(
            log(root(), kinds::TEXT, EventBody::Text { text: "x".into() }, 0),
            None
        )
        .await
        .unwrap(),
        Some(1)
    );
    store.set_busy(1000);
    let err = r
        .record(
            log(root(), kinds::TEXT, EventBody::Text { text: "y".into() }, 0),
            None,
        )
        .await
        .unwrap_err();
    assert!(matches!(&err, RecordError::Busy { thread, .. } if thread == &root()));
    assert_eq!(err.code(), codes::RECORD_FAILED);
}

#[tokio::test]
async fn a_store_failure_keeps_the_stores_code_as_its_source() {
    let store = Arc::new(MemStore::default());
    store.set_fail(true);
    let mut r = recorder(&store);
    let err = r
        .record(
            log(root(), kinds::TEXT, EventBody::Text { text: "x".into() }, 0),
            None,
        )
        .await
        .unwrap_err();
    match &err {
        RecordError::Store {
            thread,
            source: h7_kernel::store::StoreFault::Failed { code, .. },
        } => {
            assert_eq!((thread, *code), (&root(), "h7/store_io"));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(err.code(), codes::RECORD_FAILED);
}

#[tokio::test]
async fn live_events_go_to_the_live_channel_and_overflow_is_counted() {
    let store = Arc::new(MemStore::default());
    let (tx, mut rx) = mpsc::channel::<LiveEvent>(1);
    let mut r = recorder(&store).with_live(tx);
    let delta = |t: &str| Routed::Live {
        thread: root(),
        body: EventBody::TextDelta { text: t.into() },
    };
    assert_eq!(r.record(delta("a"), None).await.unwrap(), None);
    r.record(delta("b"), None).await.unwrap();
    assert_eq!(r.live_dropped(), 1);
    assert_eq!(
        rx.recv().await.unwrap().body,
        EventBody::TextDelta { text: "a".into() }
    );
    assert!(store.all().is_empty(), "live events are never logged");
    let mut silent = recorder(&store);
    silent.record(delta("c"), None).await.unwrap();
    assert_eq!(silent.live_dropped(), 1);
}

#[tokio::test]
async fn agent_records_encode_their_addresses() {
    let body = RecordBody::AgentEnded {
        child: child(),
        status: h7_backend_contract::SubagentStatus::Completed,
        result: "ok".into(),
    };
    let bytes = JsonCodec.encode(&body).unwrap();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["record"], "agent_ended");
    assert_eq!(v["child"], child().to_string());
}

fn tool_call() -> EventBody {
    EventBody::ToolCall {
        id: "c".into(),
        name: "Bash".into(),
        input: json!({}),
    }
}

#[tokio::test]
async fn a_busy_flush_is_waited_out_like_an_append() {
    let store = Arc::new(MemStore::default());
    store.set_flush_busy(3);
    let mut r = recorder(&store);
    r.record(log(child(), kinds::TOOL_CALL, tool_call(), 0), None)
        .await
        .unwrap();
    assert_eq!(store.flushes(), [child()]);
    store.set_flush_busy(1000);
    let err = r.flush(&root()).await.unwrap_err();
    assert!(matches!(&err, RecordError::Busy { thread, .. } if thread == &root()));
}

#[tokio::test]
async fn a_failed_flush_keeps_its_thread_dirty_and_the_others_are_still_flushed() {
    let store = Arc::new(MemStore::default());
    let mut r = recorder(&store);
    for thread in [root(), child()] {
        r.record(
            log(thread, kinds::TEXT, EventBody::Text { text: "a".into() }, 0),
            None,
        )
        .await
        .unwrap();
    }
    // The root sorts first: its failure must not stop the child's flush.
    store.set_flush_fail(Some(root()));
    let err = r.flush_dirty().await.unwrap_err();
    assert!(matches!(&err, RecordError::Store { thread, .. } if thread == &root()));
    assert_eq!(store.flushes(), [child()]);
    store.set_flush_fail(None);
    r.flush_dirty().await.unwrap();
    assert_eq!(store.flushes(), [child(), root()], "the failed one retried");
    r.flush_dirty().await.unwrap();
    assert_eq!(store.flushes().len(), 2, "nothing dirty after success");
}

#[tokio::test]
async fn one_record_call_shares_one_busy_budget_across_append_and_flush() {
    let store = Arc::new(MemStore::default());
    // Each Busy asks for 5 ms: append waits 10 ms, the flush would need 15.
    store.set_busy(2);
    store.set_flush_busy(1);
    let mut r = Recorder::new(store.clone(), Arc::new(JsonCodec), root())
        .with_max_wait(Duration::from_millis(12));
    let err = r
        .record(log(child(), kinds::TOOL_CALL, tool_call(), 0), None)
        .await
        .unwrap_err();
    assert!(matches!(
        &err,
        RecordError::Busy { thread, waited } if thread == &child() && *waited == Duration::from_millis(10)
    ));
    assert_eq!(
        store.kinds(&child()),
        ["tool_call"],
        "the entry is in the log although record failed: callers must not retry"
    );
}

/// A codec that names its own stored kinds.
struct Prefixed;

impl EntryCodec for Prefixed {
    fn encode(&self, body: &RecordBody) -> Result<bytes::Bytes, CodecError> {
        JsonCodec.encode(body)
    }

    fn kind(&self, record_kind: &'static str) -> String {
        format!("thread.{record_kind}")
    }
}

#[tokio::test]
async fn the_codec_names_the_stored_kind() {
    let store = Arc::new(MemStore::default());
    let mut r = Recorder::new(store.clone(), Arc::new(Prefixed), root());
    r.record(
        log(
            root(),
            kinds::TEXT,
            EventBody::Text { text: "hi".into() },
            0,
        ),
        None,
    )
    .await
    .unwrap();
    r.record(log(root(), kinds::TURN_ENDED, ended(), 0), None)
        .await
        .unwrap();
    assert_eq!(store.kinds(&root()), ["thread.text", "thread.turn_ended"]);
    assert_eq!(
        store.flushes(),
        [root()],
        "the flush checks still see the record kind"
    );
}
