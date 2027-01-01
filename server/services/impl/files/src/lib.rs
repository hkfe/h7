//! The files service (spec 8: I1's folder jail is enforced here, by
//! resolving every path through the Warden before touching it).
//!
//! Ported from 0.5's `server/h7-server/src/services/fs.rs`: its size cap
//! (now the schema's 8 MiB), binary detection, listing order, not-found
//! cases, regular-files-only reads, kept modes on replace, and its
//! protected names, which callers at I1 never write.

use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use h7_accounts::Shield;
use h7_identity::Level;
use h7_services_api::errors::FilesError;
use h7_services_api::files::{self, FilesService};
use h7_services_api::pb::files as f;
use h7_services_api::rt;
use h7_services_host::{CallCtx, Hosted, internal};
use h7_warden::{PathAccess, Paths};
use prost::Message;
use tokio::io::AsyncReadExt;

/// The most a call reads (read's default and maximum, read_text's limit).
pub const MAX_READ: u64 = 8 * 1024 * 1024;

/// Names a caller at I1 never writes or removes, anywhere below the
/// workspace folder: what they hold runs programs or widens an agent's
/// rules (a repository's config names filters and hooks git runs; the
/// agents' settings add allow rules and MCP servers), so writing them would
/// escape the jail. Each is a run of path parts, compared by
/// [`plain_name`].
pub const PROTECTED: &[&[&str]] = &[
    &[".claude"],      // h7-lint: allow(agent-name) an agent's settings, 0.5 parity
    &[".claude.json"], // h7-lint: allow(agent-name) an agent's settings, 0.5 parity
    &[".codex"],       // h7-lint: allow(agent-name) an agent's settings, 0.5 parity
    &[".gemini"],      // h7-lint: allow(agent-name) an agent's settings, 0.5 parity
    &[".mcp.json"],
    &[".git"],
    &[".gitconfig"],
    &[".config", "git"],
    &[".h7"],
];

/// The service. With a [`Shield`] it also keeps the user's logins: a login
/// file is never read or written through it, and a caller at I1 changes
/// nothing in H7's home or a login folder, wherever its workspace is.
#[derive(Debug, Default, Clone)]
pub struct Files {
    shield: Option<Arc<Shield>>,
}

impl Files {
    pub fn guarded(shield: Arc<Shield>) -> Files {
        Files {
            shield: Some(shield),
        }
    }

    /// `full` is resolved, `path` as the caller wrote it.
    async fn check_login(
        &self,
        ctx: &CallCtx,
        full: &Path,
        path: &str,
        write: bool,
    ) -> Result<(), FilesError> {
        let Some(shield) = self.shield.clone() else {
            return Ok(());
        };
        let base = if write && ctx.runs_as() >= Level::I1 {
            Some(ctx.workspace_root().map_err(FilesError::Other)?)
        } else {
            None
        };
        let full = full.to_owned();
        let look = tokio::task::spawn_blocking(move || {
            let login = shield.is_login(&full);
            (login, base.is_some_and(|base| shield.guards(&full, &base)))
        });
        let (login, guarded) = look
            .await
            .map_err(|e| FilesError::Other(internal(e.to_string())))?;
        if login {
            return Err(FilesError::Other(rt::ServiceError::new(
                h7_errors::codes::ACCOUNT_LOGIN_PROTECTED.as_str(),
                format!("{path:?} holds a login"),
                "nothing to do: the login is only for the provider's own program",
            )));
        }
        if guarded {
            return Err(FilesError::Other(rt::ServiceError::new(
                h7_errors::codes::READ_ONLY.as_str(),
                format!(
                    "{path:?} is in a folder of H7 or of a login, which callers at I1 never write"
                ),
                "write it from an I0 thread, or pick another path",
            )));
        }
        Ok(())
    }
}

/// A failure of a call that declares `files_not_found`.
fn io(path: &str, e: &std::io::Error) -> FilesError {
    match e.kind() {
        ErrorKind::NotFound => FilesError::FilesNotFound {
            path: path.to_owned(),
        },
        _ => io_any(path, e),
    }
}

/// A failure of a call that does not declare `files_not_found`.
fn io_any(path: &str, e: &std::io::Error) -> FilesError {
    let why = if h7_store::atomic::is_disk_full(e) {
        "the disk is full; the old file is kept".to_owned()
    } else {
        e.to_string()
    };
    FilesError::FilesIo {
        path: path.to_owned(),
        why,
    }
}

fn resolve(ctx: &CallCtx, path: &str, write: bool) -> Result<PathBuf, FilesError> {
    ctx.resolve_one(path, write).map_err(FilesError::Other)
}

/// A name as the file system may treat it: no case, no `:stream` (Windows
/// `::$DATA`), no trailing dots or spaces (Windows drops them).
fn plain_name(name: &OsStr) -> String {
    let name = name.to_string_lossy().to_lowercase();
    let name = name.split(':').next().unwrap_or_default();
    name.trim_end_matches(['.', ' ']).to_owned()
}

/// The first [`PROTECTED`] name among `path`'s parts below `base` (both
/// resolved), joined by `/`.
fn protected_below(path: &Path, base: &Path) -> Option<String> {
    let names: Vec<String> = path
        .components()
        .skip(base.components().count())
        .filter_map(|c| match c {
            Component::Normal(n) => Some(plain_name(n)),
            _ => None,
        })
        .collect();
    PROTECTED.iter().find_map(|seq| {
        names
            .windows(seq.len())
            .any(|w| w.iter().zip(seq.iter()).all(|(a, b)| a == b))
            .then(|| seq.join("/"))
    })
}

/// Refuses a write at I1 to a protected name (checked on the resolved
/// path, so a link to `.claude` is caught too).
fn check_protected(ctx: &CallCtx, full: &Path, path: &str) -> Result<(), FilesError> {
    if ctx.runs_as() < Level::I1 {
        return Ok(());
    }
    let root = ctx.workspace_root().map_err(FilesError::Other)?;
    match protected_below(full, &root) {
        None => Ok(()),
        Some(name) => Err(FilesError::Other(rt::ServiceError::new(
            h7_errors::codes::READ_ONLY.as_str(),
            format!("{path:?} is in {name}, which callers at I1 never write"),
            "write it from an I0 thread, or pick another path",
        ))),
    }
}

/// The entry `path` names itself: its folder resolved through the jail,
/// its last part kept, so a link there is not followed. `None` when the
/// path has no last part to keep (`.`, `..`, a root).
fn unfollowed(ctx: &CallCtx, path: &str) -> Result<Option<PathBuf>, FilesError> {
    let p = Path::new(path);
    let (Some(parent), Some(name)) = (p.parent().and_then(Path::to_str), p.file_name()) else {
        return Ok(None);
    };
    Ok(Some(resolve(ctx, parent, true)?.join(name)))
}

fn entry_of(name: String, meta: &std::fs::Metadata) -> f::DirEntry {
    let modified_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    f::DirEntry {
        name,
        dir: meta.is_dir(),
        size: if meta.is_dir() { 0 } else { meta.len() },
        modified_ms,
    }
}

fn name_of(p: &Path) -> String {
    p.file_name().map_or_else(
        || p.to_string_lossy().into_owned(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn not_regular(path: &str) -> FilesError {
    FilesError::FilesIo {
        path: path.to_owned(),
        why: "not a regular file".to_owned(),
    }
}

/// At most `max` bytes of a regular file, and its length. A FIFO or device
/// is refused before it is opened (opening a FIFO waits for a writer).
async fn read_file(full: &Path, path: &str, max: u64) -> Result<(Vec<u8>, u64), FilesError> {
    let meta = tokio::fs::metadata(full).await.map_err(|e| io(path, &e))?;
    if meta.is_dir() {
        return Err(FilesError::FilesIsDir {
            path: path.to_owned(),
        });
    }
    if !meta.is_file() {
        return Err(not_regular(path));
    }
    let file = tokio::fs::File::open(full)
        .await
        .map_err(|e| io(path, &e))?;
    let opened = file.metadata().await.map_err(|e| io(path, &e))?;
    if !opened.is_file() {
        return Err(not_regular(path));
    }
    let mut content = Vec::with_capacity(usize::try_from(opened.len().min(max)).unwrap_or(0));
    file.take(max)
        .read_to_end(&mut content)
        .await
        .map_err(|e| io(path, &e))?;
    Ok((content, opened.len()))
}

impl FilesService<CallCtx> for Files {
    fn read<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: f::ReadRequest,
    ) -> rt::BoxFuture<'a, Result<f::ReadReply, FilesError>> {
        Box::pin(async move {
            let full = resolve(ctx, &req.path, false)?;
            self.check_login(ctx, &full, &req.path, false).await?;
            let max = req.max_bytes.unwrap_or(MAX_READ).min(MAX_READ);
            let (content, size) = read_file(&full, &req.path, max).await?;
            Ok(f::ReadReply {
                truncated: (content.len() as u64) < size,
                content,
                size,
            })
        })
    }

    fn read_text<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: f::ReadTextRequest,
    ) -> rt::BoxFuture<'a, Result<f::ReadTextReply, FilesError>> {
        Box::pin(async move {
            let full = resolve(ctx, &req.path, false)?;
            self.check_login(ctx, &full, &req.path, false).await?;
            // One byte past the cap: a file that grew since its length was
            // read is still caught.
            let (content, _) = read_file(&full, &req.path, MAX_READ + 1).await?;
            if content.len() as u64 > MAX_READ {
                return Err(FilesError::FilesTooLarge {
                    path: req.path,
                    max: MAX_READ,
                });
            }
            let text = String::from_utf8(content).map_err(|_| FilesError::FilesNotText {
                path: req.path.clone(),
            })?;
            Ok(f::ReadTextReply { text })
        })
    }

    fn exists<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: f::ExistsRequest,
    ) -> rt::BoxFuture<'a, Result<f::ExistsReply, FilesError>> {
        Box::pin(async move {
            let full = resolve(ctx, &req.path, false)?;
            Ok(match tokio::fs::metadata(&full).await {
                Ok(meta) => f::ExistsReply {
                    exists: true,
                    dir: meta.is_dir(),
                },
                Err(_) => f::ExistsReply {
                    exists: false,
                    dir: false,
                },
            })
        })
    }

    fn list<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: f::ListRequest,
    ) -> rt::BoxFuture<'a, Result<f::ListReply, FilesError>> {
        Box::pin(async move {
            let full = resolve(ctx, &req.dir, false)?;
            let mut dir = tokio::fs::read_dir(&full)
                .await
                .map_err(|e| io(&req.dir, &e))?;
            let mut entries = Vec::new();
            while let Some(item) = dir.next_entry().await.map_err(|e| io(&req.dir, &e))? {
                let name = item.file_name().to_string_lossy().into_owned();
                // DirEntry::metadata does not follow links; an entry whose
                // metadata fails is still listed.
                entries.push(match item.metadata().await {
                    Ok(meta) => entry_of(name, &meta),
                    Err(_) => f::DirEntry {
                        name,
                        dir: false,
                        size: 0,
                        modified_ms: 0,
                    },
                });
            }
            entries.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(f::ListReply { entries })
        })
    }

    fn stat<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: f::StatRequest,
    ) -> rt::BoxFuture<'a, Result<f::StatReply, FilesError>> {
        Box::pin(async move {
            let full = resolve(ctx, &req.path, false)?;
            let entry = tokio::fs::metadata(&full)
                .await
                .ok()
                .map(|meta| entry_of(name_of(&full), &meta));
            Ok(f::StatReply { entry })
        })
    }

    fn write<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: f::WriteRequest,
    ) -> rt::BoxFuture<'a, Result<f::WriteReply, FilesError>> {
        Box::pin(async move {
            let full = resolve(ctx, &req.path, true)?;
            check_protected(ctx, &full, &req.path)?;
            self.check_login(ctx, &full, &req.path, true).await?;
            if tokio::fs::metadata(&full).await.is_ok_and(|m| m.is_dir()) {
                return Err(FilesError::FilesIsDir { path: req.path });
            }
            if req.create_dirs
                && let Some(parent) = full.parent()
            {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|e| io_any(&req.path, &e))?;
            }
            let size = req.content.len() as u64;
            let path = req.path;
            let content = req.content;
            tokio::task::spawn_blocking(move || {
                h7_store::atomic::write_keeping_mode(&full, &content, || Ok(()))
            })
            .await
            .map_err(|e| FilesError::Other(internal(e.to_string())))?
            .map_err(|e| io_any(&path, &e))?;
            Ok(f::WriteReply { size })
        })
    }

    fn remove<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: f::RemoveRequest,
    ) -> rt::BoxFuture<'a, Result<f::RemoveReply, FilesError>> {
        Box::pin(async move {
            let full = resolve(ctx, &req.path, true)?;
            // The jail follows a link in the last part: remove the link
            // itself, never the file it points at.
            let full = unfollowed(ctx, &req.path)?.unwrap_or(full);
            check_protected(ctx, &full, &req.path)?;
            self.check_login(ctx, &full, &req.path, true).await?;
            match tokio::fs::symlink_metadata(&full).await {
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(f::RemoveReply { removed: false }),
                Err(e) => Err(io_any(&req.path, &e)),
                Ok(meta) if meta.is_dir() => Err(FilesError::FilesIsDir { path: req.path }),
                Ok(_) => match tokio::fs::remove_file(&full).await {
                    Ok(()) => Ok(f::RemoveReply { removed: true }),
                    Err(e) if e.kind() == ErrorKind::NotFound => {
                        Ok(f::RemoveReply { removed: false })
                    }
                    Err(e) => Err(io_any(&req.path, &e)),
                },
            }
        })
    }
}

fn one<M: Message + Default>(args: &[u8], write: bool, path: impl Fn(M) -> String) -> Paths {
    match M::decode(args) {
        Ok(m) => {
            let p = path(m);
            Paths::Listed(vec![if write {
                PathAccess::write(p)
            } else {
                PathAccess::read(p)
            }])
        }
        Err(_) => Paths::Unknown,
    }
}

impl Hosted for Files {
    fn key(&self) -> &'static str {
        "files"
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        files::dispatch(self, ctx, method, args)
    }

    fn paths(&self, method: &str, args: &[u8]) -> Paths {
        match method {
            "read" => one(args, false, |m: f::ReadRequest| m.path),
            "read_text" => one(args, false, |m: f::ReadTextRequest| m.path),
            "exists" => one(args, false, |m: f::ExistsRequest| m.path),
            "list" => one(args, false, |m: f::ListRequest| m.dir),
            "stat" => one(args, false, |m: f::StatRequest| m.path),
            "write" => one(args, true, |m: f::WriteRequest| m.path),
            "remove" => one(args, true, |m: f::RemoveRequest| m.path),
            _ => Paths::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_names_match_plainly() {
        let root = Path::new("/w");
        for p in [
            "/w/.git/config",
            "/w/.GIT/config",
            "/w/.git./x",
            "/w/.git /x",
            "/w/sub/.claude/s.json",
            "/w/.mcp.json::$DATA",
            "/w/.config/git/config",
            "/w/.h7",
        ] {
            assert!(protected_below(Path::new(p), root).is_some(), "{p}");
        }
        for p in ["/w/.gitignore", "/w/git/x", "/w/.config/x", "/w/config/git"] {
            assert_eq!(protected_below(Path::new(p), root), None, "{p}");
        }
    }
}
