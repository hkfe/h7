//! The search service (spec 6: tantivy behind a service). The index is
//! derived from thread logs: a `Follower` with [`SearchSink`] feeds it, and
//! `search.reindex` rebuilds it from the logs.
//!
//! Indexed kinds: `thread.user_message` and `thread.text` (their text),
//! `thread.tool_result` (its output, cut to [`MAX_TEXT`] bytes),
//! `thread.created` and `thread.renamed` (the title). A caller sees hits only
//! from threads under its own node.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use h7_kernel::Address;
use h7_services_api::errors::SearchError;
use h7_services_api::pb::{search as s, thread as t};
use h7_services_api::rt;
use h7_services_api::search::{self, SearchService};
use h7_services_host::follow::{FollowError, FollowSink, Follower};
use h7_services_host::{CallCtx, Hosted, bad_argument, denied};
use h7_store::Store;
use h7_store::error::StoreError;
use h7_store::frame::StoredEntry;
use h7_store::search::SearchDoc;
use prost::Message;

/// The most bytes of one entry's text that go into the index.
pub const MAX_TEXT: usize = 4096;

/// Hits a query returns when it sets no limit (or 0).
const DEFAULT_LIMIT: u32 = 20;
/// The most hits one query returns.
const MAX_LIMIT: u32 = 200;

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

fn failed(why: impl ToString) -> SearchError {
    SearchError::SearchFailed {
        why: why.to_string(),
    }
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
            // The store filters by the thread term, so query text cannot widen it.
            let thread = req
                .thread
                .as_deref()
                .map(|thread| own(ctx, thread))
                .transpose()?
                .map(|a| a.to_string());
            let limit = match req.limit.unwrap_or(0) {
                0 => DEFAULT_LIMIT,
                n => n.min(MAX_LIMIT),
            };
            let limit = usize::try_from(limit).unwrap_or(usize::MAX);
            let store = Arc::clone(&self.store);
            let text = req.text;
            let hits = tokio::task::spawn_blocking(move || {
                store.search().search(&text, thread.as_deref(), limit)
            })
            .await
            .map_err(failed)?
            .map_err(failed)?;
            let node = ctx.node();
            let hits = hits
                .into_iter()
                .filter(|h| {
                    h.thread
                        .parse::<Address>()
                        .is_ok_and(|a| a.is_within(&node))
                })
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
                    let heads = self.store.logs().durable_heads().await.map_err(failed)?;
                    heads
                        .into_iter()
                        .map(|h| h.address)
                        .filter(|a| a.is_within(&node) && is_thread(a))
                        .collect()
                }
            };
            for thread in &threads {
                self.follower.reset(thread).await.map_err(failed)?;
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
    fn thread_kinds() {
        let a = |s: &str| s.parse::<Address>().unwrap();
        assert!(is_thread(&a("h7://you/laptop/thread/1")));
        assert!(is_thread(&a("h7://you/laptop/thread/1/agent/2")));
        assert!(is_thread(&a("h7://you/laptop/workflow/w")));
        assert!(!is_thread(&a("h7://you/laptop/svc/approvals")));
        assert!(!is_thread(&a("h7://you/laptop")));
    }
}
