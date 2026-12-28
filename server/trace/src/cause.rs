//! Envelope `cause` ids as span parents (spec 10.3). Every envelope span is
//! in the trace of its thread tree (trace id = `blake3(tree)[..16]`), so a
//! thread, all its turns and all its subagents are one trace in Jaeger;
//! the span made for a message is a child of the span made for the
//! message that caused it.
//!
//! Ids are the envelope's raw 16 bytes and addresses are text, so this
//! crate needs nothing from the kernel.
//!
//! Span fields are ids only. Never add payload text or secrets to them:
//! every exporter writes every field (spec 6, 8).

use std::fmt::Write as _;
use std::sync::OnceLock;

use opentelemetry::Context;
use opentelemetry::trace::{SpanContext, SpanId, TraceContextExt, TraceFlags, TraceId, TraceState};
use quick_cache::sync::Cache;
use tracing_opentelemetry::OpenTelemetrySpanExt;

/// A ProtoWire message id: 128 bits, time-ordered (spec 5).
pub type MsgId = [u8; 16];

/// Spans remembered by [`CauseSpans::global`].
pub const DEFAULT_CAPACITY: usize = 65_536;

const SCHEME: &str = "h7://";

/// The root of the tree an address is in: scheme, owner, node and the
/// first `<kind>/<id>` (`h7://you/laptop/thread/42/agent/7` is in
/// `h7://you/laptop/thread/42`). Text that is not that deep is its own
/// root.
pub fn tree_root(address: &str) -> &str {
    let Some(rest) = address.strip_prefix(SCHEME) else {
        return address;
    };
    let mut slashes = 0;
    for (i, c) in rest.char_indices() {
        if c == '/' {
            slashes += 1;
            if slashes == 4 {
                return &address[..SCHEME.len() + i];
            }
        }
    }
    address
}

/// The trace every envelope of `tree` goes in: `blake3(tree)[..16]`.
pub fn trace_id_of(tree: &str) -> TraceId {
    trace_of_hash(&blake3::hash(tree.as_bytes()))
}

fn trace_of_hash(hash: &blake3::Hash) -> TraceId {
    let mut id = [0u8; 16];
    id.copy_from_slice(&hash.as_bytes()[..16]);
    if id == [0; 16] {
        id[15] = 1;
    }
    TraceId::from_bytes(id)
}

/// Message id to the span context made for it. Sharded and bounded: old
/// entries are evicted, and readers never wait on one lock.
pub struct CauseSpans {
    spans: Cache<MsgId, SpanContext>,
}

impl CauseSpans {
    pub fn new(capacity: usize) -> CauseSpans {
        CauseSpans {
            spans: Cache::new(capacity.max(1)),
        }
    }

    /// The process-wide cache the router uses.
    pub fn global() -> &'static CauseSpans {
        static GLOBAL: OnceLock<CauseSpans> = OnceLock::new();
        GLOBAL.get_or_init(|| CauseSpans::new(DEFAULT_CAPACITY))
    }

    /// The span for message `id`, caused by `cause` (`None` for a root,
    /// such as a user's send), about the thread tree `tree` (see
    /// [`tree_root`]). Enter it, or `.instrument()` a future with it, while
    /// handling the message. `what` names the span (`otel.name`).
    ///
    /// Parent: the cause's span when the cache knows it (its trace wins);
    /// otherwise a stand-in in the tree's trace whose span id is the
    /// cause's last 8 bytes, or, for a root, taken from the tree hash. So
    /// every turn of a thread and everything below it share one trace.
    pub fn span(&self, id: MsgId, cause: Option<MsgId>, tree: &str, what: &str) -> tracing::Span {
        // Every field is set here, at creation: exporters such as the
        // Perfetto file may not see fields recorded later. The macro only
        // evaluates them when the span is enabled.
        let span = tracing::info_span!(
            "envelope",
            otel.name = what,
            h7.msg_id = %hex(&id),
            h7.cause = %cause.map(|c| hex(&c)).unwrap_or_default(),
            h7.tree = %tree,
        );
        // Filtered out (`H7_LOG=warn`) or no subscriber: skip the hash, the
        // cache lookup and the parent on the router's send path.
        if span.is_disabled() {
            return span;
        }
        // One hash of the tree gives both the trace id and, for a root, the
        // stand-in parent's span id.
        let hash = blake3::hash(tree.as_bytes());
        let trace = trace_of_hash(&hash);
        let parent = match cause {
            Some(cause) => self
                .spans
                .get(&cause)
                .unwrap_or_else(|| stand_in(trace, span_id(&cause[8..]))),
            None => stand_in(trace, span_id(&hash.as_bytes()[16..24])),
        };
        // Err is LayerNotFound (no OTel layer installed) or SpanDisabled
        // (filtered out): then there is no OTel span to parent and nothing
        // to do, and logging would add a line per envelope. AlreadyStarted
        // cannot happen: the span was made above and never entered.
        let _ = span.set_parent(Context::new().with_remote_span_context(parent));
        let own = span.context().span().span_context().clone();
        if own.is_valid() {
            self.spans.insert(id, own);
        }
        span
    }

    pub fn len(&self) -> usize {
        self.spans.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A span id from 8 bytes (never all zero, which OTel treats as invalid).
fn span_id(bytes: &[u8]) -> SpanId {
    let mut id = <[u8; 8]>::try_from(bytes).unwrap_or_default();
    if id == [0; 8] {
        id[7] = 1;
    }
    SpanId::from_bytes(id)
}

/// A parent span that was never exported (a forgotten or remote cause, or
/// the tree itself): it only places the new span in `trace`.
fn stand_in(trace: TraceId, span: SpanId) -> SpanContext {
    SpanContext::new(
        trace,
        span,
        TraceFlags::SAMPLED,
        true,
        TraceState::default(),
    )
}

fn hex(id: &MsgId) -> String {
    let mut out = String::with_capacity(32);
    for b in id {
        let _ = write!(out, "{b:02x}");
    }
    out
}
