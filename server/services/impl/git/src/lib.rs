//! The git service. Runs the git program in folders the Warden resolved
//! (spec 8: at I1 the folder jail), never in a console window, with no
//! prompt, hook or fsmonitor. Services hold no state (Plan 7 decision 7):
//! each `watch` polls on its own.
//!
//! Needs git 2.38 or newer (`safe.bareRepository`); older git is refused
//! as `git_missing`.

mod parse;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use futures_util::stream;
use h7_services_api::errors::GitError;
use h7_services_api::git::{self, GitService};
use h7_services_api::pb::git as g;
use h7_services_api::rt;
use h7_services_host::{CallCtx, Hosted, bad_argument};
use h7_warden::{PathAccess, Paths};
use prost::Message;
use tokio::io::{AsyncRead, AsyncReadExt};

pub use parse::{parse_status, parse_worktrees};

const TIMEOUT: Duration = Duration::from_secs(60);
const WATCH_DEFAULT_MS: u32 = 2000;
const WATCH_MIN_MS: u32 = 250;
/// The most stdout a call keeps: a `status` of a tree with a huge
/// untracked set, polled by `watch`, must not hold unbounded memory.
const STDOUT_MAX: u64 = 16 << 20;
const STDERR_MAX: u64 = 64 << 10;
/// The first git with `safe.bareRepository`, which `run` relies on.
const MIN_GIT: (u32, u32) = (2, 38);

/// Variables that would point every call at one repository, object store
/// or config (a server started from a git hook, or with them exported).
/// `GIT_CEILING_DIRECTORIES` stays: it only narrows discovery.
const REPO_ENV: [&str; 11] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
];

/// Whether the installed git is new enough, once known: `None` if it is,
/// else the hint for `git_missing`. A git that cannot start is not
/// remembered: it may be installed later.
static GIT_TOO_OLD: OnceLock<Option<String>> = OnceLock::new();

/// A hooks folder with no hooks in it.
#[cfg(windows)]
const NO_HOOKS: &str = "NUL";
#[cfg(not(windows))]
const NO_HOOKS: &str = "/dev/null";

#[derive(Debug, Default, Clone, Copy)]
pub struct Git;

struct Output {
    ok: bool,
    stdout: String,
    stderr: String,
}

/// Credentials in URLs (`https://user:token@host`) out of `text`: the
/// part of each URL's authority before its last `@` becomes `***`, so the
/// text still says where. scp-style `git@host:path` carries no secret and
/// is left alone.
pub fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("://") {
        let start = i + 3;
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        let end = after
            .find(|c: char| c == '/' || c == '\'' || c == '"' || c.is_whitespace())
            .unwrap_or(after.len());
        let authority = &after[..end];
        match authority.rfind('@') {
            Some(at) => {
                out.push_str("***");
                out.push_str(&authority[at..]);
            }
            None => out.push_str(authority),
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// `path` without Windows' verbatim prefix (`\\?\C:\x` is `C:\x`,
/// `\\?\UNC\h\s` is `\\h\s`): the jail hands back canonical paths, which
/// are verbatim on Windows, and git's handling of them is not relied on.
#[cfg(windows)]
fn plain(path: &Path) -> PathBuf {
    match path.to_str() {
        Some(s) => match s.strip_prefix(r"\\?\UNC\") {
            Some(rest) => PathBuf::from(format!(r"\\{rest}")),
            None => PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(s)),
        },
        None => path.to_path_buf(),
    }
}

#[cfg(not(windows))]
fn plain(path: &Path) -> PathBuf {
    path.to_path_buf()
}

/// Whether `path` has a `.git` part: a worktree checked out there could
/// put files in `.git/hooks`. Case is ignored where the file system
/// ignores it, and on Windows the trailing dots and spaces it drops.
fn in_git_folder(path: &Path) -> bool {
    path.components().any(|part| {
        let name = part.as_os_str().to_string_lossy();
        if cfg!(windows) {
            name.trim_end_matches(['.', ' '])
                .eq_ignore_ascii_case(".git")
        } else if cfg!(target_os = "macos") {
            name.eq_ignore_ascii_case(".git")
        } else {
            name == ".git"
        }
    })
}

fn command_text(args: &[&str]) -> String {
    redact(&format!("git {}", args.join(" ")))
}

fn failed(args: &[&str], stderr: &str) -> GitError {
    GitError::GitFailed {
        command: command_text(args),
        stderr: redact(stderr),
    }
}

/// A folder in no repository, or one git refuses to use as a bare
/// repository found by discovery (`safe.bareRepository=explicit`): both
/// are "not a repository" to callers.
fn not_a_repo(stderr: &str) -> bool {
    stderr.contains("not a git repository") || stderr.contains("cannot use bare repository")
}

/// `(major, minor)` from `git version` output (`git version 2.45.1.windows.1`).
fn parse_version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.trim().strip_prefix("git version ")?.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

/// `git_missing` unless the installed git has `safe.bareRepository`.
async fn new_enough() -> Result<(), GitError> {
    let too_old = match GIT_TOO_OLD.get() {
        Some(too_old) => too_old.clone(),
        None => {
            let out = spawn(None, &["version"]).await?;
            let too_old = match parse_version(&out.stdout) {
                Some(found) if out.ok && found >= MIN_GIT => None,
                _ => Some(format!(
                    "git {}.{} or newer is needed (found {:?})",
                    MIN_GIT.0,
                    MIN_GIT.1,
                    out.stdout.trim()
                )),
            };
            let _ = GIT_TOO_OLD.set(too_old.clone());
            too_old
        }
    };
    match too_old {
        None => Ok(()),
        Some(hint) => Err(GitError::GitMissing { hint }),
    }
}

/// Why a pipe of git's could not be read whole.
#[derive(Debug)]
enum ReadFailure {
    Io(std::io::Error),
    /// More than this many bytes.
    TooLong(u64),
}

impl std::fmt::Display for ReadFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::TooLong(max) => write!(f, "output over {max} bytes"),
        }
    }
}

/// Up to `max` bytes of `pipe`; more is an error, and the caller drops
/// (so kills) the child rather than wait for it.
async fn read_capped<R: AsyncRead + Unpin>(
    pipe: Option<R>,
    max: u64,
) -> Result<Vec<u8>, ReadFailure> {
    let mut buf = Vec::new();
    if let Some(pipe) = pipe {
        pipe.take(max + 1)
            .read_to_end(&mut buf)
            .await
            .map_err(ReadFailure::Io)?;
    }
    if buf.len() as u64 > max {
        Err(ReadFailure::TooLong(max))
    } else {
        Ok(buf)
    }
}

/// Runs git in `dir`. No hook, fsmonitor or `ext::` transport runs,
/// whatever the repository's own config says; nothing prompts (no
/// terminal, no credential manager window); optional locks are off, so a
/// `watch` never takes `index.lock` from under an agent's own git; and
/// messages are in English, which the not-a-repository and not-found
/// checks read. Calls that run filter drivers or credential helpers
/// (`add_worktree`, `fetch`) are I0 in the schema, and I1 only for a
/// plugin the person consented for at install (`consent:git`); the host
/// enforces it.
///
/// At I1 the caller can write any file outside a `.git` folder
/// (`files.write` refuses `.git` parts), so it cannot author a normal
/// repository's config. It could still lay out a bare repository
/// (`HEAD`, `objects/`, `refs/`, `config`) under any other name, whose
/// config sets filter drivers or `core.worktree`; git would find it by
/// discovery and run them. `safe.bareRepository=explicit` (command-line
/// config, which the repository cannot undo) makes git refuse a bare
/// repository it was not pointed at; worktrees and submodules, found
/// through a `.git` file, still work.
///
/// For a plugin, discovery stops at its workspace
/// (`GIT_CEILING_DIRECTORIES`, see [`Dir`]).
async fn run(dir: &Dir, args: &[&str]) -> Result<Output, GitError> {
    new_enough().await?;
    spawn(Some(dir), args).await
}

/// A folder the jail resolved, and for a plugin the folder above its
/// workspace grant: git then looks for a repository from the folder up
/// to the grant's root and never above it, so a plugin granted a
/// subfolder of a repository cannot read or change that repository.
/// The user's own threads and clients have no ceiling: a thread opened
/// on a subfolder of a repository still sees that repository, as the
/// agent CLIs do.
#[derive(Debug, Clone)]
struct Dir {
    path: PathBuf,
    ceiling: Option<PathBuf>,
}

impl std::ops::Deref for Dir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.path
    }
}

async fn spawn(dir: Option<&Dir>, args: &[&str]) -> Result<Output, GitError> {
    let mut cmd = tokio::process::Command::new("git");
    if let Some(dir) = dir {
        cmd.arg("-C").arg(plain(&dir.path));
    }
    cmd.args([
        "-c",
        &format!("core.hooksPath={NO_HOOKS}"),
        "-c",
        "core.fsmonitor=false",
        "-c",
        "protocol.ext.allow=never",
        "-c",
        "safe.bareRepository=explicit",
    ])
    .args(args)
    .env("GIT_TERMINAL_PROMPT", "0")
    .env("GCM_INTERACTIVE", "never")
    .env("GIT_OPTIONAL_LOCKS", "0")
    .env("LC_ALL", "C")
    .env_remove("LANGUAGE")
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    for var in REPO_ENV {
        cmd.env_remove(var);
    }
    match dir.and_then(|d| d.ceiling.as_deref()) {
        // Forward slashes: git compares the ceiling with the paths it
        // walks, which it writes that way on Windows too.
        Some(ceiling) => cmd.env(
            "GIT_CEILING_DIRECTORIES",
            plain(ceiling).to_string_lossy().replace('\\', "/"),
        ),
        None => cmd.env_remove("GIT_CEILING_DIRECTORIES"),
    };
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    // A program that cannot start is taken as git missing.
    let mut child = cmd.spawn().map_err(|e| GitError::GitMissing {
        hint: e.to_string(),
    })?;
    // On a timeout or too much output the child is dropped, and
    // `kill_on_drop` ends it.
    let timed_out = || failed(args, &format!("timed out after {} s", TIMEOUT.as_secs()));
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let read = async {
        tokio::try_join!(
            read_capped(stdout, STDOUT_MAX),
            read_capped(stderr, STDERR_MAX)
        )
    };
    let (stdout, stderr) = tokio::time::timeout(TIMEOUT, read)
        .await
        .map_err(|_| timed_out())?
        .map_err(|e| failed(args, &e.to_string()))?;
    let status = tokio::time::timeout(TIMEOUT, child.wait())
        .await
        .map_err(|_| timed_out())?
        .map_err(|e| failed(args, &e.to_string()))?;
    Ok(Output {
        ok: status.success(),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).trim().to_owned(),
    })
}

async fn checked(dir: &Dir, args: &[&str]) -> Result<String, GitError> {
    let out = run(dir, args).await?;
    if out.ok {
        Ok(out.stdout)
    } else {
        Err(failed(args, &out.stderr))
    }
}

fn folder(ctx: &CallCtx, path: &str, write: bool) -> Result<Dir, GitError> {
    let path = ctx.resolve_one(path, write).map_err(GitError::Other)?;
    let plugin = ctx.plugin_name().is_some();
    let ceiling = match ctx.limits().workspace {
        Some(_) if plugin => ctx
            .workspace_root()
            .map_err(GitError::Other)?
            .parent()
            .map(Path::to_path_buf),
        _ => None,
    };
    Ok(Dir { path, ceiling })
}

fn bad(message: String) -> GitError {
    GitError::Other(bad_argument(message))
}

async fn status_at(dir: &Dir) -> Result<Option<g::GitStatus>, GitError> {
    let args = ["status", "--porcelain=v2", "--branch"];
    let out = run(dir, &args).await?;
    if out.ok {
        Ok(Some(parse_status(&out.stdout)))
    } else if not_a_repo(&out.stderr) {
        Ok(None)
    } else {
        Err(failed(&args, &out.stderr))
    }
}

/// `git_not_repo` when `dir` is in no repository.
async fn in_repo(dir: &Dir, name: &str) -> Result<(), GitError> {
    let args = ["rev-parse", "--git-dir"];
    let out = run(dir, &args).await?;
    if out.ok {
        Ok(())
    } else if not_a_repo(&out.stderr) {
        Err(GitError::GitNotRepo {
            folder: name.to_owned(),
        })
    } else {
        Err(failed(&args, &out.stderr))
    }
}

/// A branch name git takes and that cannot pass for an option or a
/// revision expression.
async fn branch_name(dir: &Dir, name: &str) -> Result<(), GitError> {
    let plain = !name.is_empty()
        && !name.starts_with('-')
        && !name.contains("..")
        && !name.contains("@{")
        && !name.contains(char::is_whitespace);
    if plain && run(dir, &["check-ref-format", "--branch", name]).await?.ok {
        Ok(())
    } else {
        Err(bad(format!("{name:?} is not a branch name")))
    }
}

/// The full commit `from` names, read after `--end-of-options` so it
/// cannot pass for an option; only that oid reaches `worktree add`.
async fn revision(dir: &Dir, from: &str) -> Result<String, GitError> {
    let refuse = || bad(format!("{from:?} is not a revision here"));
    if from.trim().is_empty() || from.starts_with('-') {
        return Err(refuse());
    }
    let commit = format!("{from}^{{commit}}");
    let out = run(
        dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &commit,
        ],
    )
    .await?;
    let oid = out.stdout.trim();
    if out.ok && !oid.is_empty() && oid.chars().all(|c| c.is_ascii_hexdigit()) {
        Ok(oid.to_owned())
    } else {
        Err(refuse())
    }
}

/// Whether two paths name the same folder (git prints forward slashes on
/// Windows, and the jail's paths are canonical).
fn same_folder(a: &Path, b: &Path) -> bool {
    match (
        std::fs::canonicalize(plain(a)),
        std::fs::canonicalize(plain(b)),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => plain(a) == plain(b),
    }
}

enum Watch {
    Start(Result<Dir, GitError>),
    Next {
        dir: Dir,
        last: Option<g::GitStatus>,
    },
    Done,
}

impl GitService<CallCtx> for Git {
    fn status<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: g::StatusRequest,
    ) -> rt::BoxFuture<'a, Result<g::StatusReply, GitError>> {
        Box::pin(async move {
            let dir = folder(ctx, &req.folder, false)?;
            Ok(g::StatusReply {
                status: status_at(&dir).await?,
            })
        })
    }

    /// The first status at once, then one item per change; an error is the
    /// last item.
    fn watch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: g::WatchRequest,
    ) -> rt::BoxStream<'a, Result<g::WatchReply, GitError>> {
        let interval = Duration::from_millis(u64::from(
            req.interval_ms
                .unwrap_or(WATCH_DEFAULT_MS)
                .max(WATCH_MIN_MS),
        ));
        let start = folder(ctx, &req.folder, false);
        Box::pin(stream::unfold(
            Watch::Start(start),
            move |state| async move {
                let (dir, last) = match state {
                    Watch::Done => return None,
                    Watch::Start(Err(e)) => return Some((Err(e), Watch::Done)),
                    Watch::Start(Ok(dir)) => {
                        return Some(match status_at(&dir).await {
                            Ok(now) => (
                                Ok(g::WatchReply {
                                    status: now.clone(),
                                }),
                                Watch::Next { dir, last: now },
                            ),
                            Err(e) => (Err(e), Watch::Done),
                        });
                    }
                    Watch::Next { dir, last } => (dir, last),
                };
                loop {
                    tokio::time::sleep(interval).await;
                    match status_at(&dir).await {
                        Ok(now) if now != last => {
                            return Some((
                                Ok(g::WatchReply {
                                    status: now.clone(),
                                }),
                                Watch::Next { dir, last: now },
                            ));
                        }
                        Ok(_) => {}
                        Err(e) => return Some((Err(e), Watch::Done)),
                    }
                }
            },
        ))
    }

    fn worktrees<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: g::WorktreesRequest,
    ) -> rt::BoxFuture<'a, Result<g::WorktreesReply, GitError>> {
        Box::pin(async move {
            let dir = folder(ctx, &req.folder, false)?;
            let args = ["worktree", "list", "--porcelain"];
            let out = run(&dir, &args).await?;
            if !out.ok {
                return Err(if not_a_repo(&out.stderr) {
                    GitError::GitNotRepo { folder: req.folder }
                } else {
                    failed(&args, &out.stderr)
                });
            }
            Ok(g::WorktreesReply {
                worktrees: parse_worktrees(&out.stdout),
            })
        })
    }

    /// A new branch only: an existing one is git's own refusal
    /// (`git_failed`).
    fn add_worktree<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: g::AddWorktreeRequest,
    ) -> rt::BoxFuture<'a, Result<g::AddWorktreeReply, GitError>> {
        Box::pin(async move {
            let dir = folder(ctx, &req.folder, true)?;
            let at = folder(ctx, &req.path, true)?;
            if in_git_folder(&at) || in_git_folder(Path::new(&req.path)) {
                return Err(bad(format!("{} is inside a git folder", req.path)));
            }
            in_repo(&dir, &req.folder).await?;
            branch_name(&dir, &req.branch).await?;
            let from = match req.from.as_deref() {
                Some(from) => Some(revision(&dir, from).await?),
                None => None,
            };
            let at_text = plain(&at).to_string_lossy().into_owned();
            let mut args = vec![
                "worktree",
                "add",
                "--quiet",
                "-b",
                req.branch.as_str(),
                at_text.as_str(),
            ];
            if let Some(oid) = from.as_deref() {
                args.push(oid);
            }
            checked(&dir, &args).await?;
            let list = parse_worktrees(&checked(&dir, &["worktree", "list", "--porcelain"]).await?);
            let worktree = list
                .into_iter()
                .find(|w| same_folder(Path::new(&w.path), &at))
                .unwrap_or_else(|| g::Worktree {
                    path: at_text,
                    branch: Some(req.branch.clone()),
                    ..Default::default()
                });
            Ok(g::AddWorktreeReply {
                worktree: Some(worktree),
            })
        })
    }

    /// git itself refuses the main worktree, and a worktree with changes
    /// (no `--force`): both are `git_failed`.
    fn remove_worktree<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: g::RemoveWorktreeRequest,
    ) -> rt::BoxFuture<'a, Result<g::RemoveWorktreeReply, GitError>> {
        Box::pin(async move {
            let dir = folder(ctx, &req.folder, true)?;
            let at = folder(ctx, &req.path, true)?;
            let at_text = plain(&at).to_string_lossy().into_owned();
            checked(&dir, &["worktree", "remove", at_text.as_str()]).await?;
            Ok(g::RemoveWorktreeReply { removed: true })
        })
    }

    fn prune_worktrees<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: g::PruneWorktreesRequest,
    ) -> rt::BoxFuture<'a, Result<g::PruneWorktreesReply, GitError>> {
        Box::pin(async move {
            let dir = folder(ctx, &req.folder, true)?;
            checked(&dir, &["worktree", "prune"]).await?;
            Ok(g::PruneWorktreesReply { pruned: true })
        })
    }

    /// False when there is no such branch; an unmerged branch without
    /// `force` is `git_failed`.
    fn delete_branch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: g::DeleteBranchRequest,
    ) -> rt::BoxFuture<'a, Result<g::DeleteBranchReply, GitError>> {
        Box::pin(async move {
            let dir = folder(ctx, &req.folder, true)?;
            branch_name(&dir, &req.branch).await?;
            let flag = if req.force { "-D" } else { "-d" };
            let args = ["branch", flag, "--", req.branch.as_str()];
            let out = run(&dir, &args).await?;
            if out.ok {
                Ok(g::DeleteBranchReply { deleted: true })
            } else if out.stderr.contains("not found") {
                Ok(g::DeleteBranchReply { deleted: false })
            } else {
                Err(failed(&args, &out.stderr))
            }
        })
    }

    /// Only a remote the repository names: a URL would fetch from anywhere
    /// with the user's credential helpers.
    fn fetch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: g::FetchRequest,
    ) -> rt::BoxFuture<'a, Result<g::FetchReply, GitError>> {
        Box::pin(async move {
            let dir = folder(ctx, &req.folder, true)?;
            match req.remote.as_deref() {
                Some(remote) => {
                    let names = checked(&dir, &["remote"]).await?;
                    if remote.starts_with('-') || !names.lines().any(|n| n.trim() == remote) {
                        return Err(bad(format!("no remote {:?}", redact(remote))));
                    }
                    checked(&dir, &["fetch", "--quiet", "--", remote]).await?;
                }
                None => {
                    checked(&dir, &["fetch", "--quiet", "--all"]).await?;
                }
            }
            Ok(g::FetchReply { fetched: true })
        })
    }
}

impl Hosted for Git {
    fn key(&self) -> &'static str {
        "git"
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        git::dispatch(self, ctx, method, args)
    }

    fn paths(&self, method: &str, args: &[u8]) -> Paths {
        let read = |p: String| Paths::Listed(vec![PathAccess::read(p)]);
        let write = |p: String| Paths::Listed(vec![PathAccess::write(p)]);
        let decoded = match method {
            "status" => g::StatusRequest::decode(args).map(|r| read(r.folder)),
            "watch" => g::WatchRequest::decode(args).map(|r| read(r.folder)),
            "worktrees" => g::WorktreesRequest::decode(args).map(|r| read(r.folder)),
            "add_worktree" => g::AddWorktreeRequest::decode(args).map(|r| {
                Paths::Listed(vec![PathAccess::write(r.folder), PathAccess::write(r.path)])
            }),
            "remove_worktree" => g::RemoveWorktreeRequest::decode(args).map(|r| {
                Paths::Listed(vec![PathAccess::write(r.folder), PathAccess::write(r.path)])
            }),
            "prune_worktrees" => g::PruneWorktreesRequest::decode(args).map(|r| write(r.folder)),
            "delete_branch" => g::DeleteBranchRequest::decode(args).map(|r| write(r.folder)),
            "fetch" => g::FetchRequest::decode(args).map(|r| write(r.folder)),
            _ => return Paths::Unknown,
        };
        decoded.unwrap_or(Paths::Unknown)
    }

    fn web(&self, method: &str) -> bool {
        method == "fetch"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_folders_are_found_in_any_part() {
        assert!(in_git_folder(Path::new("a/.git/hooks")));
        assert!(in_git_folder(Path::new(".git")));
        assert!(!in_git_folder(Path::new("a/.github/x")));
        assert!(!in_git_folder(Path::new("a/x.git")));
        if cfg!(windows) {
            assert!(in_git_folder(Path::new(r"a\.GIT. \x")));
        }
    }

    #[test]
    fn verbatim_prefixes_are_dropped() {
        if cfg!(windows) {
            assert_eq!(plain(Path::new(r"\\?\C:\x")), PathBuf::from(r"C:\x"));
            assert_eq!(
                plain(Path::new(r"\\?\UNC\h\s\x")),
                PathBuf::from(r"\\h\s\x")
            );
        }
        assert_eq!(plain(Path::new("rel/x")), PathBuf::from("rel/x"));
    }

    #[test]
    fn git_versions_are_read() {
        assert_eq!(
            parse_version("git version 2.45.1.windows.1\n"),
            Some((2, 45))
        );
        assert_eq!(parse_version("git version 2.38.0"), Some((2, 38)));
        assert!(parse_version("git version 2.37.9").is_some_and(|v| v < MIN_GIT));
        assert!(parse_version("git version 2.38.0").is_some_and(|v| v >= MIN_GIT));
        assert!(parse_version("git version 10.0").is_some_and(|v| v >= MIN_GIT));
        assert_eq!(parse_version("hub version 2.40"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn refused_bare_repositories_are_not_repositories() {
        assert!(not_a_repo(
            "fatal: cannot use bare repository '/w/sub' (safe.bareRepository is 'explicit')"
        ));
        assert!(not_a_repo(
            "fatal: not a git repository (or any of the parent directories): .git"
        ));
        assert!(!not_a_repo("fatal: bad revision 'x'"));
    }

    #[tokio::test]
    async fn output_past_the_cap_is_an_error() {
        let small: &[u8] = b"abc";
        assert_eq!(read_capped(Some(small), 3).await.unwrap(), b"abc");
        assert!(read_capped(Some(small), 2).await.is_err());
        assert!(read_capped(None::<&[u8]>, 0).await.unwrap().is_empty());
    }

    #[test]
    fn commands_in_errors_are_redacted() {
        let GitError::GitFailed { command, stderr } =
            failed(&["fetch", "https://u:t@h/x"], "fatal: https://u:t@h/x")
        else {
            panic!("git_failed");
        };
        assert_eq!(
            (command.as_str(), stderr.as_str()),
            ("git fetch https://***@h/x", "fatal: https://***@h/x")
        );
    }
}
