//! Fs: files under the paths a plugin declares
//! (`fs = { version = "^2.0", read = [...], write = [...] }`).
//!
//! A declared path is absolute or starts with a token:
//!
//! - `$workspace`: the folder of any open thread, and below;
//! - `$data`: the plugin's own folder, `files` in the folder its store
//!   uses: `<home>/plugin-data/<name>/files`, and for a builtin or a
//!   project folder's plugin a folder under `@builtin` or `@folders`. The
//!   store's own files (`store.json`, the `.purge` marker) stay out of it;
//! - `$home`: the user's home folder, for a plugin whose tier may use it
//!   (`token_tiers` in `apis/fs/service.toml`: not a Community one).
//!
//! For a plugin whose tier may not use `$home`, a thread folder that is
//! the user's home or holds it (`C:\Users`, a drive root, `/`) adds
//! nothing to `$workspace`, and an absolute entry that is or holds it
//! covers nothing: either would reach `~/.ssh` and the shell profiles.
//!
//! A path a method is given may start with `$data` or `$home` too. Paths
//! are compared after resolving `.`, `..` and links, so neither can lead
//! out of a declared folder. A path is first compared by its spelling, so
//! one outside every declared folder (a network share, a device) is
//! refused before the file system sees it.
//!
//! Whatever the plugin declares, nothing in the H7 home but the plugin's
//! own folder is read or written (not `secrets.toml`, other plugins' data
//! or MCP tokens), nothing in the agents' folders in the user's home is
//! read (see [`AGENT_HOMES`]: their logins), and nothing is written where
//! an agent or git takes settings, hooks or permissions from (see
//! [`PROTECTED`]), below the folder the declared path starts from. The
//! agents' folders an environment variable moves (`CLAUDE_CONFIG_DIR`,
//! `CODEX_HOME`) are neither read nor written, and nothing is written in
//! git's own config folder (`git` in `XDG_CONFIG_HOME`, by default
//! `~/.config`).
//!
//! A refusal is `h7/fs_denied` ([`FS_DENIED`]).

use std::ffi::OsStr;
use std::io::Read;
use std::path::{Component, Path, PathBuf, Prefix};

use h7_lua::error::H7Error;

use super::{Caller, Threads, bad_argument, error};

/// A path the plugin may not reach, or not this way.
pub const FS_DENIED: &str = "h7/fs_denied";
/// A write the disk had no room for; the old file is kept.
pub const DISK_FULL: &str = "h7/disk_full";
/// Any other failed write.
pub const FAILED: &str = "h7/fs_failed";
/// The largest file `Read` returns.
pub const MAX_READ: u64 = 1 << 20;

/// Where no plugin writes, in any folder: the files and folders an agent
/// or git reads settings, hooks, MCP servers or allow rules from. A
/// plugin that wrote them could turn the agent's requests into Allow.
/// Names compare without case.
pub const PROTECTED: &[&[&str]] = &[
    &[".claude"],
    &[".claude.json"],
    &[".codex"],
    &[".gemini"],
    &[".mcp.json"],
    &[".git"],
    &[".gitconfig"],
    &[".config", "git"],
    &[".h7"],
];

/// The agents' folders in the user's home, which hold their logins: no
/// plugin reads or writes them, even when a thread sits at the user's home.
/// Names compare without case.
pub const AGENT_HOMES: &[&str] = &[".claude", ".claude.json", ".codex", ".gemini"];

/// The folder in the store's folder that is `$data`.
const FILES: &str = "files";

/// The `read` and `write` parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FsParams {
    read: Vec<String>,
    write: Vec<String>,
    /// The plugin's tier may use `$home` (see [`FsParams::home`]).
    home: bool,
}

impl FsParams {
    /// The manifest's paths, each absolute or starting with a token, with
    /// no `.` or `..` part: the scope reads as what it covers.
    pub fn new(read: &[String], write: &[String]) -> Result<FsParams, String> {
        for entry in read.iter().chain(write) {
            if entry
                .split(['/', '\\'])
                .any(|part| part == "." || part == "..")
            {
                return Err(format!("{entry:?}: a declared path has no . or .. part"));
            }
            match token(entry) {
                Some((Token::Unknown, _)) => {
                    return Err(format!(
                        "{entry:?}: the tokens are $workspace, $data and $home"
                    ));
                }
                Some((_, rest))
                    if !Path::new(rest)
                        .components()
                        .all(|c| matches!(c, Component::Normal(_))) =>
                {
                    return Err(format!("{entry:?}: after a token comes a relative path"));
                }
                Some(_) => {}
                None if !local(Path::new(entry)) => {
                    return Err(format!(
                        "{entry:?}: a declared path is on a local drive, not a share or device"
                    ));
                }
                None if Path::new(entry).is_absolute() => {}
                None => {
                    return Err(format!(
                        "{entry:?} is relative: start it with $workspace, $data or $home"
                    ));
                }
            }
        }
        Ok(FsParams {
            read: read.to_vec(),
            write: write.to_vec(),
            home: true,
        })
    }

    /// Whether the plugin's tier may use `$home` (spec 9.2; every tier
    /// but Community). When it may not, a `$home` entry covers nothing,
    /// and neither does a thread folder that is the user's home or holds
    /// it.
    pub fn home(mut self, allowed: bool) -> FsParams {
        self.home = allowed;
        self
    }
}

/// `Fs:List`'s entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    Workspace,
    Data,
    Home,
    Unknown,
}

/// The token `path` starts with and the rest after it, if it has one.
fn token(path: &str) -> Option<(Token, &str)> {
    let rest = path.strip_prefix('$')?;
    let end = rest.find(['/', '\\']).unwrap_or(rest.len());
    let token = match &rest[..end] {
        "workspace" => Token::Workspace,
        "data" => Token::Data,
        "home" => Token::Home,
        _ => Token::Unknown,
    };
    let after = rest[end..].trim_start_matches(['/', '\\']);
    Some((token, after))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    Write,
}

/// The Fs host.
#[derive(Clone)]
pub struct FsHost {
    /// The H7 home.
    home: PathBuf,
    /// The user's home folder, `$home`.
    user_home: PathBuf,
    threads: Threads,
    /// The agents' folders an environment variable names
    /// (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`): never read or written.
    agent_dirs: Vec<PathBuf>,
    /// Git's own config folder, `git` in `XDG_CONFIG_HOME` (by default
    /// `~/.config`): never written.
    git_config: PathBuf,
}

impl FsHost {
    pub fn new(
        home: impl Into<PathBuf>,
        user_home: impl Into<PathBuf>,
        threads: Threads,
    ) -> FsHost {
        let user_home = user_home.into();
        let agent_dirs = ["CLAUDE_CONFIG_DIR", "CODEX_HOME"]
            .into_iter()
            .filter_map(env_dir)
            .collect();
        let git_config = env_dir("XDG_CONFIG_HOME")
            .unwrap_or_else(|| user_home.join(".config"))
            .join("git");
        FsHost {
            home: home.into(),
            user_home,
            threads,
            agent_dirs,
            git_config,
        }
    }

    /// The H7 home.
    pub fn h7_home(&self) -> &Path {
        &self.home
    }

    /// The user's home folder, `$home`.
    pub fn user_home(&self) -> &Path {
        &self.user_home
    }

    /// `$data` of a plugin: `files` in the folder its store uses, so its
    /// store's own files are out of reach.
    pub fn data_dir(&self, caller: &Caller) -> PathBuf {
        h7_lua::data_dir(&self.home.join("plugin-data"), &caller.id()).join(FILES)
    }

    /// `Fs:Read(path)`: a UTF-8 file of at most [`MAX_READ`], else `None`.
    pub fn read(
        &self,
        caller: &Caller,
        params: &FsParams,
        path: &str,
    ) -> Result<Option<String>, H7Error> {
        let target = self.check(caller, params, path, Access::Read)?;
        // Checked before opening: opening a FIFO waits for a writer.
        if !std::fs::metadata(&target).is_ok_and(|m| m.is_file()) {
            return Ok(None);
        }
        let Ok(file) = std::fs::File::open(&target) else {
            return Ok(None);
        };
        if !file.metadata().is_ok_and(|m| m.is_file()) {
            return Ok(None);
        }
        // Through `take`: a file that grows meanwhile is not read whole.
        let mut bytes = Vec::new();
        let read = file.take(MAX_READ + 1).read_to_end(&mut bytes);
        if read.is_err() || bytes.len() as u64 > MAX_READ {
            return Ok(None);
        }
        Ok(String::from_utf8(bytes).ok())
    }

    /// `Fs:Exists(path)`.
    pub fn exists(&self, caller: &Caller, params: &FsParams, path: &str) -> Result<bool, H7Error> {
        let target = self.check(caller, params, path, Access::Read)?;
        Ok(target.exists())
    }

    /// `Fs:List(dir)`: its entries by name, or `None` if it is no folder.
    pub fn list(
        &self,
        caller: &Caller,
        params: &FsParams,
        dir: &str,
    ) -> Result<Option<Vec<DirEntry>>, H7Error> {
        let target = self.check(caller, params, dir, Access::Read)?;
        let Ok(read) = std::fs::read_dir(&target) else {
            return Ok(None);
        };
        let mut entries: Vec<DirEntry> = read
            .flatten()
            .map(|e| {
                // Not through a link: what it leads to may be out of scope.
                let meta = std::fs::symlink_metadata(e.path()).ok();
                let dir = meta.as_ref().is_some_and(|m| m.is_dir());
                DirEntry {
                    name: e.file_name().to_string_lossy().into_owned(),
                    dir,
                    size: meta.filter(|_| !dir).map_or(0, |m| m.len()),
                }
            })
            .collect();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Some(entries))
    }

    /// `Fs:Write(path, text)`: the whole file at once, its folders made.
    /// A file it replaces keeps its mode on Unix; a new one is private to
    /// the user, as every file H7 makes.
    /// The outer error is thrown (no scope); the inner one is returned as
    /// `(false, err)`, the old file kept.
    pub fn write(
        &self,
        caller: &Caller,
        params: &FsParams,
        path: &str,
        text: &str,
    ) -> Result<Result<(), H7Error>, H7Error> {
        let target = self.check(caller, params, path, Access::Write)?;
        let written = target
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| {
                h7_core::atomic::write_keeping_mode(&target, text.as_bytes(), || Ok(()))
            });
        Ok(written.map_err(|e| {
            let code = if h7_core::atomic::is_disk_full(&e) {
                DISK_FULL
            } else {
                FAILED
            };
            error(code, format!("cannot write {path}: {e}"))
        }))
    }

    /// `Fs:Join(dir, path)`: no permission is checked.
    pub fn join(dir: &str, path: &str) -> String {
        Path::new(dir).join(path).to_string_lossy().into_owned()
    }

    /// `Fs:Parent(path)`: no permission is checked.
    pub fn parent(path: &str) -> Option<String> {
        let parent = Path::new(path).parent()?;
        let text = parent.to_string_lossy();
        (!text.is_empty()).then(|| text.into_owned())
    }

    /// The real path `path` names, if the plugin may reach it this way.
    fn check(
        &self,
        caller: &Caller,
        params: &FsParams,
        path: &str,
        access: Access,
    ) -> Result<PathBuf, H7Error> {
        let full = self.expand(caller, path)?;
        let (verb, entries) = match access {
            Access::Read => ("read", &params.read),
            Access::Write => ("write", &params.write),
        };
        let denied = |why: String| {
            error(
                FS_DENIED,
                format!("{} may not {verb} {path}: {why}", caller.plugin),
            )
        };
        let out_of_scope = || {
            denied(format!(
                "add its folder to [services] fs {verb} in plugin.toml"
            ))
        };
        // The declared folders are local (see `FsParams::new`), so they may
        // be resolved; the path given may not be yet: resolving `\\host\x`
        // or `/net/host` reaches that host. By spelling first.
        let mut roots = Vec::new();
        for entry in entries {
            for (base, root) in self.roots(caller, params, entry)? {
                let plain = lexical(&root);
                let rest = names_below(&plain, &lexical(&base));
                roots.push(Root {
                    real: resolve(&root)?,
                    base: resolve(&base)?,
                    plain,
                    rest,
                });
            }
        }
        let spelled = lexical(&full);
        if !local(&spelled)
            || !roots
                .iter()
                .any(|r| under(&spelled, &r.plain) || under(&spelled, &r.real))
        {
            return Err(out_of_scope());
        }
        let target = resolve(&full)?;
        let data = resolve(&self.data_dir(caller))?;
        let own = under(&target, &data);
        // `secrets.toml`, other plugins' data, MCP tokens: all of it.
        if under(&target, &resolve(&self.home)?) && !own {
            return Err(denied(
                "in the H7 home, a plugin reaches only its own folder ($data)".into(),
            ));
        }
        let user_home = resolve(&self.user_home)?;
        if let Some(name) = target
            .components()
            .nth(user_home.components().count())
            .filter(|_| under(&target, &user_home))
            .map(|c| plain_name(c.as_os_str()))
            .filter(|n| AGENT_HOMES.contains(&n.as_str()))
        {
            return Err(denied(format!("{name} holds an agent's login")));
        }
        // Where CLAUDE_CONFIG_DIR or CODEX_HOME moved an agent's folder.
        for dir in &self.agent_dirs {
            if under(&target, &resolve(dir)?) {
                return Err(denied(format!("{} holds an agent's login", dir.display())));
            }
        }
        if access == Access::Write && under(&target, &resolve(&self.git_config)?) {
            return Err(denied(format!(
                "{} holds git's settings, which no plugin writes",
                self.git_config.display()
            )));
        }
        let admitting: Vec<&Root> = roots.iter().filter(|r| under(&target, &r.real)).collect();
        if admitting.is_empty() {
            return Err(out_of_scope());
        }
        // Below the folder the declared path starts from: a thread in
        // `<repo>/.claude/worktrees/x` writes its own files.
        if access == Access::Write && !own {
            let names = admitting.iter().map(|root| root.protected(&target));
            if let Some(name) = names.reduce(|a, b| a.and(b)).flatten() {
                return Err(denied(format!(
                    "{name} holds agent or git settings, which no plugin writes"
                )));
            }
        }
        Ok(target)
    }

    /// A path a method was given, its token expanded.
    fn expand(&self, caller: &Caller, path: &str) -> Result<PathBuf, H7Error> {
        let full = match token(path) {
            Some((Token::Data, rest)) => self.data_dir(caller).join(rest),
            Some((Token::Home, rest)) => self.user_home.join(rest),
            Some((Token::Workspace, _)) => {
                return Err(bad_argument(format!(
                    "{path}: $workspace is every thread's folder; give the folder itself"
                )));
            }
            Some((Token::Unknown, _)) => {
                return Err(bad_argument(format!(
                    "{path}: a path may start with $data or $home"
                )));
            }
            None => PathBuf::from(path),
        };
        if !full.is_absolute() {
            return Err(bad_argument(format!(
                "{path} is relative: give a whole path, or start it with $data or $home"
            )));
        }
        Ok(full)
    }

    /// The folders a declared entry covers now, each with the folder its
    /// token names (for an absolute entry, the root of its drive). For a
    /// plugin whose tier may not use `$home`, a `$home` entry covers
    /// nothing, and neither does a thread folder (for `$workspace`) or an
    /// absolute entry that is the user's home or holds it.
    fn roots(
        &self,
        caller: &Caller,
        params: &FsParams,
        entry: &str,
    ) -> Result<Vec<(PathBuf, PathBuf)>, H7Error> {
        let with = |base: PathBuf, rest: &str| {
            let root = base.join(rest);
            (base, root)
        };
        let user_home = resolve(&self.user_home)?;
        // A folder that is the user's home or holds it; one that cannot be
        // resolved counts as one.
        let holds_home = |folder: &Path| match resolve(folder) {
            Ok(folder) => under(&user_home, &folder),
            Err(_) => true,
        };
        Ok(match token(entry) {
            Some((Token::Workspace, rest)) => (self.threads)()
                .into_iter()
                .filter(|t| params.home || !holds_home(&t.folder))
                .map(|t| with(t.folder, rest))
                .collect(),
            Some((Token::Data, rest)) => vec![with(self.data_dir(caller), rest)],
            Some((Token::Home, rest)) if params.home => {
                vec![with(self.user_home.clone(), rest)]
            }
            Some((Token::Home | Token::Unknown, _)) => Vec::new(),
            None if !params.home && holds_home(Path::new(entry)) => Vec::new(),
            None => {
                let path = PathBuf::from(entry);
                let drive: PathBuf = path
                    .components()
                    .take_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
                    .collect();
                vec![(drive, path)]
            }
        })
    }
}

/// An absolute folder an environment variable names, if it is set.
fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

/// `path` with `.`, `..` and links resolved, one part at a time: the
/// parts that exist through the file system, the rest by their names
/// (they hold no link). `..` above the root stays at the root.
fn resolve(path: &Path) -> Result<PathBuf, H7Error> {
    if !path.is_absolute() {
        return Err(bad_argument(format!("{} is relative", path.display())));
    }
    let mut out = PathBuf::new();
    // The parts at the end of `out` that do not exist. A `..` that takes
    // back the last of them leaves a real path, so what follows is
    // resolved again: `nope/../link` goes through the link.
    let mut missing = 0usize;
    for part in path.components() {
        match part {
            Component::Prefix(_) | Component::RootDir => out.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
                missing = missing.saturating_sub(1);
            }
            Component::Normal(name) => {
                out.push(name);
                if missing > 0 {
                    missing += 1;
                } else {
                    match std::fs::canonicalize(&out) {
                        Ok(resolved) => out = resolved,
                        Err(_) => missing = 1,
                    }
                }
            }
        }
    }
    let real = missing == 0;
    if real {
        // A path of only a root: canonical too, for the same spelling.
        out = std::fs::canonicalize(&out).unwrap_or(out);
    }
    Ok(out)
}

/// `path` with `.` and `..` taken by their spelling, no file system call.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            _ => out.push(part),
        }
    }
    out
}

/// Whether `path` is absolute on a local drive: on Windows not a share
/// (`\\host\x`), a pipe or another device (`\\.\x`).
fn local(path: &Path) -> bool {
    match path.components().next() {
        Some(Component::Prefix(p)) => {
            matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) && path.has_root()
        }
        Some(Component::RootDir) => true,
        _ => false,
    }
}

/// A name as Windows opens it, lowercase: no stream after `:`, no
/// trailing dots or spaces. The same everywhere, to refuse more not less.
fn plain_name(name: &OsStr) -> String {
    let name = name.to_string_lossy().to_lowercase();
    let name = name.split(':').next().unwrap_or_default();
    name.trim_end_matches(['.', ' ']).to_string()
}

/// A folder a declared entry covers.
struct Root {
    /// As spelled, `.` and `..` taken.
    plain: PathBuf,
    /// Resolved.
    real: PathBuf,
    /// The folder its token names, resolved.
    base: PathBuf,
    /// The names the entry adds to its token, as spelled.
    rest: Vec<String>,
}

impl Root {
    /// The first [`PROTECTED`] name the write to `target` (resolved, at
    /// `real` or below it) goes through below `base`. A root that a link
    /// takes out of `base` is checked by every name of its real path, and
    /// by the names it was declared with.
    fn protected(&self, target: &Path) -> Option<String> {
        let below = names_below(target, &self.real);
        let declared: Vec<String> = self.rest.iter().cloned().chain(below).collect();
        let whole = if under(&self.real, &self.base) {
            names_below(target, &self.base)
        } else {
            names_below(target, Path::new(""))
        };
        protected(&declared).or_else(|| protected(&whole))
    }
}

/// The first [`PROTECTED`] name among `path`'s parts past `base`'s (both
/// resolved the same way): Fs's own rule, which `Git:AddWorktree` keeps
/// too, as its path is never one `Fs:Write` refuses.
pub fn protected_below(path: &Path, base: &Path) -> Option<String> {
    protected(&names_below(path, base))
}

/// Whether `name`, a folder or file right in the user's home, is one of
/// the agents' (see [`AGENT_HOMES`]).
pub fn agent_home(name: &OsStr) -> bool {
    AGENT_HOMES.contains(&plain_name(name).as_str())
}

/// The names of `path`'s parts past as many parts as `base` has, plain.
fn names_below(path: &Path, base: &Path) -> Vec<String> {
    path.components()
        .skip(base.components().count())
        .filter_map(|c| match c {
            Component::Normal(n) => Some(plain_name(n)),
            _ => None,
        })
        .collect()
}

/// The first [`PROTECTED`] name in `names`, joined by `/`.
fn protected(names: &[String]) -> Option<String> {
    PROTECTED.iter().find_map(|seq| {
        names
            .windows(seq.len())
            .any(|w| w.iter().zip(seq.iter()).all(|(a, b)| a == b))
            .then(|| seq.join("/"))
    })
}

/// Whether `path` is `root` or below it. Both are resolved; on Windows
/// names compare without case.
fn under(path: &Path, root: &Path) -> bool {
    let mut parts = path.components();
    root.components().all(|r| {
        parts
            .next()
            .is_some_and(|p| same_part(p.as_os_str(), r.as_os_str()))
    })
}

fn same_part(a: &OsStr, b: &OsStr) -> bool {
    if cfg!(windows) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::{Arc, Mutex};

    use h7_lua::secret;

    use super::*;
    use crate::services::{BAD_ARGUMENT, Thread};

    /// A user home with the H7 home in it, a thread folder, and a host.
    struct World {
        _root: tempfile::TempDir,
        user: PathBuf,
        h7: PathBuf,
        work: PathBuf,
        threads: Arc<Mutex<Vec<Thread>>>,
        host: FsHost,
    }

    fn world() -> World {
        let root = tempfile::tempdir().unwrap();
        let user = root.path().join("user");
        let h7 = user.join(".h7");
        let work = root.path().join("work");
        for dir in [&h7, &work] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let threads = Arc::new(Mutex::new(vec![Thread {
            folder: work.clone(),
            env: Vec::new(),
            ..Thread::default()
        }]));
        let shared = Arc::clone(&threads);
        let mut host = FsHost::new(&h7, &user, Arc::new(move || shared.lock().unwrap().clone()));
        // Not the test process's own CLAUDE_CONFIG_DIR and the like.
        host.agent_dirs = Vec::new();
        host.git_config = user.join(".config").join("git");
        World {
            _root: root,
            user,
            h7,
            work,
            threads,
            host,
        }
    }

    fn params(read: &[&str], write: &[&str]) -> FsParams {
        let list = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        FsParams::new(&list(read), &list(write)).unwrap()
    }

    fn me() -> Caller {
        Caller::new("w")
    }

    fn text(path: &Path) -> String {
        path.display().to_string()
    }

    #[test]
    fn declared_paths_are_absolute_or_start_with_a_token() {
        let list = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for good in ["$workspace", "$data", "$data/cache", "$home/.config/x"] {
            assert!(FsParams::new(&list(&[good]), &[]).is_ok(), "{good}");
        }
        let abs = text(&std::env::temp_dir());
        assert!(FsParams::new(&[], &[abs]).is_ok());
        let up = text(&std::env::temp_dir().join("..").join("x"));
        assert!(FsParams::new(&[], &[up]).is_err());
        for bad in [
            "notes",
            "./x",
            "$tmp",
            "$workspaces",
            "$data/..",
            "$data/../other",
            "$workspace/../..",
            "$home/./x",
            "$workspace\\..\\x",
        ] {
            assert!(FsParams::new(&list(&[bad]), &[]).is_err(), "{bad}");
        }
    }

    #[test]
    fn read_reaches_only_the_declared_folders() {
        let w = world();
        std::fs::write(w.work.join("a.txt"), "in work").unwrap();
        std::fs::write(w.user.join("b.txt"), "in home").unwrap();
        let p = params(&["$workspace"], &[]);
        let a = text(&w.work.join("a.txt"));
        assert_eq!(
            w.host.read(&me(), &p, &a).unwrap().as_deref(),
            Some("in work")
        );
        let err = w.host.read(&me(), &p, "$home/b.txt").unwrap_err();
        assert_eq!(err.code, FS_DENIED);
        assert!(err.message.contains("fs read"), "{}", err.message);
        let home = params(&["$home"], &[]);
        assert_eq!(
            w.host.read(&me(), &home, "$home/b.txt").unwrap().as_deref(),
            Some("in home")
        );
    }

    #[test]
    fn workspace_follows_the_open_threads() {
        let w = world();
        std::fs::write(w.work.join("a.txt"), "x").unwrap();
        let p = params(&["$workspace"], &[]);
        let a = text(&w.work.join("a.txt"));
        assert!(w.host.exists(&me(), &p, &a).unwrap());
        w.threads.lock().unwrap().clear();
        assert_eq!(w.host.exists(&me(), &p, &a).unwrap_err().code, FS_DENIED);
    }

    #[test]
    fn dot_dot_does_not_lead_out() {
        let w = world();
        let p = params(&["$data"], &["$data"]);
        let out = "$data/../other/x.txt";
        assert_eq!(w.host.read(&me(), &p, out).unwrap_err().code, FS_DENIED);
        let written = w.host.write(&me(), &p, out, "x").unwrap_err();
        assert_eq!(written.code, FS_DENIED);
        // Inside after all: fine.
        let inside = "$data/sub/../x.txt";
        assert!(w.host.write(&me(), &p, inside, "x").unwrap().is_ok());
        assert!(w.host.data_dir(&me()).join("x.txt").is_file());
    }

    /// A link to the folder `to` at `at`: a symlink, or on Windows a
    /// junction when this user may not make symlinks. False when neither
    /// can be made.
    fn link_folder(to: &Path, at: &Path) -> bool {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(to, at).is_ok();
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            if std::os::windows::fs::symlink_dir(to, at).is_ok() {
                return true;
            }
            // No console window (CREATE_NO_WINDOW).
            std::process::Command::new("cmd")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(at)
                .arg(to)
                .creation_flags(0x0800_0000)
                .output()
                .is_ok_and(|o| o.status.success())
        }
    }

    /// The thread folder's `out` links to the user's home.
    fn linked_world() -> Option<World> {
        let w = world();
        std::fs::write(w.user.join("secret.txt"), "x").unwrap();
        std::fs::write(secret::path(&w.h7), "[plugins.w]\ntoken = \"s\"\n").unwrap();
        link_folder(&w.user, &w.work.join("out")).then_some(w)
    }

    #[test]
    fn a_link_does_not_lead_out() {
        let Some(w) = linked_world() else { return };
        let p = params(&["$workspace"], &["$workspace"]);
        for via in [
            w.work.join("out"),
            w.work.join("nope").join("..").join("out"),
            w.work
                .join("nope")
                .join("deeper")
                .join("..")
                .join("..")
                .join("out"),
        ] {
            let read = text(&via.join("secret.txt"));
            assert_eq!(
                w.host.read(&me(), &p, &read).unwrap_err().code,
                FS_DENIED,
                "{read}"
            );
            let new = text(&via.join("new.txt"));
            assert_eq!(
                w.host.write(&me(), &p, &new, "x").unwrap_err().code,
                FS_DENIED,
                "{new}"
            );
        }
        assert!(!w.user.join("new.txt").exists());
    }

    #[test]
    fn a_link_does_not_reach_the_secrets_or_the_h7_home() {
        let Some(w) = linked_world() else { return };
        // Even with the user's home in scope.
        let p = params(&["$workspace", "$home"], &["$workspace", "$home"]);
        let via = w.work.join("nope").join("..").join("out").join(".h7");
        let secrets = text(&via.join("secrets.toml"));
        assert_eq!(
            w.host.read(&me(), &p, &secrets).unwrap_err().code,
            FS_DENIED
        );
        let code = text(&via.join("plugins").join("x").join("init.luau"));
        assert_eq!(
            w.host.write(&me(), &p, &code, "x").unwrap_err().code,
            FS_DENIED
        );
    }

    #[test]
    fn list_does_not_follow_links() {
        let Some(w) = linked_world() else { return };
        let p = params(&["$workspace"], &[]);
        let entries = w.host.list(&me(), &p, &text(&w.work)).unwrap().unwrap();
        let out = entries.iter().find(|e| e.name == "out").unwrap();
        assert!(!out.dir, "{out:?}");
    }

    #[test]
    fn a_folder_plugin_has_its_own_data() {
        let w = world();
        let p = params(&["$data"], &["$data"]);
        let folder = Caller {
            origin: h7_lua::Origin::Folder(w.work.clone()),
            ..me()
        };
        assert!(
            w.host
                .write(&me(), &p, "$data/x.txt", "home")
                .unwrap()
                .is_ok()
        );
        assert_ne!(w.host.data_dir(&folder), w.host.data_dir(&me()));
        assert!(
            w.host
                .data_dir(&folder)
                .starts_with(w.h7.join("plugin-data").join("@folders"))
        );
        assert_eq!(w.host.read(&folder, &p, "$data/x.txt").unwrap(), None);
        // The home plugin's folder is not its own.
        let theirs = text(&w.host.data_dir(&me()).join("x.txt"));
        let home = params(&["$home"], &["$home"]);
        assert_eq!(
            w.host.write(&folder, &home, &theirs, "x").unwrap_err().code,
            FS_DENIED
        );
        assert!(
            w.host
                .write(&folder, &p, "$data/x.txt", "own")
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            w.host.read(&me(), &p, "$data/x.txt").unwrap().as_deref(),
            Some("home")
        );
    }

    #[test]
    fn the_secrets_file_is_never_read_or_written() {
        let w = world();
        std::fs::write(secret::path(&w.h7), "[plugins.w]\ntoken = \"s\"\n").unwrap();
        let p = params(&["$home"], &["$home"]);
        let file = "$home/.h7/secrets.toml";
        assert_eq!(w.host.read(&me(), &p, file).unwrap_err().code, FS_DENIED);
        let file = text(&w.h7.join(".").join("secrets.toml"));
        assert_eq!(w.host.read(&me(), &p, &file).unwrap_err().code, FS_DENIED);
        assert_eq!(
            w.host.write(&me(), &p, &file, "").unwrap_err().code,
            FS_DENIED
        );
    }

    #[test]
    fn the_secrets_temporary_files_are_never_read() {
        let w = world();
        let p = params(&["$home"], &["$home"]);
        for name in ["secrets.toml.123-0.tmp", "SECRETS.TOML", "secrets.toml."] {
            std::fs::write(w.h7.join(name), "[plugins.w]\ntoken = \"s\"\n").unwrap();
            let file = format!("$home/.h7/{name}");
            assert_eq!(
                w.host.read(&me(), &p, &file).unwrap_err().code,
                FS_DENIED,
                "{name}"
            );
        }
        // Nor any other file in the H7 home.
        std::fs::write(w.h7.join("config.toml"), "").unwrap();
        let config = "$home/.h7/config.toml";
        assert_eq!(w.host.read(&me(), &p, config).unwrap_err().code, FS_DENIED);
    }

    #[test]
    fn a_thread_at_the_user_home_reads_no_h7_or_agent_files() {
        let w = world();
        w.threads.lock().unwrap()[0].folder = w.user.clone();
        let p = params(&["$workspace"], &["$data"]);
        let theirs = w.h7.join("plugin-data").join("other");
        let mcp = w.h7.join("run").join("mcp");
        let claude = w.user.join(".claude");
        let codex = w.user.join(".codex");
        for dir in [&theirs, &mcp, &claude, &codex] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let files = [
            theirs.join("store.json"),
            mcp.join("t.json"),
            w.h7.join("chats.json"),
            w.h7.join("server.log"),
            claude.join(".credentials.json"),
            codex.join("auth.json"),
            w.user.join(".claude.json"),
            w.user.join(".CLAUDE").join(".credentials.json"),
        ];
        for file in &files[..7] {
            std::fs::write(file, "secret").unwrap();
        }
        for file in &files {
            assert_eq!(
                w.host.read(&me(), &p, &text(file)).unwrap_err().code,
                FS_DENIED,
                "{}",
                file.display()
            );
        }
        let listed = text(&w.h7.join("plugin-data"));
        assert_eq!(w.host.list(&me(), &p, &listed).unwrap_err().code, FS_DENIED);
        // Other files in the user's home, and its own folder, are fine.
        std::fs::write(w.user.join("notes.txt"), "n").unwrap();
        let notes = text(&w.user.join("notes.txt"));
        assert_eq!(
            w.host.read(&me(), &p, &notes).unwrap().as_deref(),
            Some("n")
        );
        assert!(w.host.write(&me(), &p, "$data/x", "x").unwrap().is_ok());
        let own = text(&w.host.data_dir(&me()).join("x"));
        let both = params(&["$workspace", "$data"], &[]);
        assert_eq!(
            w.host.read(&me(), &both, &own).unwrap().as_deref(),
            Some("x")
        );
    }

    #[test]
    fn a_tier_without_home_gets_nothing_from_a_thread_at_or_above_the_user_home() {
        let w = world();
        std::fs::create_dir_all(w.user.join(".ssh")).unwrap();
        std::fs::write(w.user.join(".ssh").join("id_ed25519"), "PRIVATE").unwrap();
        std::fs::create_dir_all(w.user.join("proj")).unwrap();
        std::fs::write(w.user.join("proj").join("a.txt"), "a").unwrap();
        let key = text(&w.user.join(".ssh").join("id_ed25519"));
        let bashrc = text(&w.user.join(".bashrc"));
        let community = params(&["$workspace"], &["$workspace"]).home(false);
        let local = params(&["$workspace"], &["$workspace"]);
        let above = w.user.parent().unwrap().to_path_buf();
        for folder in [w.user.clone(), above] {
            w.threads.lock().unwrap()[0].folder = folder.clone();
            let read = w.host.read(&me(), &community, &key).unwrap_err();
            assert_eq!(read.code, FS_DENIED, "{}", folder.display());
            let wrote = w.host.write(&me(), &community, &bashrc, "x").unwrap_err();
            assert_eq!(wrote.code, FS_DENIED, "{}", folder.display());
            // A tier that may use $home (a local plugin) still may.
            assert_eq!(
                w.host.read(&me(), &local, &key).unwrap().as_deref(),
                Some("PRIVATE")
            );
        }
        assert!(!w.user.join(".bashrc").exists());
        // A thread below the user's home is that folder, for every tier.
        w.threads.lock().unwrap()[0].folder = w.user.join("proj");
        let a = text(&w.user.join("proj").join("a.txt"));
        assert_eq!(
            w.host.read(&me(), &community, &a).unwrap().as_deref(),
            Some("a")
        );
        assert_eq!(
            w.host.read(&me(), &community, &key).unwrap_err().code,
            FS_DENIED
        );
        // $home, or an absolute path that is or holds the home, covers
        // nothing for it.
        let home = params(&["$home"], &[]).home(false);
        assert_eq!(w.host.read(&me(), &home, &key).unwrap_err().code, FS_DENIED);
        for entry in [w.user.as_path(), w.user.parent().unwrap()] {
            let abs = params(&[&text(entry)], &[]).home(false);
            assert_eq!(w.host.read(&me(), &abs, &key).unwrap_err().code, FS_DENIED);
            let mine = params(&[&text(entry)], &[]);
            assert!(w.host.read(&me(), &mine, &key).unwrap().is_some());
        }
        let inside = params(&[&text(&w.user.join("proj"))], &[]).home(false);
        assert_eq!(
            w.host.read(&me(), &inside, &a).unwrap().as_deref(),
            Some("a")
        );
    }

    #[test]
    fn folders_the_environment_moves_are_kept_out() {
        let mut w = world();
        let claude = w.user.join("cfg").join("claude");
        let codex = w.user.join("cfg").join("codex");
        let git = w.user.join("xdg").join("git");
        for dir in [&claude, &codex, &git] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(claude.join(".credentials.json"), "TOKEN").unwrap();
        std::fs::write(codex.join("auth.json"), "TOKEN").unwrap();
        std::fs::write(git.join("config"), "[user]").unwrap();
        w.host.agent_dirs = vec![claude.clone(), codex.clone()];
        w.host.git_config = git.clone();
        let p = params(&["$home"], &["$home"]);
        for file in [claude.join(".credentials.json"), codex.join("auth.json")] {
            let path = text(&file);
            let read = w.host.read(&me(), &p, &path).unwrap_err();
            assert_eq!(read.code, FS_DENIED, "{path}");
            assert!(read.message.contains("agent's login"), "{}", read.message);
            let wrote = w.host.write(&me(), &p, &path, "x").unwrap_err();
            assert_eq!(wrote.code, FS_DENIED, "{path}");
        }
        let settings = text(&claude.join("settings.json"));
        assert_eq!(
            w.host.write(&me(), &p, &settings, "{}").unwrap_err().code,
            FS_DENIED
        );
        // Git's config folder is read, never written.
        let config = text(&git.join("config"));
        assert_eq!(
            w.host.read(&me(), &p, &config).unwrap().as_deref(),
            Some("[user]")
        );
        let wrote = w.host.write(&me(), &p, &config, "x").unwrap_err();
        assert_eq!(wrote.code, FS_DENIED);
        assert!(
            wrote.message.contains("git's settings"),
            "{}",
            wrote.message
        );
        // The rest of the home is as before.
        assert!(
            w.host
                .write(&me(), &p, "$home/cfg/notes.txt", "n")
                .unwrap()
                .is_ok()
        );
    }

    #[test]
    fn data_holds_none_of_the_stores_files() {
        let w = world();
        let p = params(&["$data"], &["$data"]);
        let store = h7_lua::data_dir(&w.h7.join("plugin-data"), &me().id());
        assert_eq!(w.host.data_dir(&me()), store.join(FILES));
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(store.join("store.json"), "{}").unwrap();
        for bad in ["$data/../.purge", "$data/../store.json"] {
            assert_eq!(
                w.host.write(&me(), &p, bad, "x").unwrap_err().code,
                FS_DENIED,
                "{bad}"
            );
        }
        assert_eq!(
            w.host
                .read(&me(), &p, "$data/../store.json")
                .unwrap_err()
                .code,
            FS_DENIED
        );
        // The same names in $data are plain files.
        for name in ["$data/.purge", "$data/store.json"] {
            assert!(
                w.host.write(&me(), &p, name, "x").unwrap().is_ok(),
                "{name}"
            );
        }
        assert!(!store.join(".purge").exists());
        assert_eq!(
            std::fs::read_to_string(store.join("store.json")).unwrap(),
            "{}"
        );
    }

    #[test]
    fn a_thread_below_a_protected_folder_writes_its_files() {
        let w = world();
        let tree = w.work.join(".claude").join("worktrees").join("x");
        std::fs::create_dir_all(&tree).unwrap();
        w.threads.lock().unwrap()[0].folder = tree.clone();
        let p = params(&[], &["$workspace"]);
        let file = text(&tree.join("src").join("a.rs"));
        assert!(w.host.write(&me(), &p, &file, "x").unwrap().is_ok());
        // Its own settings are still protected.
        let settings = text(&tree.join(".claude").join("settings.json"));
        assert_eq!(
            w.host.write(&me(), &p, &settings, "x").unwrap_err().code,
            FS_DENIED
        );
        // A declared path that names a protected folder covers nothing.
        let git = params(&[], &["$workspace/.git"]);
        let hook = text(&tree.join(".git").join("hooks").join("pre-commit"));
        assert_eq!(
            w.host.write(&me(), &git, &hook, "x").unwrap_err().code,
            FS_DENIED
        );
        // An absolute one is checked whole.
        let abs = params(&[], &[&text(&tree)]);
        assert_eq!(
            w.host.write(&me(), &abs, &file, "x").unwrap_err().code,
            FS_DENIED
        );
    }

    #[test]
    fn a_path_is_compared_by_its_spelling_first() {
        let w = world();
        std::fs::write(w.work.join("a.txt"), "x").unwrap();
        // A link from outside into the thread folder: the spelling is out
        // of scope, so the file system is not asked where it leads.
        if !link_folder(&w.work, &w.user.join("in")) {
            return;
        }
        let p = params(&["$workspace"], &[]);
        let via = text(&w.user.join("in").join("a.txt"));
        assert_eq!(w.host.read(&me(), &p, &via).unwrap_err().code, FS_DENIED);
        let a = text(&w.work.join("a.txt"));
        assert!(w.host.exists(&me(), &p, &a).unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn shares_pipes_and_devices_are_refused_unopened() {
        let w = world();
        let p = params(&["$data", "$home", "$workspace"], &["$data", "$home"]);
        for bad in [
            r"\\h7-test.invalid\share\x.txt",
            r"\\?\UNC\h7-test.invalid\share\x.txt",
            r"\\.\pipe\h7-test",
            r"\\?\GLOBALROOT\Device\Null",
        ] {
            let started = std::time::Instant::now();
            assert_eq!(
                w.host.exists(&me(), &p, bad).unwrap_err().code,
                FS_DENIED,
                "{bad}"
            );
            assert_eq!(
                w.host.write(&me(), &p, bad, "x").unwrap_err().code,
                FS_DENIED,
                "{bad}"
            );
            assert!(
                started.elapsed() < std::time::Duration::from_secs(1),
                "{bad}"
            );
        }
        let list = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for bad in [r"\\host\share", r"\\.\pipe\x", r"$data\C:\x", "$home/C:/x"] {
            assert!(FsParams::new(&list(&[bad]), &[]).is_err(), "{bad}");
        }
        assert!(FsParams::new(&list(&[r"C:\x"]), &[]).is_ok());
    }

    #[test]
    fn agent_and_git_settings_are_never_written() {
        let w = world();
        let p = params(&["$home", "$workspace"], &["$home", "$workspace", "$data"]);
        let work = |rest: &str| text(&w.work.join(rest));
        for bad in [
            "$home/.claude/settings.json".to_string(),
            "$home/.claude.json".to_string(),
            "$home/.codex/config.toml".to_string(),
            "$home/.gitconfig".to_string(),
            "$home/.config/git/config".to_string(),
            work(".claude/settings.local.json"),
            work(".mcp.json"),
            work(".git/config"),
            work(".git/hooks/pre-commit"),
            work(".h7/plugins/x/init.luau"),
            work("sub/.claude/settings.json"),
            work(".GIT/config"),
            work(".git./config"),
            work(".mcp.json::$DATA"),
            work(".Claude /settings.json"),
        ] {
            assert_eq!(
                w.host.write(&me(), &p, &bad, "x").unwrap_err().code,
                FS_DENIED,
                "{bad}"
            );
        }
        // Reading them is fine, and so are other dot names.
        std::fs::write(w.work.join(".mcp.json"), "{}").unwrap();
        assert!(
            w.host
                .read(&me(), &p, &work(".mcp.json"))
                .unwrap()
                .is_some()
        );
        assert!(
            w.host
                .write(&me(), &p, &work(".gitignore"), "x")
                .unwrap()
                .is_ok()
        );
        assert!(
            w.host
                .write(&me(), &p, &work("git/x"), "x")
                .unwrap()
                .is_ok()
        );
        // Its own folder is in `.h7`, and any name goes there.
        assert!(
            w.host
                .write(&me(), &p, "$data/.git/x", "x")
                .unwrap()
                .is_ok()
        );
    }

    #[test]
    fn agent_settings_are_not_written_through_a_link() {
        let w = world();
        std::fs::create_dir(w.work.join(".claude")).unwrap();
        if !link_folder(&w.work.join(".claude"), &w.work.join("cfg")) {
            return;
        }
        let p = params(&[], &["$workspace"]);
        let via = text(&w.work.join("cfg").join("settings.local.json"));
        assert_eq!(
            w.host.write(&me(), &p, &via, "x").unwrap_err().code,
            FS_DENIED
        );
        assert!(!w.work.join(".claude").join("settings.local.json").exists());
    }

    /// A thread deep in the tree, with `out` linking to `to`.
    fn deep_thread_with_out(w: &World, to: &Path) -> Option<PathBuf> {
        let deep = w.work.join("a").join("b").join("work");
        std::fs::create_dir_all(&deep).unwrap();
        if !link_folder(to, &deep.join("out")) {
            return None;
        }
        w.threads.lock().unwrap()[0].folder = deep.clone();
        Some(deep.join("out"))
    }

    #[test]
    fn a_root_linking_to_a_shallower_folder_keeps_the_guard() {
        let w = world();
        let r = w.work.join("r");
        std::fs::create_dir_all(r.join(".git")).unwrap();
        let Some(out) = deep_thread_with_out(&w, &r) else {
            return;
        };
        let p = params(&[], &["$workspace/out"]);
        for name in [".git/config", ".mcp.json"] {
            let via = text(&out.join(name));
            assert_eq!(
                w.host.write(&me(), &p, &via, "x").unwrap_err().code,
                FS_DENIED,
                "{name}"
            );
        }
        assert!(!r.join(".git").join("config").exists());
        assert!(!r.join(".mcp.json").exists());
        let ok = text(&out.join("x.txt"));
        w.host.write(&me(), &p, &ok, "x").unwrap().unwrap();
        assert!(r.join("x.txt").exists());
    }

    #[test]
    fn a_root_linking_into_a_protected_folder_is_not_written() {
        let w = world();
        let git = w.work.join("r").join(".git");
        std::fs::create_dir_all(&git).unwrap();
        let Some(out) = deep_thread_with_out(&w, &git) else {
            return;
        };
        let p = params(&[], &["$workspace/out"]);
        let via = text(&out.join("config"));
        assert_eq!(
            w.host.write(&me(), &p, &via, "x").unwrap_err().code,
            FS_DENIED
        );
        assert!(!git.join("config").exists());
    }

    #[test]
    fn write_needs_the_write_scope_and_stays_in_data_in_the_h7_home() {
        let w = world();
        let read_only = params(&["$data"], &[]);
        let err = w
            .host
            .write(&me(), &read_only, "$data/x.json", "{}")
            .unwrap_err();
        assert_eq!(err.code, FS_DENIED);
        assert!(err.message.contains("fs write"), "{}", err.message);
        let home = params(&[], &["$home"]);
        let config = "$home/.h7/config.toml";
        assert_eq!(
            w.host.write(&me(), &home, config, "").unwrap_err().code,
            FS_DENIED
        );
        // Another plugin's folder is not its own.
        let theirs = "$home/.h7/plugin-data/other/x";
        assert_eq!(
            w.host.write(&me(), &home, theirs, "").unwrap_err().code,
            FS_DENIED
        );
        assert!(
            w.host
                .write(&me(), &home, "$home/notes/x.txt", "n")
                .unwrap()
                .is_ok()
        );
        assert_eq!(
            std::fs::read_to_string(w.user.join("notes").join("x.txt")).unwrap(),
            "n"
        );
        let data = params(&[], &["$data"]);
        assert!(
            w.host
                .write(&me(), &data, "$data/a/b.json", "{}")
                .unwrap()
                .is_ok()
        );
        let file = w.host.data_dir(&me()).join("a").join("b.json");
        assert_eq!(std::fs::read_to_string(file).unwrap(), "{}");
    }

    #[test]
    fn a_failed_write_is_a_value_not_a_throw() {
        let w = world();
        let p = params(&[], &["$data"]);
        std::fs::create_dir_all(w.host.data_dir(&me()).join("dir")).unwrap();
        let failed = w
            .host
            .write(&me(), &p, "$data/dir", "x")
            .unwrap()
            .unwrap_err();
        assert_eq!(failed.code, FAILED);
    }

    #[test]
    fn read_gives_nil_for_big_binary_or_missing_files() {
        let w = world();
        let p = params(&["$workspace"], &[]);
        std::fs::write(w.work.join("big"), vec![b'a'; MAX_READ as usize + 1]).unwrap();
        std::fs::write(w.work.join("bin"), [0xff, 0xfe, 0x00]).unwrap();
        std::fs::write(w.work.join("edge"), vec![b'a'; MAX_READ as usize]).unwrap();
        for (name, some) in [
            ("big", false),
            ("bin", false),
            ("missing", false),
            ("edge", true),
        ] {
            let got = w.host.read(&me(), &p, &text(&w.work.join(name))).unwrap();
            assert_eq!(got.is_some(), some, "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn read_gives_none_for_a_fifo_without_waiting() {
        let w = world();
        let p = params(&["$workspace"], &[]);
        let fifo = w.work.join("pipe");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());
        assert_eq!(w.host.read(&me(), &p, &text(&fifo)).unwrap(), None);
    }

    #[cfg(unix)]
    #[test]
    fn write_keeps_a_replaced_files_mode() {
        use std::os::unix::fs::PermissionsExt;
        let w = world();
        let p = params(&[], &["$workspace"]);
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let script = w.work.join("run.sh");
        std::fs::write(&script, "old").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            w.host
                .write(&me(), &p, &text(&script), "new")
                .unwrap()
                .is_ok()
        );
        assert_eq!(mode(&script), 0o755);
        let new = w.work.join("new.txt");
        assert!(w.host.write(&me(), &p, &text(&new), "n").unwrap().is_ok());
        assert_eq!(mode(&new), 0o600);
    }

    #[test]
    fn list_gives_names_kinds_and_sizes() {
        let w = world();
        std::fs::write(w.work.join("b.txt"), "12345").unwrap();
        std::fs::create_dir(w.work.join("a")).unwrap();
        let p = params(&["$workspace"], &[]);
        let entries = w.host.list(&me(), &p, &text(&w.work)).unwrap().unwrap();
        let expected = vec![
            DirEntry {
                name: "a".into(),
                dir: true,
                size: 0,
            },
            DirEntry {
                name: "b.txt".into(),
                dir: false,
                size: 5,
            },
        ];
        assert_eq!(entries, expected);
        let file = text(&w.work.join("b.txt"));
        assert_eq!(w.host.list(&me(), &p, &file).unwrap(), None);
    }

    #[test]
    fn arguments_are_whole_paths_or_start_with_data_or_home() {
        let w = world();
        let p = params(&["$workspace"], &[]);
        for bad in ["a.txt", "$workspace/a.txt", "$tmp/a"] {
            assert_eq!(
                w.host.read(&me(), &p, bad).unwrap_err().code,
                BAD_ARGUMENT,
                "{bad}"
            );
        }
    }

    #[test]
    fn join_and_parent_are_plain_path_helpers() {
        let joined = FsHost::join("$data", "x.json");
        assert!(
            joined == "$data/x.json" || joined == "$data\\x.json",
            "{joined}"
        );
        assert_eq!(FsHost::parent(&joined).as_deref(), Some("$data"));
        assert_eq!(FsHost::parent("x.json"), None);
    }
}
