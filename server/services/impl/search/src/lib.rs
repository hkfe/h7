//! The search service (spec 6: tantivy behind a service). The index is
//! derived from thread logs: a `Follower` with [`SearchSink`] feeds it, and
//! `search.reindex` rebuilds it from the logs.
//!
//! Indexed kinds: `thread.user_message` and `thread.text` (their text),
//! `thread.tool_result` (its output, cut to [`MAX_TEXT`] bytes),
//! `thread.created` and `thread.renamed` (the title). An I0 caller sees hits
//! from every thread on its node; any other caller only from its own thread
//! subtree (see [`scope_of`]).
//!
//! The follower delivers at least once (it saves positions after `done`), so
//! a replayed round can index an entry twice; `search.query` drops repeated
//! (thread, seq) hits until the store can replace a thread's docs from a seq.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use h7_identity::Level;
use h7_kernel::Address;
use h7_services_api::errors::SearchError;
use h7_services_api::pb::{search as s, thread as t};
use h7_services_api::rt;
use h7_services_api::search::{self, SearchService};
use h7_services_host::follow::{FollowError, FollowSink, Follower};
use h7_services_host::{CallCtx, Hosted, bad_argument, denied};
use h7_store::error::StoreError;
use h7_store::frame::StoredEntry;
use h7_store::search::{SearchDoc, SearchHit};
use h7_store::store::Store;
use prost::Message;

/// The most bytes of one entry's text that go into the index.
pub const MAX_TEXT: usize = 4096;

/// Hits a query returns when it sets no limit (or 0).
const DEFAULT_LIMIT: u32 = 20;
/// The most hits one query returns.
const MAX_LIMIT: u32 = 200;
/// The most hits one query asks the store for while it drops repeats and
/// hits outside the caller's scope.
const MAX_FETCH: usize = 2_000;

/// Address kinds that have a thread log (the same as `HostClassify`).
const THREAD_KINDS: [&str; 3] = ["thread", "agent", "workflow"];

/// `s` cut to at most [`MAX_TEXT`] bytes, on a char boundary.
fn cut(mut s: String) -> String {
    if s.len() > MAX_TEXT {
        let mut end = MAX_TEXT;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
    s
}

/// The searchable text of a thread entry: `None` for other kinds, payloads
/// that do not decode, and blank text.
pub fn text_of(kind: &str, payload: &[u8]) -> Option<String> {
    let text = match kind {
        "thread.user_message" => t::UserMessageEvent::decode(payload).ok()?.text,
        "thread.text" => t::TextEvent::decode(payload).ok()?.text,
        "thread.tool_result" => t::ToolResultEvent::decode(payload).ok()?.output,
        "thread.created" => t::CreatedEvent::decode(payload).ok()?.title?,
        "thread.renamed" => t::RenamedEvent::decode(payload).ok()?.title,
        _ => return None,
    };
    let text = cut(text);
    (!text.trim().is_empty()).then_some(text)
}

/// Runs a blocking store call off the async threads.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, StoreError> + Send + 'static,
) -> Result<T, FollowError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| FollowError::Task(e.to_string()))?
        .map_err(FollowError::Store)
}

/// The follower sink that keeps the search index: it buffers each round's
/// docs and deletes, and commits once at the end of a round that buffered
/// something.
pub struct SearchSink {
    store: Arc<Store>,
    /// Something was buffered since the last commit.
    pending: AtomicBool,
}

impl SearchSink {
    pub fn new(store: Arc<Store>) -> Arc<SearchSink> {
        Arc::new(SearchSink {
            store,
            pending: AtomicBool::new(false),
        })
    }
}

impl FollowSink for SearchSink {
    fn name(&self) -> &'static str {
        "search"
    }

    fn entries<'a>(
        &'a self,
        thread: &'a Address,
        entries: &'a [StoredEntry],
    ) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async move {
            let docs: Vec<SearchDoc> = entries
                .iter()
                .filter_map(|e| {
                    text_of(&e.entry.kind, &e.entry.payload).map(|text| SearchDoc {
                        thread: thread.to_string(),
                        seq: e.entry.seq,
                        kind: e.entry.kind.clone(),
                        text,
                    })
                })
                .collect();
            if docs.is_empty() {
                return Ok(());
            }
            // Set first: a failed add may leave part of the batch buffered.
            self.pending.store(true, Ordering::Release);
            let store = Arc::clone(&self.store);
            blocking(move || store.search().add(&docs)).await
        })
    }

    fn reset<'a>(&'a self, thread: &'a Address) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async move {
            self.pending.store(true, Ordering::Release);
            let store = Arc::clone(&self.store);
            let thread = thread.to_string();
            blocking(move || store.search().delete_thread(&thread)).await
        })
    }

    fn done<'a>(&'a self) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async move {
            if !self.pending.swap(false, Ordering::AcqRel) {
                return Ok(());
            }
            let store = Arc::clone(&self.store);
            let done = blocking(move || store.search().commit()).await;
            if done.is_err() {
                self.pending.store(true, Ordering::Release);
            }
            done
        })
    }
}

/// The `search` service: queries the index and rebuilds it.
pub struct Search {
    store: Arc<Store>,
    follower: Arc<Follower>,
}

impl Search {
    /// `follower` is the one fed by this store's [`SearchSink`].
    pub fn new(store: Arc<Store>, follower: Arc<Follower>) -> Search {
        Search { store, follower }
    }
}

/// `h7/search_failed` with only an error code: the detail (paths under the
/// H7 home, tantivy and redb text) goes to the log, not to the caller.
fn failed(code: &str, detail: &dyn std::fmt::Display) -> SearchError {
    tracing::warn!(code, %detail, "search failed");
    SearchError::SearchFailed { why: code.into() }
}

fn store_failed(e: StoreError) -> SearchError {
    failed(e.code().as_str(), &e)
}

fn follow_failed(e: FollowError) -> SearchError {
    failed(e.code(), &e)
}

fn task_failed(e: tokio::task::JoinError) -> SearchError {
    failed(h7_errors::codes::INTERNAL.as_str(), &e)
}

/// Hits a query returns: unset or 0 means [`DEFAULT_LIMIT`], at most
/// [`MAX_LIMIT`].
fn limit_of(limit: Option<u32>) -> usize {
    let limit = match limit.unwrap_or(0) {
        0 => DEFAULT_LIMIT,
        n => n.min(MAX_LIMIT),
    };
    usize::try_from(limit).unwrap_or(usize::MAX)
}

/// The threads a caller may search: the whole node at I0; else the subtree
/// of the outermost thread, agent or workflow in its own address (an agent
/// of `thread/t1` searches all of `thread/t1`), or only its own address when
/// it has none. Fails closed until the owner settles I1 search scope.
pub fn scope_of(caller: &Address, runs_as: Level, node: &Address) -> Address {
    if runs_as == Level::I0 {
        return node.clone();
    }
    let mut at = caller.node_address();
    for (kind, id) in caller.pairs() {
        at = match at.child(kind, id) {
            Ok(a) => a,
            Err(_) => return caller.clone(),
        };
        if THREAD_KINDS.contains(&kind) {
            return at;
        }
    }
    caller.clone()
}

/// `thread` parsed, and on the caller's node.
fn own(ctx: &CallCtx, thread: &str) -> Result<Address, SearchError> {
    let addr: Address = thread
        .parse()
        .map_err(|_| SearchError::Other(bad_argument(format!("{thread} is not an address"))))?;
    if !addr.is_within(&ctx.node()) {
        return Err(SearchError::Other(denied(format!(
            "{addr} is not on this node"
        ))));
    }
    Ok(addr)
}

/// Up to `limit` hits within `scope`, each (thread, seq) once. Asks the
/// store for more while repeats or out-of-scope hits leave it short, up to
/// [`MAX_FETCH`].
async fn scoped_hits(
    store: &Arc<Store>,
    text: String,
    thread: Option<String>,
    scope: &Address,
    limit: usize,
) -> Result<Vec<SearchHit>, SearchError> {
    let text = Arc::new(text);
    let thread = Arc::new(thread);
    let mut fetch = limit.min(MAX_FETCH);
    loop {
        let (st, tx, th) = (Arc::clone(store), Arc::clone(&text), Arc::clone(&thread));
        let raw =
            tokio::task::spawn_blocking(move || st.search().search(&tx, th.as_deref(), fetch))
                .await
                .map_err(task_failed)?
                .map_err(store_failed)?;
        let exhausted = raw.len() < fetch;
        let mut seen = HashSet::new();
        let kept: Vec<SearchHit> = raw
            .into_iter()
            .filter(|h| {
                h.thread
                    .parse::<Address>()
                    .is_ok_and(|a| a.is_within(scope))
            })
            .filter(|h| seen.insert((h.thread.clone(), h.seq)))
            .take(limit)
            .collect();
        if kept.len() >= limit || exhausted || fetch >= MAX_FETCH {
            return Ok(kept);
        }
        fetch = fetch.saturating_mul(4).min(MAX_FETCH);
    }
}

fn is_thread(addr: &Address) -> bool {
    addr.kind().is_some_and(|k| THREAD_KINDS.contains(&k))
}

impl SearchService<CallCtx> for Search {
    fn query<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: s::QueryRequest,
    ) -> rt::BoxFuture<'a, Result<s::QueryReply, SearchError>> {
        Box::pin(async move {
            let scope = scope_of(ctx.caller(), ctx.runs_as(), &ctx.node());
            // The store filters by the thread term, so query text cannot
            // widen it; hits are also kept to the caller's scope.
            let thread = match req.thread.as_deref() {
                Some(thread) => {
                    let addr = own(ctx, thread)?;
                    if !addr.is_within(&scope) {
                        return Err(SearchError::Other(denied(format!(
                            "{addr} is outside {scope}"
                        ))));
                    }
                    Some(addr.to_string())
                }
                None => None,
            };
            let limit = limit_of(req.limit);
            let hits = scoped_hits(&self.store, req.text, thread, &scope, limit)
                .await?
                .into_iter()
                .map(|h| s::Hit {
                    thread: h.thread,
                    seq: h.seq,
                    kind: h.kind,
                    score: f64::from(h.score),
                })
                .collect();
            Ok(s::QueryReply { hits })
        })
    }

    /// Resets threads one by one (a tantivy delete and a redb write each),
    /// so on a node with thousands of threads it can outlast the host's
    /// call timeout: the caller sees `h7/svc_call_timeout`, the threads reset
    /// so far are re-fed, the rest keep their docs. Batch once the follower
    /// offers a batch reset.
    fn reindex<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: s::ReindexRequest,
    ) -> rt::BoxFuture<'a, Result<s::ReindexReply, SearchError>> {
        Box::pin(async move {
            let threads: Vec<Address> = match req.thread.as_deref() {
                Some(thread) => {
                    let addr = own(ctx, thread)?;
                    if !is_thread(&addr) {
                        return Err(SearchError::Other(bad_argument(format!(
                            "{addr} is not a thread"
                        ))));
                    }
                    vec![addr]
                }
                None => {
                    // From the log files, not the thread index: index rows
                    // trail appends by the sync window.
                    let node = ctx.node();
                    let heads = self
                        .store
                        .logs()
                        .durable_heads()
                        .await
                        .map_err(store_failed)?;
                    heads
                        .into_iter()
                        .map(|h| h.address)
                        .filter(|a| a.is_within(&node) && is_thread(a))
                        .collect()
                }
            };
            for thread in &threads {
                self.follower.reset(thread).await.map_err(follow_failed)?;
            }
            Ok(s::ReindexReply {
                threads: u32::try_from(threads.len()).unwrap_or(u32::MAX),
            })
        })
    }
}

impl Hosted for Search {
    fn key(&self) -> &'static str {
        "search"
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        search::dispatch(self, ctx, method, args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_keeps_short_text_and_char_boundaries() {
        assert_eq!(cut("abc".into()), "abc");
        assert_eq!(cut("a".repeat(MAX_TEXT)).len(), MAX_TEXT);
        assert_eq!(cut("a".repeat(MAX_TEXT + 1)).len(), MAX_TEXT);
        let s = cut(format!("{}é", "a".repeat(MAX_TEXT - 1)));
        assert_eq!(s.len(), MAX_TEXT - 1);
    }

    #[test]
    fn limits_default_and_cap() {
        assert_eq!(limit_of(None), 20);
        assert_eq!(limit_of(Some(0)), 20);
        assert_eq!(limit_of(Some(3)), 3);
        assert_eq!(limit_of(Some(200)), 200);
        assert_eq!(limit_of(Some(5000)), 200);
        assert_eq!(limit_of(Some(u32::MAX)), 200);
    }

    #[test]
    fn scope_is_the_node_at_i0_else_the_callers_thread() {
        let a = |s: &str| s.parse::<Address>().unwrap();
        let node = a("h7://you/laptop");
        let t1 = a("h7://you/laptop/thread/t1");
        let agent = a("h7://you/laptop/thread/t1/agent/2");
        assert_eq!(scope_of(&agent, Level::I0, &node), node);
        assert_eq!(scope_of(&t1, Level::I1, &node), t1);
        assert_eq!(scope_of(&agent, Level::I1, &node), t1);
        let plugin_agent = a("h7://you/laptop/plugin/notes/agent/2");
        assert_eq!(scope_of(&plugin_agent, Level::I1, &node), plugin_agent);
        let plugin = a("h7://you/laptop/plugin/notes");
        assert_eq!(scope_of(&plugin, Level::I2, &node), plugin);
    }

    #[test]
    fn thread_kinds() {
        let a = |s: &str| s.parse::<Address>().unwrap();
        assert!(is_thread(&a("h7://you/laptop/thread/1")));
        assert!(is_thread(&a("h7://you/laptop/thread/1/agent/2")));
        assert!(is_thread(&a("h7://you/laptop/workflow/w")));
        assert!(!is_thread(&a("h7://you/laptop/svc/approvals")));
        assert!(!is_thread(&a("h7://you/laptop")));
    }
}
