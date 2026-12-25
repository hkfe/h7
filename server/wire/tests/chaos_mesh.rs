#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Mesh chaos: 2 and 3 `WireNode`s in a full mesh over QUIC on 127.0.0.1,
//! each node's transport wrapped in `h7_wire_chaos::ChaosTransport`, every
//! node streaming numbered envelopes into `Collect` inboxes while links are
//! severed, connections killed, a link partitioned and nodes restarted on
//! the same key, address and UDP port.
//!
//! Invariants (test track wire-chaos):
//! - I1 at-least-once: every envelope submitted to a live sender arrives.
//! - I2 exactly once per receiver lifetime: no duplicate while nobody restarts.
//! - I3 order per lane `(from, to)`: seqs 0, 1, 2... with no gap.
//!
//! By design (Decision 9) the Outbox and the dedupe window live in memory:
//! a receiver restart re-delivers what was delivered but unacked at the
//! crash (counted and bounded by `lane_window`, never a failure), and a
//! sender restart loses its own unacked tail (the lane must still be a
//! clean prefix). Everything runs under `watchdog`, so a hang fails with
//! the seed instead of stalling CI.
//!
//! Faults: (a) and (e) also run every connection under `mesh_faults()`
//! (`Faults::realistic()` minus in-connection dups: delay, kill, and
//! drop/reorder/truncate followed by a kill, as a real transport would),
//! on top of the severs and kills.
//! (b), (c), (d) and (f) use connection-level faults only (sever, kill,
//! partition, restart), so their counts stay exact.
//!
//! The log oracle (`assert_no_bad_codes`) counts codes for the whole test
//! binary. `peer_key_is_logged_when_a_node_returns_with_a_new_key` is its
//! positive control: it provokes `h7/wire_peer_key` while holding the log
//! gate exclusively, then takes its codes back out, so the other tests
//! (which hold the gate shared) never see them.
//!
//! Replay one run with `H7_CHAOS_SEED=<n>`. The `#[ignore]` soak variants
//! run for `H7_CHAOS_SECS` (default 60) on the devbox:
//! `H7_CHAOS_SECS=7000 cargo test -p h7-wire --test chaos_mesh -- --ignored --nocapture`.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use h7_identity::{KeyKind, Keypair};
use h7_kernel::{Address, Envelope};
use h7_wire::testing::{Collect, Mesh, MeshNode, check_lanes, numbered, seq_of};
use h7_wire::transport::quic::QuicTransport;
use h7_wire::{
    BoxFut, Conn, Listener, NodeConfig, Peer, Transport, WireConfig, WireError, WireNode,
};
use h7_wire_chaos::{ChaosCtl, ChaosTransport, Faults, Rng, seed_from_env, watchdog};
use tokio::sync::RwLock;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep};

/// Longest a scenario may take before the watchdog fails it. Above the
/// worst case of the waits inside one scenario (up to 5 `DRAIN`s plus one
/// `SUBMIT` in (d)), so a slow run fails on the specific wait, not here.
const SCENARIO: Duration = Duration::from_secs(600);
/// Longest wait for envelopes once faults stop.
const DRAIN: Duration = Duration::from_secs(60);
/// Longest a single submit may keep being refused (busy, link down).
const SUBMIT: Duration = Duration::from_secs(90);

/// Scenarios hold this shared while they run; the log oracle's positive
/// control holds it exclusively, so the codes it provokes on purpose never
/// reach another test's `assert_no_bad_codes`.
static LOG_GATE: LazyLock<RwLock<()>> = LazyLock::new(|| RwLock::new(()));

// ---------------------------------------------------------------- logs

/// Counts the `h7/wire_*` codes that `h7_wire` logs, so a test can assert
/// that no link ever ended with `h7/wire_credit_exceeded` or
/// `h7/wire_peer_key`. Only `h7_wire` events at debug level or above are
/// looked at, and only the code counts are kept, so a 2 h soak stays small.
mod logs {
    use std::collections::BTreeMap;
    use std::fmt::{Debug, Write as _};
    use std::sync::{Mutex, Once, PoisonError};

    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Level, Metadata, Subscriber};

    static CODES: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());

    struct Capture;

    struct Text(String);

    impl Visit for Text {
        fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }

        fn record_str(&mut self, field: &Field, value: &str) {
            let _ = write!(self.0, " {}={value}", field.name());
        }
    }

    fn wanted(meta: &Metadata<'_>) -> bool {
        meta.target().starts_with("h7_wire") && *meta.level() <= Level::DEBUG
    }

    impl Subscriber for Capture {
        fn enabled(&self, meta: &Metadata<'_>) -> bool {
            wanted(meta)
        }

        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }

        fn record(&self, _: &Id, _: &Record<'_>) {}

        fn record_follows_from(&self, _: &Id, _: &Id) {}

        fn event(&self, event: &Event<'_>) {
            if !wanted(event.metadata()) {
                return;
            }
            let mut text = Text(String::new());
            event.record(&mut text);
            let mut codes = CODES.lock().unwrap_or_else(PoisonError::into_inner);
            let mut rest = text.0.as_str();
            while let Some(at) = rest.find("h7/wire_") {
                let tail = &rest[at..];
                let end = tail[3..]
                    .find(|c: char| !(c.is_ascii_lowercase() || c == '_'))
                    .map_or(tail.len(), |e| e + 3);
                *codes.entry(tail[..end].to_owned()).or_default() += 1;
                rest = &tail[end..];
            }
        }

        fn enter(&self, _: &Id) {}

        fn exit(&self, _: &Id) {}
    }

    pub fn install() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let _ = tracing::subscriber::set_global_default(Capture);
        });
    }

    pub fn count(code: &str) -> u64 {
        CODES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(code)
            .copied()
            .unwrap_or(0)
    }

    /// Sets `code`'s count back to `to` (the positive control takes out
    /// the codes it provoked on purpose).
    pub fn reset(code: &str, to: u64) {
        let mut codes = CODES.lock().unwrap_or_else(PoisonError::into_inner);
        if to == 0 {
            codes.remove(code);
        } else {
            codes.insert(code.to_owned(), to);
        }
    }

    pub fn summary() -> String {
        format!(
            "{:?}",
            CODES.lock().unwrap_or_else(PoisonError::into_inner)
        )
    }
}

/// Fails if any link anywhere in this test binary ended because a peer
/// ignored busy or showed a different key for a known address. The counts
/// are binary-wide: a failure may come from another scenario running at
/// the same time (rerun with `--test-threads=1` to pin it down).
fn assert_no_bad_codes() {
    assert_eq!(
        logs::count("h7/wire_credit_exceeded"),
        0,
        "a link ended with h7/wire_credit_exceeded (counted over every test in this binary; rerun with --test-threads=1 to find which): {}",
        logs::summary()
    );
    assert_eq!(
        logs::count("h7/wire_peer_key"),
        0,
        "a link was refused with h7/wire_peer_key (counted over every test in this binary; rerun with --test-threads=1 to find which): {}",
        logs::summary()
    );
}

// ---------------------------------------------------------------- transport

/// Connections one node made, accepted and still holds.
#[derive(Default)]
struct Stats {
    dials: AtomicU64,
    dialed: AtomicU64,
    accepted: AtomicU64,
    live: AtomicI64,
}

/// Rides in `Conn::guard`: the node dropped the connection when this drops.
struct LiveToken(Arc<Stats>);

impl Drop for LiveToken {
    fn drop(&mut self) {
        self.0.live.fetch_sub(1, Ordering::SeqCst);
    }
}

fn track(mut conn: Conn, stats: &Arc<Stats>) -> Conn {
    stats.live.fetch_add(1, Ordering::SeqCst);
    let inner = conn.guard.take();
    conn.guard = Some(Box::new((inner, LiveToken(stats.clone()))));
    conn
}

struct CountingListener {
    inner: Box<dyn Listener>,
    stats: Arc<Stats>,
}

impl Listener for CountingListener {
    fn accept(&mut self) -> BoxFut<'_, Result<Conn, WireError>> {
        Box::pin(async move {
            let conn = self.inner.accept().await?;
            self.stats.accepted.fetch_add(1, Ordering::SeqCst);
            Ok(track(conn, &self.stats))
        })
    }

    fn local_endpoint(&self) -> String {
        self.inner.local_endpoint()
    }
}

/// One node's QUIC transport behind chaos. Accepted connections go through
/// one `ChaosTransport`; each dial target gets its own, so a single link
/// (n0 to n1) can be partitioned while the others keep flowing.
struct Switch {
    quic: Arc<dyn Transport>,
    seed: u64,
    faults: Mutex<Faults>,
    accept_side: Arc<ChaosTransport>,
    accept_ctl: ChaosCtl,
    links: Mutex<HashMap<String, (Arc<ChaosTransport>, ChaosCtl)>>,
    stats: Arc<Stats>,
}

impl Switch {
    fn new(quic: Arc<dyn Transport>, seed: u64) -> Arc<Switch> {
        let accept_ctl = ChaosCtl::new(seed);
        let accept_side = Arc::new(ChaosTransport::new(quic.clone(), &accept_ctl, Rng::new(seed)));
        Arc::new(Switch {
            quic,
            seed,
            faults: Mutex::new(Faults::none()),
            accept_side,
            accept_ctl,
            links: Mutex::new(HashMap::new()),
            stats: Arc::new(Stats::default()),
        })
    }

    fn link(&self, target: &str) -> (Arc<ChaosTransport>, ChaosCtl) {
        let mut links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(l) = links.get(target) {
            return l.clone();
        }
        let salt = target.bytes().fold(0u64, |h, b| {
            h.rotate_left(5) ^ u64::from(b).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        });
        let ctl = ChaosCtl::new(self.seed ^ salt);
        // New connections take the controller's faults: set them before the
        // first dial.
        ctl.set_faults(
            self.faults
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        );
        let t = Arc::new(ChaosTransport::new(
            self.quic.clone(),
            &ctl,
            Rng::new(self.seed ^ salt),
        ));
        links.insert(target.to_owned(), (t.clone(), ctl.clone()));
        (t, ctl)
    }

    fn ctls(&self) -> Vec<ChaosCtl> {
        let mut all = vec![self.accept_ctl.clone()];
        all.extend(
            self.links
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .values()
                .map(|(_, c)| c.clone()),
        );
        all
    }

    /// Kills every connection this node holds, both directions.
    fn kill_all(&self) {
        for c in self.ctls() {
            c.kill_all();
        }
    }

    fn set_faults(&self, faults: &Faults) {
        *self.faults.lock().unwrap_or_else(PoisonError::into_inner) = faults.clone();
        for c in self.ctls() {
            c.set_faults(faults.clone());
        }
    }

    /// Cuts (or heals) this node's dialed link to `endpoint` ("quic:ip:port").
    /// The node must already have dialed it: a key that does not match the
    /// target `WireNode` really dials would cut an unused transport and
    /// prove nothing, so that fails here instead.
    fn partition(&self, endpoint: &str, on: bool) {
        let target = endpoint.strip_prefix("quic:").unwrap_or(endpoint);
        let links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((_, ctl)) = links.get(target) else {
            panic!(
                "no dialed link to {target}; dialed: {:?}",
                links.keys().collect::<Vec<_>>()
            );
        };
        ctl.partition(on);
    }

    fn live(&self) -> i64 {
        self.stats.live.load(Ordering::SeqCst)
    }

    fn dials(&self) -> u64 {
        self.stats.dials.load(Ordering::SeqCst)
    }
}

/// `WireNode::add_transport` wants an `Arc<dyn Transport>`; the test keeps
/// its own `Arc<Switch>` to drive the chaos.
struct SwitchTransport(Arc<Switch>);

impl Transport for SwitchTransport {
    fn scheme(&self) -> &'static str {
        "quic"
    }

    fn dial(&self, target: &str) -> BoxFut<'_, Result<Conn, WireError>> {
        let target = target.to_owned();
        Box::pin(async move {
            let sw = &self.0;
            sw.stats.dials.fetch_add(1, Ordering::SeqCst);
            let (t, _) = sw.link(&target);
            let conn = t.dial(&target).await?;
            sw.stats.dialed.fetch_add(1, Ordering::SeqCst);
            Ok(track(conn, &sw.stats))
        })
    }

    fn listen(&self, at: &str) -> BoxFut<'_, Result<Box<dyn Listener>, WireError>> {
        let at = at.to_owned();
        Box::pin(async move {
            let inner = self.0.accept_side.listen(&at).await?;
            Ok(Box::new(CountingListener {
                inner,
                stats: self.0.stats.clone(),
            }) as Box<dyn Listener>)
        })
    }
}

// ---------------------------------------------------------------- mesh

/// `Faults::realistic()` without its in-connection duplicate: a QUIC stream
/// never repeats an envelope inside one connection (Decision 9). The
/// duplicates a mesh really sees are resends after a kill, and the kills
/// here make plenty of those. Delay, kill, and drop/reorder/truncate
/// followed by a kill all stay on.
fn mesh_faults() -> Faults {
    Faults {
        dup: 0.0,
        ..Faults::realistic()
    }
}

fn chaos_wire() -> WireConfig {
    WireConfig {
        max_frame: 1 << 20,
        ack_timeout: Duration::from_millis(1500),
        handshake_timeout: Duration::from_secs(2),
        busy_hint: Duration::from_millis(5),
        redial_initial: Duration::from_millis(20),
        redial_max: Duration::from_millis(250),
        ..WireConfig::default()
    }
}

/// A mesh whose nodes all sit behind a `Switch`. `mesh.nodes[i]` and
/// `switches[i]` are the same node; a restart swaps both in place.
struct Net {
    mesh: Mesh,
    switches: Vec<Arc<Switch>>,
    wire: WireConfig,
    seed: u64,
    /// Restarts so far, to give every incarnation its own chaos seed.
    lives: u64,
}

fn mesh_addr(i: usize) -> Address {
    Address::new("mesh", &format!("n{i}")).unwrap()
}

/// Listens on `at`, retrying while the UDP port of a node that was just
/// shut down is still bound. Gives up (panics) after 15 s: shutdown must
/// release the port.
async fn listen_retrying(node: &WireNode, at: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match node.listen(at).await {
            Ok(ep) => return ep,
            Err(e) if Instant::now() < deadline => {
                eprintln!("h7-chaos listen {at} again after: {e}");
                sleep(Duration::from_millis(100)).await;
            }
            Err(e) => panic!("{at} still not free 15 s after shutdown: {e} ({})", e.code()),
        }
    }
}

async fn start_node(
    i: usize,
    key: Arc<Keypair>,
    inbox: Arc<Collect>,
    at: &str,
    wire: &WireConfig,
    seed: u64,
) -> (MeshNode, Arc<Switch>) {
    let addr = mesh_addr(i);
    let mut cfg = NodeConfig::new(addr.clone(), key.clone(), Arc::new(|_: &Peer| true));
    cfg.wire = wire.clone();
    let node = WireNode::new(cfg, inbox.clone());
    let quic: Arc<dyn Transport> = Arc::new(QuicTransport::new(&key, wire.max_frame).unwrap());
    let sw = Switch::new(quic, seed);
    node.add_transport(Arc::new(SwitchTransport(sw.clone())));
    let endpoint = listen_retrying(&node, at).await;
    (
        MeshNode {
            wire: node,
            addr,
            endpoint,
            inbox,
            key,
        },
        sw,
    )
}

/// Waits until every node lists `want` peers.
async fn wait_peers(nodes: &[MeshNode], want: usize, within: Duration) {
    let deadline = Instant::now() + within;
    while nodes.iter().any(|m| m.wire.peers().len() < want) {
        assert!(
            Instant::now() < deadline,
            "peers never came up: {:?}",
            nodes.iter().map(|m| m.wire.peers().len()).collect::<Vec<_>>()
        );
        sleep(Duration::from_millis(10)).await;
    }
}

/// Connects, retrying while chaos or a restart makes the dial fail.
async fn connect_retrying(node: &WireNode, endpoint: &str) -> Peer {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match node.connect(endpoint).await {
            Ok(p) => return p,
            Err(e) if Instant::now() < deadline && e.code() != "h7/wire_peer_key" => {
                sleep(Duration::from_millis(50)).await;
            }
            Err(e) => panic!("connect {endpoint}: {e} ({})", e.code()),
        }
    }
}

impl Net {
    async fn start(n: usize, seed: u64, inbox: impl Fn(usize) -> Arc<Collect>) -> Net {
        logs::install();
        let wire = chaos_wire();
        let mut nodes = Vec::new();
        let mut switches = Vec::new();
        for i in 0..n {
            let key = Arc::new(Keypair::generate(KeyKind::Node).unwrap());
            let (m, sw) = start_node(
                i,
                key,
                inbox(i),
                "quic:127.0.0.1:0",
                &wire,
                seed ^ (i as u64).wrapping_mul(0x1000_0001),
            )
            .await;
            nodes.push(m);
            switches.push(sw);
        }
        for i in 0..n {
            for j in i + 1..n {
                let ep = nodes[j].endpoint.clone();
                connect_retrying(&nodes[i].wire, &ep).await;
            }
        }
        wait_peers(&nodes, n.saturating_sub(1), Duration::from_secs(10)).await;
        Net {
            mesh: Mesh { nodes },
            switches,
            wire,
            seed,
            lives: 0,
        }
    }

    fn node(&self, i: usize) -> &MeshNode {
        &self.mesh.nodes[i]
    }

    fn set_faults(&self, faults: &Faults) {
        for sw in &self.switches {
            sw.set_faults(faults);
        }
    }

    /// Shuts node `i` down (a crash as far as delivery state goes: its
    /// Outbox and dedupe window are gone), then starts a new `WireNode` with
    /// the same key, address, inbox and UDP port, and has it dial the nodes
    /// it dialed before (every j > i; the others redial it on their own).
    /// Returns the inbox length at the moment the old node was gone.
    async fn restart(&mut self, i: usize, also_dial: &[usize]) -> usize {
        let key = self.mesh.nodes[i].key.clone();
        let inbox = self.mesh.nodes[i].inbox.clone();
        self.restart_as(i, key, inbox, also_dial).await
    }

    /// `restart` with a chosen key and inbox (the positive control brings a
    /// node back on its old address with a new key).
    async fn restart_as(
        &mut self,
        i: usize,
        key: Arc<Keypair>,
        inbox: Arc<Collect>,
        also_dial: &[usize],
    ) -> usize {
        self.mesh.nodes[i].wire.shutdown().await;
        let split = self.mesh.nodes[i].inbox.len();
        self.lives += 1;
        let at = self.mesh.nodes[i].endpoint.clone();
        let (m, sw) = start_node(
            i,
            key,
            inbox,
            &at,
            &self.wire,
            self.seed ^ self.lives.wrapping_mul(0x7777_7777),
        )
        .await;
        assert_eq!(m.endpoint, at, "the restarted node listens on the same UDP port");
        self.mesh.nodes[i] = m;
        self.switches[i] = sw;
        for &j in also_dial {
            let ep = self.mesh.nodes[j].endpoint.clone();
            connect_retrying(&self.mesh.nodes[i].wire, &ep).await;
        }
        split
    }

    async fn shutdown(self) {
        self.mesh.shutdown().await;
    }
}

// ---------------------------------------------------------------- traffic

/// Submits `env`, waiting out busy and a link that is down (queue full:
/// `PeerDown`; not attached yet: `NoRoute`). Any other error is returned.
async fn send_patiently(node: &WireNode, env: Envelope) -> Result<(), WireError> {
    let deadline = Instant::now() + SUBMIT;
    loop {
        match node.send(env.clone()) {
            Ok(()) => return Ok(()),
            Err(WireError::Busy { retry_after }) => {
                sleep(retry_after.clamp(Duration::from_millis(1), Duration::from_millis(50))).await;
            }
            Err(WireError::PeerDown { .. } | WireError::NoRoute { .. }) => {
                sleep(Duration::from_millis(10)).await;
            }
            Err(e) => return Err(e),
        }
        if Instant::now() >= deadline {
            return Err(WireError::Timeout {
                after: SUBMIT,
                during: "submit",
            });
        }
    }
}

/// One lane of numbered envelopes. Stops early once `stop` is set (a
/// crash scenario); returns how many were accepted by `send`.
fn feed(
    node: WireNode,
    from: Address,
    to: Address,
    count: u32,
    stop: Option<Arc<AtomicBool>>,
) -> JoinHandle<u32> {
    tokio::spawn(async move {
        let mut sent = 0;
        for seq in 0..count {
            if stop.as_ref().is_some_and(|s| s.load(Ordering::SeqCst)) {
                break;
            }
            match send_patiently(&node, numbered(&from, &to, seq)).await {
                Ok(()) => sent += 1,
                Err(_) if stop.as_ref().is_some_and(|s| s.load(Ordering::SeqCst)) => break,
                Err(e) => panic!("{from} -> {to} seq {seq}: {e} ({})", e.code()),
            }
            if seq % 64 == 63 {
                tokio::task::yield_now().await;
            }
        }
        sent
    })
}

fn lane_from(node: &MeshNode, tag: &str) -> Address {
    node.addr.child("thread", tag).unwrap()
}

fn lane_to(node: &MeshNode) -> Address {
    node.addr.child("svc", "sink").unwrap()
}

type Lane = (String, String);

fn lanes(got: &[Envelope]) -> BTreeMap<Lane, Vec<u32>> {
    let mut out: BTreeMap<Lane, Vec<u32>> = BTreeMap::new();
    for e in got {
        out.entry((e.from.to_string(), e.to.to_string()))
            .or_default()
            .push(seq_of(e));
    }
    out
}

fn is_run(seqs: &[u32], start: u32) -> bool {
    seqs.iter().zip(start..).all(|(s, want)| *s == want)
}

/// Waits for `want` envelopes, then a little longer so a late duplicate
/// shows up too, and returns everything the inbox holds.
async fn drain(inbox: &Collect, want: usize, what: &str, seed: u64) -> Vec<Envelope> {
    if let Err(e) = inbox.wait_for(want, DRAIN).await {
        let got = inbox.snapshot();
        let mut short = String::new();
        for (lane, seqs) in lanes(&got) {
            let _ = write!(short, "\n  {} -> {}: {} (last {:?})", lane.0, lane.1, seqs.len(), seqs.last());
        }
        panic!("seed={seed} {what}: {}/{want} arrived ({e}){short}", got.len());
    }
    sleep(Duration::from_millis(300)).await;
    inbox.snapshot()
}

/// Random `sever` and kills until `stop`; returns (severs, kills).
fn chaos_loop(
    net: &Net,
    mut rng: Rng,
    stop: Arc<AtomicBool>,
    pace_ms: u64,
) -> JoinHandle<(u64, u64)> {
    let wires: Vec<(WireNode, Address)> = net
        .mesh
        .nodes
        .iter()
        .map(|m| (m.wire.clone(), m.addr.clone()))
        .collect();
    let switches = net.switches.clone();
    tokio::spawn(async move {
        let (mut severs, mut kills) = (0, 0);
        let n = wires.len() as u64;
        while !stop.load(Ordering::SeqCst) {
            sleep(Duration::from_millis(pace_ms / 2 + rng.below(pace_ms))).await;
            let i = rng.below(n) as usize;
            if rng.chance(0.5) {
                let mut j = rng.below(n - 1) as usize;
                if j >= i {
                    j += 1;
                }
                if wires[i].0.sever(&wires[j].1) {
                    severs += 1;
                }
            } else {
                switches[i].kill_all();
                kills += 1;
            }
        }
        (severs, kills)
    })
}

#[derive(Debug, Default)]
struct Report {
    envelopes: usize,
    restart_dups: usize,
    severs: u64,
    kills: u64,
}

// ---------------------------------------------------------------- scenarios

/// (a) Every node streams to every other while links are severed and
/// connections killed at random. I1-I3 per receiver.
async fn severs_and_kills(n: usize, per_lane: u32, faults: Faults, seed: u64) -> Report {
    let net = Net::start(n, seed, |_| Collect::new()).await;
    // Envelope faults on every connection, existing and redialed.
    net.set_faults(&faults);
    let stop = Arc::new(AtomicBool::new(false));
    let chaos = chaos_loop(&net, Rng::new(seed ^ 0xa), stop.clone(), 60);
    let mut feeders = Vec::new();
    for i in 0..n {
        for j in 0..n {
            if i == j {
                continue;
            }
            for lane in 0..2 {
                let (src, dst) = (net.node(i), net.node(j));
                feeders.push(feed(
                    src.wire.clone(),
                    lane_from(src, &format!("l{lane}")),
                    lane_to(dst),
                    per_lane,
                    None,
                ));
            }
        }
    }
    for f in feeders {
        assert_eq!(f.await.unwrap(), per_lane);
    }
    stop.store(true, Ordering::SeqCst);
    let (severs, kills) = chaos.await.unwrap();
    net.set_faults(&Faults::none());
    let want = 2 * (n - 1) * per_lane as usize;
    let mut envelopes = 0;
    for m in &net.mesh.nodes {
        let got = drain(&m.inbox, want, &format!("into {}", m.addr), seed).await;
        assert_eq!(check_lanes(&got), want, "seed={seed} into {}", m.addr);
        envelopes += want;
    }
    assert_no_bad_codes();
    net.shutdown().await;
    Report {
        envelopes,
        severs,
        kills,
        ..Report::default()
    }
}

/// (b) n0 is cut off from n1 while n1 <-> n2 (and n0 <-> n2) keep flowing;
/// after the heal, everything queued on the cut link arrives in order.
async fn partition_and_heal(per_lane: u32, seed: u64) -> Report {
    let net = Net::start(3, seed, |_| Collect::new()).await;
    let (n0, n1, n2) = (net.node(0), net.node(1), net.node(2));
    // n0 dialed n1, so the cut goes on n0's link to n1's endpoint (only the
    // dialer redials; n1 waits for n0 to come back).
    net.switches[0].partition(&n1.endpoint, true);
    // Make sure the cut is felt: drop what is up now.
    let dials_before = net.switches[0].dials();
    n0.wire.sever(&n1.addr);
    let mut cut = Vec::new();
    let mut open = Vec::new();
    for (src, dst, into_cut) in [
        (n0, n1, true),
        (n1, n0, true),
        (n1, n2, false),
        (n2, n1, false),
        (n0, n2, false),
        (n2, n0, false),
    ] {
        let f = feed(src.wire.clone(), lane_from(src, "p"), lane_to(dst), per_lane, None);
        if into_cut { cut.push(f) } else { open.push(f) }
    }
    for f in open {
        assert_eq!(f.await.unwrap(), per_lane);
    }
    // While the cut holds, the open lanes deliver in full.
    let lane_open = |into: &MeshNode, from: &MeshNode| {
        let got = into.inbox.snapshot();
        lanes(&got)
            .get(&(lane_from(from, "p").to_string(), lane_to(into).to_string()))
            .map_or(0, Vec::len)
    };
    let deadline = Instant::now() + DRAIN;
    while lane_open(n2, n1) < per_lane as usize
        || lane_open(n1, n2) < per_lane as usize
        || lane_open(n2, n0) < per_lane as usize
        || lane_open(n0, n2) < per_lane as usize
    {
        assert!(Instant::now() < deadline, "seed={seed} open lanes stalled during the partition");
        sleep(Duration::from_millis(20)).await;
    }
    // The feeds started after the cut and the sever, and a partitioned
    // controller also drops envelopes on a connection still up, both ways:
    // nothing may cross.
    let crossed = lane_open(n1, n0) + lane_open(n0, n1);
    assert_eq!(crossed, 0, "seed={seed} {crossed} envelopes crossed the partition");
    assert!(
        net.switches[0].dials() > dials_before,
        "seed={seed} n0 never redialed n1 during the cut, so the cut was not felt"
    );
    net.switches[0].partition(&n1.endpoint, false);
    for f in cut {
        assert_eq!(f.await.unwrap(), per_lane);
    }
    let want = 2 * per_lane as usize;
    let mut envelopes = 0;
    for m in &net.mesh.nodes {
        let got = drain(&m.inbox, want, &format!("into {} after heal", m.addr), seed).await;
        assert_eq!(check_lanes(&got), want, "seed={seed} into {}", m.addr);
        envelopes += want;
    }
    assert_no_bad_codes();
    net.shutdown().await;
    Report {
        envelopes,
        ..Report::default()
    }
}

/// Lanes into a receiver that restarted when its inbox held `split`
/// envelopes: before the split every lane is 0..=k; after it, the lane
/// continues from some j <= k + 1 to the end (the senders resend what was
/// unacked; the new dedupe window cannot know it was delivered). Returns
/// the duplicates, each lane's bounded by `bound` (its unacked window).
fn check_restarted_lanes(
    got: &[Envelope],
    split: usize,
    want: &BTreeMap<Lane, u32>,
    bound: usize,
    seed: u64,
) -> usize {
    let before = lanes(&got[..split]);
    let after = lanes(&got[split..]);
    let mut dups = 0;
    for (lane, total) in want {
        let pre = before.get(lane).cloned().unwrap_or_default();
        let post = after.get(lane).cloned().unwrap_or_default();
        assert!(is_run(&pre, 0), "seed={seed} {lane:?} before the restart: {pre:?}");
        let next = pre.len() as u32;
        let start = post.first().copied().unwrap_or(next);
        assert!(
            start <= next,
            "seed={seed} {lane:?} lost {start}..{next} across the restart"
        );
        assert!(is_run(&post, start), "seed={seed} {lane:?} after the restart: {post:?}");
        let end = start + post.len() as u32;
        assert_eq!(end.max(next), *total, "seed={seed} {lane:?} incomplete");
        // Seqs seen both before and after the split: start..min(next, end).
        let lane_dups = (next.min(end) - start) as usize;
        assert!(
            lane_dups <= bound,
            "seed={seed} {lane:?}: {lane_dups} duplicates, more than the {bound} that can be unacked"
        );
        dups += lane_dups;
    }
    assert_eq!(
        got.len(),
        want.values().map(|t| *t as usize).sum::<usize>() + dups,
        "seed={seed} envelopes on unexpected lanes"
    );
    dups
}

/// (c) n1 crashes and comes back on the same key, address and UDP port.
/// n0 (which dialed n1) must redial on its own; n1 dials n2 again.
/// Everything into n1 arrives at least once, in order per lane, with no
/// more duplicates than were unacked at the crash.
async fn receiver_restart(per_lane: u32, seed: u64) -> Report {
    let mut net = Net::start(3, seed, |_| Collect::new()).await;
    let mut feeders = Vec::new();
    let mut want_n1 = BTreeMap::new();
    for i in [0, 2] {
        for lane in 0..2 {
            let (src, dst) = (net.node(i), net.node(1));
            let from = lane_from(src, &format!("r{lane}"));
            want_n1.insert((from.to_string(), lane_to(dst).to_string()), per_lane);
            feeders.push(feed(src.wire.clone(), from, lane_to(dst), per_lane, None));
        }
    }
    // Background n0 <-> n2, which must not notice.
    for (i, j) in [(0, 2), (2, 0)] {
        let (src, dst) = (net.node(i), net.node(j));
        feeders.push(feed(src.wire.clone(), lane_from(src, "bg"), lane_to(dst), per_lane, None));
    }
    let mut rng = Rng::new(seed ^ 0xc);
    let at = per_lane as usize / 4 + rng.below(u64::from(per_lane) / 2) as usize;
    net.node(1).inbox.wait_for(at, DRAIN).await.unwrap();
    let dials_before = net.switches[0].dials();
    let split = net.restart(1, &[2]).await;
    for f in feeders {
        assert_eq!(f.await.unwrap(), per_lane);
    }
    let got = drain(
        &net.node(1).inbox,
        want_n1.len() * per_lane as usize,
        "into the restarted n1",
        seed,
    )
    .await;
    let dups = check_restarted_lanes(&got, split, &want_n1, net.wire.lane_window, seed);
    assert!(
        net.switches[0].dials() > dials_before,
        "seed={seed} n0 never redialed the restarted n1"
    );
    for k in [0, 2] {
        let got = drain(&net.node(k).inbox, per_lane as usize, "background", seed).await;
        assert_eq!(check_lanes(&got), per_lane as usize, "seed={seed} into n{k}");
    }
    assert_no_bad_codes();
    net.shutdown().await;
    Report {
        envelopes: got.len() + 2 * per_lane as usize,
        restart_dups: dups,
        ..Report::default()
    }
}

/// (d) n0 crashes while streaming to n1 and n2 and comes back. Its unacked
/// tail may be lost (by design), so its old lanes must be a clean prefix
/// 0..k; its new lanes, n1 <-> n2, and the lanes into n0 (re-delivered
/// after its restart, bounded like (c)) must lose and reorder nothing.
async fn sender_restart(per_lane: u32, seed: u64) -> Report {
    let mut net = Net::start(3, seed, |_| Collect::new()).await;
    let stop = Arc::new(AtomicBool::new(false));
    let mut old = Vec::new();
    for j in [1, 2] {
        let (src, dst) = (net.node(0), net.node(j));
        old.push((j, feed(
            src.wire.clone(),
            lane_from(src, "old"),
            lane_to(dst),
            per_lane * 4,
            Some(stop.clone()),
        )));
    }
    let mut steady = Vec::new();
    let mut want_n0 = BTreeMap::new();
    for (i, j) in [(1, 2), (2, 1), (1, 0), (2, 0)] {
        let (src, dst) = (net.node(i), net.node(j));
        if j == 0 {
            want_n0.insert(
                (lane_from(src, "s").to_string(), lane_to(dst).to_string()),
                per_lane,
            );
        }
        steady.push(feed(src.wire.clone(), lane_from(src, "s"), lane_to(dst), per_lane, None));
    }
    let mut rng = Rng::new(seed ^ 0xd);
    let at = per_lane as usize / 4 + rng.below(u64::from(per_lane) / 2) as usize;
    net.node(1).inbox.wait_for(at, DRAIN).await.unwrap();
    stop.store(true, Ordering::SeqCst);
    let split = net.restart(0, &[1, 2]).await;
    let mut submitted = BTreeMap::new();
    for (j, f) in old {
        submitted.insert(j, f.await.unwrap());
    }
    let mut fresh = Vec::new();
    for j in [1, 2] {
        let (src, dst) = (net.node(0), net.node(j));
        fresh.push(feed(src.wire.clone(), lane_from(src, "new"), lane_to(dst), per_lane, None));
    }
    for f in steady.into_iter().chain(fresh) {
        assert_eq!(f.await.unwrap(), per_lane);
    }
    // Into n0: restarted receiver.
    let got = drain(&net.node(0).inbox, 2 * per_lane as usize, "into the restarted n0", seed).await;
    let dups = check_restarted_lanes(&got, split, &want_n0, net.wire.lane_window, seed);
    // Into n1 and n2: n0's old lane is a prefix, every other lane is whole.
    let mut lost = 0;
    let mut envelopes = got.len();
    for j in [1, 2] {
        let dst = net.node(j);
        let old_lane = (lane_from(net.node(0), "old").to_string(), lane_to(dst).to_string());
        // The steady lane from the third node plus n0's new lane.
        let whole = 2 * per_lane as usize;
        let deadline = Instant::now() + DRAIN;
        loop {
            let got = dst.inbox.snapshot();
            let by = lanes(&got);
            let rest: usize = by.iter().filter(|(l, _)| **l != old_lane).map(|(_, s)| s.len()).sum();
            if rest >= whole {
                break;
            }
            assert!(Instant::now() < deadline, "seed={seed} into n{j}: {rest}/{whole}");
            sleep(Duration::from_millis(20)).await;
        }
        sleep(Duration::from_millis(300)).await;
        let got = dst.inbox.snapshot();
        let mut by = lanes(&got);
        let prefix = by.remove(&old_lane).unwrap_or_default();
        assert!(
            is_run(&prefix, 0),
            "seed={seed} n0's old lane into n{j} is not a clean prefix: lost or reordered in the middle"
        );
        lost += u64::from(submitted[&j]).saturating_sub(prefix.len() as u64);
        for (lane, seqs) in by {
            assert!(is_run(&seqs, 0), "seed={seed} {lane:?}: {seqs:?}");
            assert_eq!(seqs.len(), per_lane as usize, "seed={seed} {lane:?} incomplete");
        }
        envelopes += got.len();
    }
    eprintln!("h7-chaos sender-restart seed={seed} submitted_old={submitted:?} lost_unacked={lost}");
    assert_no_bad_codes();
    net.shutdown().await;
    Report {
        envelopes,
        restart_dups: dups,
        ..Report::default()
    }
}

/// (e) n1's mailbox holds 8 and is emptied slowly while n0 and n2 stream
/// into it and links are severed and killed: busy keeps order, nothing is
/// lost, nothing deadlocks, and no link ends with credit_exceeded.
async fn busy_under_chaos(per_lane: u32, faults: Faults, seed: u64) -> Report {
    let net = Net::start(3, seed, |i| if i == 1 { Collect::with_cap(8) } else { Collect::new() }).await;
    net.set_faults(&faults);
    let stop = Arc::new(AtomicBool::new(false));
    let chaos = chaos_loop(&net, Rng::new(seed ^ 0xe), stop.clone(), 120);
    let mut feeders = Vec::new();
    for i in [0, 2] {
        for lane in 0..2 {
            let (src, dst) = (net.node(i), net.node(1));
            feeders.push(feed(
                src.wire.clone(),
                lane_from(src, &format!("b{lane}")),
                lane_to(dst),
                per_lane,
                None,
            ));
        }
    }
    let want = 4 * per_lane as usize;
    let inbox = net.node(1).inbox.clone();
    let mut rng = Rng::new(seed ^ 0xe1);
    let mut all = Vec::new();
    let deadline = Instant::now() + DRAIN * 2;
    while all.len() < want {
        assert!(
            Instant::now() < deadline,
            "seed={seed} slow taker stalled at {}/{want}",
            all.len()
        );
        all.extend(inbox.take());
        sleep(Duration::from_millis(1 + rng.below(4))).await;
    }
    for f in feeders {
        assert_eq!(f.await.unwrap(), per_lane);
    }
    stop.store(true, Ordering::SeqCst);
    let (severs, kills) = chaos.await.unwrap();
    net.set_faults(&Faults::none());
    sleep(Duration::from_millis(300)).await;
    all.extend(inbox.take());
    assert_eq!(check_lanes(&all), want, "seed={seed}");
    assert!(inbox.refusals() > 0, "seed={seed} the small mailbox never answered busy");
    assert_no_bad_codes();
    net.shutdown().await;
    Report {
        envelopes: want,
        severs,
        kills,
        ..Report::default()
    }
}

/// (f) Two nodes that both dial each other, then lose every connection at
/// once and redial at the same moment, settle on one connection (Decision
/// 15) without h7/wire_peer_key, and lose or repeat nothing.
async fn simultaneous_dials(per_lane: u32, seed: u64) -> Report {
    logs::install();
    let wire = chaos_wire();
    let mut nodes = Vec::new();
    let mut switches = Vec::new();
    for i in 0..2 {
        let key = Arc::new(Keypair::generate(KeyKind::Node).unwrap());
        let (m, sw) = start_node(i, key, Collect::new(), "quic:127.0.0.1:0", &wire, seed ^ i as u64).await;
        nodes.push(m);
        switches.push(sw);
    }
    let (ep0, ep1) = (nodes[0].endpoint.clone(), nodes[1].endpoint.clone());
    // `connect` maps a lost tie-break to Ok; what can still come back here
    // (a handshake timeout on a loaded box, busy from `attach`, an I/O
    // error) is not a failure by itself: the link must come up anyway, and
    // the settle checks below catch a mesh that never does.
    let (r0, r1) = tokio::join!(nodes[0].wire.connect(&ep1), nodes[1].wire.connect(&ep0));
    for (i, r) in [r0, r1].into_iter().enumerate() {
        if let Err(e) = r {
            eprintln!("h7-chaos f seed={seed} n{i} first connect: {e} ({})", e.code());
        }
    }
    wait_peers(&nodes, 1, Duration::from_secs(30)).await;
    let net = Net {
        mesh: Mesh { nodes },
        switches,
        wire,
        seed,
        lives: 0,
    };
    let mut feeders = Vec::new();
    for (i, j) in [(0, 1), (1, 0)] {
        let (src, dst) = (net.node(i), net.node(j));
        feeders.push(feed(src.wire.clone(), lane_from(src, "f"), lane_to(dst), per_lane, None));
    }
    let mut rng = Rng::new(seed ^ 0xf);
    let mut kills = 0;
    for _ in 0..5 {
        sleep(Duration::from_millis(50 + rng.below(150))).await;
        // Both sides lose everything at the same instant, so both redial.
        net.switches[0].kill_all();
        net.switches[1].kill_all();
        kills += 2;
    }
    for f in feeders {
        assert_eq!(f.await.unwrap(), per_lane);
    }
    for m in &net.mesh.nodes {
        let got = drain(&m.inbox, per_lane as usize, &format!("into {}", m.addr), seed).await;
        assert_eq!(check_lanes(&got), per_lane as usize, "seed={seed} into {}", m.addr);
    }
    // Settled: each node holds exactly one connection, and it stays that
    // way (no redial churn between the two dialers).
    let deadline = Instant::now() + Duration::from_secs(10);
    while net.switches.iter().any(|s| s.live() != 1) {
        assert!(
            Instant::now() < deadline,
            "seed={seed} never settled on one connection: live {:?}",
            net.switches.iter().map(|s| s.live()).collect::<Vec<_>>()
        );
        sleep(Duration::from_millis(20)).await;
    }
    let dials: Vec<u64> = net.switches.iter().map(|s| s.dials()).collect();
    sleep(net.wire.redial_max * 4).await;
    assert_eq!(
        net.switches.iter().map(|s| s.dials()).collect::<Vec<_>>(),
        dials,
        "seed={seed} the two dialers keep redialing after settling"
    );
    assert!(
        net.switches.iter().all(|s| s.live() == 1),
        "seed={seed} live {:?}",
        net.switches.iter().map(|s| s.live()).collect::<Vec<_>>()
    );
    assert_eq!(net.node(0).wire.peers().len(), 1);
    assert_eq!(net.node(1).wire.peers().len(), 1);
    assert_no_bad_codes();
    net.shutdown().await;
    Report {
        envelopes: 2 * per_lane as usize,
        kills,
        ..Report::default()
    }
}

/// (g) The log oracle's positive control. n0 dialed n1; n1 comes back on
/// its old address and UDP port with a new key, so n0's redial must be
/// refused with `h7/wire_peer_key`, and `h7_wire` must log that code where
/// `logs` sees it. Without this, a `WireNode` that logs codes differently
/// would make `assert_no_bad_codes` pass without checking anything.
async fn peer_key_is_logged(seed: u64) -> u64 {
    let mut net = Net::start(2, seed, |_| Collect::new()).await;
    let before = logs::count("h7/wire_peer_key");
    let stranger = Arc::new(Keypair::generate(KeyKind::Node).unwrap());
    net.restart_as(1, stranger, Collect::new(), &[]).await;
    let deadline = Instant::now() + Duration::from_secs(30);
    while logs::count("h7/wire_peer_key") == before {
        assert!(
            Instant::now() < deadline,
            "seed={seed} n0 redialed a new key on n1's address and h7_wire never logged h7/wire_peer_key: {}",
            logs::summary()
        );
        sleep(Duration::from_millis(20)).await;
    }
    let seen = logs::count("h7/wire_peer_key") - before;
    net.shutdown().await;
    // Late redial attempts from before the shutdown may still log.
    sleep(Duration::from_millis(200)).await;
    logs::reset("h7/wire_peer_key", before);
    seen
}

// ---------------------------------------------------------------- runner

/// Runs one scenario under the watchdog and prints a line the PR quotes.
async fn run<F: std::future::Future<Output = Report>>(name: &str, seed: u64, f: F) -> Report {
    let _shared = LOG_GATE.read().await;
    // The watchdog's report carries this seed (the scenario's); the
    // per-connection event logs live in each scenario's switches.
    let ctl = ChaosCtl::new(seed);
    let r = watchdog(SCENARIO, &ctl, f).await;
    eprintln!(
        "h7-chaos {name} seed={seed} envelopes={} restart_dups={} severs={} kills={} codes={}",
        r.envelopes,
        r.restart_dups,
        r.severs,
        r.kills,
        logs::summary()
    );
    r
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_nodes_survive_severs_and_kills() {
    let seed = seed_from_env();
    run("a2", seed, severs_and_kills(2, 400, mesh_faults(), seed)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn three_nodes_survive_severs_and_kills() {
    let seed = seed_from_env();
    run("a3", seed, severs_and_kills(3, 300, mesh_faults(), seed)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_partition_heals_and_the_queue_arrives_in_order() {
    let seed = seed_from_env();
    run("b", seed, partition_and_heal(300, seed)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restarted_receiver_is_redialed_and_gets_everything() {
    let seed = seed_from_env();
    run("c", seed, receiver_restart(600, seed)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restarted_sender_loses_only_its_unacked_tail() {
    let seed = seed_from_env();
    run("d", seed, sender_restart(400, seed)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn busy_under_chaos_neither_deadlocks_nor_overruns() {
    let seed = seed_from_env();
    run("e", seed, busy_under_chaos(150, mesh_faults(), seed)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_dials_after_a_kill_settle_on_one_connection() {
    let seed = seed_from_env();
    run("f", seed, simultaneous_dials(300, seed)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn peer_key_is_logged_when_a_node_returns_with_a_new_key() {
    let seed = seed_from_env();
    logs::install();
    let _exclusive = LOG_GATE.write().await;
    let ctl = ChaosCtl::new(seed);
    let seen = watchdog(SCENARIO, &ctl, peer_key_is_logged(seed)).await;
    eprintln!("h7-chaos g seed={seed} peer_key_logged={seen}");
    assert!(seen > 0);
}

// ---------------------------------------------------------------- soak

fn soak_secs() -> u64 {
    std::env::var("H7_CHAOS_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(60)
}

/// Rounds until `H7_CHAOS_SECS`; round r uses seed `base + r`, printed, so
/// any failure replays with `H7_CHAOS_SEED=<that seed>`.
async fn soak(name: &str, kinds: &[&str]) {
    let base = seed_from_env();
    let until = Instant::now() + Duration::from_secs(soak_secs());
    let mut total = Report::default();
    let mut rounds = 0u64;
    let mut dup_rounds = Vec::new();
    while Instant::now() < until {
        let seed = base.wrapping_add(rounds);
        let kind = kinds[(rounds % kinds.len() as u64) as usize];
        let r = match kind {
            "a2" => run(kind, seed, severs_and_kills(2, 800, mesh_faults(), seed)).await,
            "a3" => run(kind, seed, severs_and_kills(3, 500, mesh_faults(), seed)).await,
            "b" => run(kind, seed, partition_and_heal(500, seed)).await,
            "c" => run(kind, seed, receiver_restart(1000, seed)).await,
            "d" => run(kind, seed, sender_restart(600, seed)).await,
            "e" => run(kind, seed, busy_under_chaos(300, mesh_faults(), seed)).await,
            "f" => run(kind, seed, simultaneous_dials(500, seed)).await,
            other => panic!("unknown scenario {other}"),
        };
        if r.restart_dups > 0 {
            dup_rounds.push((seed, r.restart_dups));
        }
        total.envelopes += r.envelopes;
        total.restart_dups += r.restart_dups;
        total.severs += r.severs;
        total.kills += r.kills;
        rounds += 1;
    }
    eprintln!(
        "h7-chaos soak {name} base_seed={base} rounds={rounds} envelopes={} restart_dups={} severs={} kills={} codes={}",
        total.envelopes,
        total.restart_dups,
        total.severs,
        total.kills,
        logs::summary()
    );
    eprintln!("h7-chaos soak {name} restart duplicates by seed: {dup_rounds:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "soak: H7_CHAOS_SECS on the devbox"]
async fn soak_severs_kills_partitions() {
    soak("faults", &["a2", "a3", "b", "f"]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "soak: H7_CHAOS_SECS on the devbox"]
async fn soak_restarts() {
    soak("restarts", &["c", "d"]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "soak: H7_CHAOS_SECS on the devbox"]
async fn soak_busy() {
    soak("busy", &["e"]).await;
}
