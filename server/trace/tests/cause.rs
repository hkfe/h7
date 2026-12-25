#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_trace::cause::{CauseSpans, trace_id_of, tree_root};
use opentelemetry::trace::{SpanId, TracerProvider as _};
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider, SpanData};
use tracing_subscriber::layer::SubscriberExt;

const THREAD: &str = "h7://you/laptop/thread/42";
const OTHER: &str = "h7://you/laptop/thread/43";

fn with_otel(f: impl FnOnce()) -> Vec<SpanData> {
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let subscriber = tracing_subscriber::registry()
        .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("test")));
    tracing::subscriber::with_default(subscriber, f);
    provider.force_flush().unwrap();
    exporter.get_finished_spans().unwrap()
}

fn id(n: u8) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[0] = 1;
    b[15] = n;
    b
}

fn named<'a>(spans: &'a [SpanData], name: &str) -> &'a SpanData {
    spans.iter().find(|s| s.name == name).unwrap()
}

#[test]
fn tree_roots_cut_at_the_first_kind_and_id() {
    assert_eq!(
        tree_root("h7://you/laptop/thread/42/agent/7/agent/9"),
        THREAD
    );
    assert_eq!(tree_root(THREAD), THREAD);
    assert_eq!(tree_root("h7://you/laptop"), "h7://you/laptop");
    assert_eq!(tree_root("not an address"), "not an address");
}

#[test]
fn a_caused_message_is_a_child_in_the_tree_s_trace() {
    let causes = CauseSpans::new(16);
    let done = with_otel(|| {
        drop(causes.span(id(1), None, THREAD, "send"));
        drop(causes.span(id(2), Some(id(1)), THREAD, "turn"));
        drop(causes.span(
            id(3),
            Some(id(2)),
            tree_root("h7://you/laptop/thread/42/agent/7"),
            "subagent",
        ));
    });
    let (send, turn, sub) = (
        named(&done, "send"),
        named(&done, "turn"),
        named(&done, "subagent"),
    );
    assert_eq!(send.span_context.trace_id(), trace_id_of(THREAD));
    assert_eq!(turn.span_context.trace_id(), trace_id_of(THREAD));
    assert_eq!(sub.span_context.trace_id(), trace_id_of(THREAD));
    assert_eq!(turn.parent_span_id, send.span_context.span_id());
    assert_eq!(sub.parent_span_id, turn.span_context.span_id());
}

// Spec 10.3: "a thread and all its subagents are one trace", across turns.
#[test]
fn two_roots_in_one_thread_share_a_trace_and_threads_do_not() {
    let causes = CauseSpans::new(16);
    let done = with_otel(|| {
        drop(causes.span(id(1), None, THREAD, "first turn"));
        drop(causes.span(id(2), None, THREAD, "second turn"));
        drop(causes.span(id(3), None, OTHER, "other thread"));
    });
    let (a, b, c) = (
        named(&done, "first turn"),
        named(&done, "second turn"),
        named(&done, "other thread"),
    );
    assert_eq!(a.span_context.trace_id(), b.span_context.trace_id());
    assert_ne!(a.span_context.trace_id(), c.span_context.trace_id());
}

#[test]
fn an_unknown_cause_stays_in_its_tree() {
    let causes = CauseSpans::new(16);
    let cause = id(9);
    let done = with_otel(|| {
        drop(causes.span(id(1), Some(cause), THREAD, "a"));
        drop(causes.span(id(2), Some(cause), THREAD, "b"));
    });
    let (a, b) = (named(&done, "a"), named(&done, "b"));
    assert_eq!(a.span_context.trace_id(), trace_id_of(THREAD));
    assert_eq!(b.span_context.trace_id(), trace_id_of(THREAD));
    let mut tail = [0u8; 8];
    tail.copy_from_slice(&cause[8..]);
    assert_eq!(a.parent_span_id, SpanId::from_bytes(tail));
    assert_eq!(b.parent_span_id, a.parent_span_id);
}

#[test]
fn the_ids_are_fields_from_the_start() {
    // Set at creation, so exporters that read only the first field set
    // (the Perfetto file) still see them.
    let causes = CauseSpans::new(16);
    let done = with_otel(|| drop(causes.span(id(2), Some(id(1)), THREAD, "turn")));
    let turn = named(&done, "turn");
    let keys: Vec<String> = turn
        .attributes
        .iter()
        .map(|kv| kv.key.to_string())
        .collect();
    for key in ["h7.msg_id", "h7.cause", "h7.tree"] {
        assert!(keys.iter().any(|k| k == key), "{key} in {keys:?}");
    }
}

#[test]
fn the_cache_is_bounded() {
    let causes = CauseSpans::new(64);
    with_otel(|| {
        for n in 0..1000u16 {
            let mut m = [0u8; 16];
            m[0] = 1;
            m[14..].copy_from_slice(&n.to_be_bytes());
            drop(causes.span(m, None, THREAD, "x"));
        }
    });
    assert!(!causes.is_empty());
    assert!(causes.len() <= 128, "{} entries", causes.len());
}

#[test]
fn without_an_otel_layer_nothing_is_kept_and_nothing_fails() {
    let causes = CauseSpans::new(4);
    tracing::subscriber::with_default(tracing_subscriber::registry(), || {
        drop(causes.span(id(1), Some(id(0)), THREAD, "x"));
    });
    assert!(causes.is_empty());
}

// The cost per envelope with an OTel layer, for the PR description:
// cargo test -p h7-trace --test cause -- --ignored --nocapture
#[test]
#[ignore = "timing, run by hand on the devbox"]
fn span_cost() {
    let causes = CauseSpans::new(65_536);
    let n = 100_000u32;
    let mut took = std::time::Duration::ZERO;
    with_otel(|| {
        let start = std::time::Instant::now();
        for i in 0..n {
            let mut m = [0u8; 16];
            m[0] = 1;
            m[12..].copy_from_slice(&i.to_be_bytes());
            let cause = (i > 0).then(|| {
                let mut c = m;
                c[12..].copy_from_slice(&(i - 1).to_be_bytes());
                c
            });
            drop(causes.span(m, cause, THREAD, "x"));
        }
        took = start.elapsed();
    });
    println!(
        "span(): {} ns per envelope",
        took.as_nanos() / u128::from(n)
    );
}
