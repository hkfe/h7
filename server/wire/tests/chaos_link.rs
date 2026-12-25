//! `run_link` under network chaos.
//!
//! Two `LinkState`s outlive their connections, as in `WireNode`. A
//! test-driven reconnect loop takes a fresh `Conn` from a transport (the
//! in-process pair, mem, pipe, ws), wraps the dialer's end with
//! `chaos_conn`, runs the handshake, then runs `run_link` on both ends. When
//! either end stops (`Failed` or `PeerClosed`) both futures are dropped, so
//! the old `run_link` is fully stopped before the next connection starts,
//! the invariant the node relies on. The loop ends when the sender drains.
//!
//! Oracles (notes/test-wire-chaos/plan.md): I1 at-least-once, I2 no id
//! delivered twice, I3 per-lane order, I4 liveness and no
//! `h7/wire_credit_exceeded`. Every test prints its seed; `H7_CHAOS_SEED`
//! replays one. The `#[ignore]` soak tests run for `H7_CHAOS_SECS`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use h7_identity::{KeyKind, Keypair};
use h7_kernel::{Address, Envelope, Kind, MsgId};
use h7_wire::handshake::{LocalHello, Peer, accept_handshake, dial_handshake};
use h7_wire::inbox::Deliver;
use h7_wire::link::{LinkCtx, LinkEnd, LinkState, run_link};
use h7_wire::testing::{Collect, check_lanes, numbered, seq_of};
use h7_wire::transport::mem::MemTransport;
use h7_wire::transport::pipe::PipeTransport;
use h7_wire::transport::split_endpoint;
use h7_wire::transport::ws::WsTransport;
use h7_wire::{BoxFut, Conn, EnvelopeRx, Listener, Transport, WireConfig};
use h7_wire_chaos::{ChaosCtl, Fault, Faults, Rng, chaos_conn, seed_from_env, watchdog};
use tokio::sync::mpsc;

const A: &str = "h7://o/a";
const B: &str = "h7://o/b";
const HANDSHAKE: Duration = Duration::from_secs(1);
/// Short, so a silent drop under raw faults is caught quickly.
const ACK_TIMEOUT: Duration = Duration::from_millis(200);
const WATCHDOG: Duration = Duration::from_secs(240);
const ENVELOPES: u32 = 10_000;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn cfg() -> WireConfig {
    WireConfig {
        lane_window: 16,
        ack_timeout: ACK_TIMEOUT,
        ..WireConfig::default()
    }
}

/// Eight lanes: four senders on `a`, two targets on `b`.
fn lanes() -> Vec<(Address, Address)> {
    let mut out = Vec::new();
    for t in 0..4 {
        for svc in ["files", "exec"] {
            out.push((a(&format!("{A}/thread/{t}")), a(&format!("{B}/svc/{svc}"))));
        }
    }
    out
}

/// `n` numbered envelopes spread round-robin over `lanes()`.
fn workload(n: u32) -> Vec<Envelope> {
    let lanes = lanes();
    let mut seq = vec![0u32; lanes.len()];
    (0..n)
        .map(|i| {
            let l = i as usize % lanes.len();
            let e = numbered(&lanes[l].0, &lanes[l].1, seq[l]);
            seq[l] += 1;
            e
        })
        .collect()
}

#[derive(Clone, Copy, Debug)]
enum Net {
    Pair,
    Mem,
    Pipe,
    Ws,
}

/// Hands out fresh connected pairs (dialer, acceptor) on one transport.
struct Dialer {
    t: Option<Box<dyn Transport>>,
    listener: Option<Box<dyn Listener>>,
    target: String,
}

fn unique(tag: &str) -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    format!(
        "h7-wire-chaos-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    )
}

impl Dialer {
    async fn new(net: Net) -> Dialer {
        let max_frame = cfg().max_frame;
        let (t, at): (Option<Box<dyn Transport>>, String) = match net {
            Net::Pair => (None, String::new()),
            Net::Mem => (
                Some(Box::new(MemTransport::new(cfg().conn_buffer))),
                unique("mem"),
            ),
            Net::Pipe => (
                Some(Box::new(PipeTransport::new(max_frame))),
                unique("pipe"),
            ),
            Net::Ws => (
                Some(Box::new(WsTransport::new(max_frame))),
                "127.0.0.1:0".to_owned(),
            ),
        };
        let (listener, target) = match &t {
            None => (None, String::new()),
            Some(t) => {
                let l = t.listen(&at).await.unwrap();
                let target = split_endpoint(&l.local_endpoint()).unwrap().1.to_owned();
                (Some(l), target)
            }
        };
        Dialer {
            t,
            listener,
            target,
        }
    }

    async fn connect(&mut self) -> (Conn, Conn) {
        match (&self.t, &mut self.listener) {
            (Some(t), Some(l)) => {
                let (d, acc) = tokio::join!(t.dial(&self.target), l.accept());
                (d.unwrap(), acc.unwrap())
            }
            _ => Conn::pair(cfg().conn_buffer),
        }
    }
}

/// One end of the link: its identity, its delivery state (outlives every
/// connection), what it submits and where it delivers.
struct End {
    hello: LocalHello,
    state: LinkState,
    submit: mpsc::Receiver<Envelope>,
    deliver: Arc<dyn Deliver>,
}

impl End {
    fn new(
        node: &str,
        c: &WireConfig,
        submit: mpsc::Receiver<Envelope>,
        deliver: Arc<dyn Deliver>,
    ) -> End {
        let key = Arc::new(Keypair::generate(KeyKind::Node).unwrap());
        End {
            hello: LocalHello::new(a(node), key),
            state: LinkState::new(c),
            submit,
            deliver,
        }
    }
}

#[derive(Debug, Default)]
struct Report {
    conns: u32,
    handshake_failures: u32,
    /// Codes (or `peer_closed`) of every connection that ended, by side.
    ends: BTreeMap<String, u32>,
}

impl Report {
    fn count(&self, code: &str) -> u32 {
        self.ends
            .iter()
            .filter(|(k, _)| k.ends_with(code))
            .map(|(_, n)| *n)
            .sum()
    }

    fn note(&mut self, side: &str, end: &LinkEnd) {
        let what = match end {
            LinkEnd::Drained => "drained".to_owned(),
            LinkEnd::PeerClosed => "peer_closed".to_owned(),
            LinkEnd::Failed(e) => e.code().to_owned(),
        };
        *self.ends.entry(format!("{side}:{what}")).or_default() += 1;
    }
}

/// The reconnect loop. Runs connections until `a` drains (its submit closed
/// and every envelope acked). `faults` applies to the dialer's end of each
/// new connection; `ctl` can replace them, kill or partition.
async fn drive(
    dialer: &mut Dialer,
    a: &mut End,
    b: &mut End,
    c: &WireConfig,
    ctl: &ChaosCtl,
    faults: &Faults,
    rng: &mut Rng,
) -> Report {
    let mut report = Report::default();
    let allow = |_: &Peer| true;
    loop {
        let (ca, mut cb) = dialer.connect().await;
        report.conns += 1;
        let mut ca = chaos_conn(ca, faults.clone(), Rng::new(rng.next_u64()), ctl);
        let (to_b, to_a) = tokio::join!(
            dial_handshake(&mut ca, &a.hello, HANDSHAKE),
            accept_handshake(&mut cb, &b.hello, HANDSHAKE, &allow)
        );
        let (Ok(peer_b), Ok(peer_a)) = (to_b, to_a) else {
            report.handshake_failures += 1;
            // Like WireNode's redial backoff, so a partition does not spin.
            tokio::time::sleep(Duration::from_millis(5)).await;
            continue;
        };
        let ctx_a = LinkCtx::new(a.hello.addr.clone(), peer_b);
        let ctx_b = LinkCtx::new(b.hello.addr.clone(), peer_a);
        // Both futures live only inside this block: when one ends the other
        // is dropped, so no run_link outlives its connection.
        let (side, end) = {
            let fa = run_link(&mut ca, &mut a.state, &mut a.submit, &*a.deliver, c, &ctx_a);
            let fb = run_link(&mut cb, &mut b.state, &mut b.submit, &*b.deliver, c, &ctx_b);
            tokio::select! {
                end = fa => ("a", end),
                end = fb => ("b", end),
            }
        };
        report.note(side, &end);
        if side == "a" && matches!(end, LinkEnd::Drained) {
            return report;
        }
    }
}

/// Feeds `envs` into a bounded submit queue, then closes it.
fn feed(envs: Vec<Envelope>) -> mpsc::Receiver<Envelope> {
    let (tx, rx) = mpsc::channel(256);
    tokio::spawn(async move {
        for e in envs {
            if tx.send(e).await.is_err() {
                return;
            }
        }
    });
    rx
}

/// A `b` that never submits: its queue stays open for the whole test.
fn idle_submit() -> mpsc::Receiver<Envelope> {
    let (tx, rx) = mpsc::channel(1);
    std::mem::forget(tx);
    rx
}

fn fault_counts(ctl: &ChaosCtl) -> BTreeMap<&'static str, usize> {
    let mut m = BTreeMap::new();
    for e in ctl.events() {
        let k = match e.fault {
            None => continue,
            Some(Fault::Drop) => "drop",
            Some(Fault::Dup) => "dup",
            Some(Fault::Reorder) => "reorder",
            Some(Fault::Delay(_)) => "delay",
            Some(Fault::Truncate) => "truncate",
            Some(Fault::Kill) => "kill",
        };
        *m.entry(k).or_default() += 1;
    }
    m
}

/// One randomized round: `n` envelopes over eight lanes with realistic
/// faults; checks I1 to I4. Returns the report.
async fn realistic_round(net: Net, seed: u64, n: u32) -> Report {
    let c = cfg();
    let ctl = ChaosCtl::new();
    let mut rng = Rng::new(seed);
    let got = Collect::new();
    let mut dialer = Dialer::new(net).await;
    let mut end_a = End::new(A, &c, feed(workload(n)), Collect::new());
    let mut end_b = End::new(B, &c, idle_submit(), got.clone());
    let report = watchdog(
        WATCHDOG,
        &ctl,
        drive(
            &mut dialer,
            &mut end_a,
            &mut end_b,
            &c,
            &ctl,
            &Faults::realistic(),
            &mut rng,
        ),
    )
    .await;
    let ctx = format!(
        "net={net:?} seed={seed} report={report:?} faults={:?}",
        fault_counts(&ctl)
    );
    // I1-I3: check_lanes panics on a duplicate id or a gap or swap in a lane.
    assert_eq!(check_lanes(&got.snapshot()), n as usize, "{ctx}");
    assert_eq!(end_a.state.outbox.pending(), 0, "{ctx}");
    assert_eq!(end_b.state.inbox.stats().delivered, u64::from(n), "{ctx}");
    assert_eq!(report.count("h7/wire_credit_exceeded"), 0, "{ctx}");
    eprintln!("chaos_link realistic {ctx}");
    report
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn realistic_faults_keep_every_lane_whole_over_the_pair() {
    realistic_round(Net::Pair, seed_from_env(), ENVELOPES).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn realistic_faults_keep_every_lane_whole_over_mem() {
    realistic_round(Net::Mem, seed_from_env(), ENVELOPES).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn realistic_faults_keep_every_lane_whole_over_pipe() {
    realistic_round(Net::Pipe, seed_from_env(), ENVELOPES).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn realistic_faults_keep_every_lane_whole_over_ws() {
    realistic_round(Net::Ws, seed_from_env(), ENVELOPES).await;
}

/// Raw faults break the transport contract inside a live connection
/// (silent drop, reorder, duplicate). Per-lane order is then not promised
/// (Decision 9: transports are ordered), but the liveness timer must notice
/// the lost envelope or ack (`h7/wire_timeout`), and after reconnects every
/// envelope arrives exactly once.
async fn raw_round(net: Net, seed: u64, n: u32) -> Report {
    let c = cfg();
    let ctl = ChaosCtl::new();
    let mut rng = Rng::new(seed);
    let got = Collect::new();
    let mut dialer = Dialer::new(net).await;
    let mut end_a = End::new(A, &c, feed(workload(n)), Collect::new());
    let mut end_b = End::new(B, &c, idle_submit(), got.clone());
    let faults = Faults {
        drop: 0.01,
        ..Faults::raw()
    };
    let report = watchdog(
        WATCHDOG,
        &ctl,
        drive(
            &mut dialer,
            &mut end_a,
            &mut end_b,
            &c,
            &ctl,
            &faults,
            &mut rng,
        ),
    )
    .await;
    let ctx = format!(
        "net={net:?} seed={seed} report={report:?} faults={:?}",
        fault_counts(&ctl)
    );
    let delivered = got.snapshot();
    let mut ids = HashSet::new();
    let mut per_lane: HashMap<(Address, Address), HashSet<u32>> = HashMap::new();
    for e in &delivered {
        assert!(ids.insert(e.id), "I2: {} delivered twice; {ctx}", e.id);
        per_lane
            .entry((e.from.clone(), e.to.clone()))
            .or_default()
            .insert(seq_of(e));
    }
    assert_eq!(delivered.len(), n as usize, "I1; {ctx}");
    assert_eq!(per_lane.len(), lanes().len(), "{ctx}");
    assert!(
        report.count("h7/wire_timeout") >= 1,
        "a silent drop is caught by the liveness timer; {ctx}"
    );
    assert_eq!(report.count("h7/wire_credit_exceeded"), 0, "{ctx}");
    eprintln!("chaos_link raw {ctx}");
    report
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_silent_drop_is_caught_by_the_ack_timeout_and_recovered() {
    raw_round(Net::Pair, seed_from_env(), 2_000).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_silent_drop_over_ws_is_caught_and_recovered() {
    raw_round(Net::Ws, seed_from_env(), 2_000).await;
}

/// I4: a receiver mailbox of four, drained by a slow taker, under realistic
/// faults. Busy must keep order and must never be mistaken for a peer that
/// ignores busy.
async fn slow_taker_round(net: Net, seed: u64, n: u32) -> Report {
    let c = cfg();
    let ctl = ChaosCtl::new();
    let mut rng = Rng::new(seed);
    let mailbox = Collect::with_cap(4);
    let taken = Arc::new(std::sync::Mutex::new(Vec::new()));
    let taker = tokio::spawn({
        let mailbox = mailbox.clone();
        let taken = taken.clone();
        async move {
            loop {
                tokio::time::sleep(Duration::from_millis(1)).await;
                let got = mailbox.take();
                taken.lock().unwrap().extend(got);
            }
        }
    });
    let mut dialer = Dialer::new(net).await;
    let mut end_a = End::new(A, &c, feed(workload(n)), Collect::new());
    let mut end_b = End::new(B, &c, idle_submit(), mailbox.clone());
    let report = watchdog(
        WATCHDOG,
        &ctl,
        drive(
            &mut dialer,
            &mut end_a,
            &mut end_b,
            &c,
            &ctl,
            &Faults::realistic(),
            &mut rng,
        ),
    )
    .await;
    taker.abort();
    let mut all = taken.lock().unwrap().clone();
    all.extend(mailbox.take());
    let ctx = format!(
        "net={net:?} seed={seed} report={report:?} refusals={} faults={:?}",
        mailbox.refusals(),
        fault_counts(&ctl)
    );
    assert_eq!(check_lanes(&all), n as usize, "{ctx}");
    assert!(mailbox.refusals() > 0, "the mailbox did fill; {ctx}");
    assert_eq!(report.count("h7/wire_credit_exceeded"), 0, "I4; {ctx}");
    eprintln!("chaos_link slow_taker {ctx}");
    report
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_mailbox_under_chaos_neither_deadlocks_nor_trips_credit() {
    slow_taker_round(Net::Pair, seed_from_env(), 3_000).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_mailbox_under_chaos_over_pipe() {
    slow_taker_round(Net::Pipe, seed_from_env(), 3_000).await;
}

/// Swallows every ack read on this end: the receiver delivered, but the
/// sender never hears of it.
struct SwallowAcks(Box<dyn EnvelopeRx>);

impl EnvelopeRx for SwallowAcks {
    fn recv(&mut self) -> BoxFut<'_, Result<Option<Envelope>, h7_wire::WireError>> {
        Box::pin(async move {
            loop {
                match self.0.recv().await? {
                    Some(e) if e.kind == Kind::Ack => continue,
                    other => return Ok(other),
                }
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_duplicate_on_a_new_connection_is_acked_and_not_delivered_again() {
    let c = cfg();
    let ctl = ChaosCtl::new();
    let got = Collect::new();
    let (from, to) = lanes()[0].clone();
    let e = numbered(&from, &to, 0);
    let id: MsgId = e.id;
    let mut end_a = End::new(A, &c, feed(vec![e]), Collect::new());
    let mut end_b = End::new(B, &c, idle_submit(), got.clone());
    let allow = |_: &Peer| true;

    let body = async {
        // Connection 1: delivered, but the ack is lost; the sender times out.
        let (mut ca, mut cb) = Conn::pair(16);
        let (pb, pa) = tokio::join!(
            dial_handshake(&mut ca, &end_a.hello, HANDSHAKE),
            accept_handshake(&mut cb, &end_b.hello, HANDSHAKE, &allow)
        );
        ca.rx = Box::new(SwallowAcks(ca.rx));
        let (ctx_a, ctx_b) = (
            LinkCtx::new(a(A), pb.unwrap()),
            LinkCtx::new(a(B), pa.unwrap()),
        );
        let end = tokio::select! {
            end = run_link(&mut ca, &mut end_a.state, &mut end_a.submit, &*end_a.deliver, &c, &ctx_a) => end,
            end = run_link(&mut cb, &mut end_b.state, &mut end_b.submit, &*end_b.deliver, &c, &ctx_b) => panic!("b ended first: {end:?}"),
        };
        assert!(
            matches!(end, LinkEnd::Failed(ref e) if e.code() == "h7/wire_timeout"),
            "{end:?}"
        );
        assert_eq!(got.len(), 1);
        assert_eq!(end_a.state.outbox.pending(), 1, "still unacked");
        drop((ca, cb));

        // Connection 2: the resend is a duplicate; acked, not delivered.
        let (mut ca, mut cb) = Conn::pair(16);
        let (pb, pa) = tokio::join!(
            dial_handshake(&mut ca, &end_a.hello, HANDSHAKE),
            accept_handshake(&mut cb, &end_b.hello, HANDSHAKE, &allow)
        );
        let (ctx_a, ctx_b) = (
            LinkCtx::new(a(A), pb.unwrap()),
            LinkCtx::new(a(B), pa.unwrap()),
        );
        let end = tokio::select! {
            end = run_link(&mut ca, &mut end_a.state, &mut end_a.submit, &*end_a.deliver, &c, &ctx_a) => end,
            end = run_link(&mut cb, &mut end_b.state, &mut end_b.submit, &*end_b.deliver, &c, &ctx_b) => panic!("b ended first: {end:?}"),
        };
        assert!(matches!(end, LinkEnd::Drained), "{end:?}");
    };
    watchdog(Duration::from_secs(30), &ctl, body).await;
    let delivered = got.snapshot();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].id, id);
    let stats = end_b.state.inbox.stats();
    assert_eq!((stats.delivered, stats.duplicates), (1, 1));
    assert_eq!(end_a.state.outbox.pending(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_submit_queue_drains_once_the_faults_heal() {
    let seed = seed_from_env();
    let n = 3_000;
    let c = cfg();
    let ctl = ChaosCtl::new();
    let mut rng = Rng::new(seed);
    let got = Collect::new();
    let mut dialer = Dialer::new(Net::Pair).await;
    // Every envelope is queued and the queue is closed before any link runs.
    let (tx, rx) = mpsc::channel(n as usize);
    for e in workload(n) {
        tx.try_send(e).unwrap();
    }
    drop(tx);
    let mut end_a = End::new(A, &c, rx, Collect::new());
    let mut end_b = End::new(B, &c, idle_submit(), got.clone());
    // Heavy faults and a partition first; heal after a while.
    ctl.set_faults(Faults {
        kill: 0.02,
        ..Faults::realistic()
    });
    ctl.partition(true);
    let healer = tokio::spawn({
        let ctl = ctl.clone();
        async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            ctl.partition(false);
            tokio::time::sleep(Duration::from_millis(300)).await;
            ctl.heal();
        }
    });
    let report = watchdog(
        WATCHDOG,
        &ctl,
        drive(
            &mut dialer,
            &mut end_a,
            &mut end_b,
            &c,
            &ctl,
            &Faults::realistic(),
            &mut rng,
        ),
    )
    .await;
    healer.await.unwrap();
    let ctx = format!(
        "seed={seed} report={report:?} faults={:?}",
        fault_counts(&ctl)
    );
    assert!(
        report.handshake_failures > 0,
        "the partition held for a while; {ctx}"
    );
    assert_eq!(report.count("a:drained"), 1, "{ctx}");
    assert_eq!(check_lanes(&got.snapshot()), n as usize, "{ctx}");
    assert_eq!(end_a.state.outbox.pending(), 0, "{ctx}");
    eprintln!("chaos_link drain {ctx}");
}

/// Soak: repeats realistic, raw and slow-taker rounds on one transport for
/// `H7_CHAOS_SECS` (default 60) seconds. Each round's seed comes from the
/// master seed (`H7_CHAOS_SEED`), so a failing round names a replayable seed.
async fn soak(net: Net) {
    let secs: u64 = std::env::var("H7_CHAOS_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(60);
    let master = seed_from_env();
    let mut seeds = Rng::new(master);
    let until = tokio::time::Instant::now() + Duration::from_secs(secs);
    let (mut rounds, mut envelopes, mut conns) = (0u64, 0u64, 0u64);
    while tokio::time::Instant::now() < until {
        let seed = seeds.next_u64();
        let report = match rounds % 3 {
            0 => {
                envelopes += u64::from(ENVELOPES);
                realistic_round(net, seed, ENVELOPES).await
            }
            1 => {
                envelopes += 2_000;
                raw_round(net, seed, 2_000).await
            }
            _ => {
                envelopes += 3_000;
                slow_taker_round(net, seed, 3_000).await
            }
        };
        conns += u64::from(report.conns);
        rounds += 1;
    }
    eprintln!(
        "chaos_link soak net={net:?} master_seed={master} secs={secs} rounds={rounds} envelopes={envelopes} conns={conns} failures=0"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "soak: H7_CHAOS_SECS, devbox only"]
async fn soak_pair() {
    soak(Net::Pair).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "soak: H7_CHAOS_SECS, devbox only"]
async fn soak_mem() {
    soak(Net::Mem).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "soak: H7_CHAOS_SECS, devbox only"]
async fn soak_pipe() {
    soak(Net::Pipe).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "soak: H7_CHAOS_SECS, devbox only"]
async fn soak_ws() {
    soak(Net::Ws).await;
}
