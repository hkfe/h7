//! Git (apis/git, design spec 5): repository state, computed once per
//! repository by H7 and shared by every plugin.
//!
//! - The primitive is [`crate::git`]: one watcher per repository, `git
//!   status --porcelain=v2`, debounced, refreshed after each turn.
//! - Scope `read` gives `Watch`, `Status` and `Worktrees`; `write` (which
//!   implies `read`) adds `AddWorktree`, `RemoveWorktree`,
//!   `PruneWorktrees`, `DeleteBranch` and `Fetch`.
//! - The folder must be in the repository of one of the user's threads
//!   (any of its worktrees), or inside a thread's folder: "your threads'
//!   folders", as the install prompt says. It is resolved first (`..` and
//!   links, even under a folder that does not exist yet), so neither leads
//!   out. A folder in no repository must be inside a thread's folder, so a
//!   repository made there later is one the plugin may see. Outside them
//!   `Watch` and `Status` give nil and the other methods fail with
//!   `h7/git_denied`.
//! - git runs only in a trusted repository, as its config can name
//!   programs (fsmonitor, filters, hooks): one a thread's folder is in (any
//!   of its worktrees), or one whose root or main worktree's root the user
//!   trusted (`trusted.json`). A repository that is only inside a thread's
//!   folder (a nested clone) is not trusted for that. In an untrusted one,
//!   `Watch` and `Status` give nil and the other methods are refused
//!   (`h7/git_denied`).
//! - Status runs with `core.fsmonitor` off, but it can still run the
//!   repository's `filter.<name>.clean` drivers, and the write methods its
//!   hooks. Trust from a thread's folder accepts this: the user already
//!   runs an agent with their account in that repository.
//! - A new worktree goes in a worktree root: the repository, beside it
//!   in `<repo>.worktrees`, a thread's folder, the plugin's `$data`, or
//!   the folder its `dir` setting names (never the user's home or a folder
//!   holding it); nowhere else on disk, never where `Fs:Write` refuses to
//!   write (the H7 home, the agents' folders, agent and git settings),
//!   and never in a git folder (a `.git` or a bare repository), in
//!   another repository, or in the folder `core.hooksPath` names (git
//!   would run the branch's hooks).
//! - A worktree `AddWorktree` makes for a repository whose root or main
//!   worktree's root the user trusted is trusted too (`trusted.json`), so
//!   a thread can start there (`Agents:Start` needs a trusted folder).
//!   Trust from a thread's folder alone does not carry over.
//! - The methods that return a Future block: the Luau glue runs them off
//!   the plugin's thread.
//! - `RemoveWorktree` takes only a worktree in a worktree root, as git
//!   also deletes its ignored files.
//! - A refused folder, path, branch, revision or remote is
//!   `h7/git_denied`; `h7/scope_denied` is only for a scope the plugin did
//!   not declare.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use h7_lua::error::H7Error;
use tokio::sync::watch;

use super::{Caller, Threads, UNAVAILABLE, bad_argument, error, need_scope};
use crate::git::{Git, GitStatus, Layout, SHORT_TIMEOUT, Trust, Worktree, layout};

/// The service's key in plugin.toml.
pub const SERVICE: &str = "git";
/// `write` implies `read` (apis/git/service.toml).
const IMPLIES: &[(&str, &str)] = &[("write", "read")];

/// git ran and failed.
pub const FAILED: &str = "h7/git_failed";
/// The worktree has changes or untracked files.
pub const DIRTY: &str = "h7/git_dirty";
/// The branch has commits no other branch has (`force` deletes it).
pub const UNMERGED: &str = "h7/git_unmerged";
/// A folder, path, branch, revision or remote the plugin may not use.
pub const DENIED: &str = "h7/git_denied";
/// `AddWorktree` was given `from` for a branch that exists.
pub const BRANCH_EXISTS: &str = "h7/git_branch_exists";

/// What `AddWorktree` and `RemoveWorktree` know of the calling plugin and
/// the user, besides the threads: the worktree roots they add, and where
/// `Fs:Write` refuses to write. The glue fills it; what is unknown adds no
/// root (and a `dir` needs the user's home, to refuse it).
#[derive(Debug, Clone, Default)]
pub struct Places {
    /// The plugin's `$data`.
    pub data: Option<PathBuf>,
    /// Its `dir` setting as the user set it in config.toml; a relative
    /// one starts at the main repository.
    pub dir: Option<String>,
    /// The user's home folder.
    pub user_home: Option<PathBuf>,
    /// The H7 home.
    pub h7_home: Option<PathBuf>,
}

/// How long a fetch may take.
const FETCH_TIMEOUT: Duration = Duration::from_secs(120);

/// Which repository roots git may run in: those a thread's folder is in
/// (any of its worktrees), and those whose root or main worktree's root
/// `trust` takes. A repository only inside a thread's folder needs the
/// latter.
fn repo_trust(threads: Threads, trust: Trust) -> Trust {
    Arc::new(move |root: &Path| {
        let Some(repo) = Layout::find(root) else {
            return trust(root);
        };
        if trust(&repo.root) || trust(&repo.main_root) {
            return true;
        }
        let main = layout::key(&repo.main_root);
        threads().iter().any(|thread| {
            Layout::find(&thread.folder).is_some_and(|l| layout::key(&l.main_root) == main)
        })
    })
}

/// Records a folder in `trusted.json`.
pub type KeepTrust = Arc<dyn Fn(&Path) -> std::io::Result<()> + Send + Sync>;

/// The Git host.
#[derive(Clone)]
pub struct GitHost {
    git: Git,
    threads: Threads,
    /// What the user trusted (`trusted.json`), without the threads.
    user_trust: Trust,
    /// Where a new worktree of a trusted repository is recorded.
    keep_trust: Option<KeepTrust>,
}

impl GitHost {
    /// git runs only in a repository a thread's folder is in, or whose
    /// root (or main worktree's root) `trust` takes.
    pub fn new(git: Git, threads: Threads, trust: Trust) -> GitHost {
        GitHost {
            git: git.trusting(repo_trust(threads.clone(), Arc::clone(&trust))),
            threads,
            user_trust: trust,
            keep_trust: None,
        }
    }

    /// A worktree `AddWorktree` makes for a repository whose root or main
    /// worktree's root the user trusted is recorded with `keep`.
    pub fn keeping_trust(mut self, keep: KeepTrust) -> GitHost {
        self.keep_trust = Some(keep);
        self
    }

    /// The primitive, for the hub (turn ends, health).
    pub fn git(&self) -> &Git {
        &self.git
    }

    /// `folder` resolved, once the caller holds `scope` and the folder is
    /// a full local path; whether it is in the threads' folders is left
    /// to the caller ([`GitHost::reaches`]).
    fn path(
        &self,
        caller: &Caller,
        scopes: &[&str],
        scope: &str,
        method: &str,
        folder: &str,
    ) -> Result<PathBuf, H7Error> {
        need_scope(caller, SERVICE, scopes, scope, IMPLIES, method)?;
        let path = PathBuf::from(folder);
        if !path.is_absolute() || !layout::local(&path) {
            return Err(bad_argument(format!(
                "{method} takes a full local folder path, not {folder:?}"
            )));
        }
        Ok(layout::resolve(&path))
    }

    /// `folder` once the caller may look at it with `scope`.
    fn folder(
        &self,
        caller: &Caller,
        scopes: &[&str],
        scope: &str,
        method: &str,
        folder: &str,
    ) -> Result<PathBuf, H7Error> {
        let path = self.path(caller, scopes, scope, method, folder)?;
        if !self.reaches(&path) {
            return Err(error(
                DENIED,
                format!(
                    "{} may not call {method} on {folder}: it is in no repository or folder of your threads",
                    caller.plugin
                ),
            ));
        }
        Ok(path)
    }

    /// Whether `path` (resolved) is inside a thread's folder or in the
    /// repository of one (any of its worktrees).
    fn reaches(&self, path: &Path) -> bool {
        let main = Layout::find(path).map(|repo| layout::key(&repo.main_root));
        let key = layout::key(path);
        (self.threads)().iter().any(|thread| {
            inside(&key, &layout::key(&thread.folder))
                || main.as_ref().is_some_and(|main| {
                    Layout::find(&thread.folder).is_some_and(|l| layout::key(&l.main_root) == *main)
                })
        })
    }

    /// `h7/git_denied` when the user did not trust `repo`'s root.
    fn need_trust(&self, repo: &Layout, method: &str) -> Result<(), H7Error> {
        if self.git.trusted(repo) {
            return Ok(());
        }
        Err(error(
            DENIED,
            format!(
                "{method}: {} is not a trusted folder, so H7 runs no git there",
                repo.root.display()
            ),
        ))
    }

    /// The worktree roots of `repo` for the caller, resolved: the
    /// repository and each thread's folder, each with its `.worktrees`
    /// folder beside it; the plugin's `$data`; and the folder its `dir`
    /// setting names, unless that is the user's home or holds it.
    fn roots(&self, repo: &Layout, places: &Places) -> Vec<PathBuf> {
        let mut bases = vec![repo.main_root.clone()];
        bases.extend((self.threads)().into_iter().map(|t| t.folder));
        let mut roots = Vec::new();
        for base in bases {
            let base = layout::resolve(&base);
            let mut beside = base.clone().into_os_string();
            beside.push(".worktrees");
            roots.push(base);
            roots.push(PathBuf::from(beside));
        }
        if let Some(data) = &places.data {
            roots.push(layout::resolve(data));
        }
        let dir = (places.dir.as_deref())
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .map(|d| repo.main_root.join(d))
            .filter(|d| d.is_absolute() && layout::local(d))
            .map(|d| layout::resolve(&d));
        if let (Some(dir), Some(home)) = (dir, &places.user_home) {
            // Never the user's home or a folder holding it.
            if !inside(&layout::key(home), &layout::key(&dir)) {
                roots.push(dir);
            }
        }
        roots
    }

    /// Why a new worktree may not go at `target` (resolved), if it may
    /// not: outside the worktree roots; in a git folder (bare
    /// repositories too) or in another repository, where git would run
    /// hooks taken from the branch (only `repo`'s `core.hooksPath` is
    /// checked, by [`GitHost::in_hooks`]); or where `Fs:Write` refuses to
    /// write.
    fn refuse_place(&self, repo: &Layout, target: &Path, places: &Places) -> Option<String> {
        let key = layout::key(target);
        let git_dirs = [&repo.git_dir, &repo.common_dir];
        if in_git_folder(target)
            || git_dirs.iter().any(|d| inside(&key, &layout::key(d)))
            || target.ancestors().any(is_git_dir)
        {
            return Some("it is in a git folder".into());
        }
        let main = layout::key(&repo.main_root);
        if Layout::find(target).is_some_and(|other| layout::key(&other.main_root) != main) {
            return Some("it is in another repository".into());
        }
        let roots = self.roots(repo, places);
        let admitting: Vec<&Path> = (roots.iter())
            .filter(|root| inside(&key, &layout::key(root)))
            .map(PathBuf::as_path)
            .collect();
        if admitting.is_empty() {
            return Some(
                "it is outside the worktree roots (the repository, its .worktrees folder, your threads' folders, the plugin's $data and its dir setting)".into(),
            );
        }
        self.refuse_write(target, &admitting, places)
    }

    /// Why `Fs:Write` would refuse `target` (resolved), whatever a plugin
    /// declares: in the H7 home outside the plugin's `$data`, in an
    /// agent's folder in the user's home, or through a name agent or git
    /// settings live in, below every root in `admitting`.
    fn refuse_write(&self, target: &Path, admitting: &[&Path], places: &Places) -> Option<String> {
        let key = layout::key(target);
        let own = (places.data.as_deref())
            .is_some_and(|data| inside(&key, &layout::key(&layout::resolve(data))));
        if let Some(h7) = &places.h7_home
            && inside(&key, &layout::key(&layout::resolve(h7)))
            && !own
        {
            return Some(
                "it is in the H7 home, where a plugin writes only in its own $data".into(),
            );
        }
        if let Some(home) = &places.user_home {
            let home = layout::resolve(home);
            if inside(&key, &layout::key(&home))
                && let Some(name) = target.components().nth(home.components().count())
                && super::fs::agent_home(name.as_os_str())
            {
                return Some(format!(
                    "{} holds an agent's login",
                    name.as_os_str().to_string_lossy()
                ));
            }
        }
        if own {
            return None;
        }
        // Below the root that takes it: a thread in
        // `<repo>/.claude/worktrees/x` may place worktrees in its folder.
        let names = (admitting.iter()).map(|root| super::fs::protected_below(target, root));
        names
            .reduce(|a, b| a.and(b))
            .flatten()
            .map(|name| format!("{name} holds agent or git settings, which no plugin writes"))
    }

    /// Whether `target` (resolved) is in the folder git takes hooks from,
    /// which `core.hooksPath` can put in the worktree: a branch checked
    /// out there would have its hooks run. A relative `core.hooksPath`
    /// (husky) is taken from `repo.root` here; git reads it from each
    /// worktree, which is the user's own config.
    fn in_hooks(&self, repo: &Layout, target: &Path) -> Result<bool, H7Error> {
        let args = ["rev-parse", "--git-path", "hooks"];
        let hooks =
            (self.git.ok(&repo.root, &args, SHORT_TIMEOUT)).map_err(|why| error(FAILED, why))?;
        let hooks = layout::resolve(&repo.root.join(hooks.trim()));
        Ok(inside(&layout::key(target), &layout::key(&hooks)))
    }

    /// The repository `folder` is in, for the write methods.
    fn repo(&self, folder: &Path, method: &str) -> Result<Layout, H7Error> {
        if !self.git.available() {
            return Err(error(UNAVAILABLE, "git was not found on PATH"));
        }
        let repo = Layout::find(folder).ok_or_else(|| {
            bad_argument(format!(
                "{method}: {} is in no git repository",
                folder.display()
            ))
        })?;
        self.need_trust(&repo, method)?;
        Ok(repo)
    }

    /// `Git:Watch(folder)`: live, nil outside a repository, in an untrusted
    /// one, without git, or outside the threads' folders (for good).
    pub fn watch(
        &self,
        caller: &Caller,
        scopes: &[&str],
        folder: &str,
    ) -> Result<watch::Receiver<Option<GitStatus>>, H7Error> {
        let path = self.path(caller, scopes, "read", "Git:Watch", folder)?;
        if !self.reaches(&path) {
            return Ok(watch::channel(None).1);
        }
        Ok(self.git.watch(&path))
    }

    /// `Git:Status(folder)`: a fresh read now; nil where `Watch` is.
    pub fn status(
        &self,
        caller: &Caller,
        scopes: &[&str],
        folder: &str,
    ) -> Result<Option<GitStatus>, H7Error> {
        let path = self.path(caller, scopes, "read", "Git:Status", folder)?;
        if !self.reaches(&path) {
            return Ok(None);
        }
        self.git.status(&path).map_err(|why| error(FAILED, why))
    }

    /// `Git:Worktrees(folder)`: the main worktree first; none outside a
    /// repository.
    pub fn worktrees(
        &self,
        caller: &Caller,
        scopes: &[&str],
        folder: &str,
    ) -> Result<Vec<Worktree>, H7Error> {
        let method = "Git:Worktrees";
        let path = self.folder(caller, scopes, "read", method, folder)?;
        if !self.git.available() {
            return Err(error(UNAVAILABLE, "git was not found on PATH"));
        }
        let Some(repo) = Layout::find(&path) else {
            return Ok(Vec::new());
        };
        self.need_trust(&repo, method)?;
        let mut list = (self.git.worktrees(&path)).map_err(|why| error(FAILED, why))?;
        self.git.fill_status(&mut list);
        Ok(list)
    }

    /// `Git:AddWorktree(folder, branch, path)` with no `from` and no
    /// [`Places`]: see [`GitHost::add_worktree_from`].
    pub fn add_worktree(
        &self,
        caller: &Caller,
        scopes: &[&str],
        folder: &str,
        branch: &str,
        path: &str,
    ) -> Result<Worktree, H7Error> {
        let places = Places::default();
        self.add_worktree_from(caller, scopes, folder, branch, path, None, &places)
    }

    /// `Git:AddWorktree(folder, branch, path, from)`: `branch` checked out
    /// at `path` (relative to `folder`), the branch made at `from`
    /// (default HEAD) when it does not exist. `from` with a branch that
    /// exists is `h7/git_branch_exists`.
    #[allow(clippy::too_many_arguments)]
    pub fn add_worktree_from(
        &self,
        caller: &Caller,
        scopes: &[&str],
        folder: &str,
        branch: &str,
        path: &str,
        from: Option<&str>,
        places: &Places,
    ) -> Result<Worktree, H7Error> {
        let method = "Git:AddWorktree";
        let dir = self.folder(caller, scopes, "write", method, folder)?;
        let repo = self.repo(&dir, method)?;
        self.check_branch(&repo, branch)?;
        let target = dir.join(path);
        if path.trim().is_empty() || !layout::local(&target) {
            return Err(bad_argument(format!(
                "{method}: {path:?} is not a local folder"
            )));
        }
        let target = layout::resolve(&target);
        if let Some(why) = self.refuse_place(&repo, &target, places) {
            return Err(error(DENIED, format!("{method}: {path:?}: {why}")));
        }
        if self.in_hooks(&repo, &target)? {
            return Err(error(
                DENIED,
                format!("{method}: {path:?} is in the repository's hooks folder (core.hooksPath)"),
            ));
        }
        let start = match from {
            Some(from) => Some(self.revision(&repo, method, from)?),
            None => None,
        };
        let target_text = target.to_string_lossy().into_owned();
        let exists = format!("refs/heads/{branch}");
        let known = self.git.run(
            &repo.root,
            &["show-ref", "--verify", "--quiet", &exists],
            SHORT_TIMEOUT,
        );
        let known = known.is_ok_and(|out| out.code == Some(0));
        if known && let Some(from) = from {
            return Err(error(
                BRANCH_EXISTS,
                format!("{method}: branch {branch} exists, so it cannot start at {from}"),
            ));
        }
        let mut args: Vec<&str> = if known {
            vec!["worktree", "add", "--quiet", &target_text, branch]
        } else {
            vec!["worktree", "add", "--quiet", "-b", branch, &target_text]
        };
        if let Some(oid) = &start {
            args.push(oid);
        }
        (self.git.ok(&repo.root, &args, SHORT_TIMEOUT)).map_err(|why| error(FAILED, why))?;
        self.git.refresh(&repo.root);
        self.carry_trust(&repo, &target);
        let key = layout::key(&target);
        let list = self
            .git
            .worktrees(&repo.root)
            .map_err(|why| error(FAILED, why))?;
        let mut found: Vec<Worktree> = (list.into_iter())
            .filter(|w| layout::key(&w.path) == key)
            .take(1)
            .collect();
        self.git.fill_status(&mut found);
        found
            .pop()
            .ok_or_else(|| error(FAILED, format!("git did not list {target_text}")))
    }

    /// The new worktree `target` is trusted when the user trusted the
    /// repository's root or its main worktree's root.
    fn carry_trust(&self, repo: &Layout, target: &Path) {
        let Some(keep) = &self.keep_trust else {
            return;
        };
        if !((self.user_trust)(&repo.root) || (self.user_trust)(&repo.main_root)) {
            return;
        }
        if let Err(e) = keep(target) {
            crate::log::write(format!(
                "git: could not trust the new worktree {}: {e}",
                target.display()
            ));
        }
    }

    /// `Git:RemoveWorktree(folder, path)`: refuses the main worktree and
    /// one with changes or untracked files. One whose folder is gone loses
    /// git's record of it; other such worktrees keep theirs. With no
    /// [`Places`]: see [`GitHost::remove_worktree_in`].
    pub fn remove_worktree(
        &self,
        caller: &Caller,
        scopes: &[&str],
        folder: &str,
        path: &str,
    ) -> Result<bool, H7Error> {
        self.remove_worktree_in(caller, scopes, folder, path, &Places::default())
    }

    /// `Git:RemoveWorktree(folder, path)`: refuses the main worktree, one
    /// outside the worktree roots (git also deletes its ignored files),
    /// and one with changes or untracked files. One whose folder is gone
    /// loses git's record of it; other such worktrees keep theirs.
    pub fn remove_worktree_in(
        &self,
        caller: &Caller,
        scopes: &[&str],
        folder: &str,
        path: &str,
        places: &Places,
    ) -> Result<bool, H7Error> {
        let method = "Git:RemoveWorktree";
        let dir = self.folder(caller, scopes, "write", method, folder)?;
        let repo = self.repo(&dir, method)?;
        let target = dir.join(path);
        if !layout::local(&target) {
            return Err(bad_argument(format!(
                "{method}: {path:?} is not a local folder"
            )));
        }
        let key = layout::key(&target);
        let list = self
            .git
            .worktrees(&repo.root)
            .map_err(|why| error(FAILED, why))?;
        let Some(tree) = list.iter().find(|w| layout::key(&w.path) == key) else {
            return Err(error(
                DENIED,
                format!("{method}: {path} is not a worktree of this repository"),
            ));
        };
        if tree.main {
            return Err(error(
                DENIED,
                format!("{method}: {path} is the main worktree"),
            ));
        }
        let tree_key = layout::key(&layout::resolve(&tree.path));
        let roots = self.roots(&repo, places);
        if !roots
            .iter()
            .any(|root| inside(&tree_key, &layout::key(root)))
        {
            return Err(error(
                DENIED,
                format!("{method}: {path} is outside the worktree roots"),
            ));
        }
        // A worktree whose folder is gone has no changes to keep, and
        // `git worktree remove` drops only its record (unlike `prune`).
        if tree.path.is_dir() {
            self.refuse_dirty(tree, path)?;
        }
        let tree_text = tree.path.to_string_lossy().into_owned();
        let removed = self.git.ok(
            &repo.root,
            &["worktree", "remove", &tree_text],
            SHORT_TIMEOUT,
        );
        removed.map_err(|why| error(FAILED, why))?;
        self.git.refresh(&repo.root);
        let left = self
            .git
            .worktrees(&repo.root)
            .map_err(|why| error(FAILED, why))?;
        if left.iter().any(|w| layout::key(&w.path) == key) {
            return Err(error(FAILED, format!("git kept the worktree {path}")));
        }
        Ok(true)
    }

    /// `Git:PruneWorktrees(folder)`: `git worktree prune`, which clears
    /// git's records of worktrees whose folder is gone. Never removes a
    /// folder.
    pub fn prune_worktrees(
        &self,
        caller: &Caller,
        scopes: &[&str],
        folder: &str,
    ) -> Result<bool, H7Error> {
        let method = "Git:PruneWorktrees";
        let dir = self.folder(caller, scopes, "write", method, folder)?;
        let repo = self.repo(&dir, method)?;
        let pruned = self
            .git
            .ok(&repo.root, &["worktree", "prune"], SHORT_TIMEOUT);
        pruned.map_err(|why| error(FAILED, why))?;
        self.git.refresh(&repo.root);
        Ok(true)
    }

    /// `h7/git_dirty` when `tree` has changes or untracked files.
    fn refuse_dirty(&self, tree: &Worktree, path: &str) -> Result<(), H7Error> {
        let changes = self.git.ok(
            &tree.path,
            &[
                "--no-optional-locks",
                "-c",
                "core.fsmonitor=false",
                "status",
                "--porcelain",
                "--untracked-files=normal",
            ],
            SHORT_TIMEOUT,
        );
        if !changes.map_err(|why| error(FAILED, why))?.trim().is_empty() {
            return Err(error(
                DIRTY,
                format!("{path} has changes or untracked files; it was kept"),
            ));
        }
        Ok(())
    }

    /// `Git:DeleteBranch(folder, branch, force)`: false when there is no
    /// such branch. Without `force`, an unmerged branch is kept
    /// (`h7/git_unmerged`).
    pub fn delete_branch(
        &self,
        caller: &Caller,
        scopes: &[&str],
        folder: &str,
        branch: &str,
        force: Option<bool>,
    ) -> Result<bool, H7Error> {
        let method = "Git:DeleteBranch";
        let dir = self.folder(caller, scopes, "write", method, folder)?;
        let repo = self.repo(&dir, method)?;
        self.check_branch(&repo, branch)?;
        let flag = if force == Some(true) { "-D" } else { "-d" };
        let out = (self
            .git
            .run(&repo.root, &["branch", flag, "--", branch], SHORT_TIMEOUT))
        .map_err(|why| error(FAILED, why))?;
        if out.code == Some(0) {
            self.git.refresh(&repo.root);
            return Ok(true);
        }
        let why = out.stderr.trim().to_string();
        if why.contains("not fully merged") {
            Err(error(UNMERGED, why))
        } else if why.contains("not found") {
            Ok(false)
        } else {
            Err(error(FAILED, why))
        }
    }

    /// `Git:Fetch(folder, remote)`: the default remote when none.
    pub fn fetch(
        &self,
        caller: &Caller,
        scopes: &[&str],
        folder: &str,
        remote: Option<&str>,
    ) -> Result<bool, H7Error> {
        let method = "Git:Fetch";
        let dir = self.folder(caller, scopes, "write", method, folder)?;
        let repo = self.repo(&dir, method)?;
        let mut args = vec!["fetch", "--quiet"];
        if let Some(remote) = remote {
            let names = (self.git.ok(&repo.root, &["remote"], SHORT_TIMEOUT))
                .map_err(|why| error(FAILED, why))?;
            if remote.starts_with('-') || !names.lines().any(|n| n.trim() == remote) {
                return Err(error(DENIED, format!("{method}: no remote {remote:?}")));
            }
            args.extend(["--", remote]);
        }
        (self.git.ok(&repo.root, &args, FETCH_TIMEOUT)).map_err(|why| error(FAILED, why))?;
        self.git.refresh(&repo.root);
        Ok(true)
    }

    /// The full commit `from` names, read after `--end-of-options` so it
    /// cannot pass for an option; `h7/git_denied` when it names none.
    fn revision(&self, repo: &Layout, method: &str, from: &str) -> Result<String, H7Error> {
        let denied = || error(DENIED, format!("{method}: {from:?} is not a revision here"));
        if from.trim().is_empty() || from.starts_with('-') {
            return Err(denied());
        }
        let commit = format!("{from}^{{commit}}");
        let args = [
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &commit,
        ];
        let out =
            (self.git.run(&repo.root, &args, SHORT_TIMEOUT)).map_err(|why| error(FAILED, why))?;
        let oid = out.stdout.trim().to_string();
        let full = !oid.is_empty() && oid.chars().all(|c| c.is_ascii_hexdigit());
        if out.code != Some(0) || !full {
            return Err(denied());
        }
        Ok(oid)
    }

    /// A branch name git takes, that cannot pass for an option.
    fn check_branch(&self, repo: &Layout, branch: &str) -> Result<(), H7Error> {
        let plain = !branch.is_empty() && !branch.starts_with('-') && !branch.contains("@{");
        let valid = plain
            && self
                .git
                .run(
                    &repo.root,
                    &["check-ref-format", "--branch", branch],
                    SHORT_TIMEOUT,
                )
                .is_ok_and(|out| out.code == Some(0));
        if valid {
            Ok(())
        } else {
            Err(error(DENIED, format!("{branch:?} is not a branch name")))
        }
    }
}

/// Whether `path` has a `.git` part: any repository's git folder, as a
/// thread's folder can be another repository's root. Case is ignored
/// where the file system ignores it, and on Windows the trailing dots
/// and spaces it drops.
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

/// Whether `dir` is a git folder: a `HEAD` file beside `objects` and
/// `refs` folders, as in `.git` or a bare repository.
fn is_git_dir(dir: &Path) -> bool {
    dir.join("HEAD").is_file() && dir.join("objects").is_dir() && dir.join("refs").is_dir()
}

/// Whether folder key `a` is `b` or inside it.
pub fn inside(a: &str, b: &str) -> bool {
    let sep = std::path::MAIN_SEPARATOR;
    a == b
        || (b.ends_with(sep) && a.starts_with(b))
        || (a.starts_with(b) && a[b.len()..].starts_with(sep))
}

#[cfg(test)]
mod tests;
