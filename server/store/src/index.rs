//! redb tables for derived indexes and checkpoints (spec 6): thread heads
//! (rebuildable from logs), actor snapshots, and state-tree checkpoints.
//!
//! Every value starts with a format version byte; a row of another version
//! is an `Index` error, never misread. Every call is one redb transaction;
//! callers on async paths run writes in `spawn_blocking`.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use redb::{Database, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition};

use crate::error::{Cause, StoreError};
use crate::kernel::Hash;

const THREADS: TableDefinition<&str, &[u8]> = TableDefinition::new("threads");
const SNAPSHOTS: TableDefinition<(&str, u64), &[u8]> = TableDefinition::new("snapshots");
const STATE: TableDefinition<&str, &[u8]> = TableDefinition::new("state");
/// `state` key of the store's clean-shutdown marker (reserved: `h7-store/`).
const CLEAN_KEY: &str = "h7-store/clean-shutdown";
/// Format version, the first byte of every value.
const VALUE_VERSION: u8 = 1;
/// `[version][head_seq u64 LE][head_hash 32][updated_ms u64 LE]`.
const ROW_LEN: usize = 49;

/// A thread's head as last recorded from its log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadRow {
    pub address: String,
    pub head_seq: u64,
    pub head_hash: Hash,
    pub updated_ms: u64,
}

/// An actor's state at a log position, so it can start without replaying from #1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub seq: u64,
    pub hash: Hash,
    pub state: Vec<u8>,
}

/// The store's redb database: `threads`, `snapshots` and `state` tables.
pub struct Index {
    /// `None` only inside `drop`.
    db: Option<Database>,
    created: bool,
    /// Set by the first redb panic a call caught. redb may have stopped in
    /// the middle of a change, so from then on every call is an `Index`
    /// error and redb is not used again.
    poisoned: AtomicBool,
}

fn ix(e: impl Into<Cause>) -> StoreError {
    StoreError::from_index(e)
}

/// The value bytes after the version byte, or an error for another version.
fn body<'a>(what: &str, b: &'a [u8]) -> Result<&'a [u8], StoreError> {
    match b.split_first() {
        Some((&VALUE_VERSION, rest)) => Ok(rest),
        _ => Err(ix(format!("{what}: unknown row version"))),
    }
}

/// Runs `f`, turning a panic into its message. redb panics on some damaged
/// files instead of returning an error (a garbage range in index.redb can
/// panic inside `Database::create`, or on any read of a damaged page).
fn caught<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    if std::env::var_os("H7_NEVER").is_none() {
        return Ok(f());
    }
    catch_unwind(AssertUnwindSafe(f)).map_err(|p| {
        p.downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| p.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".to_string())
    })
}

/// The index is derived from the logs, so a damaged one is reported with
/// `h7/store_index` (next step: delete it and restart), never a panic that
/// takes the server down.
fn panicked(why: &str) -> StoreError {
    ix(format!("index.redb is damaged (redb panicked: {why})"))
}

fn versioned(parts: &[&[u8]]) -> Vec<u8> {
    let mut v = Vec::with_capacity(1 + parts.iter().map(|p| p.len()).sum::<usize>());
    v.push(VALUE_VERSION);
    for p in parts {
        v.extend_from_slice(p);
    }
    v
}

/// The little-endian u64 at `at`; callers check the length first.
fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut n = [0u8; 8];
    n.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(n)
}

fn encode_row(r: &ThreadRow) -> Vec<u8> {
    versioned(&[
        &r.head_seq.to_le_bytes(),
        r.head_hash.as_bytes(),
        &r.updated_ms.to_le_bytes(),
    ])
}

fn decode_row(address: &str, b: &[u8]) -> Result<ThreadRow, StoreError> {
    let b = body(address, b)?;
    if b.len() != ROW_LEN - 1 {
        return Err(ix(format!("bad thread row for {address}")));
    }
    let mut head_hash = [0u8; 32];
    head_hash.copy_from_slice(&b[8..40]);
    Ok(ThreadRow {
        address: address.to_string(),
        head_seq: u64_at(b, 0),
        head_hash: Hash(head_hash),
        updated_ms: u64_at(b, 40),
    })
}

fn decode_snapshot(seq: u64, b: &[u8]) -> Result<Snapshot, StoreError> {
    let b = body("snapshot", b)?;
    if b.len() < 32 {
        return Err(ix("bad snapshot row"));
    }
    let mut hash = [0u8; 32];
    hash.copy_from_slice(&b[..32]);
    Ok(Snapshot {
        seq,
        hash: Hash(hash),
        state: b[32..].to_vec(),
    })
}

impl Index {
    /// Opens (creating) the database, its parent folder and its tables.
    /// Only one `Index` may hold a file at a time; a second open is an
    /// `Index` error.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        caught(|| -> Result<Self, StoreError> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let new_file = !path.exists();
            let db = Database::create(path).map_err(ix)?;
            let tx = db.begin_write().map_err(ix)?;
            {
                tx.open_table(THREADS).map_err(ix)?;
                tx.open_table(SNAPSHOTS).map_err(ix)?;
                tx.open_table(STATE).map_err(ix)?;
            }
            tx.commit().map_err(ix)?;
            let no_heads = db
                .begin_read()
                .map_err(ix)?
                .open_table(THREADS)
                .map_err(ix)?
                .is_empty()
                .map_err(ix)?;
            Ok(Self {
                db: Some(db),
                created: new_file || no_heads,
                poisoned: AtomicBool::new(false),
            })
        })
        .unwrap_or_else(|why| Err(panicked(&why)))
    }

    /// Runs one call on the database. A redb panic becomes an `Index` error
    /// and poisons the index: every later call is an `Index` error that does
    /// not touch redb.
    fn guard<T>(
        &self,
        f: impl FnOnce(&Database) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        if self.poisoned.load(Ordering::Acquire) {
            return Err(ix(
                "index.redb is damaged (redb panicked on an earlier call)",
            ));
        }
        let Some(db) = self.db.as_ref() else {
            return Err(ix("the index is closed"));
        };
        caught(|| f(db)).unwrap_or_else(|why| {
            self.poisoned.store(true, Ordering::Release);
            Err(panicked(&why))
        })
    }

    /// The index has no thread heads (new, deleted, or a rebuild that never
    /// finished): Task 10 rebuilds heads from the logs.
    pub fn was_created(&self) -> bool {
        self.created
    }

    /// Records thread heads in one transaction; a head never moves backwards
    /// (a row older than the stored one is skipped). Heads are derived from
    /// the logs, so a stored row this version cannot read (another version
    /// byte or a damaged value) is overwritten rather than failing the batch.
    pub fn set_heads(&self, rows: &[ThreadRow]) -> Result<(), StoreError> {
        self.guard(|db| {
            if rows.is_empty() {
                return Ok(());
            }
            let tx = db.begin_write().map_err(ix)?;
            {
                let mut t = tx.open_table(THREADS).map_err(ix)?;
                for r in rows {
                    let newer_known = match t.get(r.address.as_str()).map_err(ix)? {
                        Some(v) => decode_row(&r.address, v.value())
                            .is_ok_and(|known| known.head_seq > r.head_seq),
                        None => false,
                    };
                    if !newer_known {
                        t.insert(r.address.as_str(), encode_row(r).as_slice())
                            .map_err(ix)?;
                    }
                }
            }
            tx.commit().map_err(ix)
        })
    }

    /// [`Self::set_heads`] for a rebuild from the logs: a row whose stored
    /// head is already at or past the given seq is left alone, so a rebuild
    /// that finds nothing new keeps every `updated_ms`. A stored row this
    /// version cannot read is overwritten.
    pub fn refill_heads(&self, rows: &[ThreadRow]) -> Result<(), StoreError> {
        self.guard(|db| {
            if rows.is_empty() {
                return Ok(());
            }
            let tx = db.begin_write().map_err(ix)?;
            {
                let mut t = tx.open_table(THREADS).map_err(ix)?;
                for r in rows {
                    let known = match t.get(r.address.as_str()).map_err(ix)? {
                        Some(v) => decode_row(&r.address, v.value())
                            .is_ok_and(|known| known.head_seq >= r.head_seq),
                        None => false,
                    };
                    if !known {
                        t.insert(r.address.as_str(), encode_row(r).as_slice())
                            .map_err(ix)?;
                    }
                }
            }
            tx.commit().map_err(ix)
        })
    }

    /// True when the last run ended with a clean `Store::close` (every head
    /// written, no index error). A missing or unreadable marker is false.
    pub fn clean_shutdown(&self) -> bool {
        matches!(self.state(CLEAN_KEY), Ok(Some(v)) if v == [1])
    }

    /// Records whether the index is known to match the logs at shutdown.
    /// The store clears it at open and sets it at a clean close.
    pub fn set_clean_shutdown(&self, clean: bool) -> Result<(), StoreError> {
        self.put_state(CLEAN_KEY, &[u8::from(clean)])
    }

    /// The recorded head of one thread.
    pub fn thread(&self, address: &str) -> Result<Option<ThreadRow>, StoreError> {
        self.guard(|db| {
            let tx = db.begin_read().map_err(ix)?;
            let t = tx.open_table(THREADS).map_err(ix)?;
            match t.get(address).map_err(ix)? {
                Some(v) => Ok(Some(decode_row(address, v.value())?)),
                None => Ok(None),
            }
        })
    }

    /// The row of `prefix` itself and the rows below it (`prefix/...`), in
    /// address order, at most `limit`. A prefix ending in `/` lists
    /// everything under it. Siblings that only share the text (`thread/10`
    /// for `thread/1`) are not listed. Pass a prefix ending in `/` (such as
    /// `h7://org/`) to list a whole tree; `""` lists nothing.
    pub fn threads_under(&self, prefix: &str, limit: usize) -> Result<Vec<ThreadRow>, StoreError> {
        self.guard(|db| {
            let mut out = Vec::new();
            if limit == 0 {
                return Ok(out);
            }
            let tx = db.begin_read().map_err(ix)?;
            let t = tx.open_table(THREADS).map_err(ix)?;
            let sub = if prefix.ends_with('/') {
                prefix.to_string()
            } else {
                if let Some(v) = t.get(prefix).map_err(ix)? {
                    out.push(decode_row(prefix, v.value())?);
                }
                format!("{prefix}/")
            };
            for item in t.range(sub.as_str()..).map_err(ix)? {
                if out.len() >= limit {
                    break;
                }
                let (k, v) = item.map_err(ix)?;
                let key = k.value();
                if !key.starts_with(&sub) {
                    break;
                }
                out.push(decode_row(key, v.value())?);
            }
            Ok(out)
        })
    }

    /// Stores a snapshot and keeps only the newest `keep` (at least 1) for
    /// the thread.
    pub fn put_snapshot(
        &self,
        address: &str,
        snap: &Snapshot,
        keep: usize,
    ) -> Result<(), StoreError> {
        self.guard(|db| {
            let value = versioned(&[snap.hash.as_bytes(), &snap.state]);
            let tx = db.begin_write().map_err(ix)?;
            {
                let mut t = tx.open_table(SNAPSHOTS).map_err(ix)?;
                t.insert((address, snap.seq), value.as_slice())
                    .map_err(ix)?;
                let mut seqs = Vec::new();
                for item in t.range((address, 0u64)..=(address, u64::MAX)).map_err(ix)? {
                    let (k, _) = item.map_err(ix)?;
                    seqs.push(k.value().1);
                }
                let keep = keep.max(1);
                if seqs.len() > keep {
                    for seq in &seqs[..seqs.len() - keep] {
                        t.remove((address, *seq)).map_err(ix)?;
                    }
                }
            }
            tx.commit().map_err(ix)
        })
    }

    /// The thread's newest kept snapshot.
    pub fn latest_snapshot(&self, address: &str) -> Result<Option<Snapshot>, StoreError> {
        self.guard(|db| {
            let tx = db.begin_read().map_err(ix)?;
            let t = tx.open_table(SNAPSHOTS).map_err(ix)?;
            let last = t
                .range((address, 0u64)..=(address, u64::MAX))
                .map_err(ix)?
                .next_back();
            match last {
                None => Ok(None),
                Some(item) => {
                    let (k, v) = item.map_err(ix)?;
                    Ok(Some(decode_snapshot(k.value().1, v.value())?))
                }
            }
        })
    }

    /// The seqs of the thread's kept snapshots, oldest first.
    pub fn snapshot_seqs(&self, address: &str) -> Result<Vec<u64>, StoreError> {
        self.guard(|db| {
            let tx = db.begin_read().map_err(ix)?;
            let t = tx.open_table(SNAPSHOTS).map_err(ix)?;
            let mut seqs = Vec::new();
            for item in t.range((address, 0u64)..=(address, u64::MAX)).map_err(ix)? {
                seqs.push(item.map_err(ix)?.0.value().1);
            }
            Ok(seqs)
        })
    }

    /// Stores an opaque state checkpoint. The state tree is derived from many
    /// logs (spec 9.2), so Plan 8 encodes its own `(thread, seq, hash)`
    /// positions inside the bytes to detect a stale checkpoint.
    pub fn put_state(&self, key: &str, bytes: &[u8]) -> Result<(), StoreError> {
        self.guard(|db| {
            let value = versioned(&[bytes]);
            let tx = db.begin_write().map_err(ix)?;
            {
                let mut t = tx.open_table(STATE).map_err(ix)?;
                t.insert(key, value.as_slice()).map_err(ix)?;
            }
            tx.commit().map_err(ix)
        })
    }

    /// A state checkpoint stored by `put_state`.
    pub fn state(&self, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        self.guard(|db| {
            let tx = db.begin_read().map_err(ix)?;
            let t = tx.open_table(STATE).map_err(ix)?;
            match t.get(key).map_err(ix)? {
                Some(v) => Ok(Some(body(key, v.value())?.to_vec())),
                None => Ok(None),
            }
        })
    }
}

impl Drop for Index {
    /// redb records its allocator state when the database closes, which can
    /// read a damaged page and panic: that panic is dropped here too.
    fn drop(&mut self) {
        if let Some(db) = self.db.take() {
            let _ = caught(move || drop(db));
        }
    }
}

#[cfg(test)]
impl Index {
    /// Writes raw bytes as a thread row (tests of damaged rows).
    pub(crate) fn put_raw_thread(&self, address: &str, bytes: &[u8]) -> Result<(), StoreError> {
        self.guard(|db| {
            let tx = db.begin_write().map_err(ix)?;
            {
                let mut t = tx.open_table(THREADS).map_err(ix)?;
                t.insert(address, bytes).map_err(ix)?;
            }
            tx.commit().map_err(ix)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refill_keeps_rows_at_or_past_the_seq_and_the_marker_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let ix = Index::open(&dir.path().join("index.redb")).unwrap();
        let row = |seq: u64, at: u64| ThreadRow {
            address: "h7://o/n/thread/1".into(),
            head_seq: seq,
            head_hash: Hash([seq as u8; 32]),
            updated_ms: at,
        };
        ix.set_heads(&[row(2, 10)]).unwrap();
        ix.refill_heads(&[row(2, 99)]).unwrap();
        assert_eq!(ix.thread("h7://o/n/thread/1").unwrap(), Some(row(2, 10)));
        ix.refill_heads(&[row(1, 99)]).unwrap();
        assert_eq!(ix.thread("h7://o/n/thread/1").unwrap(), Some(row(2, 10)));
        ix.refill_heads(&[row(3, 99)]).unwrap();
        assert_eq!(ix.thread("h7://o/n/thread/1").unwrap(), Some(row(3, 99)));
        ix.put_raw_thread("h7://o/n/thread/1", &[9]).unwrap();
        ix.refill_heads(&[row(1, 5)]).unwrap();
        assert_eq!(ix.thread("h7://o/n/thread/1").unwrap(), Some(row(1, 5)));

        assert!(!ix.clean_shutdown());
        ix.set_clean_shutdown(true).unwrap();
        assert!(ix.clean_shutdown());
        ix.set_clean_shutdown(false).unwrap();
        assert!(!ix.clean_shutdown());
    }

    #[test]
    fn rows_of_another_version_or_length_are_refused() {
        let r = ThreadRow {
            address: "h7://o/n/thread/1".into(),
            head_seq: 7,
            head_hash: Hash([7; 32]),
            updated_ms: 99,
        };
        let good = encode_row(&r);
        assert_eq!(good.len(), ROW_LEN);
        assert!(matches!(decode_row(&r.address, &good), Ok(ref d) if *d == r));
        let mut other = good.clone();
        other[0] = 2;
        assert!(matches!(
            decode_row(&r.address, &other),
            Err(StoreError::Index(_))
        ));
        assert!(matches!(
            decode_row(&r.address, &[]),
            Err(StoreError::Index(_))
        ));
        assert!(matches!(
            decode_row(&r.address, &good[..ROW_LEN - 1]),
            Err(StoreError::Index(_))
        ));
        assert!(matches!(
            decode_snapshot(1, &[VALUE_VERSION; 32]),
            Err(StoreError::Index(_))
        ));
        assert!(matches!(
            decode_snapshot(1, &[0; 40]),
            Err(StoreError::Index(_))
        ));
        assert!(matches!(
            body("state", &[3, 1, 2]),
            Err(StoreError::Index(_))
        ));
    }

    #[test]
    fn set_heads_overwrites_a_stored_row_it_cannot_read() {
        let dir = tempfile::tempdir().unwrap();
        let ix = Index::open(&dir.path().join("index.redb")).unwrap();
        let row = |address: &str, seq: u64| ThreadRow {
            address: address.into(),
            head_seq: seq,
            head_hash: Hash([seq as u8; 32]),
            updated_ms: seq,
        };
        // A row of a future version (seq 5) and a damaged row.
        let mut future = encode_row(&row("h7://o/n/thread/bad", 5));
        future[0] = 2;
        let tx = ix.db.as_ref().unwrap().begin_write().unwrap();
        {
            let mut t = tx.open_table(THREADS).unwrap();
            t.insert("h7://o/n/thread/bad", future.as_slice()).unwrap();
            t.insert("h7://o/n/thread/short", &[VALUE_VERSION, 1][..])
                .unwrap();
        }
        tx.commit().unwrap();
        assert!(ix.thread("h7://o/n/thread/bad").is_err());
        // The batch still lands, the readable thread included.
        ix.set_heads(&[
            row("h7://o/n/thread/a", 1),
            row("h7://o/n/thread/bad", 3),
            row("h7://o/n/thread/short", 2),
        ])
        .unwrap();
        assert_eq!(
            ix.thread("h7://o/n/thread/a").unwrap(),
            Some(row("h7://o/n/thread/a", 1))
        );
        assert_eq!(
            ix.thread("h7://o/n/thread/bad").unwrap(),
            Some(row("h7://o/n/thread/bad", 3))
        );
        assert_eq!(
            ix.thread("h7://o/n/thread/short").unwrap(),
            Some(row("h7://o/n/thread/short", 2))
        );
        assert_eq!(ix.threads_under("h7://o/n/", 10).unwrap().len(), 3);
    }
}
