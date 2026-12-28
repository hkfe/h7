// server/store/tests/crash_images.rs
//! Power-loss image model for the thread log.
//!
//! A real `LogStore` writes a log in batches (one `flush` per batch, sync
//! window 1 h so nothing else writes). After every flush the exact log and
//! `.idx` bytes and the durable head are recorded. Between two sync points
//! (P = bytes at sync i, F = bytes at sync i+1) a crash can leave any of
//! these images on disk:
//!
//! - (a) P plus a prefix of F's new bytes: a process kill mid write;
//! - (b) the 4096-byte pages of the unsynced region each present, zero-filled
//!   or garbage, and the file cut anywhere past P: power loss with
//!   out-of-order page writeback;
//! - (c) 0..header bytes of a brand-new log: a torn first write;
//! - (d) a `.idx` sidecar that is missing, torn, zero-tailed, stale (from an
//!   older sync) or ahead (from a later sync, or forged);
//! - (e) old `.torn-<off>[-n]` files, to force name collisions;
//! - (f) a crash on top of a recovery: the image is opened, one entry is
//!   appended and flushed, and that write is torn too.
//!
//! Every image is written to a fresh folder and opened. A recovered thread
//! must hold a prefix of the original chain, at least sync i's head when the
//! image holds all of P (I1), verify, not count as a bad log, and recover
//! the same head without its `.idx`. The next write must leave exactly the
//! recovered prefix plus the new frame, keep the cut bytes in a new
//! `.torn-<off>[-n]` file (unless they are the start of that same write,
//! which then holds them) and never touch an older one.
//!
//! A clean image (P intact, then a prefix of F's bytes, then zeros or
//! nothing: what an in-order writeback can leave) must always recover. An
//! image with garbage past P, or a zero page before a present page, may also
//! be refused, but only with `Corrupt`/`HashMismatch`, counted in
//! `bad_logs`, with every file left as it was: the format cannot tell such
//! damage from a flipped bit in acknowledged bytes (see the named tests at
//! the end).
//!
//! Nightly only (layer 2): every test here is `#[ignore = "nightly"]`, so
//! the PR gate never runs it. Each test prints its run time; nothing limits
//! it. `H7_CRASH_IMAGES_CASES` sets the random part's case count (default
//! 64). It does not follow `PROPTEST_CASES`: one case records a store and
//! opens dozens of images, so the nightly's 20000 would not fit a time
//! slice. The layer-1 guard of the torn-header rule is the table test in
//! `tests/frame.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use h7_store::StoreError;
use h7_store::frame::{
    CHECKPOINT_LEN, ChainStart, Checkpoint, FRAME_OVERHEAD, IDX_HEADER_LEN, encode_header,
    header_len, read_header, scan_bytes,
};
use h7_store::kernel::{Address, Hash, genesis_hash};
use h7_store::log::{LogOptions, LogStore, NewEntry};
use proptest::prelude::*;
use proptest::sample::Index;
use proptest::test_runner::{Config, TestRunner};

const PAGE: usize = 4096;
const AFTER: &[u8] = b"after-crash";

fn rt() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap()
    })
}

/// Prints how long a test ran when it ends (reported, never limited).
struct Timer(&'static str, Instant);

impl Timer {
    fn start(name: &'static str) -> Self {
        Self(name, Instant::now())
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        println!(
            "crash_images: {} ran {:.1}s",
            self.0,
            self.1.elapsed().as_secs_f64()
        );
    }
}

fn thread() -> Address {
    "h7://you/laptop/thread/crash".parse().unwrap()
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

/// `<hex(blake3(address))>.log`, as `LogStore::path_for` names it.
fn log_name() -> String {
    format!("{}.log", Hash::of(thread().to_string().as_bytes()))
}

fn idx_name() -> String {
    format!("{}.idx", Hash::of(thread().to_string().as_bytes()))
}

fn torn_name(off: u64, n: u32) -> String {
    if n == 0 {
        format!("{}.torn-{off}", log_name())
    } else {
        format!("{}.torn-{off}-{n}", log_name())
    }
}

/// xorshift64*, for payloads and garbage; never 0.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0x9e37_79b9_7f4a_7c15) | 1)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next_u64() as u8).collect()
    }

    /// Garbage that is not all zero (an all-zero run is the zero model).
    fn garbage(&mut self, n: usize) -> Vec<u8> {
        let mut b = self.bytes(n);
        if !b.is_empty() && b.iter().all(|&x| x == 0) {
            b[0] = 0xa5;
        }
        b
    }
}

/// A log and its chain: `ends[s]` is where entry #s ends (`ends[0]` is the
/// header length), `hashes[s]` its hash (`hashes[0]` the genesis hash).
#[derive(Clone, Debug)]
struct Reference {
    log: Vec<u8>,
    ends: Vec<u64>,
    hashes: Vec<Hash>,
}

/// The state right after one flush returned.
#[derive(Clone, Debug)]
struct SyncPoint {
    log: Vec<u8>,
    idx: Vec<u8>,
    head: u64,
}

#[derive(Debug)]
struct Recording {
    every: u64,
    syncs: Vec<SyncPoint>,
    reference: Reference,
}

/// Writes `batches` (payload sizes) through a real store, one flush per
/// batch, and records the bytes on disk after each flush.
fn record(batches: &[Vec<usize>], every: u64, seed: u64) -> Recording {
    let a = thread();
    let dir = tempfile::tempdir().unwrap();
    let mut rng = Rng::new(seed);
    let mut syncs = vec![SyncPoint {
        log: Vec::new(),
        idx: Vec::new(),
        head: 0,
    }];
    rt().block_on(async {
        let s = LogStore::open(dir.path(), opts(every)).unwrap();
        let path = s.path_for(&a);
        assert_eq!(path.file_name().unwrap().to_str().unwrap(), log_name());
        for batch in batches {
            for &n in batch {
                let e = NewEntry::new(actor(), "user", rng.bytes(n));
                s.append(&a, e).await.unwrap();
            }
            s.flush(&a).await.unwrap();
            let log = std::fs::read(&path).unwrap();
            let idx = std::fs::read(path.with_extension("idx")).unwrap_or_default();
            let (head, _) = s.durable_head(&a).await.unwrap();
            assert_eq!(head, s.head(&a).await.unwrap().0);
            let prev = syncs.last().unwrap();
            assert!(log.starts_with(&prev.log), "the log only grows");
            assert!(log.len() > prev.log.len());
            syncs.push(SyncPoint { log, idx, head });
        }
    });
    let reference = reference_of(&syncs.last().unwrap().log);
    for sp in &syncs {
        if sp.head > 0 {
            assert_eq!(reference.ends[sp.head as usize], sp.log.len() as u64);
        }
    }
    Recording {
        every,
        syncs,
        reference,
    }
}

/// Parses a whole, clean log into its chain.
fn reference_of(log: &[u8]) -> Reference {
    let a = thread();
    let hl = header_len(&a.to_string());
    assert_eq!(
        &log[..hl as usize],
        &encode_header(&a.to_string()).unwrap()[..]
    );
    let g = ChainStart::genesis(&a);
    let scan = scan_bytes(Path::new("ref"), &log[hl as usize..], hl, g, Some(0)).unwrap();
    assert!(!scan.torn);
    assert_eq!(scan.end, log.len() as u64);
    let mut ends = vec![hl];
    let mut hashes = vec![g.hash];
    for e in &scan.entries {
        ends.push(ends.last().unwrap() + (e.raw.len() + FRAME_OVERHEAD) as u64);
        hashes.push(e.hash);
    }
    Reference {
        log: log.to_vec(),
        ends,
        hashes,
    }
}

/// What is on disk when the folder is opened again.
#[derive(Clone, Debug, Default)]
struct Image {
    /// `None`: no log file.
    log: Option<Vec<u8>>,
    /// `None`: no `.idx` file.
    idx: Option<Vec<u8>>,
    /// Old torn copies: (file name, bytes).
    torn: Vec<(String, Vec<u8>)>,
}

/// What the image must keep, and whether it must recover.
#[derive(Clone, Copy, Debug)]
struct Expect {
    /// Bytes known durable (P).
    p_len: usize,
    /// The head they hold.
    p_head: u64,
    /// The image is clean past P: it must recover.
    live: bool,
}

/// After a recovery and one more write: the new chain and what was durable
/// before that write.
struct Next {
    reference: Reference,
    p_len: usize,
    p_head: u64,
    /// The torn copies and sidecar the write left.
    torn: BTreeMap<String, Vec<u8>>,
    idx: Option<Vec<u8>>,
}

fn write_image(dir: &Path, img: &Image) {
    let log = dir.join(log_name());
    let idx = dir.join(idx_name());
    match &img.log {
        Some(b) => std::fs::write(&log, b).unwrap(),
        None => {
            let _ = std::fs::remove_file(&log);
        }
    }
    match &img.idx {
        Some(b) => std::fs::write(&idx, b).unwrap(),
        None => {
            let _ = std::fs::remove_file(&idx);
        }
    }
    for (name, b) in &img.torn {
        std::fs::write(dir.join(name), b).unwrap();
    }
}

fn torn_files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.contains(".torn-")
                .then(|| (name, std::fs::read(e.path()).unwrap()))
        })
        .collect()
}

/// Opens an image in a fresh folder and returns what the thread loads as.
fn load_only(img: &Image, every: u64) -> Result<(u64, Hash), String> {
    let dir = tempfile::tempdir().unwrap();
    write_image(dir.path(), img);
    rt().block_on(async {
        let s = LogStore::open(dir.path(), opts(every)).unwrap();
        s.durable_head(&thread()).await.map_err(|e| e.to_string())
    })
}

/// The whole check of one image. `None` when the image was refused.
fn check(r: &Reference, img: &Image, x: Expect, every: u64, ctx: &str) -> Option<Next> {
    let a = thread();
    if img.idx.is_some() {
        // A sidecar is a cache: with or without it, the same head.
        let with = load_only(img, every);
        let without = load_only(
            &Image {
                idx: None,
                ..img.clone()
            },
            every,
        );
        match (&with, &without) {
            (Ok(h1), Ok(h2)) => assert_eq!(h1, h2, "{ctx}: the .idx changed the head"),
            (Err(_), Err(_)) => {}
            _ => panic!("{ctx}: with .idx {with:?}, without {without:?}"),
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    write_image(dir, img);
    let path = dir.join(log_name());
    let before = torn_files(dir);
    let image_len = img.log.as_ref().map_or(0, Vec::len);
    let header_ok = match read_header(&path) {
        Ok(h) => h.is_some(),
        Err(_) => false,
    };
    let holds_p = img
        .log
        .as_ref()
        .is_some_and(|l| l.len() >= x.p_len && l[..x.p_len] == r.log[..x.p_len]);
    rt().block_on(async {
        let s = LogStore::open(dir, opts(every)).unwrap();
        let got = s.durable_head(&a).await;
        let (seq, hash) = match got {
            Err(e) => {
                assert!(!x.live, "{ctx}: a clean image was refused: {e}");
                assert!(
                    matches!(
                        e,
                        StoreError::Corrupt { .. } | StoreError::HashMismatch { .. }
                    ),
                    "{ctx}: refused with {e}"
                );
                assert!(s.verify(&a).await.is_err(), "{ctx}");
                assert!(
                    s.append(&a, NewEntry::new(actor(), "user", AFTER.to_vec()))
                        .await
                        .is_err(),
                    "{ctx}: appended to a log it could not load"
                );
                s.disk_heads().unwrap();
                assert_eq!(s.bad_logs(), 1, "{ctx}");
                drop(s);
                assert_eq!(std::fs::read(&path).ok(), img.log, "{ctx}: log changed");
                assert_eq!(torn_files(dir), before, "{ctx}: torn copies changed");
                return None;
            }
            Ok(h) => h,
        };
        let si = seq as usize;
        assert!(si < r.hashes.len(), "{ctx}: invented entries (#{seq})");
        assert_eq!(hash, r.hashes[si], "{ctx}: #{seq} is not the original");
        if holds_p {
            assert!(
                seq >= x.p_head,
                "{ctx}: lost durable entries: #{seq} < #{}",
                x.p_head
            );
        }
        assert_eq!(s.verify(&a).await.unwrap(), (seq, hash), "{ctx}");
        let cut_at = if header_ok { r.ends[si] as usize } else { 0 };
        assert!(cut_at <= image_len || img.log.is_none(), "{ctx}");
        let torn = image_len > cut_at;
        assert_eq!(s.torn_tails(), u64::from(torn), "{ctx}: torn_tails");
        let disk = s.disk_heads().unwrap();
        assert_eq!(s.bad_logs(), 0, "{ctx}: {:?}", s.last_bad_log());
        let on_disk: Vec<_> = disk.iter().map(|h| (h.seq, h.hash)).collect();
        if seq == 0 {
            assert!(on_disk.is_empty(), "{ctx}: {on_disk:?}");
        } else {
            assert_eq!(on_disk, [(seq, hash)], "{ctx}");
        }

        let new = s
            .append(&a, NewEntry::new(actor(), "user", AFTER.to_vec()))
            .await
            .unwrap();
        assert_eq!(new.seq, seq + 1, "{ctx}");
        s.flush(&a).await.unwrap();
        assert_eq!(s.durable_head(&a).await.unwrap(), (new.seq, new.hash));
        drop(s);

        let log = std::fs::read(&path).unwrap();
        let prefix = r.ends[si] as usize;
        assert!(log.len() > prefix, "{ctx}");
        assert_eq!(log[..prefix], r.log[..prefix], "{ctx}: kept bytes differ");
        let start = ChainStart { seq, hash };
        let tail = scan_bytes(&path, &log[prefix..], prefix as u64, start, Some(seq)).unwrap();
        assert!(!tail.torn, "{ctx}");
        assert_eq!(tail.end, log.len() as u64, "{ctx}: more than one new frame");
        assert_eq!((tail.head.seq, tail.head.hash), (new.seq, new.hash));
        assert_eq!(tail.entries.len(), 1, "{ctx}");
        assert_eq!(&tail.entries[0].entry.payload[..], AFTER, "{ctx}");

        let after = torn_files(dir);
        for (name, bytes) in &before {
            assert_eq!(after.get(name), Some(bytes), "{ctx}: {name} changed");
        }
        let added: Vec<_> = after.keys().filter(|k| !before.contains_key(*k)).collect();
        // Cut bytes that are the start of what the write puts at `cut_at`
        // (an earlier try of the same frames: a repeated crash, or a torn
        // header of this thread) are written over in place and lose
        // nothing, so they get no copy (`frame::write_frames`).
        let cut = img
            .log
            .as_deref()
            .map_or(&[][..], |l| &l[cut_at.min(l.len())..]);
        let rewritten = log[cut_at..].starts_with(cut);
        if torn && !rewritten {
            let mut n = 0;
            while before.contains_key(&torn_name(cut_at as u64, n)) {
                n += 1;
            }
            let want = torn_name(cut_at as u64, n);
            assert_eq!(added, [&want], "{ctx}: torn copy name");
            assert_eq!(after[&want], cut, "{ctx}: torn copy bytes");
        } else {
            assert!(added.is_empty(), "{ctx}: {added:?}");
        }

        let mut ends = r.ends[..=si].to_vec();
        ends.push(log.len() as u64);
        let mut hashes = r.hashes[..=si].to_vec();
        hashes.push(new.hash);
        Some(Next {
            reference: Reference { log, ends, hashes },
            p_len: prefix,
            p_head: seq,
            torn: after,
            idx: std::fs::read(dir.join(idx_name())).ok(),
        })
    })
}

/// (f) A crash on top of a recovery: the write after it is torn too.
fn check_repeat(next: &Next, cut: usize, zero: bool, every: u64, ctx: &str) {
    let r = &next.reference;
    let span = r.log.len() - next.p_len;
    let k = next.p_len + cut % (span + 1);
    let mut log = r.log[..k].to_vec();
    if zero {
        log.resize(r.log.len(), 0);
    }
    let img = Image {
        log: Some(log),
        idx: next.idx.clone(),
        torn: next.torn.clone().into_iter().collect(),
    };
    let x = Expect {
        p_len: next.p_len,
        p_head: next.p_head,
        live: true,
    };
    if let Some(n2) = check(
        r,
        &img,
        x,
        every,
        &format!("{ctx} / repeat k={k} zero={zero}"),
    ) {
        // And once more, at the same offset: a third copy name. The torn
        // byte differs from the frame's first byte, so it is not an earlier
        // try of the same write and must be kept.
        let mut log = n2.reference.log[..n2.p_len + 1].to_vec();
        log[n2.p_len] ^= 0xff;
        let img = Image {
            log: Some(log),
            idx: n2.idx.clone(),
            torn: n2.torn.clone().into_iter().collect(),
        };
        let x = Expect {
            p_len: n2.p_len,
            p_head: n2.p_head,
            live: true,
        };
        check(&n2.reference, &img, x, every, &format!("{ctx} / repeat 2"));
    }
}

/// One page of the unsynced region after a power cut.
#[derive(Clone, Copy, Debug)]
enum PageState {
    Present,
    Zero,
    Garbage(u64),
}

fn page_state() -> impl Strategy<Value = PageState> {
    prop_oneof![
        4 => Just(PageState::Present),
        2 => Just(PageState::Zero),
        1 => any::<u64>().prop_map(PageState::Garbage),
    ]
}

/// The log part of a crash image in window i -> i+1.
#[derive(Clone, Debug)]
enum LogImage {
    /// (a), (c): P + F[P.len..P.len+k].
    Prefix(Index),
    /// (b): cut at P.len+cut, each page of the unsynced region in a state.
    Pages(Index, Vec<PageState>),
    /// P + F[..k] then zeros up to `len` (sector-granular zero fill).
    ZeroFrom(Index, Index),
    /// P + F[..k] then garbage up to `len`.
    GarbageFrom(Index, Index, u64),
    /// No log file at all (only for i = 0).
    Missing,
}

fn log_image() -> impl Strategy<Value = LogImage> {
    prop_oneof![
        3 => any::<Index>().prop_map(LogImage::Prefix),
        3 => (any::<Index>(), prop::collection::vec(page_state(), 1..8))
            .prop_map(|(c, p)| LogImage::Pages(c, p)),
        2 => (any::<Index>(), any::<Index>()).prop_map(|(k, l)| LogImage::ZeroFrom(k, l)),
        1 => (any::<Index>(), any::<Index>(), any::<u64>())
            .prop_map(|(k, l, s)| LogImage::GarbageFrom(k, l, s)),
        1 => Just(LogImage::Missing),
    ]
}

/// The `.idx` part of a crash image.
#[derive(Clone, Debug)]
enum IdxImage {
    None,
    /// The sidecar as it was at sync i.
    Real,
    /// Sync i's sidecar cut short.
    Torn(Index),
    /// Sync i's sidecar cut, then zeros (one or more records long).
    ZeroTail(Index, u8),
    /// The sidecar of an older sync.
    Stale(Index),
    /// The sidecar of a later sync: records past the image's end or for
    /// entries it lost.
    Ahead(Index),
    /// Sync i's sidecar plus a record for a real frame end with a wrong hash.
    Forged(Index, u8),
}

fn idx_image() -> impl Strategy<Value = IdxImage> {
    prop_oneof![
        2 => Just(IdxImage::None),
        3 => Just(IdxImage::Real),
        1 => any::<Index>().prop_map(IdxImage::Torn),
        1 => (any::<Index>(), 1u8..3).prop_map(|(c, n)| IdxImage::ZeroTail(c, n)),
        1 => any::<Index>().prop_map(IdxImage::Stale),
        2 => any::<Index>().prop_map(IdxImage::Ahead),
        1 => (any::<Index>(), any::<u8>()).prop_map(|(c, x)| IdxImage::Forged(c, x)),
    ]
}

#[derive(Clone, Debug)]
struct Spec {
    window: Index,
    log: LogImage,
    idx: IdxImage,
    /// (e): old torn copies at one of the likely cut offsets; bit n = name n.
    torn_at: Index,
    torn_mask: u8,
    /// (f): crash the write after the recovery too.
    repeat: Option<(usize, bool)>,
}

fn spec() -> impl Strategy<Value = Spec> {
    (
        any::<Index>(),
        log_image(),
        idx_image(),
        any::<Index>(),
        prop_oneof![2 => Just(0u8), 1 => 1u8..8],
        prop::option::weighted(0.3, (any::<usize>(), any::<bool>())),
    )
        .prop_map(|(window, log, idx, torn_at, torn_mask, repeat)| Spec {
            window,
            log,
            idx,
            torn_at,
            torn_mask,
            repeat,
        })
}

fn page_image(p: &[u8], f: &[u8], cut: usize, pages: &[PageState]) -> (Vec<u8>, bool) {
    let len = p.len() + cut;
    let mut out = f[..len].to_vec();
    let (mut live, mut zero_seen) = (true, false);
    let mut at = p.len();
    let mut j = 0;
    while at < len {
        let page_end = ((at / PAGE) + 1) * PAGE;
        let end = page_end.min(len);
        match pages[j % pages.len()] {
            PageState::Present => live &= !zero_seen,
            PageState::Zero => {
                out[at..end].fill(0);
                zero_seen = true;
            }
            PageState::Garbage(seed) => {
                let g = Rng::new(seed ^ at as u64).garbage(end - at);
                out[at..end].copy_from_slice(&g);
                live = false;
            }
        }
        at = end;
        j += 1;
    }
    (out, live)
}

/// Builds the image a spec names, and what it must keep.
fn build(rec: &Recording, s: &Spec) -> (Image, Expect) {
    let n = rec.syncs.len() - 1;
    let i = s.window.index(n);
    let (p, f) = (&rec.syncs[i].log, &rec.syncs[i + 1].log);
    let u = f.len() - p.len();
    let (log, live) = match &s.log {
        LogImage::Prefix(k) => (Some(f[..p.len() + k.index(u + 1)].to_vec()), true),
        LogImage::Pages(c, pages) => {
            let (b, live) = page_image(p, f, c.index(u + 1), pages);
            (Some(b), live)
        }
        LogImage::ZeroFrom(k, l) => {
            let len = p.len() + l.index(u + 1);
            let k = p.len() + k.index(len - p.len() + 1);
            let mut b = f[..k].to_vec();
            b.resize(len, 0);
            (Some(b), clean_zero_fill(k, len))
        }
        LogImage::GarbageFrom(k, l, seed) => {
            let len = p.len() + l.index(u + 1);
            let k = p.len() + k.index(len - p.len() + 1);
            let mut b = f[..k].to_vec();
            b.extend_from_slice(&Rng::new(*seed).garbage(len - k));
            (Some(b), k == len)
        }
        LogImage::Missing if i == 0 => (None, true),
        LogImage::Missing => (Some(p.clone()), true),
    };
    let real = &rec.syncs[i].idx;
    let idx = match &s.idx {
        IdxImage::None => None,
        IdxImage::Real => Some(real.clone()),
        IdxImage::Torn(c) => Some(real[..c.index(real.len() + 1)].to_vec()),
        IdxImage::ZeroTail(c, recs) => {
            let mut b = real[..c.index(real.len() + 1)].to_vec();
            b.resize(real.len() + usize::from(*recs) * CHECKPOINT_LEN, 0);
            Some(b)
        }
        IdxImage::Stale(j) => Some(rec.syncs[j.index(i + 1)].idx.clone()),
        // A later sync's sidecar can only be on disk once that sync's data
        // was: with a damaged image it would vouch for bytes it never saw
        // (a load trusts a confirmed checkpoint without reading before it).
        IdxImage::Ahead(_) if !live => Some(real.clone()),
        IdxImage::Ahead(j) => Some(rec.syncs[i + 1 + j.index(n - i)].idx.clone()),
        IdxImage::Forged(c, x) => {
            let r = &rec.reference;
            let seq = 1 + c.index(r.hashes.len() - 1);
            let mut hash = r.hashes[seq];
            hash.0[usize::from(*x) % 32] ^= 1 | x;
            let mut b = if real.is_empty() {
                idx_header()
            } else {
                real.clone()
            };
            b.extend_from_slice(
                &Checkpoint {
                    seq: seq as u64,
                    end: r.ends[seq],
                    hash,
                }
                .encode(),
            );
            Some(b)
        }
    };
    let mut cands: Vec<u64> = vec![0];
    cands.extend(&rec.reference.ends[rec.syncs[i].head as usize..=rec.syncs[i + 1].head as usize]);
    let off = cands[s.torn_at.index(cands.len())];
    let torn = (0..3u32)
        .filter(|b| s.torn_mask & (1 << b) != 0)
        .map(|b| (torn_name(off, b), format!("old torn copy {b}").into_bytes()))
        .collect();
    let x = Expect {
        p_len: p.len(),
        p_head: rec.syncs[i].head,
        live,
    };
    (Image { log, idx, torn }, x)
}

/// Whether zeros from byte `k` to `len` are something a crash can leave.
/// The file header sits in the first sector, written whole or not at all,
/// so a zero fill that starts inside it is not; anywhere else a sector or
/// page boundary can fall at any byte of a frame.
fn clean_zero_fill(k: usize, len: usize) -> bool {
    let hl = header_len(&thread().to_string()) as usize;
    k == len || k == 0 || k >= hl
}

fn idx_header() -> Vec<u8> {
    let mut h = b"H7IX".to_vec();
    h.extend_from_slice(&1u32.to_le_bytes());
    assert_eq!(h.len(), IDX_HEADER_LEN);
    h
}

fn run_spec(rec: &Recording, s: &Spec) {
    let (img, x) = build(rec, s);
    let ctx = format!("{s:?}");
    let next = check(&rec.reference, &img, x, rec.every, &ctx);
    if let (Some(next), Some((cut, zero))) = (next, s.repeat) {
        check_repeat(&next, cut, zero, rec.every, &ctx);
    }
}

fn cases() -> u32 {
    std::env::var("H7_CRASH_IMAGES_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(64)
}

fn config() -> Config {
    Config {
        cases: cases(),
        failure_persistence: None,
        ..Config::default()
    }
}

/// Payload sizes: mostly small, some that span pages.
fn batch_sizes() -> impl Strategy<Value = Vec<Vec<usize>>> {
    let size = prop_oneof![4 => 0usize..200, 2 => 200usize..2000, 1 => 2000usize..9000];
    prop::collection::vec(prop::collection::vec(size, 1..6), 1..6)
}

#[test]
#[ignore = "nightly"]
fn every_crash_image_recovers_a_prefix_and_the_next_write_cuts_cleanly() {
    let config = config();
    println!("crash_images: {} random cases", config.cases);
    let _t = Timer::start("every_crash_image_recovers_a_prefix_and_the_next_write_cuts_cleanly");
    let strategy = (
        batch_sizes(),
        1u64..5,
        any::<u64>(),
        prop::collection::vec(spec(), 1..6),
    );
    let result = TestRunner::new(config).run(&strategy, |(batches, every, seed, specs)| {
        let rec = record(&batches, every, seed);
        for s in &specs {
            run_spec(&rec, s);
        }
        Ok(())
    });
    if let Err(e) = result {
        panic!("{e}");
    }
}

/// A small log, opened at every cut and every zero fill, and many garbage
/// starts, in every window, with each kind of sidecar.
#[test]
#[ignore = "nightly"]
fn every_cut_of_a_small_log_recovers() {
    let _t = Timer::start("every_cut_of_a_small_log_recovers");
    let rec = record(&[vec![0], vec![1, 0]], 1, 7);
    let r = &rec.reference;
    let n = rec.syncs.len() - 1;
    for i in 0..n {
        let (p, f) = (&rec.syncs[i].log, &rec.syncs[i + 1].log);
        let x = Expect {
            p_len: p.len(),
            p_head: rec.syncs[i].head,
            live: true,
        };
        let idxs: [Option<Vec<u8>>; 3] = [
            Some(rec.syncs[i].idx.clone()),
            None,
            Some(rec.syncs[n].idx.clone()),
        ];
        for k in p.len()..=f.len() {
            let ctx = format!("window {i} cut {k}");
            let idx = idxs[k % 3].clone();
            let torn = if k % 5 == 0 {
                let off = if i == 0 { 0 } else { p.len() as u64 };
                vec![
                    (torn_name(off, 0), b"old".to_vec()),
                    (torn_name(off, 1), b"older".to_vec()),
                ]
            } else {
                Vec::new()
            };
            let prefix = Image {
                log: Some(f[..k].to_vec()),
                idx: idx.clone(),
                torn: torn.clone(),
            };
            check(r, &prefix, x, rec.every, &format!("{ctx} prefix"));

            let mut zeroed = f[..k].to_vec();
            zeroed.resize(f.len(), 0);
            let zero = Image {
                log: Some(zeroed),
                idx: idx.clone(),
                torn: torn.clone(),
            };
            let xz = Expect {
                live: clean_zero_fill(k, f.len()),
                ..x
            };
            check(r, &zero, xz, rec.every, &format!("{ctx} zero tail"));

            // Garbage is refused or cut like a zero fill: every 4th byte
            // and the first frame header are enough (keeps Windows CI fast).
            if k < f.len() && (k % 4 == 0 || k < p.len() + 16) {
                let mut g = f[..k].to_vec();
                g.extend_from_slice(&Rng::new(k as u64).garbage(f.len() - k));
                let garbage = Image {
                    log: Some(g),
                    idx,
                    torn,
                };
                let x = Expect { live: false, ..x };
                check(r, &garbage, x, rec.every, &format!("{ctx} garbage tail"));
            }
        }
    }
    let missing = Image::default();
    let x = Expect {
        p_len: 0,
        p_head: 0,
        live: true,
    };
    check(r, &missing, x, rec.every, "no log file");
}

/// (c) Every torn first write of a brand-new log, header bytes included.
#[test]
#[ignore = "nightly"]
fn every_torn_first_write_is_moved_aside() {
    let _t = Timer::start("every_torn_first_write_is_moved_aside");
    let rec = record(&[vec![5, 6]], 2, 3);
    let f = &rec.syncs[1].log;
    let hl = header_len(&thread().to_string()) as usize;
    let x = Expect {
        p_len: 0,
        p_head: 0,
        live: true,
    };
    for k in 0..=hl + FRAME_OVERHEAD {
        let img = Image {
            log: Some(f[..k].to_vec()),
            idx: None,
            torn: vec![(torn_name(0, 0), b"x".to_vec())],
        };
        check(
            &rec.reference,
            &img,
            x,
            rec.every,
            &format!("first write {k}"),
        );
        let mut z = f[..k].to_vec();
        z.resize(f.len(), 0);
        let img = Image {
            log: Some(z),
            idx: None,
            torn: Vec::new(),
        };
        let xz = Expect {
            live: clean_zero_fill(k, f.len()),
            ..x
        };
        check(
            &rec.reference,
            &img,
            xz,
            rec.every,
            &format!("first write {k} zeros"),
        );
    }
}

/// (f) Crash, recover, write, crash that write at every byte, three times
/// in a row at one offset: three copy names, none overwritten.
#[test]
#[ignore = "nightly"]
fn repeated_crashes_at_one_offset_keep_every_copy() {
    let _t = Timer::start("repeated_crashes_at_one_offset_keep_every_copy");
    let rec = record(&[vec![20], vec![30, 31]], 1, 11);
    let (p, f) = (&rec.syncs[1].log, &rec.syncs[2].log);
    let x = Expect {
        p_len: p.len(),
        p_head: rec.syncs[1].head,
        live: true,
    };
    for k in [p.len() + 1, f.len() - 1] {
        for zero in [false, true] {
            let img = Image {
                log: Some(f[..k].to_vec()),
                idx: Some(rec.syncs[1].idx.clone()),
                torn: Vec::new(),
            };
            let ctx = format!("first crash at {k}");
            let next = check(&rec.reference, &img, x, rec.every, &ctx).unwrap();
            let span = next.reference.log.len() - next.p_len;
            for cut in (0..=span).filter(|c| *c < 16 || c % 7 == 0 || *c == span) {
                check_repeat(&next, cut, zero, rec.every, &ctx);
            }
        }
    }
}

/// The idx comparison in `check` with every sidecar a sync left, on every
/// clean cut: a stale or ahead sidecar never moves the head.
#[test]
#[ignore = "nightly"]
fn stale_and_ahead_sidecars_never_move_the_head() {
    let _t = Timer::start("stale_and_ahead_sidecars_never_move_the_head");
    let rec = record(&[vec![1, 2], vec![3], vec![4, 5, 6], vec![7]], 1, 5);
    let n = rec.syncs.len() - 1;
    for i in 0..n {
        let (p, f) = (&rec.syncs[i].log, &rec.syncs[i + 1].log);
        for k in [
            p.len(),
            p.len() + 1,
            (p.len() + f.len()) / 2,
            f.len() - 1,
            f.len(),
        ] {
            for j in 0..=n {
                let img = Image {
                    log: Some(f[..k].to_vec()),
                    idx: Some(rec.syncs[j].idx.clone()),
                    torn: Vec::new(),
                };
                let with = load_only(&img, rec.every).unwrap();
                let without = load_only(
                    &Image {
                        idx: None,
                        ..img.clone()
                    },
                    rec.every,
                )
                .unwrap();
                assert_eq!(with, without, "window {i} cut {k} idx of sync {j}");
                assert!(with.0 >= rec.syncs[i].head);
                assert_eq!(with.1, rec.reference.hashes[with.0 as usize]);
            }
        }
    }
}

#[test]
#[ignore = "nightly"]
fn genesis_is_the_head_of_an_empty_image() {
    let _t = Timer::start("genesis_is_the_head_of_an_empty_image");
    let img = Image {
        log: Some(Vec::new()),
        ..Image::default()
    };
    assert_eq!(load_only(&img, 1).unwrap(), (0, genesis_hash(&thread())));
}

/// Owner decision, pinned as it is: a zero page before a present page (out
/// of order writeback of the unsynced region) reads like damage inside
/// acknowledged bytes, so the log is refused (`Corrupt`), counted in
/// `bad_logs` and left untouched, never cut. The format has no durable
/// marker of where the last sync ended to tell the two apart.
#[test]
#[ignore = "nightly"]
fn a_zero_page_before_a_present_page_is_refused_and_left_alone() {
    let _t = Timer::start("a_zero_page_before_a_present_page_is_refused_and_left_alone");
    let rec = record(&[vec![1], vec![1, 1, 1]], 1, 2);
    let (p, f) = (&rec.syncs[1].log, &rec.syncs[2].log);
    let mut b = f.clone();
    b[p.len()..p.len() + 8].fill(0);
    let img = Image {
        log: Some(b),
        idx: None,
        torn: Vec::new(),
    };
    let x = Expect {
        p_len: p.len(),
        p_head: rec.syncs[1].head,
        live: false,
    };
    assert!(check(&rec.reference, &img, x, rec.every, "hole").is_none());
}

/// Owner decision, pinned as it is: garbage over an unsynced frame header
/// is a flipped length to the scan (spike report, C1), so the log is
/// refused, not cut.
#[test]
#[ignore = "nightly"]
fn garbage_over_an_unsynced_frame_header_is_refused_and_left_alone() {
    let _t = Timer::start("garbage_over_an_unsynced_frame_header_is_refused_and_left_alone");
    let rec = record(&[vec![1], vec![1]], 1, 3);
    let (p, f) = (&rec.syncs[1].log, &rec.syncs[2].log);
    let mut b = f.clone();
    let g = Rng::new(9).garbage(b.len() - p.len());
    b[p.len()..].copy_from_slice(&g);
    let img = Image {
        log: Some(b),
        idx: Some(rec.syncs[1].idx.clone()),
        torn: Vec::new(),
    };
    let x = Expect {
        p_len: p.len(),
        p_head: rec.syncs[1].head,
        live: false,
    };
    assert!(check(&rec.reference, &img, x, rec.every, "garbage").is_none());
}
