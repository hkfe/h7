//! Transport faults (test track wire-chaos). Every transport is ordered and
//! reliable (Decision 9), so a broken byte stream must end the connection
//! with `Ok(None)` or a coded `h7/wire_*` error, never deliver a wrong or
//! partial envelope, and never hang.
//!
//! A byte proxy sits between a real dialer and a real listener of the same
//! transport (`PipeTransport` on a Unix socket in a temp dir, `WsTransport`
//! on 127.0.0.1:0) and breaks one connection at an exact byte: inside a
//! length prefix, inside a body, at a frame boundary (half-close), a stall
//! longer than the reader waits, one byte per write, a kill in the middle of
//! an 8 MiB frame, or a listener that dies while accepting. Only `Conn` send
//! and recv are used, no link driver.
//!
//! Every case checks: no panic; the reader gets exactly the envelopes sent
//! before the fault, then `Ok(None)` or a coded error; nothing runs past the
//! 10 s watchdog; and afterwards a new dial on the same transport moves 1000
//! envelopes each way, in order.
//!
//! QUIC runs over UDP under TLS, so there are no stream bytes to cut: its
//! cases kill a connection (either end, in the middle of an 8 MiB frame),
//! half-close it, stall the sender at a frame boundary, and take the
//! listener away while a dial is being set up or pending.
//!
//! The pipe cases need Unix sockets (the proxy is a `tokio` Unix listener);
//! Windows named pipes are covered by `tests/pipe.rs` only.
//!
//! Besides the exact faults, `ChaosIo` (h7-wire-chaos) sits on the dialer's
//! socket for seeded random byte faults: short reads and writes, stalls,
//! cuts and kills.
//!
//! `random_faults_soak` (ignored) picks faults at random for
//! `H7_CHAOS_SECS` seconds (default 30) on several connections at once;
//! `H7_CHAOS_SEED` replays a run.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::VecDeque;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use h7_kernel::{Address, Envelope, Kind};
use h7_wire::transport::split_endpoint;
use h7_wire::transport::ws::WsTransport;
use h7_wire::{Conn, EnvelopeRx, EnvelopeTx, Listener, Transport, WireError, codec};
use h7_wire_chaos::{ChaosCtl, ChaosIo, IoFaults, Rng, seed_from_env};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;

const WATCHDOG: Duration = Duration::from_secs(10);
const MAX_FRAME: usize = 16 << 20;
const BIG: usize = 8 << 20;

/// Fails the test, naming `what`, if `f` runs past the watchdog.
async fn watchdog<T>(what: &str, f: impl Future<Output = T>) -> T {
    match tokio::time::timeout(WATCHDOG, f).await {
        Ok(v) => v,
        Err(_) => panic!("{what}: still running after {WATCHDOG:?}"),
    }
}

// ---------------------------------------------------------------- envelopes

fn addr(s: &str) -> Address {
    s.parse().unwrap()
}

/// Envelope number `seq`, with a payload of `size` bytes (at least 8) that
/// starts with `seq`.
fn numbered(seq: u64, size: usize) -> Envelope {
    let mut p = Vec::with_capacity(size.max(8));
    p.extend_from_slice(&seq.to_le_bytes());
    p.resize(size.max(8), (seq % 251) as u8);
    Envelope::new(
        Kind::Event,
        addr("h7://o/a/thread/1"),
        addr("h7://o/b/thread/1"),
        Bytes::from(p),
    )
}

fn batch(sizes: &[usize]) -> Vec<Envelope> {
    sizes
        .iter()
        .enumerate()
        .map(|(i, s)| numbered(i as u64, *s))
        .collect()
}

/// The checked code of a wire error: present, `h7/wire_*`, and the same
/// through `miette::Diagnostic` as through `WireError::code`.
fn coded(e: &WireError) -> String {
    let code = miette::Diagnostic::code(e)
        .map(|c| c.to_string())
        .unwrap_or_default();
    assert!(code.starts_with("h7/wire_"), "uncoded error: {e:?}");
    assert_eq!(code, e.code(), "miette code differs from WireError::code");
    code
}

fn same(got: &Envelope, want: &Envelope) -> bool {
    got.id == want.id && got == want
}

/// How a reader's stream ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum End {
    /// `Ok(None)`.
    Clean,
    /// A coded error.
    Failed(String),
}

/// Reads until the stream ends. Every envelope must be the next one of
/// `want`, whole; returns how many arrived and how the stream ended.
async fn read_to_end(rx: &mut Box<dyn EnvelopeRx>, want: &[Envelope]) -> (usize, End) {
    let mut got = 0;
    loop {
        match rx.recv().await {
            Ok(Some(e)) => {
                assert!(
                    got < want.len(),
                    "an extra envelope arrived ({} bytes) after all {} sent",
                    e.payload.len(),
                    want.len()
                );
                assert!(
                    same(&e, &want[got]),
                    "envelope {got} is wrong: got {} payload bytes, wanted {}",
                    e.payload.len(),
                    want[got].payload.len()
                );
                got += 1;
            }
            Ok(None) => return (got, End::Clean),
            Err(e) => return (got, End::Failed(coded(&e))),
        }
    }
}

/// Reads exactly `want`, in order, with `recv` timing out every `patience`
/// (a reader that gives up and asks again). Returns how often it timed out.
async fn read_all_patiently(
    rx: &mut Box<dyn EnvelopeRx>,
    want: &[Envelope],
    patience: Duration,
) -> usize {
    let mut timeouts = 0;
    for (i, w) in want.iter().enumerate() {
        let e = loop {
            match tokio::time::timeout(patience, rx.recv()).await {
                Err(_) => timeouts += 1,
                Ok(Ok(Some(e))) => break e,
                Ok(other) => panic!("envelope {i}: wanted it, got {other:?}"),
            }
        };
        assert!(
            same(&e, w),
            "envelope {i} is wrong after {timeouts} timeouts: got {} payload bytes, wanted {}",
            e.payload.len(),
            w.payload.len()
        );
    }
    timeouts
}

async fn read_all(rx: &mut Box<dyn EnvelopeRx>, want: &[Envelope]) {
    for (i, w) in want.iter().enumerate() {
        match rx.recv().await {
            Ok(Some(e)) => assert!(
                same(&e, w),
                "envelope {i} is wrong: got {} payload bytes, wanted {}",
                e.payload.len(),
                w.payload.len()
            ),
            other => panic!("envelope {i}: wanted it, got {other:?}"),
        }
    }
}

/// Sends `envs` in order and stops at the first error, which must be
/// coded. Returns how many sends succeeded.
async fn send_until_error(tx: &mut Box<dyn EnvelopeTx>, envs: &[Envelope]) -> usize {
    for (i, e) in envs.iter().enumerate() {
        if let Err(err) = tx.send(e.clone()).await {
            coded(&err);
            return i;
        }
    }
    envs.len()
}

async fn send_all(tx: &mut Box<dyn EnvelopeTx>, envs: &[Envelope]) {
    for (i, e) in envs.iter().enumerate() {
        if let Err(err) = tx.send(e.clone()).await {
            panic!("send {i} failed: {err:?}");
        }
    }
}

// --------------------------------------------------------------- transports

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Via {
    #[cfg(unix)]
    Pipe,
    Ws,
}

/// Which way the faulted bytes flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dir {
    /// Dialer to acceptor.
    Up,
    /// Acceptor to dialer.
    Down,
}

fn is_pipe(via: Via) -> bool {
    #[cfg(unix)]
    {
        via == Via::Pipe
    }
    #[cfg(not(unix))]
    {
        let _ = via;
        false
    }
}

/// Bytes on the wire for one envelope sent `dir` over `via`.
fn wire_len(via: Via, dir: Dir, env: &Envelope) -> usize {
    let n = codec::encode(env).len();
    match via {
        #[cfg(unix)]
        Via::Pipe => prost::encoding::encoded_len_varint(n as u64) + n,
        Via::Ws => {
            let ext = if n < 126 {
                0
            } else if n <= 0xFFFF {
                2
            } else {
                8
            };
            // Clients mask every frame (4 key bytes); servers never do.
            let mask = if dir == Dir::Up { 4 } else { 0 };
            2 + ext + mask + n
        }
    }
}

/// Where each frame of `envs` ends on the wire (cumulative byte counts).
fn frame_ends(via: Via, dir: Dir, envs: &[Envelope]) -> Vec<usize> {
    let mut at = 0;
    envs.iter()
        .map(|e| {
            at += wire_len(via, dir, e);
            at
        })
        .collect()
}

// -------------------------------------------------------------------- proxy

/// What the proxy does to one direction of one connection. Byte offsets
/// count from the first frame byte (after the HTTP upgrade on ws).
#[derive(Clone, Copy, Debug)]
enum Act {
    Pass,
    /// Forward `at` bytes, then end this direction (the reader sees end of
    /// file). Later bytes are read and dropped; the other direction goes on.
    Eof {
        at: usize,
    },
    /// Forward `at` bytes, then close both sockets of the connection.
    Kill {
        at: usize,
    },
    /// Forward `at` bytes, wait `pause`, then go on.
    Stall {
        at: usize,
        pause: Duration,
    },
    /// Forward every byte as its own write.
    Bytewise,
}

#[derive(Clone, Copy, Debug)]
enum Plan {
    /// Connect to the real listener and forward, applying `up` (dialer to
    /// acceptor) and `down`. With `raw`, ws offsets count from byte 0 (the
    /// HTTP upgrade), so a fault can land inside the upgrade.
    Through { up: Act, down: Act, raw: bool },
    /// Accept, read up to `read` bytes of what the dialer sends, then close,
    /// never reaching the real listener: a listener dying mid-accept.
    DieMidAccept { read: usize },
    /// Accept and never answer (an accept loop that is gone while its
    /// socket stays open).
    Hang,
    /// Connect to the real listener and forward, with `ChaosIo` on the
    /// dialer's socket drawing random byte faults from `seed`.
    Chaos { seed: u64 },
}

const CLEAN: Plan = Plan::Through {
    up: Act::Pass,
    down: Act::Pass,
    raw: false,
};

impl Plan {
    fn reaches_listener(self) -> bool {
        matches!(self, Plan::Through { .. } | Plan::Chaos { .. })
    }
}

type Rd = Box<dyn AsyncRead + Send + Unpin>;
type Wr = Box<dyn AsyncWrite + Send + Unpin>;

fn tcp_halves(s: TcpStream) -> (Rd, Wr) {
    let _ = s.set_nodelay(true);
    let (r, w) = s.into_split();
    (Box::new(r), Box::new(w))
}

#[cfg(unix)]
fn unix_halves(s: tokio::net::UnixStream) -> (Rd, Wr) {
    let (r, w) = s.into_split();
    (Box::new(r), Box::new(w))
}

enum Front {
    Tcp(TcpListener),
    #[cfg(unix)]
    Unix(tokio::net::UnixListener),
}

impl Front {
    async fn accept(&self) -> std::io::Result<(Rd, Wr)> {
        match self {
            Front::Tcp(l) => Ok(tcp_halves(l.accept().await?.0)),
            #[cfg(unix)]
            Front::Unix(l) => Ok(unix_halves(l.accept().await?.0)),
        }
    }
}

#[derive(Clone)]
enum Back {
    Tcp(String),
    #[cfg(unix)]
    Unix(std::path::PathBuf),
}

impl Back {
    async fn connect(&self) -> std::io::Result<(Rd, Wr)> {
        match self {
            Back::Tcp(a) => Ok(tcp_halves(TcpStream::connect(a).await?)),
            #[cfg(unix)]
            Back::Unix(p) => Ok(unix_halves(tokio::net::UnixStream::connect(p).await?)),
        }
    }
}

/// A byte proxy in front of a real listener. Each accepted connection
/// takes the next queued `Plan` (or passes bytes through untouched).
struct Proxy {
    plans: Arc<Mutex<VecDeque<Plan>>>,
    /// The controller of the latest `Plan::Chaos` connection (its event log).
    chaos: CtlSlot,
    task: tokio::task::JoinHandle<()>,
}

type CtlSlot = Arc<Mutex<Option<ChaosCtl>>>;

impl Drop for Proxy {
    fn drop(&mut self) {
        // Aborting the accept loop drops its JoinSet, which aborts every
        // connection it still forwards.
        self.task.abort();
    }
}

impl Proxy {
    fn start(front: Front, back: Back, http: bool) -> Proxy {
        let plans = Arc::new(Mutex::new(VecDeque::new()));
        let chaos = CtlSlot::default();
        let task = tokio::spawn(serve(front, back, http, plans.clone(), chaos.clone()));
        Proxy { plans, chaos, task }
    }

    fn last_chaos(&self) -> Option<ChaosCtl> {
        self.chaos
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn next(&self, plan: Plan) {
        self.plans
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(plan);
    }
}

async fn serve(
    front: Front,
    back: Back,
    http: bool,
    plans: Arc<Mutex<VecDeque<Plan>>>,
    chaos: CtlSlot,
) {
    let mut conns = JoinSet::new();
    loop {
        tokio::select! {
            accepted = front.accept() => {
                let Ok(client) = accepted else { continue };
                let plan = plans
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .pop_front()
                    .unwrap_or(CLEAN);
                conns.spawn(handle(client, plan, back.clone(), http, chaos.clone()));
            }
            Some(_) = conns.join_next(), if !conns.is_empty() => {}
        }
    }
}

async fn handle(client: (Rd, Wr), plan: Plan, back: Back, http: bool, chaos: CtlSlot) {
    let (mut cr, cw) = client;
    match plan {
        Plan::DieMidAccept { read } => {
            let mut buf = vec![0u8; read];
            let _ = tokio::time::timeout(Duration::from_secs(2), cr.read_exact(&mut buf)).await;
            drop((cr, cw));
        }
        Plan::Hang => {
            let _hold = (cr, cw);
            std::future::pending::<()>().await;
        }
        Plan::Through { up, down, raw } => {
            let Ok((sr, sw)) = back.connect().await else {
                return;
            };
            let (kill, _) = watch::channel(false);
            let kill = Arc::new(kill);
            let skip = http && !raw;
            tokio::join!(
                pump(cr, sw, up, skip, kill.clone()),
                pump(sr, cw, down, skip, kill),
            );
        }
        Plan::Chaos { seed } => {
            let Ok((sr, sw)) = back.connect().await else {
                return;
            };
            let ctl = ChaosCtl::new(seed);
            *chaos.lock().unwrap_or_else(PoisonError::into_inner) = Some(ctl.clone());
            let chaos = ChaosIo::new(tokio::io::join(cr, cw), byte_faults(), Rng::new(seed), &ctl);
            let (cr, cw) = tokio::io::split(chaos);
            let (kill, _) = watch::channel(false);
            let kill = Arc::new(kill);
            tokio::join!(
                pump(Box::new(cr), sw, Act::Pass, false, kill.clone()),
                pump(sr, Box::new(cw), Act::Pass, false, kill),
            );
        }
    }
}

/// Rates for `Plan::Chaos`: most connections see splits and stalls, about
/// one in three is cut or killed somewhere.
fn byte_faults() -> IoFaults {
    IoFaults {
        split: 0.5,
        stall: 0.1,
        max_stall: Duration::from_millis(30),
        truncate: 0.01,
        kill: 0.005,
    }
}

/// One direction; it stops when the connection is killed (either way).
async fn pump(r: Rd, w: Wr, act: Act, skip_http: bool, kill: Arc<watch::Sender<bool>>) {
    let mut killed = kill.subscribe();
    tokio::select! {
        () = forward(r, w, act, skip_http, &kill) => {}
        _ = killed.wait_for(|k| *k) => {}
    }
}

/// Where an HTTP head (ending `\r\n\r\n`) ends inside `data`, given the
/// last bytes of the head seen so far in `tail`.
fn head_end(tail: &mut Vec<u8>, data: &[u8]) -> Option<usize> {
    let keep = tail.len();
    let mut joined = std::mem::take(tail);
    joined.extend_from_slice(data);
    match joined.windows(4).position(|w| w == b"\r\n\r\n") {
        Some(p) => Some(p + 4 - keep),
        None => {
            let from = joined.len().saturating_sub(3);
            *tail = joined[from..].to_vec();
            None
        }
    }
}

async fn forward(mut r: Rd, mut w: Wr, act: Act, mut skip_http: bool, kill: &watch::Sender<bool>) {
    let mut buf = vec![0u8; 64 * 1024];
    let mut tail = Vec::new();
    let mut counted = 0usize;
    let mut fired = false;
    loop {
        let n = match r.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let mut data = &buf[..n];
        if skip_http {
            match head_end(&mut tail, data) {
                None => {
                    if w.write_all(data).await.is_err() {
                        return;
                    }
                    continue;
                }
                Some(end) => {
                    if w.write_all(&data[..end]).await.is_err() {
                        return;
                    }
                    skip_http = false;
                    data = &data[end..];
                }
            }
        }
        if !apply(&mut w, data, act, &mut counted, &mut fired, kill).await {
            return;
        }
    }
    let _ = w.shutdown().await;
}

/// Forwards `data` under `act`; false when this direction must stop.
async fn apply(
    w: &mut Wr,
    data: &[u8],
    act: Act,
    counted: &mut usize,
    fired: &mut bool,
    kill: &watch::Sender<bool>,
) -> bool {
    let at = match act {
        Act::Pass => return w.write_all(data).await.is_ok(),
        Act::Bytewise => {
            for b in data {
                if w.write_all(std::slice::from_ref(b)).await.is_err() || w.flush().await.is_err() {
                    return false;
                }
            }
            return true;
        }
        Act::Eof { at } | Act::Kill { at } | Act::Stall { at, .. } => at,
    };
    if *fired {
        // After an Eof, the rest is dropped; after a stall, it flows.
        return matches!(act, Act::Eof { .. }) || w.write_all(data).await.is_ok();
    }
    let room = at.saturating_sub(*counted);
    if data.len() < room {
        *counted += data.len();
        return w.write_all(data).await.is_ok();
    }
    let (now, rest) = data.split_at(room);
    if w.write_all(now).await.is_err() || w.flush().await.is_err() {
        return false;
    }
    *counted += room;
    *fired = true;
    match act {
        Act::Eof { .. } => {
            let _ = w.shutdown().await;
            true
        }
        Act::Kill { .. } => {
            kill.send_replace(true);
            false
        }
        Act::Stall { pause, .. } => {
            tokio::time::sleep(pause).await;
            w.write_all(rest).await.is_ok()
        }
        Act::Pass | Act::Bytewise => true,
    }
}

// ---------------------------------------------------------------------- rig

/// A real transport and listener with a proxy in front; dials go through
/// the proxy.
struct Rig {
    via: Via,
    transport: Box<dyn Transport>,
    listener: Option<Box<dyn Listener>>,
    /// The real listener's address (no scheme).
    real: String,
    /// The proxy's address (no scheme), where dials go.
    front: String,
    proxy: Proxy,
    _tmp: Option<tempfile::TempDir>,
}

impl Rig {
    async fn new(via: Via) -> Rig {
        match via {
            Via::Ws => {
                let transport: Box<dyn Transport> = Box::new(WsTransport::new(MAX_FRAME));
                let listener = transport.listen("127.0.0.1:0").await.unwrap();
                let real = split_endpoint(&listener.local_endpoint())
                    .unwrap()
                    .1
                    .to_owned();
                let front = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let front_addr = front.local_addr().unwrap().to_string();
                let proxy = Proxy::start(Front::Tcp(front), Back::Tcp(real.clone()), true);
                Rig {
                    via,
                    transport,
                    listener: Some(listener),
                    real,
                    front: front_addr,
                    proxy,
                    _tmp: None,
                }
            }
            #[cfg(unix)]
            Via::Pipe => {
                use h7_wire::transport::pipe::PipeTransport;
                let tmp = tempfile::tempdir().unwrap();
                // `listen` creates the missing directory with mode 0700.
                let run = tmp.path().join("run");
                let real_path = run.join("real.sock");
                let real = real_path.to_string_lossy().into_owned();
                let transport: Box<dyn Transport> = Box::new(PipeTransport::new(MAX_FRAME));
                let listener = transport.listen(&real).await.unwrap();
                let front_path = run.join("front.sock");
                let front = tokio::net::UnixListener::bind(&front_path).unwrap();
                let proxy = Proxy::start(Front::Unix(front), Back::Unix(real_path), false);
                Rig {
                    via,
                    transport,
                    listener: Some(listener),
                    real,
                    front: front_path.to_string_lossy().into_owned(),
                    proxy,
                    _tmp: Some(tmp),
                }
            }
        }
    }

    /// Dials through the proxy with `plan` for this connection. The accept
    /// side runs only when the plan reaches the real listener.
    async fn open(
        &mut self,
        plan: Plan,
    ) -> (Result<Conn, WireError>, Option<Result<Conn, WireError>>) {
        self.proxy.next(plan);
        if plan.reaches_listener() {
            let listener = self.listener.as_mut().expect("the rig has a listener");
            let (d, a) = tokio::join!(self.transport.dial(&self.front), listener.accept());
            (d, Some(a))
        } else {
            (self.transport.dial(&self.front).await, None)
        }
    }

    /// A clean connection, both ends up.
    async fn pair(&mut self, plan: Plan) -> (Conn, Conn) {
        let (d, a) = self.open(plan).await;
        let d = d.unwrap_or_else(|e| panic!("dial failed: {e:?}"));
        let a = a
            .expect("the plan reaches the listener")
            .unwrap_or_else(|e| panic!("accept failed: {e:?}"));
        (d, a)
    }

    /// After a fault: a new dial on the same transport moves `n` envelopes
    /// each way, in order, and a close reads as the end.
    async fn clean_exchange(&mut self, n: usize) {
        let (mut d, mut a) = self.pair(CLEAN).await;
        let sizes: Vec<usize> = (0..n).map(|i| 8 + (i * 37) % 700).collect();
        let up = batch(&sizes);
        let down = batch(&sizes);
        tokio::join!(
            send_all(&mut d.tx, &up),
            read_all(&mut a.rx, &up),
            send_all(&mut a.tx, &down),
            read_all(&mut d.rx, &down),
        );
        d.tx.close().await.unwrap();
        assert_eq!(read_to_end(&mut a.rx, &[]).await, (0, End::Clean));
    }
}

/// Splits a pair into (sender, reader) for `dir`.
fn sender_reader(dir: Dir, d: Conn, a: Conn) -> (Conn, Conn) {
    match dir {
        Dir::Up => (d, a),
        Dir::Down => (a, d),
    }
}

fn through(dir: Dir, act: Act) -> Plan {
    match dir {
        Dir::Up => Plan::Through {
            up: act,
            down: Act::Pass,
            raw: false,
        },
        Dir::Down => Plan::Through {
            up: Act::Pass,
            down: act,
            raw: false,
        },
    }
}

/// What the reader of a faulted connection must see.
#[derive(Clone, Copy, Debug)]
enum Want {
    /// Exactly the first `n` envelopes, then the end (`Ok(None)` or coded).
    Exactly(usize),
    /// Exactly the first `n`, then `Ok(None)`.
    ExactlyThenClean(usize),
    /// A prefix of at most `n`, then the end.
    AtMost(usize),
}

/// Sends `sizes` one way through `act`, checks the reader against `want`,
/// and returns the (sender, reader) connections, still open.
async fn cut(rig: &mut Rig, dir: Dir, sizes: &[usize], act: Act, want: Want) -> (Conn, Conn) {
    let (d, a) = rig.pair(through(dir, act)).await;
    let (mut s, mut r) = sender_reader(dir, d, a);
    let envs = batch(sizes);
    let (_sent, (got, end)) = tokio::join!(
        send_until_error(&mut s.tx, &envs),
        read_to_end(&mut r.rx, &envs)
    );
    match want {
        Want::Exactly(n) => assert_eq!(got, n, "ended with {end:?}"),
        Want::ExactlyThenClean(n) => assert_eq!((got, end), (n, End::Clean)),
        Want::AtMost(n) => assert!(got <= n, "{got} arrived, at most {n} were whole"),
    }
    (s, r)
}

/// Sends `sizes` one way, stalled by `pause` at byte `at`, read with a
/// `patience` timeout per recv: all must arrive, whole and in order.
async fn stall(
    rig: &mut Rig,
    dir: Dir,
    sizes: &[usize],
    at: usize,
    pause: Duration,
    patience: Duration,
) -> usize {
    let (d, a) = rig.pair(through(dir, Act::Stall { at, pause })).await;
    let (mut s, mut r) = sender_reader(dir, d, a);
    let envs = batch(sizes);
    let ((), timeouts) = tokio::join!(
        send_all(&mut s.tx, &envs),
        read_all_patiently(&mut r.rx, &envs, patience)
    );
    timeouts
}

/// Sends `sizes` one way, one byte per write: all arrive whole.
async fn bytewise(rig: &mut Rig, dir: Dir, sizes: &[usize]) {
    let (d, a) = rig.pair(through(dir, Act::Bytewise)).await;
    let (mut s, mut r) = sender_reader(dir, d, a);
    let envs = batch(sizes);
    tokio::join!(send_all(&mut s.tx, &envs), read_all(&mut r.rx, &envs));
}

/// A dial whose listener dies mid-accept fails with a coded error, or (pipe:
/// the connect itself has no handshake) gives a connection that reads as
/// ended and whose sends are coded failures at worst.
async fn dial_dies(rig: &mut Rig, plan: Plan) {
    let (d, a) = rig.open(plan).await;
    if let Some(Err(e)) = &a {
        coded(e);
    }
    match d {
        Err(e) => {
            coded(&e);
        }
        Ok(mut c) => {
            assert!(
                is_pipe(rig.via),
                "a ws dial must not survive a dead upgrade"
            );
            let _ = send_until_error(&mut c.tx, &batch(&[16])).await;
            let (got, _end) = read_to_end(&mut c.rx, &[]).await;
            assert_eq!(got, 0);
        }
    }
}

/// Reads until the end like `read_to_end`, counting into `got` as it goes.
async fn read_counting(rx: &mut Box<dyn EnvelopeRx>, want: &[Envelope], got: &AtomicUsize) -> End {
    loop {
        let i = got.load(Ordering::Relaxed);
        match rx.recv().await {
            Ok(Some(e)) => {
                assert!(
                    i < want.len(),
                    "an extra envelope arrived after all {}",
                    want.len()
                );
                assert!(same(&e, &want[i]), "envelope {i} is wrong");
                got.store(i + 1, Ordering::Relaxed);
            }
            Ok(None) => return End::Clean,
            Err(e) => return End::Failed(coded(&e)),
        }
    }
}

/// Sends like `send_until_error`, counting into `sent`, then closes.
async fn send_counting(tx: &mut Box<dyn EnvelopeTx>, envs: &[Envelope], sent: &AtomicUsize) {
    for e in envs {
        if let Err(err) = tx.send(e.clone()).await {
            coded(&err);
            break;
        }
        sent.fetch_add(1, Ordering::Relaxed);
    }
    sent.fetch_add(1000, Ordering::Relaxed);
    if let Err(e) = tx.close().await {
        coded(&e);
    }
    sent.fetch_add(1000, Ordering::Relaxed);
}

/// `ChaosIo` on the dialer's socket: both ways, every envelope that
/// arrives is the next one sent, whole; then the stream ends cleanly or
/// with a coded error.
async fn byte_chaos(rig: &mut Rig, seed: u64, sizes: &[usize]) {
    let opened = tokio::time::timeout(WATCHDOG, rig.open(Plan::Chaos { seed })).await;
    let Ok((d, a)) = opened else {
        let report = rig.proxy.last_chaos().map(|c| c.report("open stuck"));
        panic!("byte chaos: dial and accept still running after {WATCHDOG:?}\n{report:?}");
    };
    let (d, a) = match (d, a) {
        (Ok(d), Some(Ok(a))) => (d, a),
        (d, a) => {
            if let Err(e) = &d {
                coded(e);
            }
            if let Some(Err(e)) = &a {
                coded(e);
            }
            return;
        }
    };
    let up = batch(sizes);
    let down = batch(sizes);
    // Async blocks capture whole variables: take the halves apart first.
    let Conn {
        tx: mut d_tx,
        rx: mut d_rx,
        guard: _d_guard,
        ..
    } = d;
    let Conn {
        tx: mut a_tx,
        rx: mut a_rx,
        guard: _a_guard,
        ..
    } = a;
    // Progress, for the report when something hangs: sent counts gain
    // 1000 when sending stopped and 1000 more when the close returned.
    let counts: [AtomicUsize; 4] = Default::default();
    let [up_sent, up_got, down_sent, down_got] = &counts;
    let work = async {
        tokio::join!(
            send_counting(&mut d_tx, &up, up_sent),
            read_counting(&mut a_rx, &up, up_got),
            send_counting(&mut a_tx, &down, down_sent),
            read_counting(&mut d_rx, &down, down_got),
        )
    };
    if tokio::time::timeout(WATCHDOG, work).await.is_err() {
        let report = rig.proxy.last_chaos().map(|c| c.report("exchange stuck"));
        panic!(
            "byte chaos stuck: up sent {} got {}, down sent {} got {} (of {})\n{}",
            up_sent.load(Ordering::Relaxed),
            up_got.load(Ordering::Relaxed),
            down_sent.load(Ordering::Relaxed),
            down_got.load(Ordering::Relaxed),
            sizes.len(),
            report.unwrap_or_default()
        );
    }
}

/// The real listener goes away while a dial waits in its backlog (never
/// accepted); a new listener on the same endpoint then serves new dials.
async fn listener_dies_with_a_dial_queued(rig: &mut Rig) {
    let listener = rig.listener.take().expect("the rig has a listener");
    let (dialed, ()) = tokio::join!(rig.transport.dial(&rig.real), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(listener);
    });
    match dialed {
        Err(e) => {
            coded(&e);
        }
        Ok(mut c) => {
            let (got, _end) = read_to_end(&mut c.rx, &[]).await;
            assert_eq!(got, 0);
        }
    }
    rig.listener = Some(rig.transport.listen(&rig.real).await.unwrap());
}

/// Offsets inside the last frame of `ends`: (its first byte, its end).
fn last_frame(ends: &[usize]) -> (usize, usize) {
    let end = *ends.last().unwrap();
    let start = if ends.len() > 1 {
        ends[ends.len() - 2]
    } else {
        0
    };
    (start, end)
}

// -------------------------------------------------------------- fixed cases

fn vias() -> Vec<Via> {
    vec![
        #[cfg(unix)]
        Via::Pipe,
        Via::Ws,
    ]
}

/// Runs `case` on every transport in both directions, each under the
/// watchdog and followed by a clean 1000-envelope exchange on a new dial.
async fn every_way<F>(name: &str, case: F)
where
    F: for<'a> Fn(&'a mut Rig, Dir) -> std::pin::Pin<Box<dyn Future<Output = ()> + 'a>>,
{
    for via in vias() {
        for dir in [Dir::Up, Dir::Down] {
            let what = format!("{name} via {via:?} {dir:?}");
            let mut rig = Rig::new(via).await;
            watchdog(&what, case(&mut rig, dir)).await;
            watchdog(&format!("{what}: clean exchange"), rig.clean_exchange(1000)).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn truncated_inside_the_length_prefix_then_eof() {
    every_way("truncated prefix", |rig, dir| {
        Box::pin(async move {
            // 300 and 20000 byte bodies have 2 and 3 byte varint prefixes
            // (ws: 2 + 2 byte headers); cut one byte into the prefix.
            for big in [300, 20_000] {
                let sizes = [40, 1000, big];
                let ends = frame_ends(rig.via, dir, &batch(&sizes));
                let (start, _) = last_frame(&ends);
                for at in [start + 1, start + 2] {
                    cut(rig, dir, &sizes, Act::Eof { at }, Want::Exactly(2)).await;
                }
            }
            // Before the very first byte of a frame: a clean end.
            cut(
                rig,
                dir,
                &[40],
                Act::Eof { at: 0 },
                Want::ExactlyThenClean(0),
            )
            .await;
        })
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn truncated_inside_a_body_then_eof() {
    every_way("truncated body", |rig, dir| {
        Box::pin(async move {
            let sizes = [40, 70_000, 5000];
            let ends = frame_ends(rig.via, dir, &batch(&sizes));
            let (start, end) = last_frame(&ends);
            for at in [start + 8, (start + end) / 2, end - 1] {
                cut(rig, dir, &sizes, Act::Eof { at }, Want::Exactly(2)).await;
            }
            // Inside the middle frame: only the first arrives.
            cut(
                rig,
                dir,
                &sizes,
                Act::Eof {
                    at: ends[0] + 35_000,
                },
                Want::Exactly(1),
            )
            .await;
        })
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_half_close_at_a_frame_boundary_reads_as_the_end_and_the_other_way_lives() {
    every_way("half-close", |rig, dir| {
        Box::pin(async move {
            let sizes = [40, 3000, 100];
            let ends = frame_ends(rig.via, dir, &batch(&sizes));
            let (mut s, mut r) = cut(
                rig,
                dir,
                &sizes,
                Act::Eof { at: ends[1] },
                Want::ExactlyThenClean(2),
            )
            .await;
            // The reverse direction is untouched. A Unix socket half-closes,
            // so the reader can still talk. WebSocket has no half-close: an
            // end of stream without a Close frame ends the whole socket for
            // tungstenite, so the reader's sends fail with a code; once it
            // drops the connection, the far end reads the end.
            let back = batch(&[10, 2000, 30]);
            let sent = send_until_error(&mut r.tx, &back).await;
            if is_pipe(rig.via) {
                assert_eq!(sent, back.len(), "a pipe half-close broke the other way");
                read_all(&mut s.rx, &back).await;
            } else {
                drop(r);
                let (got, _end) = read_to_end(&mut s.rx, &back).await;
                assert_eq!(got, sent, "sent {sent} back, {got} arrived");
            }
        })
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_killed_during_an_8_mib_frame() {
    every_way("kill in 8 MiB", |rig, dir| {
        Box::pin(async move {
            let sizes = [1000, BIG, 50];
            let ends = frame_ends(rig.via, dir, &batch(&sizes));
            for at in [ends[0] + 3, ends[0] + BIG / 2, ends[1] - 1] {
                cut(rig, dir, &sizes, Act::Kill { at }, Want::AtMost(1)).await;
            }
        })
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_stall_longer_than_the_reader_waits_loses_nothing() {
    every_way("stall", |rig, dir| {
        Box::pin(async move {
            let sizes = [40, 300, 200_000, 10];
            let ends = frame_ends(rig.via, dir, &batch(&sizes));
            let patience = Duration::from_millis(100);
            let pause = Duration::from_millis(700);
            // Inside a prefix, inside a large body, at a boundary.
            for at in [ends[0] + 1, ends[1] + 100_000, ends[1]] {
                let timeouts = stall(rig, dir, &sizes, at, pause, patience).await;
                assert!(timeouts >= 1, "the reader never waited (stall at {at})");
            }
        })
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_frame_split_into_one_byte_writes_arrives_whole() {
    every_way("bytewise", |rig, dir| {
        Box::pin(async move {
            bytewise(rig, dir, &[8, 127, 128, 300, 16_383, 16_384, 20_000, 9]).await;
        })
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dial_to_a_listener_that_dies_mid_accept() {
    every_way("dies mid-accept", |rig, _dir| {
        Box::pin(async move {
            for read in [0, 1, 40] {
                dial_dies(rig, Plan::DieMidAccept { read }).await;
                rig.clean_exchange(10).await;
            }
            if rig.via == Via::Ws {
                // Killed inside the upgrade: in the request, in the response.
                for (up, down) in [
                    (Act::Kill { at: 30 }, Act::Pass),
                    (Act::Pass, Act::Kill { at: 1 }),
                    (Act::Pass, Act::Kill { at: 60 }),
                    (Act::Eof { at: 30 }, Act::Pass),
                ] {
                    dial_dies(
                        rig,
                        Plan::Through {
                            up,
                            down,
                            raw: true,
                        },
                    )
                    .await;
                    rig.clean_exchange(10).await;
                }
            }
            listener_dies_with_a_dial_queued(rig).await;
        })
    })
    .await;
}

/// ws: a close from either end, or from both at once, reads as the end at
/// both ends while both still hold their `Conn`, and a send from the end
/// that did not close gives `h7/wire_closed`. (The dialer used to wait for
/// the acceptor to drop the TCP connection: RFC 6455 has the server close
/// TCP first, and tungstenite's client reads until it does.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ws_a_close_from_either_end_reads_as_the_end_at_both() {
    let mut rig = Rig::new(Via::Ws).await;
    for (close_d, close_a) in [(true, false), (false, true), (true, true)] {
        let what = format!("ws close: dialer {close_d}, acceptor {close_a}");
        watchdog(&what, async {
            let (d, a) = rig.pair(CLEAN).await;
            let Conn {
                tx: mut d_tx,
                rx: mut d_rx,
                guard: _d_guard,
                ..
            } = d;
            let Conn {
                tx: mut a_tx,
                rx: mut a_rx,
                guard: _a_guard,
                ..
            } = a;
            let (d_closed, a_closed, d_end, a_end) = tokio::join!(
                async { if close_d { d_tx.close().await } else { Ok(()) } },
                async { if close_a { a_tx.close().await } else { Ok(()) } },
                read_to_end(&mut d_rx, &[]),
                read_to_end(&mut a_rx, &[]),
            );
            d_closed.unwrap();
            a_closed.unwrap();
            assert_eq!((d_end, a_end), ((0, End::Clean), (0, End::Clean)));
            for (closed, tx) in [(close_d, &mut d_tx), (close_a, &mut a_tx)] {
                if !closed {
                    let err = tx.send(numbered(0, 8)).await.unwrap_err();
                    assert_eq!(coded(&err), "h7/wire_closed");
                }
            }
        })
        .await;
        watchdog(&format!("{what}: clean exchange"), rig.clean_exchange(100)).await;
    }
}

/// The accept loop is gone but its socket stays open: the TCP connect
/// succeeds and nobody ever answers the upgrade. The dial must give up with
/// `h7/wire_timeout`, as `accept` does for a silent client, not hang (the
/// node's redial loop awaits it).
#[tokio::test(start_paused = true)]
async fn a_ws_dial_to_a_listener_that_never_upgrades_times_out() {
    let mut rig = Rig::new(Via::Ws).await;
    // Paused time: this long guard costs nothing, and stays clear of the
    // 10 s upgrade timeout.
    let (d, a) = tokio::time::timeout(Duration::from_secs(600), rig.open(Plan::Hang))
        .await
        .expect("the dial hangs");
    assert!(a.is_none());
    let err = d.err().expect("a dial nobody answers fails");
    assert_eq!(coded(&err), "h7/wire_timeout");
}

/// Seeded `ChaosIo` faults between a real dialer and a real listener,
/// 40 connections per transport, each followed by a clean exchange.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn seeded_byte_chaos_between_real_transports() {
    let seed = seed_from_env();
    let mut rng = Rng::new(seed);
    for via in vias() {
        let mut rig = Rig::new(via).await;
        for i in 0..40usize {
            let conn_seed = rng.next_u64();
            let sizes: Vec<usize> = (0..between(&mut rng, 1, 30))
                .map(|_| random_size(&mut rng).min(300 << 10))
                .collect();
            let what = format!("seed {seed} {via:?} connection {i} (seed {conn_seed}) {sizes:?}");
            let _trail = Trail(what.clone());
            byte_chaos(&mut rig, conn_seed, &sizes).await;
            let n = if i.is_multiple_of(10) { 1000 } else { 50 };
            watchdog(&format!("{what}: clean exchange"), rig.clean_exchange(n)).await;
        }
    }
}

// --------------------------------------------------------------------- quic

/// Two QUIC transports (own node keys) and a listener on 127.0.0.1:0.
struct Quic {
    dialer: h7_wire::transport::quic::QuicTransport,
    server: h7_wire::transport::quic::QuicTransport,
    listener: Option<Box<dyn Listener>>,
    /// The listener's `ip:port`.
    target: String,
}

fn quic_transport() -> h7_wire::transport::quic::QuicTransport {
    let key = h7_identity::Keypair::generate(h7_identity::KeyKind::Node).unwrap();
    h7_wire::transport::quic::QuicTransport::new(&key, MAX_FRAME).unwrap()
}

/// Listens on `target` again, retrying while the old endpoint's socket is
/// still being released (a closing connection keeps it a little while).
async fn listen_again(
    server: &h7_wire::transport::quic::QuicTransport,
    target: &str,
) -> Box<dyn Listener> {
    for _ in 0..250 {
        match server.listen(target).await {
            Ok(l) => return l,
            Err(e) => {
                coded(&e);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }
    panic!("could not listen on {target} again");
}

impl Quic {
    async fn new() -> Quic {
        let server = quic_transport();
        let listener = server.listen("127.0.0.1:0").await.unwrap();
        let target = split_endpoint(&listener.local_endpoint())
            .unwrap()
            .1
            .to_owned();
        Quic {
            dialer: quic_transport(),
            server,
            listener: Some(listener),
            target,
        }
    }

    async fn relisten(&mut self) {
        self.listener = Some(listen_again(&self.server, &self.target).await);
    }

    /// The acceptor sees a QUIC connection once the dialer writes, so the
    /// dialer writes a hello first, which the acceptor reads.
    async fn pair(&mut self) -> (Conn, Conn) {
        let (dialer, target) = (&self.dialer, &self.target);
        let listener = self.listener.as_mut().expect("listening");
        let hello = numbered(u64::MAX, 8);
        let dial = async {
            let mut d = dialer.dial(target).await.unwrap();
            d.tx.send(hello.clone()).await.unwrap();
            d
        };
        let (d, a) = tokio::join!(dial, listener.accept());
        let mut a = a.unwrap();
        read_all(&mut a.rx, std::slice::from_ref(&hello)).await;
        (d, a)
    }

    async fn clean_exchange(&mut self, n: usize) {
        let (mut d, mut a) = self.pair().await;
        let sizes: Vec<usize> = (0..n).map(|i| 8 + (i * 37) % 700).collect();
        let up = batch(&sizes);
        let down = batch(&sizes);
        tokio::join!(
            send_all(&mut d.tx, &up),
            read_all(&mut a.rx, &up),
            send_all(&mut a.tx, &down),
            read_all(&mut d.rx, &down),
        );
        // `close` lingers until the peer closes too: run both.
        let (closed, end) = tokio::join!(d.tx.close(), async {
            let end = read_to_end(&mut a.rx, &[]).await;
            drop(a);
            end
        });
        closed.unwrap();
        assert_eq!(end, (0, End::Clean));
    }
}

/// How long a QUIC end may take to notice that its peer died. A dying
/// end sends one CONNECTION_CLOSE, which can be lost (behind an 8 MiB
/// burst on loopback); then only the 30 s idle timeout (`tls::transport`)
/// ends the connection, as for a peer whose process was killed.
const QUIC_DEAD_PEER: Duration = Duration::from_secs(40);

/// One end dies (every handle dropped) right after the first envelope,
/// while an 8 MiB frame is on its way: the reader gets a whole prefix and
/// then the end; the sender stops with a code at worst. Returns how long
/// the surviving end took to finish.
async fn quic_kill(q: &mut Quic, dir: Dir, kill_sender: bool) -> Duration {
    let (d, a) = watchdog("quic pair", q.pair()).await;
    let (mut s, mut r) = sender_reader(dir, d, a);
    let envs = batch(&[1000, BIG, 50]);
    let what = format!("quic kill {dir:?} sender={kill_sender}");
    let started;
    if kill_sender {
        let to_send = envs.clone();
        let sender = tokio::spawn(async move {
            // Own all of `s`: naming only `s.tx` would move just that field
            // in, and the rest of the Conn (its stream and connection) would
            // outlive the abort.
            let mut s = s;
            let sent = send_until_error(&mut s.tx, &to_send).await;
            std::future::pending::<()>().await;
            sent
        });
        watchdog(&what, read_all(&mut r.rx, &envs[..1])).await;
        sender.abort();
        let aborted = watchdog(&what, sender).await;
        assert!(
            aborted.is_err_and(|e| e.is_cancelled()),
            "{what}: the sender was not dropped"
        );
        started = Instant::now();
        // What the reader sees after the kill, for the report.
        let mut seen = Vec::new();
        let ended = tokio::time::timeout(QUIC_DEAD_PEER, async {
            loop {
                let next = r.rx.recv().await;
                let at = started.elapsed();
                match next {
                    Ok(Some(e)) => {
                        let i = seen.len();
                        assert!(
                            i < 2 && same(&e, &envs[i + 1]),
                            "{what}: envelope {i} is wrong"
                        );
                        seen.push(format!("envelope {} at {at:?}", i + 1));
                    }
                    Ok(None) => return seen.push(format!("end at {at:?}")),
                    Err(e) => return seen.push(format!("{} at {at:?}", coded(&e))),
                }
            }
        })
        .await;
        assert!(
            ended.is_ok(),
            "{what}: the reader never saw the end; it saw {seen:?}"
        );
    } else {
        let more = batch(&[1000, BIG, 50, BIG, 50, BIG]);
        let first = more[..1].to_vec();
        let (died_tx, died) = tokio::sync::oneshot::channel();
        let reader = tokio::spawn(async move {
            let mut r = r;
            read_all(&mut r.rx, &first).await;
            drop(r);
            let _ = died_tx.send(Instant::now());
        });
        let sent = tokio::time::timeout(QUIC_DEAD_PEER, send_until_error(&mut s.tx, &more)).await;
        let sent = sent.unwrap_or_else(|_| panic!("{what}: the sender never stopped"));
        watchdog(&what, reader).await.unwrap();
        started = died.await.unwrap();
        eprintln!("{what}: {sent} of {} sends went through", more.len());
    }
    started.elapsed()
}

async fn quic_kill_case(dir: Dir, kill_sender: bool) {
    let mut q = Quic::new().await;
    let what = format!("quic kill {dir:?} sender={kill_sender}");
    let took = quic_kill(&mut q, dir, kill_sender).await;
    eprintln!("{what}: the other end finished {took:?} after the kill");
    watchdog(&format!("{what}: clean exchange"), q.clean_exchange(1000)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quic_the_dialer_killed_while_sending_an_8_mib_frame() {
    quic_kill_case(Dir::Up, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quic_the_acceptor_killed_while_sending_an_8_mib_frame() {
    quic_kill_case(Dir::Down, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quic_the_acceptor_killed_while_reading_an_8_mib_frame() {
    quic_kill_case(Dir::Up, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quic_the_dialer_killed_while_reading_an_8_mib_frame() {
    quic_kill_case(Dir::Down, false).await;
}

/// A dialer that sent an 8 MiB frame and then dropped every handle (no
/// close): the reader gets the whole frame or the end, never a hang.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quic_a_dialer_dropped_after_an_8_mib_frame_ends_the_reader() {
    let mut q = Quic::new().await;
    let (mut d, mut a) = watchdog("quic pair", q.pair()).await;
    let envs = batch(&[BIG]);
    watchdog("send", send_all(&mut d.tx, &envs)).await;
    drop(d);
    let started = Instant::now();
    let (got, end) = tokio::time::timeout(QUIC_DEAD_PEER, read_to_end(&mut a.rx, &envs))
        .await
        .expect("the reader sees the end");
    eprintln!(
        "dropped after 8 MiB: {got} arrived, {end:?} after {:?}",
        started.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quic_a_half_close_reads_as_the_end_and_the_other_way_lives() {
    let mut q = Quic::new().await;
    for dir in [Dir::Up, Dir::Down] {
        let what = format!("quic half-close {dir:?}");
        watchdog(&what, async {
            let (d, a) = q.pair().await;
            let (s, mut r) = sender_reader(dir, d, a);
            // Async blocks capture whole variables: take the halves apart.
            let Conn {
                tx: mut s_tx,
                rx: mut s_rx,
                guard: _s_guard,
                ..
            } = s;
            let envs = batch(&[40, 3000]);
            let back = batch(&[10, 2000, 30]);
            let (closed, (), ()) = tokio::join!(
                async {
                    send_all(&mut s_tx, &envs).await;
                    s_tx.close().await
                },
                async {
                    assert_eq!(read_to_end(&mut r.rx, &envs).await, (2, End::Clean));
                    // The finished direction does not stop the other one.
                    send_all(&mut r.tx, &back).await;
                },
                async {
                    read_all(&mut s_rx, &back).await;
                },
            );
            closed.unwrap();
        })
        .await;
        watchdog(&what, q.clean_exchange(1000)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quic_a_sender_stall_longer_than_the_reader_waits_loses_nothing() {
    let mut q = Quic::new().await;
    for dir in [Dir::Up, Dir::Down] {
        let what = format!("quic stall {dir:?}");
        watchdog(&what, async {
            let (d, a) = q.pair().await;
            let (mut s, mut r) = sender_reader(dir, d, a);
            let envs = batch(&[40, 300_000, 10, 5]);
            let ((), timeouts) = tokio::join!(
                async {
                    send_all(&mut s.tx, &envs[..2]).await;
                    tokio::time::sleep(Duration::from_millis(700)).await;
                    send_all(&mut s.tx, &envs[2..]).await;
                },
                read_all_patiently(&mut r.rx, &envs, Duration::from_millis(100)),
            );
            assert!(timeouts >= 1);
        })
        .await;
        watchdog(&what, q.clean_exchange(1000)).await;
    }
}

/// The listener goes away while a dialed connection is still being set up
/// (the acceptor sees it only after the first write); then a listener on
/// the same port serves new dials.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quic_a_dial_to_a_listener_that_dies_mid_accept() {
    let mut q = Quic::new().await;
    for round in 0..3 {
        let what = format!("quic dies mid-accept, round {round}");
        watchdog(&what, async {
            let mut d = q.dialer.dial(&q.target).await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            drop(q.listener.take());
            let _ = send_until_error(&mut d.tx, &batch(&[16])).await;
            let (got, _end) = read_to_end(&mut d.rx, &[]).await;
            assert_eq!(got, 0);
            drop(d);
            q.relisten().await;
        })
        .await;
        watchdog(&what, q.clean_exchange(1000)).await;
    }
}

/// A dial started while the listener is down completes once a listener is
/// back on the same port (QUIC resends its first packets), well inside the
/// idle timeout.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quic_a_dial_waits_for_a_listener_that_comes_back() {
    let mut q = Quic::new().await;
    drop(q.listener.take());
    watchdog("quic listener back", async {
        let dial = q.dialer.dial(&q.target);
        let back = async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            listen_again(&q.server, &q.target).await
        };
        let (d, l) = tokio::join!(dial, back);
        let mut d = d.unwrap();
        q.listener = Some(l);
        let hello = numbered(1, 64);
        d.tx.send(hello.clone()).await.unwrap();
        let mut a = q.listener.as_mut().unwrap().accept().await.unwrap();
        read_all(&mut a.rx, std::slice::from_ref(&hello)).await;
    })
    .await;
    watchdog("quic listener back: clean exchange", q.clean_exchange(1000)).await;
}

/// Nobody ever listens again: the dial fails with a code within the idle
/// timeout (30 s), not later and not never. (Plain UDP gives no refusal.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quic_a_dial_to_a_dead_listener_fails_within_the_idle_timeout() {
    let mut q = Quic::new().await;
    drop(q.listener.take());
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = Instant::now();
    let r = tokio::time::timeout(Duration::from_secs(40), q.dialer.dial(&q.target))
        .await
        .expect("the dial gives up within the idle timeout");
    let err = r.err().expect("nobody listens");
    eprintln!(
        "quic dial to a dead port: {} after {:?}",
        coded(&err),
        started.elapsed()
    );
}

// ------------------------------------------------------------ random soak

/// Uniform in `0..n` (`n > 0`).
fn below(rng: &mut Rng, n: usize) -> usize {
    rng.below(n as u64) as usize
}

/// Uniform in `lo..hi` (`hi > lo`).
fn between(rng: &mut Rng, lo: usize, hi: usize) -> usize {
    lo + below(rng, hi - lo)
}

/// Prints the case being run when a test panics inside it.
struct Trail(String);

impl Drop for Trail {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("h7-chaos failing case: {}", self.0);
        }
    }
}

fn random_size(rng: &mut Rng) -> usize {
    match below(rng, 100) {
        0..70 => between(rng, 1, 2048),
        70..95 => between(rng, 2048, 256 << 10),
        _ => between(rng, 1 << 20, BIG + 1),
    }
}

/// One random fault.
#[derive(Debug)]
enum Pick {
    Truncate {
        at: usize,
    },
    HalfClose,
    Kill {
        at: usize,
    },
    Stall {
        at: usize,
        pause: Duration,
        patience: Duration,
    },
    Bytewise {
        sizes: Vec<usize>,
    },
    DiesMidAccept(Plan),
    ListenerDies,
    ByteChaos {
        seed: u64,
    },
}

/// One random fault on `rig`, then a clean exchange on a new dial.
async fn random_case(rig: &mut Rig, rng: &mut Rng, iteration: usize) {
    let dir = if below(rng, 2) == 0 {
        Dir::Up
    } else {
        Dir::Down
    };
    let n = between(rng, 1, 5);
    let sizes: Vec<usize> = (0..n).map(|_| random_size(rng)).collect();
    let ends = frame_ends(rig.via, dir, &batch(&sizes));
    let total = *ends.last().unwrap();
    let (start, end) = last_frame(&ends);
    let pick = match below(rng, 100) {
        0..15 => Pick::Truncate {
            at: between(rng, start + 1, end),
        },
        15..25 => Pick::HalfClose,
        25..50 => Pick::Kill {
            at: below(rng, total),
        },
        50..65 => Pick::Stall {
            at: below(rng, total),
            pause: Duration::from_millis(between(rng, 50, 1500) as u64),
            patience: Duration::from_millis(between(rng, 10, 300) as u64),
        },
        65..72 => Pick::Bytewise {
            sizes: (0..between(rng, 1, 8))
                .map(|_| between(rng, 1, 4096))
                .collect(),
        },
        72..88 => Pick::ByteChaos {
            seed: rng.next_u64(),
        },
        88..97 => Pick::DiesMidAccept(if rig.via == Via::Ws && below(rng, 2) == 0 {
            // Inside the upgrade: the request and the response are both
            // well over 100 bytes, so the fault always fires there.
            let at = below(rng, 100);
            match below(rng, 3) {
                0 => Plan::Through {
                    up: Act::Kill { at },
                    down: Act::Pass,
                    raw: true,
                },
                1 => Plan::Through {
                    up: Act::Pass,
                    down: Act::Kill { at },
                    raw: true,
                },
                _ => Plan::Through {
                    up: Act::Eof { at },
                    down: Act::Pass,
                    raw: true,
                },
            }
        } else {
            Plan::DieMidAccept {
                read: below(rng, 80),
            }
        }),
        _ => Pick::ListenerDies,
    };
    let _trail = Trail(format!(
        "iteration {iteration}: {:?} {dir:?} sizes {sizes:?} {pick:?}",
        rig.via
    ));
    match pick {
        Pick::Truncate { at } => {
            cut(rig, dir, &sizes, Act::Eof { at }, Want::Exactly(n - 1)).await;
        }
        Pick::HalfClose => {
            let want = Want::ExactlyThenClean(n - 1);
            cut(rig, dir, &sizes, Act::Eof { at: start }, want).await;
        }
        Pick::Kill { at } => {
            let whole = ends.iter().filter(|e| **e <= at).count();
            cut(rig, dir, &sizes, Act::Kill { at }, Want::AtMost(whole)).await;
        }
        Pick::Stall {
            at,
            pause,
            patience,
        } => {
            stall(rig, dir, &sizes, at, pause, patience).await;
        }
        Pick::Bytewise { sizes } => bytewise(rig, dir, &sizes).await,
        Pick::DiesMidAccept(plan) => dial_dies(rig, plan).await,
        Pick::ListenerDies => listener_dies_with_a_dial_queued(rig).await,
        Pick::ByteChaos { seed } => byte_chaos(rig, seed, &sizes).await,
    }
    let exchange = if iteration.is_multiple_of(25) {
        1000
    } else {
        100
    };
    rig.clean_exchange(exchange).await;
}

/// Random faults for `H7_CHAOS_SECS` (default 30) on four rigs at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "soak: run with H7_CHAOS_SECS=<secs> cargo test -p h7-wire --test chaos_transports -- --ignored"]
async fn random_faults_soak() {
    let secs: u64 = std::env::var("H7_CHAOS_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(30);
    let seed = seed_from_env();
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut workers = JoinSet::new();
    for w in 0..4u64 {
        let via = vias()[w as usize % vias().len()];
        workers.spawn(async move {
            let mut rng = Rng::new(seed ^ w.wrapping_mul(0xA076_1D64_78BD_642F));
            let mut rig = Rig::new(via).await;
            let mut i = 0usize;
            while Instant::now() < deadline {
                let what = format!("seed {seed} worker {w} iteration {i}");
                // The watchdog covers the fault and the clean exchange.
                let fut = random_case(&mut rig, &mut rng, i);
                if tokio::time::timeout(WATCHDOG * 3, fut).await.is_err() {
                    panic!("{what}: hung");
                }
                i += 1;
            }
            i
        });
    }
    workers.spawn(async move {
        let mut rng = Rng::new(seed ^ 0x5157_4943);
        let mut q = Quic::new().await;
        let mut i = 0usize;
        while Instant::now() < deadline {
            let dir = if below(&mut rng, 2) == 0 {
                Dir::Up
            } else {
                Dir::Down
            };
            let pick = below(&mut rng, 3);
            let what = format!("seed {seed} quic iteration {i}: {dir:?} pick {pick}");
            let _trail = Trail(what.clone());
            let fut = async {
                match pick {
                    0 => {
                        quic_kill(&mut q, dir, true).await;
                    }
                    1 => {
                        quic_kill(&mut q, dir, false).await;
                    }
                    _ => {
                        let mut d = q.dialer.dial(&q.target).await.unwrap();
                        drop(q.listener.take());
                        let _ = send_until_error(&mut d.tx, &batch(&[16])).await;
                        let _ = read_to_end(&mut d.rx, &[]).await;
                        drop(d);
                        q.relisten().await;
                    }
                }
                q.clean_exchange(if i.is_multiple_of(25) { 1000 } else { 100 })
                    .await;
            };
            if tokio::time::timeout(QUIC_DEAD_PEER + WATCHDOG * 2, fut)
                .await
                .is_err()
            {
                panic!("{what}: hung");
            }
            i += 1;
        }
        i
    });
    let mut total = 0;
    while let Some(done) = workers.join_next().await {
        total += done.unwrap_or_else(|e| panic!("seed {seed}: a worker failed: {e}"));
    }
    eprintln!("h7-chaos seed={seed}: {total} faults, all clean");
}
