//! Model tests for log subscriptions (Plan 8 Task 14, spec 9.3: "log
//! events batch but never drop").
//!
//! A client replica is fed only through `LogSub::next` pages while the
//! log grows, forks (truncate then append), and the client polls slowly,
//! disconnects and resumes from its own head, from a stale (possibly
//! forked) mark it saved earlier, or from a mark past the head. The model
//! is the current chain as the test appended it; the client checks every
//! page against it from the stored bytes alone (`entry_hash(raw)`, the
//! decoded `seq` and `prev_hash`), never through the source.
//!
//! Pass criteria, checked after every page and at the end of every case:
//! 1. Concatenating the pages (dropping everything on `reset: true`) gives
//!    exactly the shown-kind entries of the current chain, in seq order,
//!    with no gaps or duplicates, and their hashes and links are the chain's.
//! 2. `srv.secret` never appears, yet `head` moves past it, so a resume
//!    after a server-only tail returns nothing new.
//! 3. A forked or ahead mark gives exactly one page with `reset: true` and
//!    no entries, then the log again from #1.
//! 4. `check_marks` returns exactly the marks on the chain, keyed by the
//!    whole mark.
//!
//! The PR gate runs 32 cases; nightly sets `PROPTEST_CASES` for a soak.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use h7_gateway::logsub::{LogFilter, LogPage, LogSub, check_marks};
use h7_kernel::{Address, Hash, LogEntry, entry_hash, genesis_hash};
use h7_statetree::TreeError;
use h7_statetree::image::Mark;
use h7_statetree::source::{EntrySource, MemSource, Page};
use h7_statetree::traits::BoxFuture;
use h7_store::log::{LogOptions, LogStore, NewEntry};
use proptest::prelude::*;

const T1: &str = "h7://you/laptop/thread/1";
const T2: &str = "h7://you/laptop/thread/2";
const SECRET: &str = "srv.secret";
const KINDS: [&str; 3] = ["a.x", "a.y", SECRET];

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn filter() -> Arc<LogFilter> {
    Arc::new(LogFilter::new(&[SECRET]))
}

/// One shown entry as the client holds it, built from the page bytes only.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Got {
    seq: u64,
    hash: Hash,
    prev: Hash,
    kind: String,
    payload: Bytes,
}

fn decode(raw: &Bytes) -> Got {
    let e = LogEntry::decode(raw).expect("page entries are stored entry bytes");
    Got {
        seq: e.seq,
        hash: entry_hash(raw),
        prev: e.prev_hash,
        kind: e.kind,
        payload: e.payload,
    }
}

/// One appended entry of the model chain.
#[derive(Clone, Debug)]
struct Rec {
    mark: Mark,
    kind: &'static str,
    payload: Bytes,
}

/// The current chain of one thread, as the test appended it.
struct Chain {
    thread: Address,
    recs: Vec<Rec>,
}

impl Chain {
    fn new(thread: Address) -> Chain {
        Chain {
            thread,
            recs: Vec::new(),
        }
    }

    fn len(&self) -> u64 {
        self.recs.len() as u64
    }

    fn hash_at(&self, seq: u64) -> Hash {
        if seq == 0 {
            genesis_hash(&self.thread)
        } else {
            self.recs[(seq - 1) as usize].mark.hash
        }
    }

    fn head(&self) -> Mark {
        Mark {
            seq: self.len(),
            hash: self.hash_at(self.len()),
        }
    }

    fn on_chain(&self, m: Mark) -> bool {
        m.seq <= self.len() && self.hash_at(m.seq) == m.hash
    }

    /// The shown entries with `from <= seq <= to`, as the client must hold them.
    fn shown(&self, from: u64, to: u64) -> Vec<Got> {
        (from.max(1)..=to)
            .filter_map(|seq| {
                let r = &self.recs[(seq - 1) as usize];
                (r.kind != SECRET).then(|| Got {
                    seq,
                    hash: r.mark.hash,
                    prev: self.hash_at(seq - 1),
                    kind: r.kind.to_owned(),
                    payload: r.payload.clone(),
                })
            })
            .collect()
    }

    fn append(&mut self, src: &MemSource, kind: &'static str, payload: u8) -> Mark {
        let payload = Bytes::from(vec![payload]);
        // time from the payload: a fork that re-appends what was cut makes
        // the very same entry (same hash), which is not a fork at all.
        let mark = src.append(&self.thread, kind, payload.clone(), u64::from(payload[0]));
        assert_eq!(
            mark.seq,
            self.len() + 1,
            "the source numbers entries from #1"
        );
        assert_eq!(src.len(&self.thread), mark.seq);
        self.recs.push(Rec {
            mark,
            kind,
            payload,
        });
        mark
    }

    fn truncate(&mut self, src: &MemSource, keep: u64) {
        src.truncate(&self.thread, keep);
        self.recs.truncate(keep as usize);
        assert_eq!(src.len(&self.thread), self.len());
    }
}

/// The client: a replica of the shown entries, its resume point, and the
/// states it passed through (for resuming from a stale mark).
struct Client {
    thread: Address,
    page: usize,
    sub: LogSub,
    head: Mark,
    got: Vec<Got>,
    saved: Vec<(Mark, Vec<Got>)>,
    resets: u64,
}

impl Client {
    fn connect(thread: &Address, from: Option<Mark>, src: &Arc<MemSource>, page: usize) -> LogSub {
        let sub = LogSub::new(thread.clone(), from, filter(), src.clone(), page);
        assert_eq!(sub.thread(), thread);
        assert_eq!(sub.have(), from.unwrap_or_else(|| Mark::genesis(thread)));
        sub
    }

    fn new(thread: Address, src: &Arc<MemSource>, page: usize) -> Client {
        let sub = Client::connect(&thread, None, src, page);
        Client {
            head: Mark::genesis(&thread),
            thread,
            page,
            sub,
            got: Vec::new(),
            saved: Vec::new(),
            resets: 0,
        }
    }

    fn resume(&mut self, from: Mark, got: Vec<Got>, src: &Arc<MemSource>, page: usize) {
        self.page = page;
        self.head = from;
        self.got = got;
        self.sub = Client::connect(&self.thread, Some(from), src, page);
    }

    /// One `next()`, checked against the chain. False when caught up.
    async fn step(&mut self, chain: &Chain) -> bool {
        let have = self.sub.have();
        assert_eq!(have, self.head, "the sub's position is the last page head");
        let bad_mark = !chain.on_chain(have);
        let Some(p) = self.sub.next().await.unwrap() else {
            assert!(
                !bad_mark,
                "a forked or ahead mark must answer a reset page, not None"
            );
            assert_eq!(have, chain.head(), "None only when caught up with the head");
            return false;
        };
        assert_eq!(p.thread, self.thread);
        if bad_mark {
            self.check_reset(&p);
        } else {
            self.check_entries(&p, have, chain);
        }
        true
    }

    fn check_reset(&mut self, p: &LogPage) {
        let genesis = Mark::genesis(&self.thread);
        assert!(p.reset, "a mark off the chain resets: {p:?}");
        assert!(p.entries.is_empty(), "a reset page carries no entries");
        assert_eq!(p.head, genesis, "after a reset the client holds nothing");
        assert!(!p.live);
        assert_eq!(self.sub.have(), genesis);
        self.got.clear();
        self.head = genesis;
        self.resets += 1;
    }

    fn check_entries(&mut self, p: &LogPage, have: Mark, chain: &Chain) {
        assert!(!p.reset, "a mark on the chain never resets: {p:?}");
        assert!(
            p.head.seq > have.seq && p.head.seq - have.seq <= self.page as u64,
            "a page moves the head by 1..=page ({}): {} -> {}",
            self.page,
            have.seq,
            p.head.seq
        );
        assert!(chain.on_chain(p.head), "the page head is on the chain");
        assert_eq!(p.live, p.head.seq == chain.len(), "live means at the head");
        let page: Vec<Got> = p.entries.iter().map(decode).collect();
        assert!(
            page.iter().all(|g| g.kind != SECRET),
            "server-only kinds never leave"
        );
        // Client-side chain checks, from the bytes alone.
        let mut last = self.got.last().map(|g| (g.seq, g.hash));
        for g in &page {
            if let Some((seq, hash)) = last {
                assert!(g.seq > seq, "in seq order, no duplicates");
                if g.seq == seq + 1 {
                    assert_eq!(g.prev, hash, "consecutive entries link");
                }
            } else if g.seq == 1 {
                assert_eq!(g.prev, genesis_hash(&self.thread));
            }
            last = Some((g.seq, g.hash));
        }
        if let Some(g) = page.last()
            && g.seq == p.head.seq
        {
            assert_eq!(g.hash, p.head.hash, "the head is the last entry's hash");
        }
        // Against the model: exactly the shown entries in (have, head].
        assert_eq!(
            page,
            chain.shown(have.seq + 1, p.head.seq),
            "no gaps, no extras"
        );
        self.got.extend(page);
        self.head = p.head;
        assert_eq!(self.sub.have(), p.head);
        self.saved.push((self.head, self.got.clone()));
    }

    /// Polls until caught up; at most one reset on the way.
    async fn drain(&mut self, chain: &Chain) {
        let before = self.resets;
        let limit = 2 * (chain.len() as usize / self.page + 3);
        for _ in 0..limit {
            if !self.step(chain).await {
                assert!(
                    self.resets - before <= 1,
                    "exactly one reset page, then a replay"
                );
                return;
            }
        }
        panic!("not caught up after {limit} pages of {}", self.page);
    }
}

#[derive(Clone, Debug)]
enum Op {
    /// Append one entry (kind index into KINDS).
    Append { kind: usize, payload: u8 },
    /// Keep the first `keep_pct`% of the log, then append (a fork).
    Fork {
        keep_pct: u8,
        kind: usize,
        payload: u8,
    },
    /// The client calls `next()` up to `times` times: a slow client polls
    /// rarely, so appends pile up between its pages.
    Poll { times: u8 },
    /// Disconnect, then resume from the client's own last head.
    Reconnect { page: usize },
    /// Resume from a state the client saved earlier (maybe forked away since).
    ResumeOld { pick: usize, page: usize },
    /// Resume from a mark past the head.
    ResumeAhead {
        by: u64,
        page: usize,
        real_hash: bool,
    },
    /// Check a mixed bag of marks for both threads.
    CheckMarks,
    /// Append on the second thread (for `check_marks`).
    AppendOther { payload: u8 },
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        8 => (0..KINDS.len(), 0u8..4).prop_map(|(kind, payload)| Op::Append { kind, payload }),
        3 => (0u8..4).prop_map(|payload| Op::Append { kind: 2, payload }),
        2 => (0u8..=100, 0..KINDS.len(), 0u8..4)
            .prop_map(|(keep_pct, kind, payload)| Op::Fork { keep_pct, kind, payload }),
        6 => (1u8..6).prop_map(|times| Op::Poll { times }),
        1 => (1usize..=32).prop_map(|page| Op::Reconnect { page }),
        1 => (any::<usize>(), 1usize..=32).prop_map(|(pick, page)| Op::ResumeOld { pick, page }),
        1 => (0u64..3, 1usize..=32, any::<bool>())
            .prop_map(|(by, page, real_hash)| Op::ResumeAhead { by, page, real_hash }),
        1 => Just(Op::CheckMarks),
        1 => (0u8..4).prop_map(|payload| Op::AppendOther { payload }),
    ]
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// Every mark this case made for `chain` (current or forked away), plus
/// genesis, the head + 1, a wrong hash at a real seq, and another
/// thread's genesis at seq 0.
fn candidates(chain: &Chain, made: &HashSet<Mark>, other: &Address) -> Vec<(Address, Mark)> {
    let t = &chain.thread;
    let mut out: Vec<(Address, Mark)> = made.iter().map(|m| (t.clone(), *m)).collect();
    out.push((t.clone(), Mark::genesis(t)));
    out.push((t.clone(), Mark::genesis(other)));
    out.push((
        t.clone(),
        Mark {
            seq: chain.len() + 1,
            hash: chain.head().hash,
        },
    ));
    out.push((
        t.clone(),
        Mark {
            seq: chain.len().max(1),
            hash: Hash([9; 32]),
        },
    ));
    out
}

async fn run(ops: Vec<Op>, first_page: usize) {
    let src = MemSource::new();
    let t1 = a(T1);
    let t2 = a(T2);
    let mut chain = Chain::new(t1.clone());
    let mut other = Chain::new(t2.clone());
    let mut made: HashSet<Mark> = HashSet::new();
    let mut made_other: HashSet<Mark> = HashSet::new();
    let mut client = Client::new(t1.clone(), &src, first_page);

    for op in ops {
        match op {
            Op::Append { kind, payload } => {
                made.insert(chain.append(&src, KINDS[kind], payload));
            }
            Op::Fork {
                keep_pct,
                kind,
                payload,
            } => {
                let keep = chain.len() * u64::from(keep_pct) / 100;
                chain.truncate(&src, keep);
                made.insert(chain.append(&src, KINDS[kind], payload));
            }
            Op::Poll { times } => {
                for _ in 0..times {
                    if !client.step(&chain).await {
                        break;
                    }
                }
            }
            Op::Reconnect { page } => {
                let (head, got) = (client.head, client.got.clone());
                client.resume(head, got, &src, page);
            }
            Op::ResumeOld { pick, page } => {
                if !client.saved.is_empty() {
                    let (m, got) = client.saved[pick % client.saved.len()].clone();
                    client.resume(m, got, &src, page);
                }
            }
            Op::ResumeAhead {
                by,
                page,
                real_hash,
            } => {
                let hash = match made.iter().next() {
                    Some(m) if real_hash => m.hash,
                    _ => Hash([7; 32]),
                };
                let m = Mark {
                    seq: chain.len() + 1 + by,
                    hash,
                };
                let got = client.got.clone();
                client.resume(m, got, &src, page);
                assert!(client.step(&chain).await, "an ahead mark answers a page");
                assert_eq!(client.head, Mark::genesis(&t1), "and it was a reset");
            }
            Op::CheckMarks => {
                let mut marks = candidates(&chain, &made, &t2);
                marks.extend(candidates(&other, &made_other, &t1));
                let ok = check_marks(&*src, &marks).await;
                let want: HashSet<(Address, Mark)> = marks
                    .iter()
                    .filter(|(t, m)| {
                        if *t == t1 {
                            chain.on_chain(*m)
                        } else {
                            other.on_chain(*m)
                        }
                    })
                    .cloned()
                    .collect();
                assert_eq!(
                    ok, want,
                    "exactly the marks on the chain, by the whole mark"
                );
            }
            Op::AppendOther { payload } => {
                made_other.insert(other.append(&src, "a.x", payload));
            }
        }
    }

    // Criterion 1: caught up, the replica is exactly the shown chain.
    client.drain(&chain).await;
    assert_eq!(client.got, chain.shown(1, chain.len()));
    // Criterion 2: the head moved past any server-only tail, so resuming
    // from it returns nothing new.
    assert_eq!(client.head, chain.head());
    let mut again = Client::connect(&t1, Some(client.head), &src, client.page);
    assert_eq!(
        again.next().await.unwrap(),
        None,
        "nothing new after a server-only tail"
    );
    // A fresh client from nothing gets the same replica.
    let mut fresh = Client::new(t1.clone(), &src, 1 + (chain.len() as usize % 32));
    fresh.drain(&chain).await;
    assert_eq!(fresh.got, client.got);
    assert_eq!(fresh.resets, 0, "nothing resets a client that starts empty");
}

/// Layer-1 case count: `PROPTEST_CASES` when set (nightly uses 20000), else `n`.
// TODO(test-support): use `h7_test_support::cases` once that crate lands.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(n)
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::with_cases(cases(32))
    })]

    #[test]
    fn pages_build_exactly_the_shown_chain(ops in prop::collection::vec(op(), 0..80), page in 1usize..=32) {
        rt().block_on(run(ops, page));
    }
}

// ---- rules ----

#[tokio::test]
async fn a_server_only_tail_moves_the_head_and_a_resume_gets_nothing() {
    let src = MemSource::new();
    let t = a(T1);
    src.append(&t, "a.x", "hi", 1);
    src.append(&t, SECRET, "k1", 2);
    let last = src.append(&t, SECRET, "k2", 3);
    let mut sub = LogSub::new(t.clone(), None, filter(), src.clone(), 1);
    let mut shown = 0;
    while let Some(p) = sub.next().await.unwrap() {
        shown += p.entries.len();
    }
    assert_eq!((shown, sub.have()), (1, last));
    let mut resumed = LogSub::new(t, Some(last), filter(), src.clone(), 5);
    assert_eq!(resumed.next().await.unwrap(), None);
}

#[tokio::test]
async fn a_forked_mark_resets_once_then_replays_from_one() {
    let src = MemSource::new();
    let t = a(T1);
    src.append(&t, "a.x", "1", 1);
    let old = src.append(&t, "a.y", "2", 2);
    src.truncate(&t, 1);
    src.append(&t, "a.y", "other", 3);
    src.append(&t, "a.x", "3", 4);
    let mut sub = LogSub::new(t.clone(), Some(old), filter(), src.clone(), 32);
    let p = sub.next().await.unwrap().unwrap();
    assert!(p.reset && p.entries.is_empty() && p.head == Mark::genesis(&t));
    let p = sub.next().await.unwrap().unwrap();
    assert!(!p.reset && p.live);
    assert_eq!(
        p.entries.iter().map(|b| decode(b).seq).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert_eq!(sub.next().await.unwrap(), None);
}

#[tokio::test]
async fn check_marks_keys_by_the_whole_mark() {
    let src = MemSource::new();
    let t = a(T1);
    let m1 = src.append(&t, "a.x", "1", 1);
    let wrong = Mark {
        seq: 1,
        hash: Hash([1; 32]),
    };
    let ok = check_marks(&*src, &[(t.clone(), m1), (t.clone(), wrong)]).await;
    assert_eq!(ok, HashSet::from([(t.clone(), m1)]));
    // An empty thread: only its own genesis is valid.
    let t3 = a("h7://you/laptop/thread/3");
    let ok = check_marks(
        &*src,
        &[
            (t3.clone(), Mark::genesis(&t3)),
            (t3.clone(), Mark::genesis(&t)),
            (
                t3.clone(),
                Mark {
                    seq: 1,
                    hash: m1.hash,
                },
            ),
        ],
    )
    .await;
    assert_eq!(ok, HashSet::from([(t3.clone(), Mark::genesis(&t3))]));
}

/// A source that appends one more entry to the thread right after its
/// first read, so the append lands while `next()` is still running.
struct AppendsDuringPoll {
    inner: Arc<MemSource>,
    armed: AtomicBool,
}

impl EntrySource for AppendsDuringPoll {
    fn catch_up<'a>(
        &'a self,
        thread: &'a Address,
        have: Mark,
        max: usize,
    ) -> BoxFuture<'a, Result<Page, TreeError>> {
        Box::pin(async move {
            let page = self.inner.catch_up(thread, have, max).await;
            if self.armed.swap(false, Ordering::SeqCst) {
                self.inner.append(thread, "a.x", "late", 99);
            }
            page
        })
    }

    fn head<'a>(&'a self, thread: &'a Address) -> BoxFuture<'a, Result<Mark, TreeError>> {
        self.inner.head(thread)
    }
}

#[tokio::test]
async fn a_log_append_during_a_poll_is_delivered() {
    let mem = MemSource::new();
    let t = a(T1);
    mem.append(&t, "a.x", "1", 1);
    mem.append(&t, "a.y", "2", 2);
    let src = Arc::new(AppendsDuringPoll {
        inner: mem.clone(),
        armed: AtomicBool::new(true),
    });
    let mut sub = LogSub::new(t.clone(), None, filter(), src, 32);
    let mut seqs = Vec::new();
    while let Some(p) = sub.next().await.unwrap() {
        assert!(!p.reset);
        seqs.extend(p.entries.iter().map(|b| decode(b).seq));
        assert!(seqs.len() <= 3, "no entry twice: {seqs:?}");
    }
    assert_eq!(seqs, vec![1, 2, 3], "the late entry arrives, once");
    assert_eq!(sub.have().seq, mem.len(&t));
}

// ---- concurrent writer and a slow reader with random pauses ----

/// xorshift64*: deterministic per seed, no extra dev-dependency.
struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) % n.max(1)
    }
}

/// How the writer and reader pause. The PR gate runs on one thread with a
/// paused clock (yields plus `advance`, no real time passes); nightly races
/// them on worker threads with real sleeps.
#[derive(Clone, Copy)]
enum Pauses {
    Paused,
    Real,
}

async fn pause(how: Pauses, micros: u64) {
    match how {
        Pauses::Paused => {
            for _ in 0..=(micros % 8) {
                tokio::task::yield_now().await;
            }
            tokio::time::advance(Duration::from_micros(micros)).await;
        }
        Pauses::Real => tokio::time::sleep(Duration::from_micros(micros)).await,
    }
}

async fn concurrent_case(seed: u64, how: Pauses) {
    let src = MemSource::new();
    let t = a(T1);
    let writer = {
        let src = src.clone();
        let t = t.clone();
        tokio::spawn(async move {
            let mut rng = Rng(seed.wrapping_mul(2).wrapping_add(0x9E37_79B9_7F4A_7C15));
            let mut chain = Chain::new(t);
            for _ in 0..300 {
                let r = rng.below(100);
                if r < 4 {
                    let keep = rng.below(chain.len() + 1);
                    chain.truncate(&src, keep);
                }
                let kind = KINDS[rng.below(3) as usize];
                chain.append(&src, kind, rng.below(4) as u8);
                if rng.below(4) == 0 {
                    pause(how, rng.below(300)).await;
                } else {
                    tokio::task::yield_now().await;
                }
            }
            chain
        })
    };
    let mut rng = Rng(seed.wrapping_add(1));
    let mut page = 1 + rng.below(32) as usize;
    let mut sub = LogSub::new(t.clone(), None, filter(), src.clone(), page);
    let mut got: Vec<Got> = Vec::new();
    let check = |p: LogPage, got: &mut Vec<Got>| {
        assert_eq!(p.thread, t);
        if p.reset {
            assert!(p.entries.is_empty());
            assert_eq!(p.head, Mark::genesis(&t));
            got.clear();
            return;
        }
        for g in p.entries.iter().map(decode) {
            assert_ne!(g.kind, SECRET);
            if let Some(last) = got.last() {
                assert!(g.seq > last.seq, "in order, no duplicates");
                if g.seq == last.seq + 1 {
                    assert_eq!(g.prev, last.hash, "consecutive entries link");
                }
            }
            got.push(g);
        }
        assert!(got.last().is_none_or(|g| g.seq <= p.head.seq));
    };
    while !writer.is_finished() {
        match rng.below(10) {
            0 => {
                // disconnect and resume from the last head
                page = 1 + rng.below(32) as usize;
                sub = LogSub::new(t.clone(), Some(sub.have()), filter(), src.clone(), page);
            }
            1..=3 => pause(how, rng.below(500)).await,
            _ => {
                if let Some(p) = sub.next().await.unwrap() {
                    check(p, &mut got);
                } else {
                    tokio::task::yield_now().await;
                }
            }
        }
    }
    let chain = writer.await.unwrap();
    for _ in 0..(2 * (chain.len() as usize / page + 3)) {
        match sub.next().await.unwrap() {
            Some(p) => check(p, &mut got),
            None => break,
        }
    }
    assert_eq!(sub.next().await.unwrap(), None, "caught up");
    assert_eq!(got, chain.shown(1, chain.len()), "seed {seed}");
    assert_eq!(sub.have(), chain.head(), "seed {seed}");
}

#[tokio::test(start_paused = true)]
async fn a_slow_reader_beside_a_writer_converges() {
    for seed in 0..8 {
        concurrent_case(seed, Pauses::Paused).await;
    }
}

/// The same rule with real threads and real sleeps, over many seeds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "nightly"]
async fn a_slow_reader_beside_a_writer_converges_on_worker_threads() {
    let seeds = u64::from(cases(256) / 8).max(16);
    for seed in 0..seeds {
        concurrent_case(seed, Pauses::Real).await;
    }
}

// ---- a store restarted between two subscriptions ----

/// An in-memory log store that keeps only flushed entries across a reopen.
// TODO(store fake): switch to `h7_store::testing::fake_log_store()` once the
// store track lands it.
struct FakeLogStore {
    src: Arc<MemSource>,
    flushed: Mutex<HashMap<Address, u64>>,
}

fn fake_log_store() -> FakeLogStore {
    FakeLogStore {
        src: MemSource::new(),
        flushed: Mutex::new(HashMap::new()),
    }
}

impl FakeLogStore {
    fn source(&self) -> Arc<dyn EntrySource> {
        self.src.clone()
    }

    fn append(&self, thread: &Address, kind: &str, payload: Bytes, time_ms: u64) -> Mark {
        self.flushed
            .lock()
            .unwrap()
            .entry(thread.clone())
            .or_insert(0);
        self.src.append(thread, kind, payload, time_ms)
    }

    fn flush(&self, thread: &Address) {
        let len = self.src.len(thread);
        self.flushed.lock().unwrap().insert(thread.clone(), len);
    }

    /// A restart: every thread loses what was appended after its last flush.
    fn reopen(&self) {
        for (thread, keep) in self.flushed.lock().unwrap().iter() {
            self.src.truncate(thread, *keep);
        }
    }
}

/// Appends `n` entries numbered from `from`, tagged `tag` (so entries
/// written after a restart never hash like the ones it lost).
fn fake_append(
    store: &FakeLogStore,
    t: &Address,
    from: u64,
    n: u64,
    tag: &str,
    all: &mut Vec<Got>,
) {
    for i in from..from + n {
        let kind = kind_for(i);
        let payload = Bytes::from(format!("{tag} {i}"));
        let m = store.append(t, kind, payload.clone(), i);
        let prev = all.last().map_or_else(|| genesis_hash(t), |g| g.hash);
        assert_eq!(m.seq, all.len() as u64 + 1);
        all.push(Got {
            seq: m.seq,
            hash: m.hash,
            prev,
            kind: kind.to_owned(),
            payload,
        });
    }
}

/// Reads pages until caught up (or `until` is reached); returns the reset
/// pages seen. A reset drops what the client held.
async fn read_resetting(sub: &mut LogSub, until: Option<u64>, out: &mut Vec<Got>) -> u64 {
    let mut resets = 0;
    for _ in 0..10_000 {
        if until.is_some_and(|u| sub.have().seq >= u) {
            return resets;
        }
        let Some(p) = sub.next().await.unwrap() else {
            return resets;
        };
        if p.reset {
            assert!(p.entries.is_empty());
            out.clear();
            resets += 1;
        }
        out.extend(p.entries.iter().map(decode));
        assert_eq!(sub.have(), p.head);
    }
    panic!("no end");
}

/// `first` entries flushed, the client reads up to `split`; then `lost`
/// unflushed entries (the client reads them too) that the restart drops;
/// then `more` entries after the restart. Resuming from the client's head
/// sends the rest once and in order; when the client held lost entries it
/// gets exactly one reset and the whole log again.
async fn fake_restart_case(page: usize, first: u64, split: u64, lost: u64, more: u64) {
    let store = fake_log_store();
    let t = a(T1);
    let mut all: Vec<Got> = Vec::new();
    let mut got: Vec<Got> = Vec::new();

    fake_append(&store, &t, 0, first, "entry", &mut all);
    let mut sub = LogSub::new(t.clone(), None, filter(), store.source(), page);
    read_resetting(&mut sub, Some(split), &mut got).await;
    store.flush(&t);
    fake_append(&store, &t, first, lost, "lost", &mut all);
    if lost > 0 {
        read_resetting(&mut sub, None, &mut got).await;
    }
    let have = sub.have();
    drop(sub);

    store.reopen();
    all.truncate(first as usize);
    fake_append(&store, &t, first, more, "after", &mut all);
    let mut sub = LogSub::new(t.clone(), Some(have), filter(), store.source(), page);
    let resets = read_resetting(&mut sub, None, &mut got).await;

    let case = format!("page {page} first {first} split {split} lost {lost} more {more}");
    let want: Vec<Got> = all.iter().filter(|g| g.kind != SECRET).cloned().collect();
    assert_eq!(got, want, "{case}: once, in order");
    assert_eq!(resets, u64::from(have.seq > first), "{case}: resets");
    let head = all.last().map_or_else(
        || Mark::genesis(&t),
        |g| Mark {
            seq: g.seq,
            hash: g.hash,
        },
    );
    assert_eq!(sub.have(), head, "{case}");
    assert_eq!(sub.next().await.unwrap(), None, "{case}: caught up");
}

#[tokio::test]
async fn a_restarted_store_sends_the_rest_once_and_in_order() {
    for (page, first, split, lost, more) in [
        (7, 40, 20, 0, 0),
        (7, 40, 20, 0, 9),
        (1, 13, 6, 0, 3),
        (32, 50, 25, 0, 10),
        (4, 16, 16, 0, 4),
        (5, 10, 0, 0, 0),
        (3, 21, 11, 4, 0),
        (2, 9, 9, 3, 7),
    ] {
        fake_restart_case(page, first, split, lost, more).await;
    }
}

// ---- the real store, restarted between two subscriptions (nightly) ----

fn actor() -> Address {
    a("h7://you/laptop/user/1")
}

fn opts() -> LogOptions {
    LogOptions {
        sync_window: Duration::from_millis(2),
        max_tail_bytes: 4 << 20,
        // Small, so resumes read from a sidecar checkpoint.
        checkpoint_every: 4,
    }
}

fn kind_for(i: u64) -> &'static str {
    match i % 5 {
        1 | 4 => SECRET,
        2 => "a.y",
        _ => "a.x",
    }
}

async fn append_n(store: &LogStore, t: &Address, from: u64, n: u64, all: &mut Vec<Got>) {
    for i in from..from + n {
        let kind = kind_for(i);
        let payload = Bytes::from(format!("entry {i}"));
        let ap = store
            .append(t, NewEntry::new(actor(), kind, payload.clone()))
            .await
            .unwrap();
        let prev = all.last().map_or_else(|| genesis_hash(t), |g| g.hash);
        assert_eq!(ap.seq, all.len() as u64 + 1);
        all.push(Got {
            seq: ap.seq,
            hash: ap.hash,
            prev,
            kind: kind.to_owned(),
            payload,
        });
    }
}

async fn read_pages(sub: &mut LogSub, until: Option<u64>, out: &mut Vec<Got>) {
    for _ in 0..10_000 {
        if until.is_some_and(|u| sub.have().seq >= u) {
            return;
        }
        let Some(p) = sub.next().await.unwrap() else {
            return;
        };
        assert!(!p.reset, "a valid mark on a real store never resets");
        out.extend(p.entries.iter().map(decode));
        assert_eq!(sub.have(), p.head);
    }
    panic!("no end");
}

async fn restart_case(page: usize, first: u64, more: u64, split: u64) {
    let dir = tempfile::tempdir().unwrap();
    let t = a(T1);
    let mut all: Vec<Got> = Vec::new();
    let mut got: Vec<Got> = Vec::new();

    let store = LogStore::open(dir.path(), opts()).unwrap();
    append_n(&store, &t, 0, first, &mut all).await;
    let have = {
        let mut sub = LogSub::new(t.clone(), None, filter(), Arc::new(store.clone()), page);
        read_pages(&mut sub, Some(split), &mut got).await;
        sub.have()
    };
    store.flush_all().await.unwrap();
    drop(store);

    let dir_path = dir.path().to_path_buf();
    let store = tokio::task::spawn_blocking(move || LogStore::open(&dir_path, opts()))
        .await
        .unwrap()
        .unwrap();
    // Some after the restart too, left in the unsynced tail.
    append_n(&store, &t, first, more, &mut all).await;
    let source: Arc<dyn EntrySource> = Arc::new(store.clone());
    let mut sub = LogSub::new(t.clone(), Some(have), filter(), source.clone(), page);
    read_pages(&mut sub, None, &mut got).await;

    let want: Vec<Got> = all.iter().filter(|g| g.kind != SECRET).cloned().collect();
    assert_eq!(
        got, want,
        "page {page} first {first} more {more} split {split}: once, in order"
    );
    let head = all.last().map_or_else(
        || Mark::genesis(&t),
        |g| Mark {
            seq: g.seq,
            hash: g.hash,
        },
    );
    assert_eq!(sub.have(), head);
    assert_eq!(
        LogSub::new(t.clone(), Some(head), filter(), source.clone(), page)
            .next()
            .await
            .unwrap(),
        None
    );

    // Marks against the real store: every real one is valid, bad ones are not.
    let mut marks: Vec<(Address, Mark)> = all
        .iter()
        .map(|g| {
            (
                t.clone(),
                Mark {
                    seq: g.seq,
                    hash: g.hash,
                },
            )
        })
        .collect();
    marks.push((t.clone(), Mark::genesis(&t)));
    let bad = [
        Mark {
            seq: head.seq + 1,
            hash: head.hash,
        },
        Mark {
            seq: head.seq.max(1),
            hash: Hash([3; 32]),
        },
        Mark::genesis(&actor()),
    ];
    marks.extend(bad.iter().map(|m| (t.clone(), *m)));
    let ok = check_marks(&*source, &marks).await;
    assert_eq!(ok.len(), marks.len() - bad.len());
    assert!(bad.iter().all(|m| !ok.contains(&(t.clone(), *m))));

    // Bad marks on the real store reset once, then replay from #1.
    for m in bad {
        let mut sub = LogSub::new(t.clone(), Some(m), filter(), source.clone(), page);
        let p = sub.next().await.unwrap().unwrap();
        assert!(
            p.reset && p.entries.is_empty() && p.head == Mark::genesis(&t),
            "{m:?}"
        );
        let mut again = Vec::new();
        read_pages(&mut sub, None, &mut again).await;
        assert_eq!(again, want);
    }
}

/// The restart rule on the real `LogStore` in a temp dir, with sidecar
/// checkpoints and an unsynced tail.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "nightly"]
async fn a_restarted_real_store_sends_the_rest_once_and_in_order() {
    for (page, first, more, split) in [
        (7, 40, 0, 20),
        (7, 40, 9, 20),
        (1, 13, 3, 6),
        (3, 21, 5, 11),
        (32, 50, 10, 25),
        (4, 16, 4, 16),
        (5, 10, 0, 0),
        (2, 9, 7, 9),
    ] {
        restart_case(page, first, more, split).await;
    }
}
