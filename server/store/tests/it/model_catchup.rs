// server/store/tests/it/model_catchup.rs
//! Model-based catch-up tests (spec 6). A hand-rolled proptest state
//! machine runs random op sequences (append, flush, evict, clean reopen,
//! catch-up, full paging with ops between pages) on two threads of a real
//! `LogStore` and checks every catch-up answer against an in-memory model.
//! `prop_catchup.rs` checks single calls on a fixed history; this file
//! checks answers while the history, the tail/file split, the loaded state
//! and the sidecar checkpoints change under them.
//!
//! A second property builds two log dirs that share a prefix (the replica
//! is a byte copy) and then diverge, and checks that catch-up between them
//! answers `Fork` exactly at the seqs past the shared prefix, so a replica
//! can bisect to the fork point and repair from there.
//!
//! Cases: `PROPTEST_CASES` when set (nightly), else 32.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::time::Duration;

use h7_store::catchup::{CatchUp, StoredEntry};
use h7_store::frame::{ChainStart, verify_stored};
use h7_store::kernel::{Address, Hash, genesis_hash};
use h7_store::log::{LogOptions, LogStore, NewEntry};
use proptest::prelude::*;
use proptest::sample::Index;
use proptest::test_runner::Config;

const THREADS: usize = 2;
const KIND: &str = "model";

/// Layer-1 case count: `PROPTEST_CASES` when set (nightly sets 20000), else `n`.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(n)
}

fn addr(t: usize) -> Address {
    format!("h7://you/laptop/thread/{t}").parse().unwrap()
}

fn actor() -> Address {
    "h7://you/laptop/user/1".parse().unwrap()
}

fn opts(every: u64) -> LogOptions {
    LogOptions {
        sync_window: Duration::from_secs(3600),
        max_tail_bytes: 4 << 20,
        checkpoint_every: every,
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

async fn open(dir: &Path, every: u64) -> LogStore {
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || LogStore::open(&dir, opts(every)))
        .await
        .unwrap()
        .unwrap()
}

/// What the caller claims to have.
#[derive(Clone, Debug)]
enum Have {
    /// (k, model hash k) for a k in 0..=head.
    Valid(Index),
    /// (k, a hash that is not model hash k) for a k in 0..=head.
    Forked(Index, [u8; 32]),
    /// (head + `over`, any hash).
    Ahead(u64, [u8; 32]),
}

/// Something done between two pages of a full paging run.
#[derive(Clone, Debug)]
enum Between {
    Nothing,
    Append(usize, u8),
    Flush(usize),
    Evict(usize),
    ReopenClean,
}

#[derive(Clone, Debug)]
enum Op {
    Append(usize, u8),
    Flush(usize),
    Evict(usize),
    ReopenClean,
    CatchUp {
        t: usize,
        have: Have,
        max: usize,
    },
    /// Pages from (0, genesis) to the end, doing `between[i]` after page i.
    PageAll {
        t: usize,
        max: usize,
        between: Vec<Between>,
    },
}

fn have() -> impl Strategy<Value = Have> {
    prop_oneof![
        3 => any::<Index>().prop_map(Have::Valid),
        2 => (any::<Index>(), any::<[u8; 32]>()).prop_map(|(i, h)| Have::Forked(i, h)),
        1 => (1u64..4, any::<[u8; 32]>()).prop_map(|(o, h)| Have::Ahead(o, h)),
    ]
}

fn between() -> impl Strategy<Value = Between> {
    prop_oneof![
        3 => Just(Between::Nothing),
        2 => (0..THREADS, any::<u8>()).prop_map(|(t, n)| Between::Append(t, n)),
        2 => (0..THREADS).prop_map(Between::Flush),
        1 => (0..THREADS).prop_map(Between::Evict),
        1 => Just(Between::ReopenClean),
    ]
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        8 => (0..THREADS, any::<u8>()).prop_map(|(t, n)| Op::Append(t, n)),
        2 => (0..THREADS).prop_map(Op::Flush),
        2 => (0..THREADS).prop_map(Op::Evict),
        1 => Just(Op::ReopenClean),
        5 => (0..THREADS, have(), 1usize..21).prop_map(|(t, have, max)| Op::CatchUp { t, have, max }),
        1 => (0..THREADS, 1usize..21, prop::collection::vec(between(), 0..6))
            .prop_map(|(t, max, between)| Op::PageAll { t, max, between }),
    ]
}

/// One modelled entry.
#[derive(Clone, Debug)]
struct Want {
    hash: Hash,
    payload: Vec<u8>,
}

/// The model of one thread: its hashes (index 0 is the genesis hash), how
/// many entries are durable, and whether the store holds it in memory.
#[derive(Clone, Debug)]
struct Thread {
    hashes: Vec<Hash>,
    entries: Vec<Want>,
    durable: u64,
    loaded: bool,
}

impl Thread {
    fn new(a: &Address) -> Self {
        Thread {
            hashes: vec![genesis_hash(a)],
            entries: Vec::new(),
            durable: 0,
            loaded: false,
        }
    }

    fn head(&self) -> u64 {
        self.entries.len() as u64
    }

    fn push(&mut self, hash: Hash, payload: Vec<u8>) {
        self.hashes.push(hash);
        self.entries.push(Want { hash, payload });
        self.loaded = true;
    }

    fn flushed(&mut self) {
        self.durable = self.head();
    }

    /// A catch-up or paging call loads the thread when its file exists or
    /// it is already in memory.
    fn touched(&mut self) {
        self.loaded |= self.durable > 0;
    }

    fn resolve(&self, have: &Have) -> (u64, Hash) {
        match have {
            Have::Valid(i) => {
                let k = i.index(self.hashes.len());
                (k as u64, self.hashes[k])
            }
            Have::Forked(i, bytes) => {
                let k = i.index(self.hashes.len());
                let mut h = Hash(*bytes);
                if h == self.hashes[k] {
                    h.0[0] ^= 1;
                }
                (k as u64, h)
            }
            Have::Ahead(over, bytes) => (self.head() + over, Hash(*bytes)),
        }
    }
}

fn payload(seq: u64, n: u8) -> Vec<u8> {
    let mut p = seq.to_le_bytes().to_vec();
    p.extend(std::iter::repeat_n(n, usize::from(n % 48)));
    p
}

/// The model's answer to "I have #k with hash h", given at most `max`.
fn expected(m: &Thread, k: u64, h: Hash, max: usize) -> CatchUp {
    let head = m.head();
    if k > head {
        return CatchUp::Ahead { head };
    }
    let ours = m.hashes[k as usize];
    if h != ours {
        return CatchUp::Fork { seq: k, ours };
    }
    // Entries carry no `PartialEq`-friendly expectation here (time_ms is the
    // store's), so `check` compares them field by field; this only marks
    // the variant and `more`.
    CatchUp::Entries {
        entries: Vec::new(),
        more: k + (max as u64) < head,
    }
}

/// Checks one catch-up answer against the model. Returns the entries.
fn check(
    what: &str,
    m: &Thread,
    k: u64,
    h: Hash,
    max: usize,
    got: CatchUp,
) -> Result<Vec<StoredEntry>, TestCaseError> {
    let want = expected(m, k, h, max);
    match (want, got) {
        (
            CatchUp::Entries {
                more: want_more, ..
            },
            CatchUp::Entries { entries, more },
        ) => {
            let last = (k + max as u64).min(m.head());
            let seqs: Vec<u64> = entries.iter().map(|e| e.entry.seq).collect();
            prop_assert_eq!(
                &seqs,
                &(k + 1..=last).collect::<Vec<_>>(),
                "{}: seqs from k={} max={} head={}",
                what,
                k,
                max,
                m.head()
            );
            prop_assert_eq!(more, want_more, "{}: more from k={} max={}", what, k, max);
            for e in &entries {
                let w = &m.entries[e.entry.seq as usize - 1];
                prop_assert_eq!(e.hash, w.hash, "{}: hash of #{}", what, e.entry.seq);
                prop_assert_eq!(&e.entry.payload[..], &w.payload[..], "{}: payload", what);
                prop_assert_eq!(e.entry.kind.as_str(), KIND);
            }
            let end = verify_stored(ChainStart { seq: k, hash: h }, &entries);
            prop_assert!(end.is_ok(), "{}: chain from k={}: {:?}", what, k, end);
            Ok(entries)
        }
        (want, got) => {
            prop_assert_eq!(got, want, "{}: k={} max={} head={}", what, k, max, m.head());
            Ok(Vec::new())
        }
    }
}

/// The real store and its model.
struct World {
    dir: tempfile::TempDir,
    every: u64,
    store: Option<LogStore>,
    model: Vec<Thread>,
    addrs: Vec<Address>,
}

impl World {
    async fn new(every: u64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = open(dir.path(), every).await;
        let addrs: Vec<Address> = (0..THREADS).map(addr).collect();
        World {
            dir,
            every,
            store: Some(store),
            model: addrs.iter().map(Thread::new).collect(),
            addrs,
        }
    }

    fn s(&self) -> &LogStore {
        self.store.as_ref().unwrap()
    }

    async fn append(&mut self, t: usize, n: u8) -> Result<(), TestCaseError> {
        let seq = self.model[t].head() + 1;
        let p = payload(seq, n);
        let ap = self
            .s()
            .append(&self.addrs[t], NewEntry::new(actor(), KIND, p.clone()))
            .await
            .unwrap();
        prop_assert_eq!(ap.seq, seq, "append seq");
        self.model[t].push(ap.hash, p);
        let (hs, hh) = self.s().head(&self.addrs[t]).await.unwrap();
        prop_assert_eq!((hs, hh), (seq, ap.hash), "head after append");
        Ok(())
    }

    async fn flush(&mut self, t: usize) -> Result<(), TestCaseError> {
        self.s().flush(&self.addrs[t]).await.unwrap();
        self.model[t].flushed();
        let m = &self.model[t];
        if m.loaded {
            let d = self.s().durable_head(&self.addrs[t]).await.unwrap();
            prop_assert_eq!(d, (m.durable, m.hashes[m.durable as usize]), "durable head");
        }
        Ok(())
    }

    fn evict(&mut self, t: usize) -> Result<(), TestCaseError> {
        let m = &mut self.model[t];
        let got = self.store.as_ref().unwrap().evict(&self.addrs[t]);
        let idle = m.durable == m.head();
        prop_assert_eq!(
            got,
            m.loaded && idle,
            "evict t={} loaded={} durable={} head={}",
            t,
            m.loaded,
            m.durable,
            m.head()
        );
        if got {
            m.loaded = false;
        }
        Ok(())
    }

    async fn reopen(&mut self) {
        let s = self.store.take().unwrap();
        s.flush_all().await.unwrap();
        drop(s);
        self.store = Some(open(self.dir.path(), self.every).await);
        for m in &mut self.model {
            m.flushed();
            m.loaded = false;
        }
    }

    async fn catch_up(
        &mut self,
        what: &str,
        t: usize,
        k: u64,
        h: Hash,
        max: usize,
    ) -> Result<Vec<StoredEntry>, TestCaseError> {
        let got = self.s().catch_up(&self.addrs[t], k, h, max).await;
        self.model[t].touched();
        let got = match got {
            Ok(got) => got,
            Err(e) => return Err(TestCaseError::fail(format!("{what}: k={k} max={max}: {e}"))),
        };
        check(what, &self.model[t], k, h, max, got)
    }

    async fn between(&mut self, b: &Between) -> Result<(), TestCaseError> {
        match b {
            Between::Nothing => Ok(()),
            Between::Append(t, n) => self.append(*t, *n).await,
            Between::Flush(t) => self.flush(*t).await,
            Between::Evict(t) => self.evict(*t),
            Between::ReopenClean => {
                self.reopen().await;
                Ok(())
            }
        }
    }

    /// Pages thread `t` from (0, genesis), feeding back each page's last
    /// (seq, hash) and doing `between[i]` after page i. The concatenation
    /// must be the whole model log at the end: no gaps, no duplicates.
    async fn page_all(
        &mut self,
        t: usize,
        max: usize,
        between: &[Between],
    ) -> Result<(), TestCaseError> {
        let mut at = (0u64, self.model[t].hashes[0]);
        let mut all: Vec<StoredEntry> = Vec::new();
        let mut page = 0usize;
        loop {
            let head_then = self.model[t].head();
            let got = self.s().catch_up(&self.addrs[t], at.0, at.1, max).await;
            self.model[t].touched();
            let got = match got {
                Ok(got) => got,
                Err(e) => return Err(TestCaseError::fail(format!("page {page}: {e}"))),
            };
            let (entries, more) = match got {
                CatchUp::Entries { entries, more } => (entries, more),
                other => {
                    return Err(TestCaseError::fail(format!(
                        "page {page} from {at:?}: {other:?}"
                    )));
                }
            };
            prop_assert!(
                !(more && entries.is_empty()),
                "page {}: more with no entries",
                page
            );
            prop_assert!(
                entries.len() <= max,
                "page {}: {} > max {}",
                page,
                entries.len(),
                max
            );
            if let Some(last) = entries.last() {
                at = (last.entry.seq, last.hash);
            }
            prop_assert_eq!(
                more,
                at.0 < head_then,
                "page {}: more at {} with head {}",
                page,
                at.0,
                head_then
            );
            all.extend(entries);
            if let Some(b) = between.get(page) {
                self.between(b).await?;
            }
            page += 1;
            // Ops between pages may have appended: page on to the new head.
            if page >= between.len() && at.0 == self.model[t].head() {
                break;
            }
            prop_assert!(page < 10_000, "paging does not end");
        }
        let m = &self.model[t];
        let seqs: Vec<u64> = all.iter().map(|e| e.entry.seq).collect();
        prop_assert_eq!(seqs, (1..=m.head()).collect::<Vec<_>>(), "paged seqs");
        for e in &all {
            prop_assert_eq!(e.hash, m.hashes[e.entry.seq as usize], "paged hash");
        }
        let end = verify_stored(ChainStart::genesis(&self.addrs[t]), &all);
        prop_assert!(end.is_ok(), "paged chain: {:?}", end);
        Ok(())
    }

    async fn apply(&mut self, i: usize, op: &Op) -> Result<(), TestCaseError> {
        match op {
            Op::Append(t, n) => self.append(*t, *n).await,
            Op::Flush(t) => self.flush(*t).await,
            Op::Evict(t) => self.evict(*t),
            Op::ReopenClean => {
                self.reopen().await;
                Ok(())
            }
            Op::CatchUp { t, have, max } => {
                let (k, h) = self.model[*t].resolve(have);
                self.catch_up(&format!("op {i} {have:?}"), *t, k, h, *max)
                    .await
                    .map(|_| ())
            }
            Op::PageAll { t, max, between } => self.page_all(*t, *max, between).await,
        }
    }
}

proptest! {
    #![proptest_config(Config::with_cases(cases(32)))]

    /// Random histories on two threads: every catch-up answer matches the
    /// model (entries k+1..min(k+max, head) with the model's hashes and a
    /// verified chain, `Fork` with our hash, `Ahead` with our head), across
    /// evicts, clean reopens and checkpoint intervals 1..8. At the end each
    /// thread pages to its head from genesis in tail-only, file-only and
    /// mixed states.
    #[test]
    fn catch_up_matches_model(
        every in 1u64..8,
        ops in prop::collection::vec(op(), 1..60),
        final_max in 1usize..21,
    ) {
        runtime().block_on(async {
            let mut w = World::new(every).await;
            for (i, op) in ops.iter().enumerate() {
                w.apply(i, op).await?;
            }
            for t in 0..THREADS {
                w.page_all(t, final_max, &[]).await?;
            }
            // File-only: everything flushed, nothing loaded.
            w.reopen().await;
            for t in 0..THREADS {
                w.page_all(t, final_max, &[]).await?;
            }
            // Mixed: a durable prefix plus a tail, with a flush mid-paging.
            for t in 0..THREADS {
                for n in 0..3u8 {
                    w.append(t, n).await?;
                }
                w.page_all(t, final_max, &[Between::Flush(t), Between::Append(t, 7)]).await?;
            }
            Ok::<(), TestCaseError>(())
        })?;
    }
}

/// Copies every file of a closed log dir except the lock.
fn copy_dir(from: &Path, to: &Path) {
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_file() && e.file_name() != "LOCK" {
            std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

/// One side of the fork scenario.
struct Side {
    store: LogStore,
    hashes: Vec<Hash>,
}

impl Side {
    fn head(&self) -> u64 {
        self.hashes.len() as u64 - 1
    }
}

/// Appends `n` entries tagged `tag`, flushing after those `flush` marks.
async fn grow(s: &mut Side, a: &Address, tag: &str, n: usize, flush: &[bool]) {
    for i in 0..n {
        let p = format!("{tag}{i}").into_bytes();
        let ap = s
            .store
            .append(a, NewEntry::new(actor(), KIND, p))
            .await
            .unwrap();
        s.hashes.push(ap.hash);
        if flush.get(i).copied().unwrap_or(false) {
            s.store.flush(a).await.unwrap();
        }
    }
}

/// `ours.catch_up(j, theirs[j])` for every j the other side can name:
/// entries for the shared prefix, `Fork` at each diverged seq we have,
/// `Ahead` past our head.
async fn cross_check(
    who: &str,
    ours: &Side,
    theirs: &Side,
    a: &Address,
    shared: u64,
    max: usize,
) -> Result<(), TestCaseError> {
    for j in 0..=theirs.head() {
        let h = theirs.hashes[j as usize];
        let got = ours.store.catch_up(a, j, h, max).await;
        let got = match got {
            Ok(got) => got,
            Err(e) => return Err(TestCaseError::fail(format!("{who} j={j}: {e}"))),
        };
        if j > ours.head() {
            prop_assert_eq!(got, CatchUp::Ahead { head: ours.head() }, "{} j={}", who, j);
        } else if j > shared {
            prop_assert_eq!(
                got,
                CatchUp::Fork {
                    seq: j,
                    ours: ours.hashes[j as usize]
                },
                "{} j={} shared={}",
                who,
                j,
                shared
            );
        } else {
            let (entries, more) = match got {
                CatchUp::Entries { entries, more } => (entries, more),
                other => {
                    return Err(TestCaseError::fail(format!(
                        "{who} j={j} shared={shared}: {other:?}"
                    )));
                }
            };
            let last = (j + max as u64).min(ours.head());
            let seqs: Vec<u64> = entries.iter().map(|e| e.entry.seq).collect();
            prop_assert_eq!(seqs, (j + 1..=last).collect::<Vec<_>>(), "{} j={}", who, j);
            prop_assert_eq!(more, last < ours.head(), "{} j={} more", who, j);
            for e in &entries {
                prop_assert_eq!(e.hash, ours.hashes[e.entry.seq as usize]);
            }
            let end = verify_stored(ChainStart { seq: j, hash: h }, &entries);
            prop_assert!(end.is_ok(), "{} j={} chain: {:?}", who, j, end);
        }
    }
    Ok(())
}

/// The replica bisects over the seqs both sides have to find the last
/// shared one, using only catch-up answers from the source.
async fn bisect(source: &Side, replica: &Side, a: &Address) -> u64 {
    let (mut lo, mut hi) = (0u64, source.head().min(replica.head()));
    // Invariant: #lo is shared; everything past `hi` is unknown or forked.
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        match source
            .store
            .catch_up(a, mid, replica.hashes[mid as usize], 1)
            .await
            .unwrap()
        {
            CatchUp::Entries { .. } => lo = mid,
            CatchUp::Fork { .. } => hi = mid - 1,
            other => panic!("bisect at {mid}: {other:?}"),
        }
    }
    lo
}

proptest! {
    #![proptest_config(Config::with_cases(cases(32)))]

    /// Two dirs share a prefix (a byte copy) and then diverge: each answers
    /// the other's diverged points with `Fork` at exactly the seq named,
    /// the shared ones with entries, the bisected fork point is the shared
    /// prefix, and paging from it brings the replica level with the source.
    #[test]
    fn diverged_replica_forks_at_named_seq(
        every in 1u64..8,
        shared in 0usize..16,
        a_extra in 0usize..10,
        b_extra in 0usize..10,
        flush_a in prop::collection::vec(any::<bool>(), 0..10),
        flush_b in prop::collection::vec(any::<bool>(), 0..10),
        reopen_a in any::<bool>(),
        evict_b in any::<bool>(),
        max in 1usize..21,
    ) {
        runtime().block_on(async {
            let a = addr(0);
            let da = tempfile::tempdir().unwrap();
            let db = tempfile::tempdir().unwrap();
            let mut src = Side { store: open(da.path(), every).await, hashes: vec![genesis_hash(&a)] };
            grow(&mut src, &a, "s", shared, &[]).await;
            src.store.flush_all().await.unwrap();
            let prefix = src.hashes.clone();
            drop(src);
            copy_dir(da.path(), db.path());

            let mut src = Side { store: open(da.path(), every).await, hashes: prefix.clone() };
            let mut rep = Side { store: open(db.path(), every).await, hashes: prefix };
            prop_assert_eq!(
                rep.store.head(&a).await.unwrap(),
                (shared as u64, rep.hashes[shared]),
                "the copy has the prefix"
            );
            grow(&mut src, &a, "a", a_extra, &flush_a).await;
            grow(&mut rep, &a, "b", b_extra, &flush_b).await;
            let both = src.hashes.iter().zip(&rep.hashes).enumerate();
            for (j, (x, y)) in both.skip(shared + 1) {
                prop_assert_ne!(x, y, "diverged at {}", j);
            }
            if reopen_a {
                src.store.flush_all().await.unwrap();
                let hashes = std::mem::take(&mut src.hashes);
                drop(src);
                src = Side { store: open(da.path(), every).await, hashes };
            }
            if evict_b {
                rep.store.flush(&a).await.unwrap();
                prop_assert_eq!(rep.store.evict(&a), rep.head() > 0, "evict an idle replica");
            }

            let shared = shared as u64;
            cross_check("src", &src, &rep, &a, shared, max).await?;
            cross_check("rep", &rep, &src, &a, shared, max).await?;
            prop_assert_eq!(bisect(&src, &rep, &a).await, shared, "bisect src<-rep");
            prop_assert_eq!(bisect(&rep, &src, &a).await, shared, "bisect rep<-src");

            // Repair: page the source from the fork point; the replica's
            // prefix plus the pages is the source's whole log.
            let mut at = (shared, rep.hashes[shared as usize]);
            let mut got = rep.hashes[..=shared as usize].to_vec();
            loop {
                let CatchUp::Entries { entries, more } =
                    src.store.catch_up(&a, at.0, at.1, max).await.unwrap()
                else {
                    return Err(TestCaseError::fail(format!("repair page from {at:?}")));
                };
                let end = verify_stored(ChainStart { seq: at.0, hash: at.1 }, &entries);
                prop_assert!(end.is_ok(), "repair chain from {:?}: {:?}", at, end);
                if let Some(l) = entries.last() {
                    at = (l.entry.seq, l.hash);
                }
                got.extend(entries.iter().map(|e| e.hash));
                if !more {
                    break;
                }
            }
            prop_assert_eq!(got, src.hashes.clone(), "repaired log");
            Ok::<(), TestCaseError>(())
        })?;
    }
}
