//! The history service: chats agent CLIs stored on this computer, read
//! through one source port per backend (the backend side is in
//! `h7-backend-services`; this crate names no agent).
//!
//! Ported from the 0.5 `h7-server` history service: the listing order,
//! the read limit (default, cap, newest kept), the scan page cap, usage
//! merged across backends, and a source's failure named by its backend.
//!
//! Below I0 (`list` and `usage` are open to I1) a caller sees only the
//! chats that ran in its own folder: `list` asks about the workspace when
//! no `cwd` is named and drops every chat the source did not mark `here`.
//!
//! `open` makes a thread of a stored chat through the [`ChatOpener`] port.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use h7_identity::{Level, Limits};
use h7_kernel::Address;
use h7_services_api::errors::HistoryError;
use h7_services_api::history::{self, HistoryService};
use h7_services_api::pb::history as h;
use h7_services_api::rt;
use h7_services_host::{CallCtx, Hosted, bad_argument};
use h7_warden::{PathAccess, Paths};
use prost::Message;
use tokio::sync::Semaphore;

/// The most bytes one `scan` page reads, and its default.
pub const MAX_SCAN: u64 = 4 * 1024 * 1024;
/// Entries `read` returns when the caller names no limit.
pub const DEFAULT_LIMIT: u32 = 500;
/// The most entries one `read` returns.
pub const MAX_LIMIT: u32 = 5_000;
/// The most chats one `list` returns (here first, then newest), so a reply
/// stays well under the wire's frame cap. Paging comes later.
pub const MAX_LIST: usize = 2_000;
/// Calls into one source that may run at once. A caller that gives up (the
/// host's call timeout) does not free its slot until the source call ends,
/// so slow folder walks cannot pile up blocking threads.
pub const SOURCE_CALLS: usize = 4;

/// Why a source call failed: the text goes back to the caller as
/// `h7/history_failed`, prefixed with the backend.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{why}")]
pub struct SourceError {
    pub why: String,
}

impl From<String> for SourceError {
    fn from(why: String) -> SourceError {
        SourceError { why }
    }
}

impl From<&str> for SourceError {
    fn from(why: &str) -> SourceError {
        SourceError {
            why: why.to_owned(),
        }
    }
}

/// One agent CLI's stored chats. Blocking (file reads); the service calls
/// it in `spawn_blocking`, at most [`SOURCE_CALLS`] at a time.
///
/// Replies travel in one wire frame (16 MiB): a source keeps each entry's
/// text short (the 0.5 4 KiB cut) and a `scan` page within `max_bytes`.
pub trait HistorySource: Send + Sync + 'static {
    /// The backend id these chats belong to (`claude`, `codex`...).
    fn backend(&self) -> &str;
    /// Stored chats; with `cwd`, those that ran there have `here` set.
    fn list(&self, cwd: Option<&Path>) -> Result<Vec<h::HistoryChat>, SourceError>;
    /// A chat's entries, the last `limit`. `None`: no such chat.
    fn read(
        &self,
        id: &str,
        limit: Option<u32>,
    ) -> Result<Option<Vec<h::HistoryEntry>>, SourceError>;
    /// What changed since `cursor` (the source's own format), at most
    /// `max_bytes` read.
    fn scan(&self, cursor: Option<&str>, max_bytes: u64) -> Result<h::ScanReply, SourceError>;
    /// Tokens by day and model since `since_ms`.
    fn usage(&self, since_ms: Option<u64>) -> Result<Vec<h::UsageRow>, SourceError>;
}

/// A stored chat to open as a thread (`history.open`).
#[derive(Clone, Debug)]
pub struct OpenChat {
    /// The chat, as its source listed it.
    pub chat: h::HistoryChat,
    /// Its folder, which exists.
    pub cwd: PathBuf,
    /// This node.
    pub node: Address,
    /// The caller's limits: the thread's are never wider.
    pub limits: Limits,
}

/// Makes a thread of a stored chat, or finds the one it made before. The
/// server has the thread store; this crate does not.
pub trait ChatOpener: Send + Sync + 'static {
    fn open(&self, chat: OpenChat) -> rt::BoxFuture<'_, Result<Address, SourceError>>;
}

/// The `history` service over its sources, one per backend.
pub struct History {
    sources: Vec<Source>,
    opener: Option<Arc<dyn ChatOpener>>,
}

/// A source and the slots its calls take.
#[derive(Clone)]
struct Source {
    port: Arc<dyn HistorySource>,
    slots: Arc<Semaphore>,
}

impl History {
    pub fn new(sources: Vec<Arc<dyn HistorySource>>) -> History {
        History {
            sources: sources
                .into_iter()
                .map(|port| Source {
                    port,
                    slots: Arc::new(Semaphore::new(SOURCE_CALLS)),
                })
                .collect(),
            opener: None,
        }
    }

    /// With what `open` makes threads with; without it `open` fails.
    #[must_use]
    pub fn with_opener(mut self, opener: Arc<dyn ChatOpener>) -> History {
        self.opener = Some(opener);
        self
    }

    fn source(&self, backend: &str) -> Result<Source, HistoryError> {
        self.sources
            .iter()
            .find(|s| s.port.backend() == backend)
            .cloned()
            .ok_or_else(|| HistoryError::HistoryUnknownBackend {
                backend: backend.to_owned(),
            })
    }

    /// One named source, or every source when none is named.
    fn chosen(&self, backend: Option<&str>) -> Result<Vec<Source>, HistoryError> {
        match backend {
            Some(b) => Ok(vec![self.source(b)?]),
            None => Ok(self.sources.clone()),
        }
    }
}

/// Runs one source call off the async threads, holding one of the source's
/// slots until the call ends (even when the caller stops waiting). A
/// failure or a panic is `h7/history_failed`, prefixed with the backend it
/// came from; a panic's text stays in the server log.
async fn blocking<T: Send + 'static>(
    source: Source,
    f: impl FnOnce(&dyn HistorySource) -> Result<T, SourceError> + Send + 'static,
) -> Result<T, HistoryError> {
    let backend = source.port.backend().to_owned();
    let failed = |why: &str| HistoryError::HistoryFailed {
        why: format!("{backend}: {why}"),
    };
    let slot = Arc::clone(&source.slots)
        .acquire_owned()
        .await
        .map_err(|_| failed("the history source is closed"))?;
    let port = source.port;
    let job = tokio::task::spawn_blocking(move || {
        let out = f(port.as_ref());
        drop(slot);
        out
    });
    match job.await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(failed(&e.why)),
        Err(e) if e.is_panic() => {
            tracing::error!(backend = %backend, error = %e, "history source panicked");
            Err(failed("the history source panicked"))
        }
        Err(_) => Err(failed("the history source call was cancelled")),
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
            // Through the Warden first. Below I0 the caller asks only about
            // its own folder (the workspace when it names none) and sees
            // only the chats that ran there: titles and folders of other
            // chats stay outside its jail.
            let jailed = ctx.runs_as() != Level::I0;
            let asked = match req.cwd.as_deref() {
                Some(c) => Some(c),
                None if jailed => Some("."),
                None => None,
            };
            let cwd: Option<PathBuf> = asked
                .map(|c| ctx.resolve_one(c, false))
                .transpose()
                .map_err(HistoryError::Other)?;
            let mut chats = Vec::new();
            for source in self.chosen(req.backend.as_deref())? {
                let cwd = cwd.clone();
                chats.extend(blocking(source, move |s| s.list(cwd.as_deref())).await?);
            }
            if jailed {
                chats.retain(|c| c.here);
            }
            order_chats(&mut chats);
            chats.truncate(MAX_LIST);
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

    fn open<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: h::OpenRequest,
    ) -> rt::BoxFuture<'a, Result<h::OpenReply, HistoryError>> {
        Box::pin(async move {
            let source = self.source(&req.backend)?;
            let failed = |why: String| HistoryError::HistoryFailed {
                why: format!("{}: {why}", req.backend),
            };
            let Some(opener) = &self.opener else {
                return Err(failed("this server opens no stored chats".into()));
            };
            // Only a chat the source lists: the id never names a file.
            let chat = blocking(source, |s| s.list(None))
                .await?
                .into_iter()
                .find(|c| c.id == req.id)
                .ok_or_else(|| HistoryError::HistoryNotFound { id: req.id.clone() })?;
            let named = chat.cwd.clone().unwrap_or_default();
            let gone = || HistoryError::HistoryNoFolder {
                id: req.id.clone(),
                cwd: named.clone(),
            };
            if named.is_empty() || !Path::new(&named).is_dir() {
                return Err(gone());
            }
            let cwd = ctx
                .resolve_one(&named, false)
                .map_err(HistoryError::Other)?;
            let thread = opener
                .open(OpenChat {
                    chat,
                    cwd,
                    node: ctx.node(),
                    limits: ctx.limits().clone(),
                })
                .await
                .map_err(|e| failed(e.why))?;
            Ok(h::OpenReply {
                thread: thread.to_string(),
            })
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
