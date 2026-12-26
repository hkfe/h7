//! Fakes and contract suites for tests (feature `testing`).
//!
//! `fake_entry_source()` is the in-memory [`EntrySource`] other crates'
//! tests use instead of a log store. It passes the same contract suite,
//! [`entry_source_contract`], as the `LogStore` implementation, so a test
//! that uses the fake does not need to re-test the source. `MemSource` is
//! compiled only for this crate's tests and with this feature.
//!
//! `fake_state_store()` is the in-memory [`StateStore`] for checkpoint
//! tests. It passes [`state_store_contract`], as the redb `Index` and the
//! whole `Store` do.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

use h7_kernel::Address;
use tokio::sync::watch;

use crate::TreeError;
use crate::checkpoint::StateStore;
use crate::image::Mark;
use crate::source::{EntrySource, Page};
use crate::traits::BoxFuture;

pub use crate::source::MemSource;

/// An empty in-memory log per thread, with real hashes.
pub fn fake_entry_source() -> Arc<MemSource> {
    MemSource::new()
}

/// What the contract suite needs beyond [`EntrySource`]: a way to write.
pub trait EntrySourceHarness {
    type Source: EntrySource;

    fn source(&self) -> &Self::Source;

    /// Appends one entry to `thread` and returns its mark once a catch-up
    /// can see it.
    fn append<'a>(
        &'a self,
        thread: &'a Address,
        kind: &'a str,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Mark>;

    /// Drops the entries after #`keep`, so the next append forks the chain.
    /// Returns false when the source's logs are append-only.
    fn truncate<'a>(&'a self, thread: &'a Address, keep: u64) -> BoxFuture<'a, bool>;
}

impl EntrySourceHarness for MemSource {
    type Source = MemSource;

    fn source(&self) -> &MemSource {
        self
    }

    fn append<'a>(
        &'a self,
        thread: &'a Address,
        kind: &'a str,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Mark> {
        let mark = MemSource::append(self, thread, kind, payload.to_vec(), 0);
        Box::pin(async move { mark })
    }

    fn truncate<'a>(&'a self, thread: &'a Address, keep: u64) -> BoxFuture<'a, bool> {
        MemSource::truncate(self, thread, keep);
        Box::pin(async { true })
    }
}

async fn page<S: EntrySource>(s: &S, thread: &Address, have: Mark, max: usize) -> Page {
    match s.catch_up(thread, have, max).await {
        Ok(p) => p,
        Err(e) => panic!("catch_up({thread}, #{}, {max}) failed: {e}", have.seq),
    }
}

async fn head<S: EntrySource>(s: &S, thread: &Address) -> Mark {
    match s.head(thread).await {
        Ok(m) => m,
        Err(e) => panic!("head({thread}) failed: {e}"),
    }
}

/// Reads `thread` from `have` to the end in pages of `max`, checking each
/// page's size, that every entry continues the chain, and that `more` is
/// exact: true only while the page ends before the head. Returns the marks.
async fn read_all<S: EntrySource>(
    s: &S,
    thread: &Address,
    mut have: Mark,
    max: usize,
) -> Vec<Mark> {
    let end = head(s, thread).await;
    let mut marks = Vec::new();
    loop {
        match page(s, thread, have, max).await {
            Page::Entries { entries, more } => {
                assert!(
                    entries.len() <= max,
                    "a page of {} entries for max {max}",
                    entries.len()
                );
                for e in &entries {
                    assert_eq!(e.entry.seq, have.seq + 1, "entries come in seq order");
                    assert_eq!(
                        e.entry.prev_hash, have.hash,
                        "#{} continues the chain",
                        e.entry.seq
                    );
                    have = Mark {
                        seq: e.entry.seq,
                        hash: e.hash,
                    };
                    marks.push(have);
                }
                assert_eq!(
                    more,
                    have.seq < end.seq,
                    "`more` after #{} with the head at #{} (max {max})",
                    have.seq,
                    end.seq
                );
                if !more {
                    return marks;
                }
                assert!(!entries.is_empty(), "an empty page says more");
            }
            other => panic!("reading {thread} from #{}: {other:?}", have.seq),
        }
    }
}

/// The rules every [`EntrySource`] keeps. Panics on the first broken one.
///
/// - an unknown thread is empty: its head is its genesis mark and a catch-up
///   from there returns no entries;
/// - catch-up pages come in seq order, continue the chain, and hold at most
///   the page size;
/// - the head moves with every append, and a catch-up from the old head
///   returns only the new entries;
/// - `more` is exact: a page that ends at the head says it is the last;
/// - a mark that is not on the chain gets `Fork` at its seq (a seq-0 mark
///   with another hash than the thread's genesis hash included), and one
///   past the head gets `Ahead` with the head;
/// - after a truncate (when the source has one), the old head is ahead, the
///   new head is the kept entry, and a mark from the old branch is a fork.
///   Only the fake truncates (`LogStore` is append-only), so these rules are
///   not checked against a real implementation.
pub async fn entry_source_contract<H: EntrySourceHarness>(
    h: &H,
    thread: &Address,
    unknown: &Address,
) {
    let s = h.source();
    let genesis = Mark::genesis(thread);

    assert_eq!(
        head(s, unknown).await,
        Mark::genesis(unknown),
        "unknown thread head"
    );
    match page(s, unknown, Mark::genesis(unknown), 10).await {
        Page::Entries { entries, more } => {
            assert!(
                entries.is_empty() && !more,
                "an unknown thread has no entries"
            );
        }
        other => panic!("unknown thread: {other:?}"),
    }

    let mut written = Vec::new();
    for k in 0..5u8 {
        written.push(h.append(thread, "c.entry", &[k]).await);
        assert_eq!(
            head(s, thread).await,
            written[usize::from(k)],
            "head after append #{}",
            k + 1
        );
    }

    for max in [1, 2, 3, 5, 10] {
        assert_eq!(
            read_all(s, thread, genesis, max).await,
            written,
            "pages of {max}"
        );
    }

    let sixth = h.append(thread, "c.entry", &[5]).await;
    assert_eq!(head(s, thread).await, sixth);
    assert_eq!(
        read_all(s, thread, written[4], 10).await,
        vec![sixth],
        "only the new entry"
    );
    written.push(sixth);

    let off_chain = Mark {
        seq: 3,
        hash: written[3].hash,
    };
    assert!(
        matches!(page(s, thread, off_chain, 10).await, Page::Fork { seq: 3 }),
        "a mark not on the chain is a fork at its seq"
    );
    let wrong_genesis = Mark {
        seq: 0,
        hash: Mark::genesis(unknown).hash,
    };
    assert!(
        matches!(
            page(s, thread, wrong_genesis, 10).await,
            Page::Fork { seq: 0 }
        ),
        "a seq-0 mark with another thread's genesis hash is a fork"
    );
    let past = Mark {
        seq: 99,
        hash: sixth.hash,
    };
    assert!(
        matches!(page(s, thread, past, 10).await, Page::Ahead { head: 6 }),
        "a mark past the head is ahead"
    );

    if h.truncate(thread, 3).await {
        assert_eq!(
            head(s, thread).await,
            written[2],
            "the head is the kept entry"
        );
        assert!(
            matches!(page(s, thread, sixth, 10).await, Page::Ahead { head: 3 }),
            "the old head is past the truncated log"
        );
        let new_fourth = h.append(thread, "c.other", &[9]).await;
        assert_ne!(new_fourth, written[3], "the new #4 is another entry");
        assert!(
            matches!(page(s, thread, written[3], 10).await, Page::Fork { seq: 4 }),
            "a mark from the old branch is a fork"
        );
        assert_eq!(read_all(s, thread, written[2], 10).await, vec![new_fourth]);
    }

    assert_eq!(
        head(s, unknown).await,
        Mark::genesis(unknown),
        "other threads stay empty"
    );
}

/// A [`StateStore`] in memory: a key-value map, and a list of indexed
/// threads whose heads come from a [`MemSource`], as the real index's heads
/// come from the logs. Every successful put moves a counter, so tests wait
/// on [`FakeStateStore::puts`] instead of sleeping.
pub struct FakeStateStore {
    kv: Mutex<HashMap<String, Vec<u8>>>,
    src: Arc<MemSource>,
    threads: Mutex<Vec<Address>>,
    puts: watch::Sender<u64>,
}

/// An empty state store that lists no threads; heads are read from `src`.
pub fn fake_state_store(src: Arc<MemSource>) -> Arc<FakeStateStore> {
    Arc::new(FakeStateStore {
        kv: Mutex::default(),
        src,
        threads: Mutex::default(),
        puts: watch::Sender::new(0),
    })
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl FakeStateStore {
    /// The threads the index lists from now on, in this order.
    pub fn set_threads(&self, threads: &[Address]) {
        *lock(&self.threads) = threads.to_vec();
    }

    /// Lists `thread` too, if it is not listed yet.
    pub fn add_thread(&self, thread: &Address) {
        let mut threads = lock(&self.threads);
        if !threads.contains(thread) {
            threads.push(thread.clone());
        }
    }

    /// The number of successful puts. Subscribe before the action, then
    /// `wait_for` the state you expect.
    pub fn puts(&self) -> watch::Receiver<u64> {
        self.puts.subscribe()
    }
}

impl StateStore for FakeStateStore {
    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), TreeError> {
        lock(&self.kv).insert(key.to_owned(), bytes.to_vec());
        self.puts.send_modify(|n| *n += 1);
        Ok(())
    }

    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, TreeError> {
        Ok(lock(&self.kv).get(key).cloned())
    }

    fn heads(&self) -> Result<Vec<(Address, Mark)>, TreeError> {
        let threads = lock(&self.threads).clone();
        let mut cx = Context::from_waker(Waker::noop());
        threads
            .into_iter()
            .map(|t| {
                // `MemSource::head` is ready at once.
                let head = match self.src.head(&t).as_mut().poll(&mut cx) {
                    Poll::Ready(m) => m?,
                    Poll::Pending => {
                        return Err(TreeError::Source("the MemSource head is pending".into()));
                    }
                };
                Ok((t, head))
            })
            .collect()
    }
}

/// What the state store contract needs beyond [`StateStore`]: a way to
/// move a thread's head.
pub trait StateStoreHarness {
    /// The store under test, as the checkpointer holds it.
    fn store(&self) -> Arc<dyn StateStore>;

    /// Moves `thread`'s head one entry on, as an append and a sync would,
    /// and returns the new head once `heads` can see it.
    fn advance<'a>(&'a self, thread: &'a Address) -> BoxFuture<'a, Mark>;
}

impl StateStoreHarness for Arc<FakeStateStore> {
    fn store(&self) -> Arc<dyn StateStore> {
        self.clone()
    }

    fn advance<'a>(&'a self, thread: &'a Address) -> BoxFuture<'a, Mark> {
        let mark = self.src.append(thread, "c.entry", Vec::<u8>::new(), 0);
        self.add_thread(thread);
        Box::pin(async move { mark })
    }
}

fn sorted(mut heads: Vec<(Address, Mark)>) -> Vec<(Address, Mark)> {
    heads.sort_by(|x, y| x.0.cmp(&y.0));
    heads
}

/// The rules every [`StateStore`] keeps. Panics on the first broken one.
/// `one` and `two` are threads the store does not list yet.
///
/// - a value put is the value got back;
/// - a key never put is `None`;
/// - a second put to a key replaces the value, and leaves other keys alone;
/// - a store with no threads lists no heads;
/// - `heads` lists each indexed thread once, with its latest head mark.
pub async fn state_store_contract<H: StateStoreHarness>(h: &H, one: &Address, two: &Address) {
    const KEY: &str = "statetree/contract";
    const OTHER: &str = "statetree/contract-other";
    let s = h.store();
    let get = |key: &str| match s.get(key) {
        Ok(v) => v,
        Err(e) => panic!("get({key}) failed: {e}"),
    };
    let put = |key: &str, bytes: &[u8]| {
        if let Err(e) = s.put(key, bytes) {
            panic!("put({key}) failed: {e}");
        }
    };
    let heads = || match s.heads() {
        Ok(v) => sorted(v),
        Err(e) => panic!("heads() failed: {e}"),
    };

    assert_eq!(get(KEY), None, "a key never put is None");
    put(KEY, b"first");
    assert_eq!(get(KEY), Some(b"first".to_vec()), "put then get");
    assert_eq!(get(OTHER), None, "another key is still None");
    put(KEY, b"second value");
    assert_eq!(
        get(KEY),
        Some(b"second value".to_vec()),
        "a second put replaces the value"
    );
    put(OTHER, b"other");
    assert_eq!(get(KEY), Some(b"second value".to_vec()), "keys are apart");
    assert_eq!(get(OTHER), Some(b"other".to_vec()));

    assert_eq!(
        heads(),
        Vec::new(),
        "a store with no threads lists no heads"
    );
    let one_head = h.advance(one).await;
    assert_eq!(
        heads(),
        sorted(vec![(one.clone(), one_head)]),
        "an indexed thread is listed with its head"
    );
    let first_two = h.advance(two).await;
    let two_head = h.advance(two).await;
    assert_ne!(first_two, two_head, "advance moves the head");
    assert_eq!(
        heads(),
        sorted(vec![(one.clone(), one_head), (two.clone(), two_head)]),
        "each indexed thread is listed once, with its latest head"
    );
    assert_eq!(
        get(KEY),
        Some(b"second value".to_vec()),
        "heads do not touch values"
    );
}
