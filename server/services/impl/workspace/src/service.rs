//! The generated `WorkspaceService` and its host wiring: describe a
//! folder, find a name above it, compare two paths, list and open
//! workspaces. Paths go through the Warden (I1's folder jail); nothing
//! here starts a process.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use h7_identity::Level;
use h7_services_api::errors::WorkspaceError;
use h7_services_api::pb::workspace as w;
use h7_services_api::rt;
use h7_services_api::workspace::{self, WorkspaceService};
use h7_services_host::{CallCtx, Hosted, bad_argument, internal};
use h7_warden::{PathAccess, Paths};
use prost::Message;

use crate::book::{AddError, WorkspaceBook};
use crate::folders::{derive_name, inside, local, plain_name, repo_facts, search_up, settle};

/// The `workspace` service over the node's book.
pub struct Workspace {
    book: Arc<WorkspaceBook>,
}

impl Workspace {
    pub fn new(book: Arc<WorkspaceBook>) -> Workspace {
        Workspace { book }
    }
}

fn other(e: rt::ServiceError) -> WorkspaceError {
    WorkspaceError::Other(e)
}

fn text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// The jail root at I1 and stricter; `None` at I0.
fn jail(ctx: &CallCtx) -> Result<Option<PathBuf>, WorkspaceError> {
    if ctx.runs_as() >= Level::I1 {
        ctx.workspace_root().map(Some).map_err(other)
    } else {
        Ok(None)
    }
}

/// A path the Warden resolved: at I1 already settled by the jail; at I0
/// settled here, so `..` never climbs past a folder that is not above it.
fn resolved(ctx: &CallCtx, path: &str, jail: Option<&Path>) -> Result<PathBuf, WorkspaceError> {
    let full = ctx.resolve_one(path, false).map_err(other)?;
    Ok(if jail.is_some() { full } else { settle(&full) })
}

fn add_error(e: AddError) -> WorkspaceError {
    match e {
        AddError::NameTaken(name) => WorkspaceError::WorkspaceNameTaken { name },
        e @ AddError::BadName(_) => other(bad_argument(e.to_string())),
        e @ AddError::Io(_) => other(internal(e.to_string())),
    }
}

impl WorkspaceService<CallCtx> for Workspace {
    fn describe<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: w::DescribeRequest,
    ) -> rt::BoxFuture<'a, Result<w::DescribeReply, WorkspaceError>> {
        Box::pin(async move {
            let jail = jail(ctx)?;
            let full = resolved(ctx, &req.path, jail.as_deref())?;
            if !local(&full) || !full.is_dir() {
                return Ok(w::DescribeReply { folder: None });
            }
            let facts = repo_facts(&full, jail.as_deref());
            let folder = w::Folder {
                path: text(&full),
                name: full
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                repo_root: facts.root.as_deref().map(text),
                branch: facts.branch,
                workspace: self.book.handle_for(&full).map(|h| h.to_string()),
            };
            Ok(w::DescribeReply {
                folder: Some(folder),
            })
        })
    }

    fn find_up<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: w::FindUpRequest,
    ) -> rt::BoxFuture<'a, Result<w::FindUpReply, WorkspaceError>> {
        Box::pin(async move {
            if !plain_name(&req.name) {
                return Ok(w::FindUpReply { path: None });
            }
            let jail = jail(ctx)?;
            let full = resolved(ctx, &req.dir, jail.as_deref())?;
            let found = search_up(&full, &req.name, jail.as_deref());
            Ok(w::FindUpReply {
                path: found.as_deref().map(text),
            })
        })
    }

    fn inside<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        req: w::InsideRequest,
    ) -> rt::BoxFuture<'a, Result<w::InsideReply, WorkspaceError>> {
        Box::pin(async move {
            for raw in [&req.a, &req.b] {
                if !Path::new(raw).is_absolute() {
                    return Err(other(bad_argument(format!(
                        "workspace.inside takes full paths, not {raw:?}"
                    ))));
                }
            }
            Ok(w::InsideReply {
                inside: inside(Path::new(&req.a), Path::new(&req.b)),
            })
        })
    }

    fn list<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        _req: w::ListRequest,
    ) -> rt::BoxFuture<'a, Result<w::ListReply, WorkspaceError>> {
        Box::pin(async move {
            let workspaces = self
                .book
                .entries()
                .into_iter()
                .map(|(h, root)| w::WorkspaceInfo {
                    handle: h.to_string(),
                    name: h.name().to_owned(),
                    root: text(&root),
                })
                .collect();
            Ok(w::ListReply { workspaces })
        })
    }

    fn open<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        req: w::OpenRequest,
    ) -> rt::BoxFuture<'a, Result<w::OpenReply, WorkspaceError>> {
        Box::pin(async move {
            let wanted = Path::new(&req.path);
            // A relative path would name a folder under the server's cwd;
            // a share is never opened on the caller's say-so.
            if !wanted.is_absolute() || !local(wanted) {
                return Err(other(bad_argument(format!(
                    "workspace.open takes the full path of a folder on a local disk, not {:?}",
                    req.path
                ))));
            }
            let not_folder = || WorkspaceError::WorkspaceNotAFolder {
                path: req.path.clone(),
            };
            let root = tokio::fs::canonicalize(wanted)
                .await
                .map_err(|_| not_folder())?;
            if !tokio::fs::metadata(&root).await.is_ok_and(|m| m.is_dir()) {
                return Err(not_folder());
            }
            let name = req.name.clone().unwrap_or_else(|| derive_name(&root));
            let book = Arc::clone(&self.book);
            let added = root.clone();
            let (handle, _) = tokio::task::spawn_blocking(move || book.add(&name, added))
                .await
                .map_err(|e| other(internal(format!("the workspace book: {e}"))))?
                .map_err(add_error)?;
            let root = self.book.root(&handle).unwrap_or(root);
            Ok(w::OpenReply {
                workspace: Some(w::WorkspaceInfo {
                    handle: handle.to_string(),
                    name: handle.name().to_owned(),
                    root: text(&root),
                }),
            })
        })
    }
}

impl Hosted for Workspace {
    fn key(&self) -> &'static str {
        "workspace"
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        workspace::dispatch(self, ctx, method, args)
    }

    fn paths(&self, method: &str, args: &[u8]) -> Paths {
        let path = match method {
            "describe" => w::DescribeRequest::decode(args).map(|r| r.path),
            "find_up" => w::FindUpRequest::decode(args).map(|r| r.dir),
            _ => return Paths::None,
        };
        path.map_or(Paths::Unknown, |p| Paths::Listed(vec![PathAccess::read(p)]))
    }
}
