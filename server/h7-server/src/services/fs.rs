//! Fs: files under the paths a plugin declares
//! (`fs = { version = "^2.0", read = [...], write = [...] }`).
//!
//! A declared path is absolute or starts with a token:
//!
//! - `$workspace`: the folder of any open thread, and below;
//! - `$data`: the plugin's own folder, `<home>/plugin-data/<name>`;
//! - `$home`: the user's home folder.
//!
//! A path a method is given may start with `$data` or `$home` too. Paths
//! are compared after resolving `.`, `..` and links, so neither can lead
//! out of a declared folder. Whatever the plugin declares, H7's
//! `secrets.toml` is never read or written, and nothing in the H7 home is
//! written outside the plugin's own folder.

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use h7_lua::error::H7Error;
use h7_lua::secret;

use super::{Caller, SCOPE_DENIED, Threads, bad_argument, error};

/// A write the disk had no room for; the old file is kept.
pub const DISK_FULL: &str = "h7/disk_full";
/// Any other failed write.
pub const FAILED: &str = "h7/fs_failed";
/// The largest file `Read` returns.
pub const MAX_READ: u64 = 1 << 20;

/// The `read` and `write` parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FsParams {
    read: Vec<String>,
    write: Vec<String>,
}

impl FsParams {
    /// The manifest's paths, each absolute or starting with a token.
    pub fn new(read: &[String], write: &[String]) -> Result<FsParams, String> {
        for entry in read.iter().chain(write) {
            match token(entry) {
                Some((Token::Unknown, _)) => {
                    return Err(format!(
                        "{entry:?}: the tokens are $workspace, $data and $home"
                    ));
                }
                Some(_) => {}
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
        })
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
}

impl FsHost {
    pub fn new(
        home: impl Into<PathBuf>,
        user_home: impl Into<PathBuf>,
        threads: Threads,
    ) -> FsHost {
        FsHost {
            home: home.into(),
            user_home: user_home.into(),
            threads,
        }
    }

    /// `$data` of a plugin.
    pub fn data_dir(&self, plugin: &str) -> PathBuf {
        self.home.join("plugin-data").join(plugin)
    }

    /// `Fs:Read(path)`: a UTF-8 file of at most [`MAX_READ`], else `None`.
    pub fn read(
        &self,
        caller: &Caller,
        params: &FsParams,
        path: &str,
    ) -> Result<Option<String>, H7Error> {
        let target = self.check(caller, params, path, Access::Read)?;
        let small = std::fs::metadata(&target).is_ok_and(|m| m.is_file() && m.len() <= MAX_READ);
        if !small {
            return Ok(None);
        }
        let bytes = std::fs::read(&target).ok();
        Ok(bytes.and_then(|b| String::from_utf8(b).ok()))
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
                let meta = std::fs::metadata(e.path()).ok();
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
            .and_then(|()| h7_core::atomic::write(&target, text.as_bytes()));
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
        let target = resolve(&self.expand(caller, path)?)?;
        let (verb, entries) = match access {
            Access::Read => ("read", &params.read),
            Access::Write => ("write", &params.write),
        };
        let denied = |why: String| {
            error(
                SCOPE_DENIED,
                format!("{} may not {verb} {path}: {why}", caller.plugin),
            )
        };
        if same(&target, &secret::path(&self.home)) {
            return Err(denied("H7's secrets are never readable".into()));
        }
        if access == Access::Write {
            let home = resolve(&self.home)?;
            let data = resolve(&self.data_dir(&caller.plugin))?;
            if under(&target, &home) && !under(&target, &data) {
                return Err(denied(
                    "in the H7 home, a plugin writes only in its own folder ($data)".into(),
                ));
            }
        }
        for entry in entries {
            for root in self.roots(caller, entry) {
                if under(&target, &resolve(&root)?) {
                    return Ok(target);
                }
            }
        }
        Err(denied(format!(
            "add its folder to [services] fs {verb} in plugin.toml"
        )))
    }

    /// A path a method was given, its token expanded.
    fn expand(&self, caller: &Caller, path: &str) -> Result<PathBuf, H7Error> {
        let full = match token(path) {
            Some((Token::Data, rest)) => self.data_dir(&caller.plugin).join(rest),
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

    /// The folders a declared entry covers now.
    fn roots(&self, caller: &Caller, entry: &str) -> Vec<PathBuf> {
        match token(entry) {
            Some((Token::Workspace, rest)) => (self.threads)()
                .into_iter()
                .map(|t| t.folder.join(rest))
                .collect(),
            Some((Token::Data, rest)) => vec![self.data_dir(&caller.plugin).join(rest)],
            Some((Token::Home, rest)) => vec![self.user_home.join(rest)],
            Some((Token::Unknown, _)) => Vec::new(),
            None => vec![PathBuf::from(entry)],
        }
    }
}

/// `path` with `.`, `..` and links resolved, one part at a time: the
/// parts that exist through the file system, the rest by their names
/// (they hold no link). `..` above the root stays at the root.
fn resolve(path: &Path) -> Result<PathBuf, H7Error> {
    if !path.is_absolute() {
        return Err(bad_argument(format!("{} is relative", path.display())));
    }
    let mut out = PathBuf::new();
    let mut real = true;
    for part in path.components() {
        match part {
            Component::Prefix(_) | Component::RootDir => out.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(name) => {
                out.push(name);
                if real {
                    match std::fs::canonicalize(&out) {
                        Ok(resolved) => out = resolved,
                        Err(_) => real = false,
                    }
                }
            }
        }
    }
    if real {
        // A path of only a root: canonical too, for the same spelling.
        out = std::fs::canonicalize(&out).unwrap_or(out);
    }
    Ok(out)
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

fn same(a: &Path, b: &Path) -> bool {
    let b = resolve(b).unwrap_or_else(|_| b.to_path_buf());
    a.components().count() == b.components().count() && under(a, &b)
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
        }]));
        let shared = Arc::clone(&threads);
        let host = FsHost::new(&h7, &user, Arc::new(move || shared.lock().unwrap().clone()));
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
        for bad in ["notes", "./x", "$tmp", "$workspaces"] {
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
        assert_eq!(err.code, SCOPE_DENIED);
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
        assert_eq!(w.host.exists(&me(), &p, &a).unwrap_err().code, SCOPE_DENIED);
    }

    #[test]
    fn dot_dot_does_not_lead_out() {
        let w = world();
        let p = params(&["$data"], &["$data"]);
        let out = "$data/../other/x.txt";
        assert_eq!(w.host.read(&me(), &p, out).unwrap_err().code, SCOPE_DENIED);
        let written = w.host.write(&me(), &p, out, "x").unwrap_err();
        assert_eq!(written.code, SCOPE_DENIED);
        // Inside after all: fine.
        let inside = "$data/sub/../x.txt";
        assert!(w.host.write(&me(), &p, inside, "x").unwrap().is_ok());
        assert!(w.host.data_dir("w").join("x.txt").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_does_not_lead_out() {
        let w = world();
        std::fs::write(w.user.join("secret.txt"), "x").unwrap();
        std::os::unix::fs::symlink(&w.user, w.work.join("out")).unwrap();
        let p = params(&["$workspace"], &["$workspace"]);
        let via = text(&w.work.join("out").join("secret.txt"));
        assert_eq!(w.host.read(&me(), &p, &via).unwrap_err().code, SCOPE_DENIED);
        let new = text(&w.work.join("out").join("new.txt"));
        assert_eq!(
            w.host.write(&me(), &p, &new, "x").unwrap_err().code,
            SCOPE_DENIED
        );
    }

    #[test]
    fn the_secrets_file_is_never_read_or_written() {
        let w = world();
        std::fs::write(secret::path(&w.h7), "[plugins.w]\ntoken = \"s\"\n").unwrap();
        let p = params(&["$home"], &["$home"]);
        let file = "$home/.h7/secrets.toml";
        assert_eq!(w.host.read(&me(), &p, file).unwrap_err().code, SCOPE_DENIED);
        let file = text(&w.h7.join(".").join("secrets.toml"));
        assert_eq!(
            w.host.read(&me(), &p, &file).unwrap_err().code,
            SCOPE_DENIED
        );
        assert_eq!(
            w.host.write(&me(), &p, &file, "").unwrap_err().code,
            SCOPE_DENIED
        );
    }

    #[test]
    fn write_needs_the_write_scope_and_stays_in_data_in_the_h7_home() {
        let w = world();
        let read_only = params(&["$data"], &[]);
        let err = w
            .host
            .write(&me(), &read_only, "$data/x.json", "{}")
            .unwrap_err();
        assert_eq!(err.code, SCOPE_DENIED);
        assert!(err.message.contains("fs write"), "{}", err.message);
        let home = params(&[], &["$home"]);
        let config = "$home/.h7/config.toml";
        assert_eq!(
            w.host.write(&me(), &home, config, "").unwrap_err().code,
            SCOPE_DENIED
        );
        // Another plugin's folder is not its own.
        let theirs = "$home/.h7/plugin-data/other/x";
        assert_eq!(
            w.host.write(&me(), &home, theirs, "").unwrap_err().code,
            SCOPE_DENIED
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
        let file = w.host.data_dir("w").join("a").join("b.json");
        assert_eq!(std::fs::read_to_string(file).unwrap(), "{}");
    }

    #[test]
    fn a_failed_write_is_a_value_not_a_throw() {
        let w = world();
        let p = params(&[], &["$data"]);
        std::fs::create_dir_all(w.host.data_dir("w").join("dir")).unwrap();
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
