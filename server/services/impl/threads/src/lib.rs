//! The threads service: creates threads through the thread actor's `init`,
//! lists them from the store index, and pages transcripts from their logs.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures_util::{StreamExt, stream};
use h7_identity::{Limits, WorkspaceScope};
use h7_kernel::{Address, Hash, MsgId, genesis_hash};
use h7_services_api::errors::ThreadsError;
use h7_services_api::json::{Json, JsonError};
use h7_services_api::pb::{thread as t, threads as th};
use h7_services_api::threads::{self, ThreadsService};
use h7_services_api::{registry, rt};
use h7_services_host::{CallCtx, Hosted, bad_argument, denied, internal};
use h7_store::catchup::{CatchUp, StoredEntry};
use h7_store::store::Store;
use h7_svc_workspace::{WorkspaceBook, local};
use prost::Message;

pub const PAGE: u32 = 200;

pub struct Threads {
    store: Arc<Store>,
    json: Arc<Json>,
    book: Option<Arc<WorkspaceBook>>,
}

impl Threads {
    pub fn new(store: Arc<Store>) -> Result<Threads, JsonError> {
        Ok(Threads {
            store,
            json: Arc::new(Json::services()?),
            book: None,
        })
    }

    /// The node's workspace book: where the folder a client picks gets its
    /// workspace handle. Without it only a caller's own workspace is used.
    pub fn with_book(mut self, book: Arc<WorkspaceBook>) -> Threads {
        self.book = Some(book);
        self
    }

    /// The new thread's folder and the limits lent to it. A caller with a
    /// workspace is held to it by the Warden. A client is a person's tool:
    /// without a workspace it names any folder on a local disk, and the
    /// thread gets that folder as its workspace, so it reaches no further.
    async fn folder(&self, ctx: &CallCtx, cwd: &str) -> Result<(PathBuf, Limits), ThreadsError> {
        let bad = || ThreadsError::ThreadsBadCwd {
            cwd: cwd.to_owned(),
        };
        let mut limits = ctx.limits().clone();
        let client = matches!(ctx.caller().pairs().next(), Some(("client", _)));
        let book = match &self.book {
            Some(book) if client && limits.workspace.is_none() => Arc::clone(book),
            _ => {
                let folder = ctx.resolve_one(cwd, false).map_err(other)?;
                return if folder.is_dir() {
                    Ok((folder, limits))
                } else {
                    Err(bad())
                };
            }
        };
        let wanted = Path::new(cwd);
        // A relative path would name a folder under the server's cwd; a
        // network share is never opened on a client's say-so.
        if !wanted.is_absolute() || !local(wanted) {
            return Err(bad());
        }
        let folder = tokio::fs::canonicalize(wanted).await.map_err(|_| bad())?;
        // A link can lead to a share.
        if !local(&folder) || !tokio::fs::metadata(&folder).await.is_ok_and(|m| m.is_dir()) {
            return Err(bad());
        }
        let root = folder.clone();
        let handle = tokio::task::spawn_blocking(move || book.add_named_after(&root))
            .await
            .map_err(|e| other(internal(format!("the workspace book: {e}"))))?
            .map_err(|e| other(internal(e.to_string())))?;
        limits.workspace = Some(WorkspaceScope {
            handle,
            subdir: Vec::new(),
            read_only: false,
        });
        Ok((folder, limits))
    }
}

fn other(e: rt::ServiceError) -> ThreadsError {
    ThreadsError::Other(e)
}

fn own(ctx: &CallCtx, thread: &str) -> Result<Address, ThreadsError> {
    let addr: Address = thread
        .parse()
        .map_err(|_| other(bad_argument(format!("{thread} is not an address"))))?;
    if !addr.is_within(&ctx.node()) {
        return Err(other(denied(format!("{addr} is not on this node"))));
    }
    Ok(addr)
}

fn info(row: h7_store::index::ThreadRow) -> th::ThreadInfo {
    th::ThreadInfo {
        address: row.address,
        head_seq: row.head_seq,
        updated_ms: row.updated_ms,
    }
}

fn store_err(e: &h7_store::error::StoreError) -> ThreadsError {
    other(h7_services_host::store_error(e))
}

fn replicated(kind: &str) -> bool {
    registry::event_by_log_kind(kind)
        .is_none_or(|e| !matches!(e.visibility, rt::Visibility::ServerOnly))
}

impl ThreadsService<CallCtx> for Threads {
    fn create<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: th::CreateRequest,
    ) -> rt::BoxFuture<'a, Result<th::CreateReply, ThreadsError>> {
        Box::pin(async move {
            let (cwd, limits) = self.folder(ctx, &req.cwd).await?;
            let thread = ctx
                .node()
                .child("thread", &MsgId::generate().to_string())
                .map_err(|e| other(internal(e.to_string())))?;
            let init = t::InitRequest {
                title: req.title,
                backend: req.backend,
                model: req.model,
                cwd: cwd.to_string_lossy().into_owned(),
                workspace: limits.workspace.as_ref().map(|w| w.handle.to_string()),
                parent: None,
                forked_from: None,
                from_seq: None,
                creator: ctx.caller().to_string(),
                creator_limits: serde_json::to_string(&limits)
                    .map_err(|e| other(internal(e.to_string())))?,
            };
            ctx.call(thread.clone(), "init", init.encode_to_vec())
                .await
                .map_err(other)?;
            Ok(th::CreateReply {
                thread: thread.to_string(),
            })
        })
    }

    fn list<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: th::ListRequest,
    ) -> rt::BoxFuture<'a, Result<th::ListReply, ThreadsError>> {
        Box::pin(async move {
            let prefix = match req.prefix.as_deref() {
                Some(p) => format!("{}/", own(ctx, p)?),
                None => format!("{}/thread/", ctx.node()),
            };
            let limit = match req.limit {
                0 => PAGE,
                n => n.min(1000),
            } as usize;
            let rows = self
                .store
                .index()
                .threads_under(&prefix, limit)
                .map_err(|e| store_err(&e))?;
            Ok(th::ListReply {
                threads: rows.into_iter().map(info).collect(),
            })
        })
    }

    fn get<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: th::GetRequest,
    ) -> rt::BoxFuture<'a, Result<th::GetReply, ThreadsError>> {
        Box::pin(async move {
            let addr = own(ctx, &req.thread)?;
            let row = self
                .store
                .index()
                .thread(&addr.to_string())
                .map_err(|e| store_err(&e))?;
            Ok(th::GetReply {
                info: row.map(info),
            })
        })
    }

    fn transcript<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: th::TranscriptRequest,
    ) -> rt::BoxStream<'a, Result<th::TranscriptReply, ThreadsError>> {
        let start = own(ctx, &req.thread).and_then(|addr| {
            let hash = match (req.after_seq, req.after_hash.as_deref()) {
                (0, _) => genesis_hash(&addr),
                (seq, Some(h)) => {
                    Hash::from_slice(h).map_err(|_| ThreadsError::ThreadsBadPosition { seq })?
                }
                (seq, None) => return Err(ThreadsError::ThreadsBadPosition { seq }),
            };
            Ok((addr, req.after_seq, hash))
        });
        let limit = match req.limit {
            0 => PAGE,
            n => n.min(PAGE),
        } as usize;
        let (store, json) = (Arc::clone(&self.store), Arc::clone(&self.json));
        let page = async move {
            let (addr, seq, hash) = match start {
                Ok(s) => s,
                Err(e) => return vec![Err(e)],
            };
            let caught = match store.logs().catch_up(&addr, seq, hash, limit).await {
                Ok(c) => c,
                Err(e) => return vec![Err(store_err(&e))],
            };
            let entries = match caught {
                CatchUp::Entries { entries, .. } => entries,
                CatchUp::Fork { .. } | CatchUp::Ahead { .. } => {
                    return vec![Err(ThreadsError::ThreadsBadPosition { seq })];
                }
            };
            entries
                .into_iter()
                .filter(|e| replicated(&e.entry.kind))
                .map(|e| Ok(transcript_entry(&json, e)))
                .collect::<Vec<_>>()
        };
        Box::pin(stream::once(page).flat_map(stream::iter))
    }
}

/// One log entry as a client sees it; `json` is empty for a kind the
/// registry does not know.
fn transcript_entry(json: &Json, e: StoredEntry) -> th::TranscriptReply {
    let text = registry::event_by_log_kind(&e.entry.kind)
        .and_then(|ev| json.message(ev.message, &e.entry.payload).ok())
        .unwrap_or_default();
    th::TranscriptReply {
        entry: Some(th::TranscriptEntry {
            seq: e.entry.seq,
            hash: e.hash.as_bytes().to_vec(),
            kind: e.entry.kind,
            time_ms: e.entry.time_ms,
            actor: e.entry.actor.to_string(),
            payload: e.entry.payload.to_vec(),
            json: text,
            cause: e.entry.cause.map(|c| c.to_string()),
            taint: e.entry.taint,
        }),
    }
}

impl Hosted for Threads {
    fn key(&self) -> &'static str {
        "threads"
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        threads::dispatch(self, ctx, method, args)
    }
}
