//! One H7 process at a time may run `claude` on a chat, even across H7 homes.

use std::collections::BTreeMap;
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Where all this user's H7 servers take chat locks.
#[derive(Debug, Clone)]
pub struct LockDir(PathBuf);

/// `$H7_LOCK_DIR` or `~/.h7/locks`, regardless of `$H7_HOME`.
pub fn resolve() -> LockDir {
    let path = std::env::var_os("H7_LOCK_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".h7").join("locks")));
    // With no user home, a relative fallback would be under H7_HOME:
    // refuse the take instead.
    LockDir(path.unwrap_or_default())
}

/// Who took a chat lock, kept beside it because Windows cannot read the
/// locked file itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Holder {
    /// The server's H7 home.
    pub home: String,
    /// The server's process id.
    pub pid: u32,
    /// When it took the lock, in milliseconds since the Unix epoch.
    pub since_ms: u64,
}

/// The OS releases the lock when the last reference drops. Never unlink
/// the file: another server could already have it open.
#[derive(Debug)]
pub struct ChatLock {
    _file: File,
}

/// What happened when taking a chat lock.
#[derive(Debug)]
pub enum Taken {
    /// This process holds the lock.
    Mine(Arc<ChatLock>),
    /// Another process holds it. Its owner file may not be readable yet.
    Held(Option<Holder>),
}

// Keep the mutex across the OS lock and registration, so two concurrent
// takes here cannot mistake one another for a different server.
static OURS: Mutex<BTreeMap<String, Weak<ChatLock>>> = Mutex::new(BTreeMap::new());

impl LockDir {
    fn path(&self) -> &Path {
        &self.0
    }

    fn file(&self, chat_id: &str) -> io::Result<PathBuf> {
        if self.path().as_os_str().is_empty() {
            return Err(io::Error::other("cannot find the user's home directory"));
        }
        // A plain file name on every platform, including Windows (drive
        // letters and alternate data streams).
        if chat_id.is_empty()
            || chat_id == "."
            || chat_id.contains("..")
            || chat_id.contains(['/', '\\', ':', '\0'])
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid chat id",
            ));
        }
        Ok(self.path().join(format!("{chat_id}.lock")))
    }

    /// Tries without waiting. A relaunch in this server gets another
    /// reference to the same lock while the old process exits.
    pub fn take(&self, chat_id: &str, home: &Path) -> io::Result<Taken> {
        let path = self.file(chat_id)?;
        let mut ours = OURS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(lock) = ours.get(chat_id).and_then(Weak::upgrade) {
            return Ok(Taken::Mine(lock));
        }
        ours.retain(|_, lock| lock.strong_count() > 0);
        // A dev server may be the first to create ~/.h7.
        let mut dir = fs::DirBuilder::new();
        dir.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
        dir.create(self.path())?;
        let file = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(Taken::Held(owner(&path))),
            Err(TryLockError::Error(e)) => return Err(e),
        }
        let holder = Holder {
            home: home.to_string_lossy().into_owned(),
            pid: std::process::id(),
            since_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
        };
        let bytes = serde_json::to_vec(&holder).map_err(io::Error::other)?;
        crate::write_replacing(&path.with_extension("owner"), &bytes)?;
        let lock = Arc::new(ChatLock { _file: file });
        ours.insert(chat_id.to_owned(), Arc::downgrade(&lock));
        Ok(Taken::Mine(lock))
    }

    /// What a session needs to start or continue. Both contention and a
    /// filesystem that cannot protect the chat refuse the send as busy.
    pub(crate) fn guard(&self, id: &str, home: &Path, advice: &str) -> io::Result<Arc<ChatLock>> {
        let why = match self.take(id, home) {
            Ok(Taken::Mine(lock)) => return Ok(lock),
            Ok(Taken::Held(owner)) => {
                let who = owner.map_or_else(String::new, |holder| {
                    format!(" (home {}, pid {})", holder.home, holder.pid)
                });
                format!("this chat is open in another H7{who}{advice}")
            }
            Err(e) => format!(
                "cannot lock the chat in {}: {e}. To disable chat locks, set \
                 chat_locks = false at the top of config.toml",
                self.path().display()
            ),
        };
        Err(io::Error::new(io::ErrorKind::ResourceBusy, why))
    }

    /// The other server holding this chat, if known. Opening a chat for
    /// reading never creates a lock file or changes the owner.
    pub fn probe(&self, chat_id: &str) -> Option<Holder> {
        let path = self.file(chat_id).ok()?;
        let ours = OURS.lock().unwrap_or_else(PoisonError::into_inner);
        if ours
            .get(chat_id)
            .is_some_and(|lock| lock.strong_count() > 0)
        {
            return None;
        }
        let file = File::open(&path).ok()?;
        // Two readers checking a free chat must not see each other as
        // its owner.
        match file.try_lock_shared() {
            Err(TryLockError::WouldBlock) => owner(&path),
            _ => None,
        }
    }
}

// The sidecar outlives the lock: only consult it on WouldBlock.
fn owner(path: &Path) -> Option<Holder> {
    serde_json::from_slice(&fs::read(path.with_extension("owner")).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::process::Command;

    fn mine(dir: &LockDir, id: &str) -> Arc<ChatLock> {
        let Taken::Mine(lock) = dir.take(id, dir.path()).unwrap() else {
            panic!("could not take {id}");
        };
        lock
    }

    #[test]
    fn a_second_take_in_one_process_shares_the_lock() {
        let temp = tempfile::tempdir().unwrap();
        let dir = LockDir(temp.path().to_owned());
        let first = mine(&dir, "shared");
        let second = mine(&dir, "shared");
        assert!(Arc::ptr_eq(&first, &second));
        assert!(dir.probe("shared").is_none());
    }

    #[test]
    fn dropping_the_last_releases() {
        let temp = tempfile::tempdir().unwrap();
        let dir = LockDir(temp.path().to_owned());
        let first = mine(&dir, "release");
        let second = mine(&dir, "release");
        let weak = Arc::downgrade(&first);
        drop(first);
        assert!(weak.upgrade().is_some());
        drop(second);
        assert!(weak.upgrade().is_none());
        assert!(dir.probe("release").is_none());
        drop(mine(&dir, "release"));
    }

    #[test]
    fn chat_ids_are_plain_file_names() {
        let temp = tempfile::tempdir().unwrap();
        let dir = LockDir(temp.path().join("locks"));
        for id in ["", ".", "..", "a..b", "a/b", r"a\b", "C:chat"] {
            let e = dir.take(id, temp.path()).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
            assert!(dir.probe(id).is_none());
        }
        assert!(!dir.path().exists());
    }

    // Give only the child the test's environment, leaving other tests alone.
    const PARENT: &str = "H7_TEST_CHATLOCK_PARENT";

    fn child(test: &str, home: &Path, locks: &LockDir) {
        let status = Command::new(env::current_exe().unwrap())
            .arg("--exact")
            .arg(format!("chatlock::tests::{test}"))
            .env(PARENT, std::process::id().to_string())
            .env("H7_HOME", home)
            .env("H7_LOCK_DIR", locks.path())
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn resolve_honours_h7_lock_dir() {
        if env::var_os(PARENT).is_some() {
            let home = PathBuf::from(env::var_os("H7_HOME").unwrap());
            assert_eq!(resolve().path(), home.join("shared"));
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let dir = LockDir(temp.path().join("shared"));
        child("resolve_honours_h7_lock_dir", temp.path(), &dir);
    }

    #[test]
    fn a_second_process_take_names_the_holder() {
        if let Ok(pid) = env::var(PARENT) {
            let home = PathBuf::from(env::var_os("H7_HOME").unwrap());
            let dir = LockDir(home.join("shared"));
            let holder = dir.probe("contended").unwrap();
            assert_eq!(holder.home, home.to_string_lossy());
            assert_eq!(holder.pid.to_string(), pid);
            assert!(holder.since_ms > 0);
            let Taken::Held(owner) = dir.take("contended", &home.join("other")).unwrap() else {
                panic!("took the parent's lock");
            };
            assert_eq!(owner, Some(holder));
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let dir = LockDir(temp.path().join("shared"));
        let Taken::Mine(_lock) = dir.take("contended", temp.path()).unwrap() else {
            panic!("could not take the parent's lock");
        };
        child("a_second_process_take_names_the_holder", temp.path(), &dir);
    }
}
