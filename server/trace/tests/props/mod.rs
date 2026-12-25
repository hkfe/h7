//! Properties shared by the property tests (`tests/fuzz_props.rs`) and the
//! cargo-fuzz targets (`devtools/fuzz/fuzz_targets/trace_*.rs`). Each `check_*` takes structured input and
//! panics when a property fails; each `*_bytes` decodes raw fuzzer bytes
//! into that input.
//!
//! What is checked:
//! - `tree_root`: a prefix of the address, idempotent, cut on a `/`, and
//!   the same for every address below it.
//! - `CauseSpans::span`: never panics on any id, cause, tree or name, and
//!   every exported span has exactly the trace and parent spec 10.3 asks
//!   for (a model of the cache decides which).
//! - `RotatingLog`: the files on disk are exactly what a model of the
//!   rotation says, so no line is split, lost or reordered; with folder
//!   faults (stray or deleted rotated logs) it never panics and recovers.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::cell::Cell;
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::sync::{Once, OnceLock};

use h7_trace::cause::{CauseSpans, MsgId, trace_id_of, tree_root};
use h7_trace::{LogRotation, RotatingLog};
use opentelemetry::trace::{SpanId, TraceId, TracerProvider as _};
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};
use tracing_subscriber::layer::SubscriberExt;

/// Reads fuzzer bytes front to back; past the end every read is zero.
pub struct Bytes<'a>(pub &'a [u8]);

impl Bytes<'_> {
    pub fn u8(&mut self) -> u8 {
        match self.0.split_first() {
            Some((b, rest)) => {
                self.0 = rest;
                *b
            }
            None => 0,
        }
    }

    pub fn u16(&mut self) -> u16 {
        u16::from_le_bytes([self.u8(), self.u8()])
    }

    pub fn id(&mut self) -> MsgId {
        let mut id = [0u8; 16];
        for b in &mut id {
            *b = self.u8();
        }
        id
    }

    /// Up to `max` bytes as (lossy) UTF-8.
    pub fn text(&mut self, max: usize) -> String {
        let len = usize::from(self.u8()) % (max + 1);
        let take = len.min(self.0.len());
        let (head, rest) = self.0.split_at(take);
        self.0 = rest;
        String::from_utf8_lossy(head).into_owned()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

// ---------------------------------------------------------------- tree_root

pub fn check_tree_root(address: &str) {
    let root = tree_root(address);
    assert!(
        address.starts_with(root),
        "{root:?} not a prefix of {address:?}"
    );
    assert_eq!(tree_root(root), root, "not idempotent on {address:?}");
    if root.len() < address.len() {
        assert!(
            address.starts_with("h7://"),
            "{address:?} cut without the scheme"
        );
        assert_eq!(
            address.as_bytes()[root.len()],
            b'/',
            "{address:?} cut off a '/'"
        );
        assert_eq!(root["h7://".len()..].matches('/').count(), 3, "{root:?}");
    }
    // An address at least `h7://owner/node/kind/id` deep shares its root
    // with everything below it.
    if let Some(rest) = address.strip_prefix("h7://")
        && rest.matches('/').count() >= 3
    {
        for tail in ["/agent/7", "/", "/x/y/z"] {
            let child = format!("{address}{tail}");
            assert_eq!(tree_root(&child), root, "{child:?}");
        }
    }
}

/// Fuzzer bytes as an address, half the time behind `h7://`, and with
/// `/` made common so the depth cut is reached.
pub fn tree_root_bytes(data: &[u8]) {
    let Some((&mode, rest)) = data.split_first() else {
        return;
    };
    let mut text = String::from_utf8_lossy(rest).into_owned();
    if mode & 1 == 1 {
        text = text.replace(' ', "/");
    }
    if mode & 2 == 2 {
        text.insert_str(0, "h7://");
    }
    check_tree_root(&text);
}

// ---------------------------------------------------------------- CauseSpans

/// One `CauseSpans::span` call.
#[derive(Clone, Debug)]
pub struct SpanOp {
    pub id: MsgId,
    pub cause: Option<MsgId>,
    pub tree: String,
    pub what: String,
}

fn tracer() -> &'static (SdkTracerProvider, InMemorySpanExporter) {
    static TRACER: OnceLock<(SdkTracerProvider, InMemorySpanExporter)> = OnceLock::new();
    TRACER.get_or_init(|| {
        let exporter = InMemorySpanExporter::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .build();
        (provider, exporter)
    })
}

/// The span id `CauseSpans` derives from 8 bytes.
fn span_id_of(bytes: &[u8]) -> SpanId {
    let mut id = <[u8; 8]>::try_from(bytes).unwrap();
    if id == [0; 8] {
        id[7] = 1;
    }
    SpanId::from_bytes(id)
}

/// Runs `ops` with an OTel layer and checks every exported span against a
/// model of the cache. `capacity` large enough that nothing is evicted
/// makes the model exact; with a small one an evicted cause may also fall
/// back to its stand-in.
pub fn check_spans(ops: &[SpanOp], capacity: usize) {
    // One test at a time: the exporter is shared.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (provider, exporter) = tracer();
    exporter.reset();
    let causes = CauseSpans::new(capacity);
    let subscriber = tracing_subscriber::registry()
        .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("fuzz")));
    tracing::subscriber::with_default(subscriber, || {
        for op in ops {
            let span = causes.span(op.id, op.cause, &op.tree, &op.what);
            assert!(!span.is_disabled());
            drop(span);
        }
    });
    provider.force_flush().unwrap();
    let done = exporter.get_finished_spans().unwrap();
    exporter.reset();
    assert_eq!(done.len(), ops.len(), "one exported span per call");
    assert!(causes.len() <= ops.len());

    let exact = capacity >= 4 * ops.len().max(1) && capacity >= 4096;
    let mut model: HashMap<MsgId, (TraceId, SpanId)> = HashMap::new();
    for (op, span) in ops.iter().zip(&done) {
        let tree_hash = blake3::hash(op.tree.as_bytes());
        let stand_in = match op.cause {
            Some(cause) => (trace_id_of(&op.tree), span_id_of(&cause[8..])),
            None => (
                trace_id_of(&op.tree),
                span_id_of(&tree_hash.as_bytes()[16..24]),
            ),
        };
        let cached = op.cause.and_then(|c| model.get(&c).copied());
        let got = (span.span_context.trace_id(), span.parent_span_id);
        match cached {
            Some(cached) if exact => assert_eq!(got, cached, "{op:?}: cached cause"),
            Some(cached) => assert!(got == cached || got == stand_in, "{op:?}: {got:?}"),
            None => assert_eq!(got, stand_in, "{op:?}: stand-in parent"),
        }
        assert_ne!(span.parent_span_id, SpanId::INVALID, "{op:?}");
        assert!(span.span_context.is_valid(), "{op:?}");
        assert_ne!(span.span_context.trace_id(), TraceId::INVALID);
        assert_eq!(span.name, op.what.as_str(), "otel.name");
        let attr = |key: &str| {
            span.attributes
                .iter()
                .find(|kv| kv.key.as_str() == key)
                .map(|kv| kv.value.as_str().into_owned())
        };
        assert_eq!(attr("h7.msg_id").as_deref(), Some(hex(&op.id).as_str()));
        assert_eq!(
            attr("h7.cause").unwrap_or_default(),
            op.cause.map(|c| hex(&c)).unwrap_or_default()
        );
        assert_eq!(attr("h7.tree").unwrap_or_default(), op.tree);
        model.insert(
            op.id,
            (span.span_context.trace_id(), span.span_context.span_id()),
        );
    }
}

fn hex(id: &MsgId) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

/// Fuzzer bytes as span calls. Ids come from a small pool (with some
/// fresh ones) so causes often hit the cache; trees from a few threads.
pub fn spans_bytes(data: &[u8]) {
    let mut b = Bytes(data);
    let small = b.u8() & 1 == 1;
    let mut pool: Vec<MsgId> = Vec::new();
    let mut ops = Vec::new();
    while !b.is_empty() && ops.len() < 64 {
        let op = b.u8();
        let id = if op & 1 == 0 || pool.is_empty() {
            let id = b.id();
            pool.push(id);
            id
        } else {
            pool[usize::from(b.u8()) % pool.len()]
        };
        let cause = match (op >> 1) & 3 {
            0 => None,
            1 => Some(b.id()),
            _ if pool.is_empty() => None,
            _ => Some(pool[usize::from(b.u8()) % pool.len()]),
        };
        let tree = match (op >> 3) & 3 {
            0 => b.text(48),
            n => format!("h7://you/laptop/thread/{n}"),
        };
        let what = if op & 0x20 == 0 {
            "x".to_string()
        } else {
            b.text(24)
        };
        ops.push(SpanOp {
            id,
            cause,
            tree,
            what,
        });
    }
    check_spans(&ops, if small { 2 } else { 65_536 });
}

// ---------------------------------------------------------------- RotatingLog

thread_local! {
    static PANICS: Cell<usize> = const { Cell::new(0) };
}

/// Panics on this thread so far, caught or not. `RotatingLog` catches
/// `file-rotate`'s panics, but a caught panic still runs the process's
/// panic hook (a crash record, stderr), so the log must not cause any.
fn panics() -> usize {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let _ = PANICS.try_with(|n| n.set(n.get() + 1));
            previous(info);
        }));
    });
    PANICS.with(Cell::get)
}

/// The log's files, oldest first, as a model of the rotation predicts
/// them: before a write, a `server.log` past `max_bytes` moves to `.1`
/// (older ones shift) and at most `files.max(1)` old logs stay.
pub fn model_log(max_bytes: u64, files: usize, writes: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let keep = files.max(1);
    let mut old: Vec<Vec<u8>> = Vec::new(); // newest first
    let mut current: Vec<u8> = Vec::new();
    for w in writes {
        if current.len() as u64 > max_bytes {
            old.insert(0, std::mem::take(&mut current));
            old.truncate(keep);
        }
        current.extend_from_slice(w);
    }
    let mut out: Vec<Vec<u8>> = old.into_iter().rev().collect();
    out.push(current);
    out
}

/// The log's files on disk, oldest first, checking their names are
/// exactly `server.log`, `server.log.1`..`server.log.N`.
fn read_log(dir: &Path) -> Vec<Vec<u8>> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    let n = names.len().saturating_sub(1);
    let mut want: Vec<String> = (1..=n).map(|i| format!("server.log.{i}")).collect();
    want.push("server.log".to_string());
    want.sort();
    assert_eq!(names, want, "the files in the log folder");
    let mut out: Vec<Vec<u8>> = (1..=n)
        .rev()
        .map(|i| std::fs::read(dir.join(format!("server.log.{i}"))).unwrap())
        .collect();
    out.push(std::fs::read(dir.join("server.log")).unwrap());
    out
}

/// Every write a whole, tagged line, so a split or lost one shows.
pub fn tagged_writes(sizes: &[u16]) -> Vec<Vec<u8>> {
    sizes
        .iter()
        .enumerate()
        .map(|(i, &size)| {
            let mut line = format!("{i:05}:").into_bytes();
            let fill = usize::from(size % 300);
            line.extend(std::iter::repeat_n(b'a' + (i % 26) as u8, fill));
            line.push(b'\n');
            line
        })
        .collect()
}

/// Plain writes: the files on disk are exactly the model's, also after
/// reopening the log on the same folder half way (a server restart).
pub fn check_log(max_bytes: u64, files: usize, sizes: &[u16], reopen_at: Option<usize>) {
    let dir = tempfile::tempdir().unwrap();
    let rotation = LogRotation { max_bytes, files };
    let writes = tagged_writes(sizes);
    let before = panics();
    let mut log = RotatingLog::open(dir.path(), rotation).unwrap();
    for (i, w) in writes.iter().enumerate() {
        if reopen_at == Some(i) {
            log.flush().unwrap();
            drop(log);
            log = RotatingLog::open(dir.path(), rotation).unwrap();
        }
        let n = log.write(w).unwrap();
        assert_eq!(n, w.len(), "a write is whole or an error");
    }
    log.flush().unwrap();
    assert_eq!(panics(), before, "a panic inside RotatingLog");
    let on_disk = read_log(dir.path());
    assert_eq!(on_disk.len(), model_log(max_bytes, files, &writes).len());
    assert!(on_disk.len() <= files.max(1) + 1, "{} files", on_disk.len());
    assert_eq!(
        on_disk,
        model_log(max_bytes, files, &writes),
        "max_bytes {max_bytes}, files {files}, sizes {sizes:?}, reopen {reopen_at:?}"
    );
}

pub fn log_bytes(data: &[u8]) {
    let mut b = Bytes(data);
    let max_bytes = u64::from(b.u16() % 2048);
    let files = usize::from(b.u8() % 6);
    let reopen = b.u8();
    let mut sizes = Vec::new();
    while !b.is_empty() && sizes.len() < 200 {
        sizes.push(b.u16());
    }
    let reopen_at = (reopen & 0x80 != 0).then(|| usize::from(reopen & 0x7f));
    check_log(max_bytes, files, &sizes, reopen_at);
}

/// Something done to the log or its folder.
#[derive(Clone, Debug)]
pub enum LogOp {
    Write(u16),
    /// Another writer leaves `server.log.N`.
    Stray(u8),
    /// `server.log.N` goes away behind the log's back.
    Remove(u8),
    /// The server restarts on the folder.
    Reopen,
    Flush,
}

/// Folder faults: never a panic (not even a caught one), a write is whole
/// or an `Err`, the folder only ever holds `server.log*`, and once the
/// faults stop the log writes again within three tries.
pub fn check_log_faults(max_bytes: u64, files: usize, ops: &[LogOp]) {
    let dir = tempfile::tempdir().unwrap();
    let rotation = LogRotation { max_bytes, files };
    let before = panics();
    let mut log = RotatingLog::open(dir.path(), rotation).unwrap();
    for (i, op) in ops.iter().enumerate() {
        match op {
            LogOp::Write(size) => {
                let line = tagged_writes(&[*size]).remove(0);
                if let Ok(n) = log.write(&line) {
                    assert_eq!(n, line.len());
                }
            }
            LogOp::Stray(n) => {
                let path = dir.path().join(format!("server.log.{}", 1 + n % 8));
                let _ = std::fs::write(path, format!("stray {i}\n"));
            }
            LogOp::Remove(n) => {
                let _ = std::fs::remove_file(dir.path().join(format!("server.log.{}", 1 + n % 8)));
            }
            LogOp::Reopen => {
                drop(log);
                log = RotatingLog::open(dir.path(), rotation).unwrap();
            }
            LogOp::Flush => {
                let _ = log.flush();
            }
        }
    }
    let line = b"after the faults\n";
    let ok = (0..3).any(|_| log.write(line).is_ok());
    assert_eq!(panics(), before, "a panic inside RotatingLog: {ops:?}");
    assert!(
        ok,
        "the log never recovered: max_bytes {max_bytes}, files {files}, {ops:?}"
    );
    log.flush().unwrap();
    for e in std::fs::read_dir(dir.path()).unwrap() {
        let name = e.unwrap().file_name().into_string().unwrap();
        assert!(name.starts_with("server.log"), "{name}");
    }
}

pub fn log_faults_bytes(data: &[u8]) {
    let mut b = Bytes(data);
    let max_bytes = u64::from(b.u16() % 1024);
    let files = usize::from(b.u8() % 5);
    let mut ops = Vec::new();
    while !b.is_empty() && ops.len() < 100 {
        let op = match b.u8() % 8 {
            0..=3 => LogOp::Write(b.u16()),
            4 => LogOp::Stray(b.u8()),
            5 => LogOp::Remove(b.u8()),
            6 => LogOp::Reopen,
            _ => LogOp::Flush,
        };
        ops.push(op);
    }
    check_log_faults(max_bytes, files, &ops);
}
