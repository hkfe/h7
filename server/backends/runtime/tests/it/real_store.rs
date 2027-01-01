#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 6B Task 18: the recorder on Plan 2's `LogStore`, through Plan 1B's
//! `impl ActorStore for LogStore` (the object Plan 9 hands to
//! `KernelConfig::new`). Tests only: `h7-store` is a dev-dependency.

use std::sync::Arc;

use h7_backend_contract::{EventBody, TurnStatus, Usage};
use h7_backend_runtime::Address;
use h7_backend_runtime::mirror::{Record, RecordBody, Routed, kinds};
use h7_backend_runtime::record::Recorder;
use h7_backend_runtime::testing::JsonCodec;
use h7_kernel::store::ActorStore;
use h7_store::config::StoreConfig;
use h7_store::store::Store;

fn root() -> Address {
    "h7://you/laptop/thread/k".parse().unwrap()
}

fn child() -> Address {
    root().child("agent", "toolu_1").unwrap()
}

fn log(thread: Address, kind: &'static str, body: EventBody) -> Routed {
    Routed::Log(Record {
        thread,
        kind,
        body: RecordBody::Event(body),
        taint: 0,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn records_reach_the_real_log_store_through_the_kernel_seam() {
    let home = tempfile::tempdir().unwrap();
    // No background sync for an hour: what is durable, the recorder flushed.
    let cfg = StoreConfig::new(home.path()).with_sync_window_ms(3_600_000);
    let store = Store::open(cfg).unwrap();
    let seam: Arc<dyn ActorStore> = Arc::new(store.logs().clone());
    let mut recorder = Recorder::new(seam, Arc::new(JsonCodec), root());
    let text = |t: &str| EventBody::Text { text: t.into() };
    assert_eq!(
        recorder
            .record(log(root(), kinds::TEXT, text("a")), None)
            .await
            .unwrap(),
        Some(1)
    );
    assert_eq!(
        recorder
            .record(log(child(), kinds::TEXT, text("b")), None)
            .await
            .unwrap(),
        Some(1),
        "the child thread starts its own chain"
    );
    let ended = EventBody::TurnEnded {
        status: TurnStatus::Completed,
        usage: Usage::default(),
        context_tokens: 0,
        context_window: 0,
        cost_usd: None,
        duration_ms: 0,
    };
    assert_eq!(
        recorder
            .record(log(root(), kinds::TURN_ENDED, ended), None)
            .await
            .unwrap(),
        Some(2)
    );
    // The inherent `LogStore::head`, `(seq, hash)`.
    let (root_head, _) = store.logs().head(&root()).await.unwrap();
    let (child_head, _) = store.logs().head(&child()).await.unwrap();
    assert_eq!(
        (root_head, child_head),
        (2, 1),
        "each thread has its own chain"
    );
    // The turn end flushed both threads through the seam.
    let (root_durable, _) = store.logs().durable_head(&root()).await.unwrap();
    let (child_durable, _) = store.logs().durable_head(&child()).await.unwrap();
    assert_eq!(
        (root_durable, child_durable),
        (2, 1),
        "the turn end made both durable"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_recorder_flushed_survives_reopening_the_store() {
    let home = tempfile::tempdir().unwrap();
    {
        // No background sync for an hour: only the recorder's own flush after
        // the tool call can make the entry durable before the store drops.
        let cfg = StoreConfig::new(home.path()).with_sync_window_ms(3_600_000);
        let store = Store::open(cfg).unwrap();
        let mut recorder =
            Recorder::new(Arc::new(store.logs().clone()), Arc::new(JsonCodec), root());
        let call = EventBody::ToolCall {
            id: "c".into(),
            name: "Bash".into(),
            input: serde_json::json!({}),
        };
        recorder
            .record(log(root(), kinds::TOOL_CALL, call), None)
            .await
            .unwrap(); // flushed: a tool call
        // Reopening in-process reads the page cache, and a drop may sync, so
        // prove the recorder's own flush made the entry durable before dropping.
        let (durable, _) = store.logs().durable_head(&root()).await.unwrap();
        assert_eq!(durable, 1, "the tool call flushed through the seam");
    }
    let again = Store::open(StoreConfig::new(home.path())).unwrap();
    let (head, _) = again.logs().head(&root()).await.unwrap();
    assert_eq!(head, 1, "the flushed entry is read back after reopening");
}
