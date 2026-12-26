#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Many threads at once. `CauseSpans` is shared by every router thread and
//! `RotatingLog` runs behind `tracing_appender`'s worker thread, so these
//! check what the single-threaded tests cannot: no lost parents, no
//! foreign trace, a bounded cache, and whole lines under contention.
//!
//! The crate owns no atomics, locks or channels of its own (the cache is
//! `quick_cache`, the global is a `OnceLock`), so there is nothing for a
//! loom or shuttle model to permute; these are real-thread stress tests.
//! The stress tests are heavy, so they run nightly (`--ignored`), not on
//! every PR; the rules they stress have single-threaded tests in cause.rs,
//! logfile.rs and fuzz_props.rs. Do not run the cache ones under Miri: on
//! contention `quick_cache` parks through `parking_lot_core` 0.9, which
//! passes `&AtomicI32` to the variadic futex syscall, and Miri reports
//! that argument type as UB.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::{Arc, Barrier};

use h7_trace::cause::{CauseSpans, trace_id_of};
use h7_trace::{LogRotation, RotatingLog};
use opentelemetry::trace::{SpanId, TracerProvider as _};
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};
use tracing_subscriber::layer::SubscriberExt;

// Smaller under Miri, which also checks these threads for data races.
const THREADS: usize = if cfg!(miri) { 3 } else { 8 };
const CHAINS: u16 = if cfg!(miri) { 3 } else { 64 };
const DEPTH: u16 = if cfg!(miri) { 3 } else { 8 };

fn assert_send_sync<T: Send + Sync>() {}
fn assert_send<T: Send>() {}

// The router shares one cache across threads, and the log writer moves to
// tracing_appender's worker thread.
#[test]
fn the_shared_types_cross_threads() {
    assert_send_sync::<CauseSpans>();
    assert_send::<RotatingLog>();
}

#[test]
fn the_global_cache_is_one_cache_on_every_thread() {
    let barrier = Arc::new(Barrier::new(THREADS));
    let seen: Vec<&'static CauseSpans> = (0..THREADS)
        .map(|_| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                CauseSpans::global()
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|t| t.join().unwrap())
        .collect();
    assert!(seen.windows(2).all(|w| std::ptr::eq(w[0], w[1])));
}

/// Message `n` of chain `chain` made on `thread`: unique per triple.
fn msg(thread: usize, chain: u16, n: u16) -> [u8; 16] {
    let mut m = [0u8; 16];
    m[0] = 1;
    m[1] = u8::try_from(thread).unwrap();
    m[2..4].copy_from_slice(&chain.to_be_bytes());
    m[4..6].copy_from_slice(&n.to_be_bytes());
    // Distinct tails too, so a stand-in parent (the cause's last 8 bytes)
    // is distinguishable from every other message's.
    m[8] = 1;
    m[9] = u8::try_from(thread).unwrap();
    m[10..12].copy_from_slice(&chain.to_be_bytes());
    m[12..14].copy_from_slice(&n.to_be_bytes());
    m
}

fn tree(thread: usize, chain: u16) -> String {
    format!("h7://you/laptop/thread/{thread}-{chain}")
}

// Threads build cause chains in one shared cache at once. Each message is
// made after its cause on the same thread (as the router does), so every
// child's parent is its cause's real span, in its own tree's trace, even
// while other threads insert and evict.
#[test]
#[ignore = "nightly"]
fn concurrent_chains_keep_their_parents_and_traces() {
    let causes = Arc::new(CauseSpans::new(65_536));
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let subscriber = tracing_subscriber::registry()
        .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("test")));
    let dispatch = tracing::Dispatch::new(subscriber);
    let barrier = Arc::new(Barrier::new(THREADS));
    let handles: Vec<_> = (0..THREADS)
        .map(|t| {
            let (causes, dispatch, barrier) = (causes.clone(), dispatch.clone(), barrier.clone());
            std::thread::spawn(move || {
                tracing::dispatcher::with_default(&dispatch, || {
                    barrier.wait();
                    for chain in 0..CHAINS {
                        let tree = tree(t, chain);
                        for n in 0..DEPTH {
                            let cause = n.checked_sub(1).map(|p| msg(t, chain, p));
                            drop(causes.span(msg(t, chain, n), cause, &tree, "m"));
                        }
                    }
                });
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    provider.force_flush().unwrap();
    let spans = exporter.get_finished_spans().unwrap();
    let total = THREADS * usize::from(CHAINS) * usize::from(DEPTH);
    assert_eq!(spans.len(), total);

    let attr = |s: &opentelemetry_sdk::trace::SpanData, key: &str| {
        s.attributes
            .iter()
            .find(|kv| kv.key.as_str() == key)
            .map(|kv| kv.value.to_string())
            .unwrap()
    };
    let by_msg: BTreeMap<String, &opentelemetry_sdk::trace::SpanData> =
        spans.iter().map(|s| (attr(s, "h7.msg_id"), s)).collect();
    assert_eq!(by_msg.len(), total, "every message has its own span");
    for span in &spans {
        let tree = attr(span, "h7.tree");
        assert_eq!(span.span_context.trace_id(), trace_id_of(&tree));
        let cause = attr(span, "h7.cause");
        if cause.is_empty() {
            continue;
        }
        let parent = by_msg[&cause];
        assert_eq!(
            span.parent_span_id,
            parent.span_context.span_id(),
            "{cause}: a stand-in parent where the real one was cached"
        );
        assert_ne!(span.parent_span_id, SpanId::INVALID);
    }
    assert_eq!(causes.len(), total);
}

// A small cache hammered from many threads stays bounded, and a child of
// an evicted cause still lands in its tree's trace (with a stand-in).
#[test]
#[ignore = "nightly"]
fn a_small_cache_under_contention_stays_bounded_and_in_trace() {
    let causes = Arc::new(CauseSpans::new(32));
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let dispatch = tracing::Dispatch::new(
        tracing_subscriber::registry()
            .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("test"))),
    );
    let barrier = Arc::new(Barrier::new(THREADS));
    let handles: Vec<_> = (0..THREADS)
        .map(|t| {
            let (causes, dispatch, barrier) = (causes.clone(), dispatch.clone(), barrier.clone());
            std::thread::spawn(move || {
                tracing::dispatcher::with_default(&dispatch, || {
                    barrier.wait();
                    for chain in 0..CHAINS {
                        let tree = tree(t, chain);
                        for n in 0..DEPTH {
                            let cause = n.checked_sub(1).map(|p| msg(t, chain, p));
                            drop(causes.span(msg(t, chain, n), cause, &tree, "m"));
                            assert!(causes.len() <= 64, "{} entries", causes.len());
                        }
                    }
                });
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    provider.force_flush().unwrap();
    let spans = exporter.get_finished_spans().unwrap();
    assert_eq!(
        spans.len(),
        THREADS * usize::from(CHAINS) * usize::from(DEPTH)
    );
    for span in &spans {
        let tree = span
            .attributes
            .iter()
            .find(|kv| kv.key.as_str() == "h7.tree")
            .map(|kv| kv.value.to_string())
            .unwrap();
        assert_eq!(span.span_context.trace_id(), trace_id_of(&tree));
        assert_ne!(span.parent_span_id, SpanId::INVALID);
    }
    assert!(causes.len() <= 64, "{} entries", causes.len());
}

/// `RotatingLog` that reports when the worker thread drops it, which is
/// only after the worker has written and flushed everything it was sent.
struct Tracked {
    log: RotatingLog,
    _dropped: std::sync::mpsc::Sender<()>,
}

impl Write for Tracked {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.log.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.log.flush()
    }
}

// server.log behind tracing_appender's non-blocking worker, written by many
// threads at once with small rotations: every line arrives exactly once and
// no line is split across files or interleaved with another.
//
// Dropping the `WorkerGuard` waits at most about a second for the worker to
// drain, then returns with lines still queued, so the test waits for the
// worker to drop the log instead (a slow run, such as under Miri, lost
// lines when it trusted the guard).
#[test]
#[ignore = "nightly"]
fn many_threads_through_the_non_blocking_writer_keep_lines_whole() {
    const MAX_BYTES: u64 = if cfg!(miri) { 300 } else { 4096 };
    const LINES: usize = if cfg!(miri) { 20 } else { 300 };
    let dir = tempfile::tempdir().unwrap();
    let log = RotatingLog::open(
        dir.path(),
        LogRotation {
            max_bytes: MAX_BYTES,
            files: 256,
        },
    )
    .unwrap();
    let (dropped, worker_done) = std::sync::mpsc::channel();
    let (writer, guard) = tracing_appender::non_blocking::NonBlockingBuilder::default()
        .lossy(false)
        .finish(Tracked {
            log,
            _dropped: dropped,
        });
    let barrier = Arc::new(Barrier::new(THREADS));
    let handles: Vec<_> = (0..THREADS)
        .map(|t| {
            let (mut writer, barrier) = (writer.clone(), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                for n in 0..LINES {
                    let line = format!("t{t:02} n{n:04} {}\n", "x".repeat(49)); // 60 bytes
                    writer.write_all(line.as_bytes()).unwrap();
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    drop(writer);
    drop(guard);
    // Disconnected once the worker has dropped the log.
    assert!(worker_done.recv().is_err());

    let mut seen = BTreeMap::new();
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.len() % 60, 0, "{}: a line was split", path.display());
        assert!(
            u64::try_from(text.len()).unwrap() <= MAX_BYTES + 60,
            "{}: {}",
            path.display(),
            text.len()
        );
        for line in text.lines() {
            assert_eq!(line.len(), 59, "{line:?}");
            *seen.entry(line.to_owned()).or_insert(0u32) += 1;
        }
    }
    assert_eq!(seen.len(), THREADS * LINES, "lines lost");
    assert!(seen.values().all(|&n| n == 1), "a line written twice");
}
