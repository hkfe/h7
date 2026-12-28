//! Shuttle models of the in-process sync in h7-wire: the mem transport
//! registry and dialer ids, the ChanTx/ChanRx pair when a link shares one
//! sending half, and the dedupe window shared behind a lock.
//!
//! Only built with `--cfg shuttle`, which also swaps `transport/mem.rs`
//! onto shuttle's Mutex and AtomicU64 so each lock and id is a scheduling
//! point (tokio's channels stay real; a task that waits on one parks in
//! shuttle until its waker runs, so a lost wakeup is a reported deadlock):
//!
//! ```text
//! RUSTFLAGS="--cfg shuttle" CARGO_TARGET_DIR=target-shuttle \
//!   cargo test -p h7-wire --test it shuttle_models:: --release
//! ```
//!
//! `SHUTTLE_ITERS` (default 10000) sets the schedules per model and
//! strategy.
#![cfg(shuttle)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use bytes::Bytes;
use futures_util::future::{Either, select};
use h7_kernel::{Address, Envelope, Kind, MsgId};
use h7_wire::dedupe::DedupeWindow;
use h7_wire::transport::mem::MemTransport;
use h7_wire::{Conn, EnvelopeTx, Transport, WireError};
use shuttle::future::block_on;
use shuttle::sync::Mutex;
use shuttle::sync::atomic::{AtomicBool, Ordering};
use shuttle::thread;

fn iters() -> usize {
    std::env::var("SHUTTLE_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10_000)
}

/// Runs `f` under random and PCT schedules, `iters()` each, and checks
/// that every schedule ran to the end.
fn check(f: impl Fn() + Send + Sync + 'static) {
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let model = {
        let runs = runs.clone();
        Arc::new(move || {
            f();
            runs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        })
    };
    let m = model.clone();
    shuttle::check_random(move || m(), iters());
    shuttle::check_pct(move || model(), iters(), 3);
    let n = runs.load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(n, 2 * iters(), "schedules completed");
    eprintln!("{n} schedules (random + pct), no violation");
}

fn addr(i: u8) -> Address {
    format!("h7://o/n/thread/{i}").parse().unwrap()
}

fn env(n: u8) -> Envelope {
    Envelope::new(Kind::Event, addr(0), addr(1), Bytes::from(vec![n]))
}

fn tag(e: &Envelope) -> u8 {
    e.payload[0]
}

/// Drains whatever the far end sent, then asserts the conn is closed: the
/// peer half was dropped, so `recv` ends with `None` instead of hanging.
fn drain_closed(c: &mut Conn) -> Vec<u8> {
    block_on(async {
        let mut got = Vec::new();
        while let Some(e) = c.rx.recv().await.unwrap() {
            got.push(tag(&e));
        }
        assert!(c.rx.recv().await.unwrap().is_none(), "Some after None");
        got
    })
}

// ---------------------------------------------------------------------
// mem transport: listen, dial and drop racing on one registry
// ---------------------------------------------------------------------

/// What a dialer did: its tag, and the conn if the dial went through.
struct Dialed {
    tag: u8,
    started_after_drop: bool,
    conn: Option<Conn>,
    sent: bool,
}

/// Each dialer dials, then sends its tag on the conn. Ends `Dialed`.
fn spawn_dialer(
    t: &MemTransport,
    tag: u8,
    dropped: &Arc<AtomicBool>,
) -> thread::JoinHandle<Dialed> {
    let t = t.clone();
    let dropped = dropped.clone();
    thread::spawn(move || {
        block_on(async move {
            let started_after_drop = dropped.load(Ordering::SeqCst);
            match t.dial("x").await {
                Ok(mut c) => {
                    assert_eq!(c.info.remote, "mem:x");
                    let sent = c.tx.send(env(tag)).await.is_ok();
                    Dialed {
                        tag,
                        started_after_drop,
                        conn: Some(c),
                        sent,
                    }
                }
                Err(e) => {
                    assert_eq!(e.code(), "h7/wire_no_route", "{e}");
                    Dialed {
                        tag,
                        started_after_drop,
                        conn: None,
                        sent: false,
                    }
                }
            }
        })
    })
}

/// A listener that accepts until told to stop, then drops itself; dialers
/// race it the whole time. Every conn ends up exactly once with the
/// listener or dropped (its dialer then sees `None`, never a hang), no
/// dialer id repeats, and a dial that starts after the drop fails.
#[test]
fn shuttle_mem_listen_dial_drop() {
    check(|| {
        let t = MemTransport::new(1);
        let dropped = Arc::new(AtomicBool::new(false));
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let listener = {
            let t = t.clone();
            let dropped = dropped.clone();
            thread::spawn(move || {
                block_on(async move {
                    let mut l = match t.listen("x").await {
                        Ok(l) => l,
                        Err(e) => panic!("listen: {e}"),
                    };
                    let mut accepted = Vec::new();
                    let mut stop = stop_rx;
                    while let Either::Left((c, _)) = select(l.accept(), &mut stop).await {
                        accepted.push(c.unwrap());
                    }
                    drop(l);
                    dropped.store(true, Ordering::SeqCst);
                    accepted
                })
            })
        };
        // The stop races the dialers, so some dials start after the drop.
        let stopper = thread::spawn(move || {
            thread::yield_now();
            let _ = stop_tx.send(());
        });
        let dialers: Vec<_> = (0..3).map(|i| spawn_dialer(&t, i, &dropped)).collect();
        let mut dialed: Vec<Dialed> = dialers.into_iter().map(|h| h.join().unwrap()).collect();
        stopper.join().unwrap();
        let mut accepted = listener.join().unwrap();

        // Dialer ids are unique among the conns the listener got.
        let ids: HashSet<String> = accepted.iter().map(|c| c.info.remote.clone()).collect();
        assert_eq!(ids.len(), accepted.len(), "dialer id repeated");
        assert!(ids.iter().all(|r| r.starts_with("mem:dialer-")));

        // Each accepted conn carries at most its dialer's one tag.
        let mut delivered: HashMap<u8, usize> = HashMap::new();
        for c in &mut accepted {
            // Its dialer sent its tag before it was joined, and the conn is
            // live, so exactly that one envelope is waiting.
            let e = block_on(c.rx.recv()).unwrap().unwrap();
            *delivered.entry(tag(&e)).or_default() += 1;
        }
        // Everything with the listener goes away; the dialers must now see
        // their conns closed (a leaked peer half would hang here).
        drop(accepted);
        for d in &mut dialed {
            if d.started_after_drop {
                assert!(d.conn.is_none(), "dial after drop went through");
            }
            if let Some(c) = d.conn.as_mut() {
                drain_closed(c);
            }
            let n = delivered.get(&d.tag).copied().unwrap_or(0);
            assert!(n <= 1, "tag {} delivered {n} times", d.tag);
            if n == 1 {
                assert!(d.conn.is_some() && d.sent, "delivered without a dial");
            }
        }
        // The name is free again.
        block_on(async {
            assert_eq!(t.dial("x").await.err().unwrap().code(), "h7/wire_no_route");
            assert!(t.listen("x").await.is_ok());
        });
    });
}

/// Two listens of one name race a drop and a relisten. At most one
/// listener holds the name at a time, a dropped listener never removes a
/// newer listener's entry, and a dial after the last listen reaches it.
#[test]
fn shuttle_mem_relisten_races() {
    check(|| {
        let t = MemTransport::new(1);
        let first = block_on(t.listen("x")).ok().unwrap();
        // Live listeners of "x"; `first` is one.
        let holders = Arc::new(Mutex::new(1usize));
        let dropper = {
            let holders = holders.clone();
            thread::spawn(move || {
                // Leave the count first: the name frees inside the drop.
                *holders.lock().unwrap() -= 1;
                drop(first);
            })
        };
        let contenders: Vec<_> = (0..2)
            .map(|_| {
                let t = t.clone();
                let holders = holders.clone();
                thread::spawn(move || {
                    let l = block_on(t.listen("x"));
                    match l {
                        Ok(l) => {
                            let mut h = holders.lock().unwrap();
                            *h += 1;
                            assert!(*h <= 1, "two live listeners for one name");
                            drop(h);
                            Some(l)
                        }
                        Err(e) => {
                            assert_eq!(e.code(), "h7/wire_endpoint");
                            None
                        }
                    }
                })
            })
            .collect();
        dropper.join().unwrap();
        let mut won: Vec<_> = contenders
            .into_iter()
            .filter_map(|h| h.join().unwrap())
            .collect();
        assert!(won.len() <= 1);
        block_on(async {
            match won.pop() {
                Some(mut l) => {
                    // The stale drop did not unregister the winner.
                    let mut d = t.dial("x").await.ok().unwrap();
                    let mut a = l.accept().await.unwrap();
                    d.tx.send(env(7)).await.unwrap();
                    assert_eq!(tag(&a.rx.recv().await.unwrap().unwrap()), 7);
                    drop(l);
                    assert_eq!(t.dial("x").await.err().unwrap().code(), "h7/wire_no_route");
                }
                None => {
                    // Both lost to the first listener before it dropped.
                    assert_eq!(t.dial("x").await.err().unwrap().code(), "h7/wire_no_route");
                    assert!(t.listen("x").await.is_ok());
                }
            }
        });
    });
}

/// Many dialers on a live listener: every dial goes through, each gets a
/// distinct `mem:dialer-N`, and every tag arrives exactly once, on the
/// conn of its own dialer.
#[test]
fn shuttle_mem_dialer_ids_are_unique() {
    check(|| {
        let t = MemTransport::new(1);
        let mut l = block_on(t.listen("x")).ok().unwrap();
        let never = Arc::new(AtomicBool::new(false));
        let dialers: Vec<_> = (0..4).map(|i| spawn_dialer(&t, i, &never)).collect();
        let mut accepted = Vec::new();
        block_on(async {
            for _ in 0..4 {
                accepted.push(l.accept().await.unwrap());
            }
        });
        let dialed: Vec<Dialed> = dialers.into_iter().map(|h| h.join().unwrap()).collect();
        assert!(dialed.iter().all(|d| d.conn.is_some() && d.sent));
        let ids: HashSet<String> = accepted.iter().map(|c| c.info.remote.clone()).collect();
        assert_eq!(ids.len(), 4, "dialer id repeated: {ids:?}");
        let mut tags = HashSet::new();
        block_on(async {
            for c in &mut accepted {
                assert!(tags.insert(tag(&c.rx.recv().await.unwrap().unwrap())));
            }
        });
        assert_eq!(tags, (0..4).collect());
    });
}

// ---------------------------------------------------------------------
// ChanTx / ChanRx: a sending half shared by two writers and a closer
// ---------------------------------------------------------------------

type SharedTx = Arc<tokio::sync::Mutex<(Box<dyn EnvelopeTx>, bool)>>;

/// Sends `tags` one at a time under the shared lock. Returns the tags whose
/// send returned `Ok`.
fn spawn_writer(tx: &SharedTx, tags: Vec<u8>) -> thread::JoinHandle<Vec<u8>> {
    let tx = tx.clone();
    thread::spawn(move || {
        block_on(async move {
            let mut ok = Vec::new();
            for t in tags {
                let mut g = tx.lock().await;
                let closed = g.1;
                let r = g.0.send(env(t)).await;
                drop(g);
                match r {
                    Ok(()) => {
                        assert!(!closed, "send after close returned Ok");
                        ok.push(t);
                    }
                    Err(WireError::Closed) => assert!(closed, "send failed before close"),
                    Err(e) => panic!("unexpected {e}"),
                }
                thread::yield_now();
            }
            ok
        })
    })
}

/// Two writers and a closer share one `ChanTx` while the peer reads. Every
/// send that returned `Ok` arrives exactly once and in each writer's order,
/// nothing sent at or after the close arrives, and once the reader sees
/// `None` it never sees `Some` again.
#[test]
fn shuttle_chan_close_and_send_race() {
    check(|| {
        let (a, b) = Conn::pair(1);
        let Conn { tx, .. } = a;
        let Conn { mut rx, .. } = b;
        let tx: SharedTx = Arc::new(tokio::sync::Mutex::new((tx, false)));
        let w1 = spawn_writer(&tx, vec![1, 2, 3]);
        let w2 = spawn_writer(&tx, vec![11, 12]);
        let closer = {
            let tx = tx.clone();
            thread::spawn(move || {
                block_on(async move {
                    thread::yield_now();
                    let mut g = tx.lock().await;
                    g.0.close().await.unwrap();
                    g.1 = true;
                })
            })
        };
        let reader = thread::spawn(move || {
            block_on(async move {
                let mut got = Vec::new();
                while let Some(e) = rx.recv().await.unwrap() {
                    got.push(tag(&e));
                }
                for _ in 0..2 {
                    assert!(rx.recv().await.unwrap().is_none(), "Some after None");
                }
                got
            })
        });
        let ok1 = w1.join().unwrap();
        let ok2 = w2.join().unwrap();
        closer.join().unwrap();
        // Every writer is done and the half is closed; the last owner goes.
        drop(tx);
        let got = reader.join().unwrap();
        let from = |lo: u8, hi: u8| -> Vec<u8> {
            got.iter()
                .copied()
                .filter(|t| (lo..hi).contains(t))
                .collect()
        };
        assert_eq!(from(1, 10), ok1, "writer 1: lost, extra or reordered");
        assert_eq!(from(11, 20), ok2, "writer 2: lost, extra or reordered");
    });
}

/// The reader drops its half while a writer is blocked on a full buffer:
/// the writer gets `Closed` (never hangs), and later sends fail too.
#[test]
fn shuttle_chan_reader_drop_unblocks_writer() {
    check(|| {
        let (mut a, b) = Conn::pair(1);
        let Conn { rx, .. } = b;
        let writer = thread::spawn(move || {
            block_on(async move {
                let mut ok = 0;
                for t in 0..3 {
                    match a.tx.send(env(t)).await {
                        Ok(()) => ok += 1,
                        Err(WireError::Closed) => break,
                        Err(e) => panic!("unexpected {e}"),
                    }
                }
                // Once failed, every later send fails.
                if ok < 3 {
                    assert!(matches!(a.tx.send(env(9)).await, Err(WireError::Closed)));
                }
                ok
            })
        });
        let reader = thread::spawn(move || {
            thread::yield_now();
            drop(rx);
        });
        reader.join().unwrap();
        let ok = writer.join().unwrap();
        assert!(ok <= 3);
    });
}

// ---------------------------------------------------------------------
// DedupeWindow shared by a reader task and a retry task
// ---------------------------------------------------------------------

/// The window's contract, written plainly: per sender the last
/// `per_sender` distinct recorded ids, at most `max_senders` senders, least
/// recently recorded sender forgotten first.
struct Oracle {
    per_sender: usize,
    max_senders: usize,
    tick: u64,
    senders: HashMap<u8, (VecDeque<u128>, u64)>,
}

impl Oracle {
    fn remembers(&self, s: u8, id: u128) -> bool {
        self.senders.get(&s).is_some_and(|(q, _)| q.contains(&id))
    }

    fn record(&mut self, s: u8, id: u128) {
        self.tick += 1;
        if !self.senders.contains_key(&s) && self.senders.len() >= self.max_senders {
            let lru = *self
                .senders
                .iter()
                .min_by_key(|(_, (_, last))| *last)
                .map(|(s, _)| s)
                .unwrap();
            self.senders.remove(&lru);
        }
        let (q, last) = self.senders.entry(s).or_default();
        *last = self.tick;
        if !q.contains(&id) {
            q.push_back(id);
            if q.len() > self.per_sender {
                q.pop_front();
            }
        }
    }
}

/// One receiver's shared dedupe state, as a link and a retry path would
/// hold it.
struct Shared {
    window: DedupeWindow,
    oracle: Oracle,
    /// (sender, id) -> times delivered.
    delivered: HashMap<(u8, u128), usize>,
    /// Ids whose first delivery attempt is refused (mailbox full).
    refuse_once: HashSet<(u8, u128)>,
}

impl Shared {
    fn new(per_sender: usize, max_senders: usize, refuse: &[(u8, u128)]) -> Shared {
        Shared {
            window: DedupeWindow::new(per_sender, max_senders),
            oracle: Oracle {
                per_sender,
                max_senders,
                tick: 0,
                senders: HashMap::new(),
            },
            delivered: HashMap::new(),
            refuse_once: refuse.iter().copied().collect(),
        }
    }

    fn check_seen(&self, s: u8, id: u128) -> bool {
        let seen = self.window.seen(&addr(s), MsgId::from_u128(id));
        assert_eq!(
            seen,
            self.oracle.remembers(s, id),
            "window and contract disagree on ({s}, {id})"
        );
        seen
    }

    /// Delivers unless refused; records only a delivery (spec 5 rule).
    fn deliver_and_record(&mut self, s: u8, id: u128) -> bool {
        if self.refuse_once.remove(&(s, id)) {
            return false;
        }
        // A second delivery is fine only once the window forgot the id.
        if self.delivered.contains_key(&(s, id)) {
            assert!(
                !self.oracle.remembers(s, id),
                "({s}, {id}) accepted again while remembered"
            );
        }
        *self.delivered.entry((s, id)).or_default() += 1;
        self.window.record(&addr(s), MsgId::from_u128(id));
        self.oracle.record(s, id);
        assert!(self.window.senders() <= self.oracle.max_senders);
        assert!(self.window.remembered(&addr(s)) <= self.oracle.per_sender);
        true
    }
}

/// Feeds `arrivals` through the shared window. `split` releases the lock
/// between the dedupe check and the record, as a careless caller would.
fn spawn_feeder(
    shared: &Arc<Mutex<Shared>>,
    arrivals: Vec<(u8, u128)>,
    split: bool,
) -> thread::JoinHandle<()> {
    let shared = shared.clone();
    thread::spawn(move || {
        for (s, id) in arrivals {
            // A refused id is retried until it lands (at-least-once).
            loop {
                let mut g = shared.lock().unwrap();
                if g.check_seen(s, id) {
                    break;
                }
                if split {
                    drop(g);
                    thread::yield_now();
                    g = shared.lock().unwrap();
                }
                if g.deliver_and_record(s, id) {
                    break;
                }
                drop(g);
                thread::yield_now();
            }
        }
    })
}

/// The reader and retry paths race the same ids from three senders into a
/// window of 2 ids for 2 senders, so ring rollover and sender eviction both
/// happen mid-race. With the check, delivery and record under one lock, no
/// remembered id is accepted twice, a new id is never reported seen, and
/// every id is delivered at least once.
#[test]
fn shuttle_dedupe_shared_reader_and_retry() {
    check(|| {
        let refuse = [(0, 2), (2, 1)];
        let shared = Arc::new(Mutex::new(Shared::new(2, 2, &refuse)));
        let reader = spawn_feeder(&shared, vec![(0, 1), (0, 2), (1, 1), (0, 3), (2, 1)], false);
        // The retry path resends what the reader may already have delivered.
        let retry = spawn_feeder(&shared, vec![(0, 2), (0, 1), (2, 1), (1, 1), (0, 3)], false);
        reader.join().unwrap();
        retry.join().unwrap();
        let g = shared.lock().unwrap();
        for k in [(0, 1), (0, 2), (0, 3), (1, 1), (2, 1)] {
            assert!(g.delivered.get(&k).copied().unwrap_or(0) >= 1, "{k:?} lost");
        }
    });
}

/// Same id from both paths with nothing evicted: delivered exactly once.
#[test]
fn shuttle_dedupe_shared_exactly_once_within_window() {
    check(|| {
        let shared = Arc::new(Mutex::new(Shared::new(8, 8, &[(0, 1)])));
        let a = spawn_feeder(&shared, vec![(0, 1), (0, 2), (1, 5)], false);
        let b = spawn_feeder(&shared, vec![(0, 2), (1, 5), (0, 1)], false);
        a.join().unwrap();
        b.join().unwrap();
        let g = shared.lock().unwrap();
        for k in [(0, 1), (0, 2), (1, 5)] {
            assert_eq!(g.delivered.get(&k).copied(), Some(1), "{k:?}");
        }
    });
}

/// Negative control: if a caller drops the lock between `seen` and
/// `record`, both paths can pass the check and deliver one id twice. The
/// model must find that schedule, which shows it explores the race the
/// lock rule in `DedupeWindow`'s docs exists for.
#[test]
fn shuttle_dedupe_split_check_and_record_double_delivers() {
    let found = catch_unwind(AssertUnwindSafe(|| {
        shuttle::check_random(
            || {
                let shared = Arc::new(Mutex::new(Shared::new(8, 8, &[])));
                let a = spawn_feeder(&shared, vec![(0, 1)], true);
                let b = spawn_feeder(&shared, vec![(0, 1)], true);
                a.join().unwrap();
                b.join().unwrap();
            },
            iters(),
        );
    }));
    assert!(found.is_err(), "model missed the split check/record race");
}
