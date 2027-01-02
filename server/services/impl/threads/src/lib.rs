//! The threads service: creates threads through the thread actor's `init`,
//! lists them from the store index, and pages transcripts from their logs.

use std::sync::Arc;

use futures_util::{StreamExt, stream};
use h7_identity::{ACCOUNTS_USE, Limits};
use h7_kernel::{Address, Hash, MsgId, genesis_hash};
use h7_services_api::errors::ThreadsError;
use h7_services_api::json::{Json, JsonError};
use h7_services_api::pb::{thread as t, threads as th};
use h7_services_api::threads::{self, ThreadsService};
use h7_services_api::{registry, rt};
use h7_services_host::{CallCtx, Hosted, bad_argument, denied};
use h7_store::catchup::{CatchUp, StoredEntry};
use h7_store::store::Store;
use h7_warden::{PathAccess, Paths};
use prost::Message;

pub const PAGE: u32 = 200;

pub struct Threads {
    store: Arc<Store>,
    json: Arc<Json>,
    summaries: Option<Arc<dyn Summaries>>,
    folders: Option<Arc<dyn Folders>>,
}

/// The node's workspaces, as a thread the person starts names its folder
/// one: plugins read (and, with consent, write) only in workspaces, and
/// no client has a workspace view, so the folder a person works in
/// becomes one when they start a thread there.
pub trait Folders: Send + Sync + 'static {
    /// Names `folder` (absolute, an existing directory) a workspace when
    /// no workspace holds it yet. Best effort: a failure is logged by the
    /// implementation and never fails the thread. Blocking (file I/O).
    fn adopt(&self, folder: &std::path::Path);
}

/// What a thread's node in the state tree says of it, for `threads.list`
/// and `threads.get` (contract spec 8.3). A field is `None` when the node
/// has no value for it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub title: Option<String>,
    /// A `tree.ThreadState` value.
    pub state: Option<i32>,
    pub cwd: Option<String>,
    pub pinned: Option<bool>,
}

/// Reads a thread's summary. The server gives the state tree's; with none,
/// the summary fields stay unset and a client reads the logs as before.
pub trait Summaries: Send + Sync + 'static {
    /// `None` when the tree has no node for `thread` yet.
    fn summary(&self, thread: &str) -> Option<Summary>;
}

impl Threads {
    pub fn new(store: Arc<Store>) -> Result<Threads, JsonError> {
        Ok(Threads {
            store,
            json: Arc::new(Json::services()?),
            summaries: None,
            folders: None,
        })
    }

    /// Names the folder of each thread the person starts a workspace
    /// through `folders` (see [`Folders`]).
    #[must_use]
    pub fn with_folders(mut self, folders: Arc<dyn Folders>) -> Threads {
        self.folders = Some(folders);
        self
    }

    /// Fills each thread's summary fields from `summaries`.
    #[must_use]
    pub fn with_summaries(mut self, summaries: Arc<dyn Summaries>) -> Threads {
        self.summaries = Some(summaries);
        self
    }

    fn info(&self, row: h7_store::index::ThreadRow) -> th::ThreadInfo {
        let s = (self.summaries.as_ref())
            .and_then(|s| s.summary(&row.address))
            .unwrap_or_default();
        th::ThreadInfo {
            address: row.address,
            head_seq: row.head_seq,
            updated_ms: row.updated_ms,
            title: s.title,
            state: s.state,
            cwd: s.cwd,
            pinned: s.pinned,
        }
    }
}

/// The caller's limits as a thread it starts gets them: without the right
/// to choose accounts, or an agent could move the user's work to another.
fn lent(limits: &Limits) -> Limits {
    let mut lent = limits.clone();
    lent.tools = lent.tools.without(ACCOUNTS_USE);
    lent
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
            // This call does not ask for `accounts:use`.
            if req.backend.contains('.') {
                return Err(other(bad_argument(
                    "a new thread names a backend, not an account".to_owned(),
                )));
            }
            let cwd = ctx.resolve_one(&req.cwd, false).map_err(other)?;
            if !cwd.is_dir() {
                return Err(ThreadsError::ThreadsBadCwd { cwd: req.cwd });
            }
            // The person's window (a grant with no workspace) starts it: its
            // folder becomes a workspace. A plugin's call carries the
            // workspace its folder is in already.
            let person = ctx.limits().workspace.is_none();
            if let Some(folders) = self.folders.clone().filter(|_| person) {
                let folder = cwd.clone();
                // A failure is the implementation's to log; a join error
                // means it panicked, which must not fail the thread either.
                let _ = tokio::task::spawn_blocking(move || folders.adopt(&folder)).await;
            }
            let thread = ctx
                .node()
                .child("thread", &MsgId::generate().to_string())
                .map_err(|e| other(h7_services_host::internal(e.to_string())))?;
            let init = t::InitRequest {
                title: req.title,
                backend: req.backend,
                model: req.model,
                cwd: cwd.to_string_lossy().into_owned(),
                workspace: ctx
                    .limits()
                    .workspace
                    .as_ref()
                    .map(|w| w.handle.to_string()),
                parent: None,
                forked_from: None,
                from_seq: None,
                creator: ctx.caller().to_string(),
                creator_limits: serde_json::to_string(&lent(ctx.limits()))
                    .map_err(|e| other(h7_services_host::internal(e.to_string())))?,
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
                threads: rows.into_iter().map(|r| self.info(r)).collect(),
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
                info: row.map(|r| self.info(r)),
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

    fn paths(&self, method: &str, args: &[u8]) -> Paths {
        match (method, th::CreateRequest::decode(args)) {
            ("create", Ok(r)) => Paths::Listed(vec![PathAccess::read(r.cwd)]),
            ("create", Err(_)) => Paths::Unknown,
            _ => Paths::None,
        }
    }
}
