//! The history service: chats agent CLIs stored on this computer, read
//! through one source port per backend (the backend side is in
//! `h7-backend-services`; this crate names no agent).
//!
//! Ported from the 0.5 `h7-server` history service: the listing order,
//! the read limit (default, cap, newest kept), the scan page cap, usage
//! merged across backends, and a source's failure named by its backend.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use h7_services_api::errors::HistoryError;
use h7_services_api::history::{self, HistoryService};
use h7_services_api::pb::history as h;
use h7_services_api::rt;
use h7_services_host::{CallCtx, Hosted, bad_argument};
use h7_warden::{PathAccess, Paths};
use prost::Message;

/// The most bytes one `scan` page reads, and its default.
pub const MAX_SCAN: u64 = 4 * 1024 * 1024;
/// Entries `read` returns when the caller names no limit.
pub const DEFAULT_LIMIT: u32 = 500;
/// The most entries one `read` returns.
pub const MAX_LIMIT: u32 = 5_000;

/// One agent CLI's stored chats. Blocking (file reads); the service calls
/// it in `spawn_blocking`.
pub trait HistorySource: Send + Sync + 'static {
    /// The backend id these chats belong to (`claude`, `codex`...).
    fn backend(&self) -> &str;
    /// Stored chats; with `cwd`, those that ran there have `here` set.
    fn list(&self, cwd: Option<&Path>) -> Result<Vec<h::HistoryChat>, String>;
    /// A chat's entries, the last `limit`. `None`: no such chat.
    fn read(&self, id: &str, limit: Option<u32>) -> Result<Option<Vec<h::HistoryEntry>>, String>;
    /// What changed since `cursor` (the source's own format), at most
    /// `max_bytes` read.
    fn scan(&self, cursor: Option<&str>, max_bytes: u64) -> Result<h::ScanReply, String>;
    /// Tokens by day and model since `since_ms`.
    fn usage(&self, since_ms: Option<u64>) -> Result<Vec<h::UsageRow>, String>;
}

/// The `history` service over its sources, one per backend.
pub struct History {
    sources: Vec<Arc<dyn HistorySource>>,
}

impl History {
    pub fn new(sources: Vec<Arc<dyn HistorySource>>) -> History {
        History { sources }
    }

    fn source(&self, backend: &str) -> Result<Arc<dyn HistorySource>, HistoryError> {
        self.sources
            .iter()
            .find(|s| s.backend() == backend)
            .cloned()
            .ok_or_else(|| HistoryError::HistoryUnknownBackend {
                backend: backend.to_owned(),
            })
    }

    /// One named source, or every source when none is named.
    fn chosen(&self, backend: Option<&str>) -> Result<Vec<Arc<dyn HistorySource>>, HistoryError> {
        match backend {
            Some(b) => Ok(vec![self.source(b)?]),
            None => Ok(self.sources.clone()),
        }
    }
}

/// Runs one source call off the async threads. A failure or a panic is
/// `h7/history_failed`, prefixed with the backend it came from.
async fn blocking<T: Send + 'static>(
    source: Arc<dyn HistorySource>,
    f: impl FnOnce(&dyn HistorySource) -> Result<T, String> + Send + 'static,
) -> Result<T, HistoryError> {
    let backend = source.backend().to_owned();
    match tokio::task::spawn_blocking(move || f(source.as_ref())).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(why)) => Err(HistoryError::HistoryFailed {
            why: format!("{backend}: {why}"),
        }),
        Err(e) => Err(HistoryError::HistoryFailed {
            why: format!("{backend}: {e}"),
        }),
    }
}

/// `here` first, then newest first, then by `(backend, id)` so the order
/// is stable; a `(backend, id)` seen twice keeps its first place.
fn order_chats(chats: &mut Vec<h::HistoryChat>) {
    chats.sort_by(|a, b| {
        b.here
            .cmp(&a.here)
            .then(b.modified_ms.cmp(&a.modified_ms))
            .then_with(|| (&a.backend, &a.id).cmp(&(&b.backend, &b.id)))
    });
    let mut seen = HashSet::new();
    chats.retain(|c| seen.insert((c.backend.clone(), c.id.clone())));
}

/// Rows with the same `(day, model)` summed (a row names no backend, so
/// two equal keys could not be told apart), sorted by day then model.
fn merge_usage(rows: Vec<h::UsageRow>) -> Vec<h::UsageRow> {
    let mut merged: BTreeMap<(String, String), h::UsageRow> = BTreeMap::new();
    for row in rows {
        match merged.get_mut(&(row.day.clone(), row.model.clone())) {
            Some(m) => {
                m.input_tokens = m.input_tokens.saturating_add(row.input_tokens);
                m.output_tokens = m.output_tokens.saturating_add(row.output_tokens);
                m.cache_creation_tokens = m
                    .cache_creation_tokens
                    .saturating_add(row.cache_creation_tokens);
                m.cache_read_tokens = m.cache_read_tokens.saturating_add(row.cache_read_tokens);
                m.messages = m.messages.saturating_add(row.messages);
            }
            None => {
                merged.insert((row.day.clone(), row.model.clone()), row);
            }
        }
    }
    merged.into_values().collect()
}

impl HistoryService<CallCtx> for History {
    fn list<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: h::ListRequest,
    ) -> rt::BoxFuture<'a, Result<h::ListReply, HistoryError>> {
        Box::pin(async move {
            // Through the Warden first: an I1 caller asks only about its folder.
            let cwd: Option<PathBuf> = req
                .cwd
                .as_deref()
                .map(|c| ctx.resolve_one(c, false))
                .transpose()
                .map_err(HistoryError::Other)?;
            let mut chats = Vec::new();
            for source in self.chosen(req.backend.as_deref())? {
                let cwd = cwd.clone();
                chats.extend(blocking(source, move |s| s.list(cwd.as_deref())).await?);
            }
            order_chats(&mut chats);
            Ok(h::ListReply { chats })
        })
    }

    fn read<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        req: h::ReadRequest,
    ) -> rt::BoxFuture<'a, Result<h::ReadReply, HistoryError>> {
        Box::pin(async move {
            let limit = match req.limit {
                Some(0) => {
                    return Err(HistoryError::Other(bad_argument(
                        "limit is a number, 1 or more",
                    )));
                }
                Some(n) => n.min(MAX_LIMIT),
                None => DEFAULT_LIMIT,
            };
            let source = self.source(&req.backend)?;
            let id = req.id.clone();
            let mut entries = blocking(source, move |s| s.read(&id, Some(limit)))
                .await?
                .ok_or(HistoryError::HistoryNotFound { id: req.id })?;
            // Only the newest `limit`, even from a source that sends more.
            let keep = usize::try_from(limit).unwrap_or(usize::MAX);
            if entries.len() > keep {
                entries.drain(..entries.len() - keep);
            }
            Ok(h::ReadReply { entries })
        })
    }

    fn scan<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        req: h::ScanRequest,
    ) -> rt::BoxFuture<'a, Result<h::ScanReply, HistoryError>> {
        Box::pin(async move {
            let max = match req.max_bytes {
                // A page of 0 bytes never moves the cursor forward.
                Some(0) => {
                    return Err(HistoryError::Other(bad_argument(
                        "max_bytes is a number, 1 or more",
                    )));
                }
                Some(n) => n.min(MAX_SCAN),
                None => MAX_SCAN,
            };
            let source = self.source(&req.backend)?;
            let cursor = req.cursor;
            blocking(source, move |s| s.scan(cursor.as_deref(), max)).await
        })
    }

    fn usage<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        req: h::UsageRequest,
    ) -> rt::BoxFuture<'a, Result<h::UsageReply, HistoryError>> {
        Box::pin(async move {
            let since_ms = req.since_ms;
            let mut rows = Vec::new();
            for source in self.chosen(req.backend.as_deref())? {
                rows.extend(blocking(source, move |s| s.usage(since_ms)).await?);
            }
            Ok(h::UsageReply {
                rows: merge_usage(rows),
            })
        })
    }
}

impl Hosted for History {
    fn key(&self) -> &'static str {
        "history"
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        history::dispatch(self, ctx, method, args)
    }

    fn paths(&self, method: &str, args: &[u8]) -> Paths {
        match (method, h::ListRequest::decode(args)) {
            ("list", Ok(h::ListRequest { cwd: Some(cwd), .. })) => {
                Paths::Listed(vec![PathAccess::read(cwd)])
            }
            ("list", Err(_)) => Paths::Unknown,
            _ => Paths::None,
        }
    }
}
