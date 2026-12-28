//! What was read from each chat file, keyed by the stamp the file had
//! when it was looked at. A chat file only grows, and its stamp changes
//! when it does, so a file whose stamp is unchanged is not read again.
//!
//! Many callers list chats at once (the server answers each client on
//! its own task), so the order matters: a caller takes the stamp first
//! and reads the file after, and what it read is stored under that
//! stamp. What is stored is therefore never older than its stamp. A slow
//! reader can put back an entry with an older stamp over a newer one;
//! that costs the next caller one read, never a stale title.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[cfg(h7_loom)]
use loom::sync::Mutex;
#[cfg(not(h7_loom))]
use std::sync::Mutex;

/// When a file was last changed and how long it was.
pub(crate) type Stamp = (SystemTime, u64);

pub(crate) struct StampCache<V> {
    read: Mutex<HashMap<PathBuf, (Stamp, V)>>,
}

impl<V: Clone> StampCache<V> {
    pub(crate) fn new() -> Self {
        Self {
            read: Mutex::new(HashMap::new()),
        }
    }

    /// What was read from `path` when it had `stamp`, if anything.
    pub(crate) fn get(&self, path: &Path, stamp: Stamp) -> Option<V> {
        let read = self.read.lock().unwrap_or_else(|e| e.into_inner());
        read.get(path)
            .filter(|(was, _)| *was == stamp)
            .map(|(_, value)| value.clone())
    }

    /// Remembers `value`, read from `path` after it was seen with `stamp`.
    pub(crate) fn put(&self, path: &Path, stamp: Stamp, value: V) {
        self.read
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(path.to_path_buf(), (stamp, value));
    }

    /// The value for `path` at `stamp`: the one remembered, or `read()`'s,
    /// which is then remembered. `stamp` must be taken before `read` runs.
    /// The lock is not held while reading, so a slow file never holds up
    /// another caller.
    pub(crate) fn get_or_read(
        &self,
        path: &Path,
        stamp: Stamp,
        read: impl FnOnce() -> Option<V>,
    ) -> Option<V> {
        if let Some(value) = self.get(path, stamp) {
            return Some(value);
        }
        let value = read()?;
        self.put(path, stamp, value.clone());
        Some(value)
    }
}

#[cfg(all(test, not(h7_loom)))]
mod tests {
    use super::*;
    use std::time::Duration;

    fn stamp(secs: u64, len: u64) -> Stamp {
        (SystemTime::UNIX_EPOCH + Duration::from_secs(secs), len)
    }

    #[test]
    fn a_value_is_served_only_for_the_stamp_it_was_read_at() {
        let cache = StampCache::new();
        let path = Path::new("a.jsonl");
        assert_eq!(cache.get(path, stamp(1, 10)), None);
        cache.put(path, stamp(1, 10), "one");
        assert_eq!(cache.get(path, stamp(1, 10)), Some("one"));
        assert_eq!(cache.get(path, stamp(1, 11)), None);
        assert_eq!(cache.get(path, stamp(2, 10)), None);
        assert_eq!(cache.get(Path::new("b.jsonl"), stamp(1, 10)), None);
    }

    #[test]
    fn get_or_read_reads_once_per_stamp_and_remembers_nothing_on_failure() {
        let cache = StampCache::new();
        let path = Path::new("a.jsonl");
        let mut reads = 0;
        let mut read = |v| {
            reads += 1;
            v
        };
        assert_eq!(cache.get_or_read(path, stamp(1, 1), || read(None)), None);
        assert_eq!(
            cache.get_or_read(path, stamp(1, 1), || read(Some(7))),
            Some(7)
        );
        assert_eq!(
            cache.get_or_read(path, stamp(1, 1), || read(Some(8))),
            Some(7)
        );
        assert_eq!(
            cache.get_or_read(path, stamp(1, 2), || read(Some(9))),
            Some(9)
        );
        assert_eq!(reads, 3);
    }

    // A panic while the lock is held poisons it; the cache keeps working.
    #[test]
    fn a_poisoned_lock_still_serves() {
        let cache = std::sync::Arc::new(StampCache::new());
        let path = Path::new("a.jsonl");
        cache.put(path, stamp(1, 1), 1);
        let poisoner = std::sync::Arc::clone(&cache);
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.read.lock();
            panic!("poison the lock");
        })
        .join();
        assert!(cache.read.is_poisoned());
        assert_eq!(cache.get(path, stamp(1, 1)), Some(1));
        cache.put(path, stamp(1, 2), 2);
        assert_eq!(cache.get(path, stamp(1, 2)), Some(2));
    }

    // Many threads on one cache: each gets a value no older than the
    // stamp it asked with, and the last stamp ends up served or missed,
    // never answered with an older read. Thread stress: nightly; the loom
    // models below check every interleaving (nightly, `--cfg h7_loom`).
    #[test]
    #[ignore = "nightly"]
    fn concurrent_readers_never_get_a_value_older_than_their_stamp() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU64, Ordering};
        for _ in 0..50 {
            let cache = Arc::new(StampCache::new());
            let len = Arc::new(AtomicU64::new(0));
            let threads: Vec<_> = (0..16)
                .map(|i| {
                    let cache = Arc::clone(&cache);
                    let len = Arc::clone(&len);
                    std::thread::spawn(move || {
                        for _ in 0..200 {
                            if i % 4 == 0 {
                                len.fetch_add(1, Ordering::SeqCst);
                            }
                            let seen = len.load(Ordering::SeqCst);
                            let got = cache.get_or_read(Path::new("f"), stamp(0, seen), || {
                                Some(len.load(Ordering::SeqCst))
                            });
                            assert!(got.is_some_and(|got| got >= seen));
                        }
                    })
                })
                .collect();
            for thread in threads {
                thread.join().unwrap();
            }
            let last = len.load(Ordering::SeqCst);
            if let Some(got) = cache.get(Path::new("f"), stamp(0, last)) {
                assert!(got >= last);
            }
        }
    }
}

/// Model tests: every interleaving of a writer growing a file and
/// readers listing it. Run with
/// `RUSTFLAGS="--cfg h7_loom" cargo test -p h7-backend-claude --release --lib loom`.
#[cfg(all(test, h7_loom))]
mod loom_tests {
    use super::*;
    use loom::sync::Arc;
    use loom::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    fn stamp(len: u64) -> Stamp {
        (SystemTime::UNIX_EPOCH + Duration::from_secs(1), len)
    }

    /// One reader the way `summarize` does it: the stamp first, the read
    /// after. Returns the stamp and what it was served.
    fn list(cache: &StampCache<u64>, file: &AtomicU64) -> (u64, u64) {
        let seen = file.load(Ordering::SeqCst);
        let got = cache.get_or_read(Path::new("chat.jsonl"), stamp(seen), || {
            Some(file.load(Ordering::SeqCst))
        });
        (seen, got.unwrap_or_default())
    }

    #[test]
    fn loom_readers_racing_a_writer_never_serve_an_older_read() {
        loom::model(|| {
            let cache = Arc::new(StampCache::new());
            let file = Arc::new(AtomicU64::new(0));
            let writer = {
                let file = Arc::clone(&file);
                loom::thread::spawn(move || {
                    file.fetch_add(1, Ordering::SeqCst);
                })
            };
            let reader = {
                let cache = Arc::clone(&cache);
                let file = Arc::clone(&file);
                loom::thread::spawn(move || list(&cache, &file))
            };
            let (seen, got) = list(&cache, &file);
            assert!(got >= seen);
            let (seen, got) = reader.join().unwrap();
            assert!(got >= seen);
            writer.join().unwrap();
            // After the writer is done, a fresh list sees its line.
            let (seen, got) = list(&cache, &file);
            assert_eq!(seen, 1);
            assert_eq!(got, 1);
        });
    }

    // Two readers with different stamps put back in either order: the
    // older put may win, and a lookup at the newer stamp then misses and
    // reads again rather than answering with the older read.
    #[test]
    fn loom_an_older_put_landing_last_only_costs_a_read() {
        loom::model(|| {
            let cache = Arc::new(StampCache::new());
            let path = Path::new("chat.jsonl");
            let old = {
                let cache = Arc::clone(&cache);
                loom::thread::spawn(move || cache.put(Path::new("chat.jsonl"), stamp(1), 1))
            };
            let new = {
                let cache = Arc::clone(&cache);
                loom::thread::spawn(move || cache.put(Path::new("chat.jsonl"), stamp(2), 2))
            };
            old.join().unwrap();
            new.join().unwrap();
            let got = cache.get(path, stamp(2));
            assert!(got.is_none() || got == Some(2));
            assert_eq!(cache.get_or_read(path, stamp(2), || Some(2)), Some(2));
        });
    }
}
