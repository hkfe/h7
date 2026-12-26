//! Fakes and contract suites for tests (feature `testing`).
//!
//! `fake_entry_source()` is the in-memory [`EntrySource`] other crates'
//! tests use instead of a log store. It passes the same contract suite,
//! [`entry_source_contract`], as the `LogStore` implementation, so a test
//! that uses the fake does not need to re-test the source. `MemSource` is
//! compiled only for this crate's tests and with this feature.

use std::sync::Arc;

use h7_kernel::Address;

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
