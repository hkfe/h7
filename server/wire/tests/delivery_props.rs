//! Delivery properties: the real `Outbox` and `Inbox` over virtual
//! connections in a deterministic, single-threaded simulator, with
//! proptest-chosen faults.
//!
//! Virtual time is a fixed `Instant` plus an offset, so a case replays
//! exactly; nothing sleeps. Each link is one peer: a sender `Outbox`, a
//! receiver `Inbox` that outlives the connection, and two ordered FIFOs for
//! the connection (data one way, acks and busies the other). A fake
//! `Deliver` holds one bounded mailbox per target that drains at a random
//! rate and refuses with `retry_after` when full.
//!
//! Faults: connection kill at a cut point (a prefix of each FIFO is
//! processed, the rest is dropped both ways, then `Outbox::reset` on the
//! new connection), jammed mailboxes, long `retry_after` pauses, a stalled
//! reader, and time jumps past `lane_block_ttl` and `ack_timeout`.
//!
//! Invariants checked on every case: I1 at-least-once, I2 no duplicate
//! effect while per-sender unacked <= dedupe_window, I3 per-lane order
//! 0,1,2,..., I4 the system drains in a bounded number of steps once faults
//! stop and never answers `Overrun` to a compliant sender, I5 the bounded
//! structures stay under their caps.
//!
//! Layer 1 runs 32 cases per property. Nightly sets `PROPTEST_CASES` and
//! also runs the `#[ignore = "nightly"]` soaks. A failing case prints
//! `H7_CHAOS_REPLAY=<plan>`; replay it with
//! `H7_CHAOS_REPLAY=<plan> cargo test -p h7-wire --test delivery_props replay -- --ignored --nocapture`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::sync::Mutex;
use std::time::Duration;

use bytes::Bytes;
use h7_kernel::{Address, Envelope, Kind, MsgId};
use h7_wire::WireConfig;
use h7_wire::codec::busy_retry_after;
use h7_wire::inbox::{Deliver, Inbox, Outcome, Refused};
use h7_wire::outbox::Outbox;
use proptest::prelude::*;
use proptest::test_runner::Config as PtConfig;
use tokio::time::Instant;

/// Case count: `PROPTEST_CASES` when set (nightly), else `n`.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(n)
}

fn config(n: u32) -> PtConfig {
    PtConfig {
        // A failure prints its replay string; no regression files.
        failure_persistence: None,
        ..PtConfig::with_cases(cases(n))
    }
}

// ---------------------------------------------------------------- rng

/// SplitMix64: the benign randomness of a case (bandwidth, drain, dt).
#[derive(Clone)]
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        mix(self.0)
    }

    /// Uniform in `0..n` (`n == 0` gives 0).
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next_u64() % n }
    }
}

fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

// ---------------------------------------------------------------- plan

#[derive(Clone, Copy, Debug)]
enum Fault {
    /// The connection dies: the receiver reads `cut_tx` more frames, the
    /// sender reads `cut_rx` more replies, the rest is lost both ways. The
    /// link stays down for `down` ms, then `Outbox::reset`.
    Kill {
        link: u8,
        cut_tx: u8,
        cut_rx: u8,
        down: u8,
    },
    /// The target's mailbox stops draining (full, so busy) for `steps`.
    Jam { target: u8, steps: u16 },
    /// Refusals ask for `ms` (long busy pauses, clamped by max_retry_after).
    SlowRetry { ms: u32, steps: u16 },
    /// The receiver of `link` stops reading for `steps` (frames pile up).
    Stall { link: u8, steps: u16 },
    /// Virtual time jumps by `ms` (lane_block_ttl and ack_timeout expiry).
    Sleep { ms: u32 },
}

/// One case. Every field is plain data so a failure can print it as a
/// replay string.
#[derive(Clone, Debug)]
struct Plan {
    seed: u64,
    links: u8,
    /// `from` addresses per link.
    froms: u8,
    /// Targets, shared by every link.
    tos: u8,
    /// Envelopes each link submits.
    msgs: u16,
    lane_window: u8,
    dedupe_window: u16,
    dedupe_senders: u8,
    peer_window_limit: u16,
    max_blocked_lanes: u16,
    max_retry_after_ms: u32,
    lane_block_ttl_ms: u32,
    ack_timeout_ms: u32,
    /// Most envelopes queued in one Outbox (the submit buffer).
    pending_cap: u16,
    mailbox_cap: u8,
    /// Most envelopes a mailbox drains per step.
    drain: u8,
    /// Most frames a FIFO moves per step.
    bandwidth: u8,
    /// Normal `retry_after` of a refusal.
    retry_ms: u16,
    /// Faults happen only before this step.
    horizon: u16,
    faults: Vec<(u16, Fault)>,
}

impl Plan {
    fn config(&self) -> WireConfig {
        WireConfig {
            lane_window: usize::from(self.lane_window),
            ack_timeout: Duration::from_millis(u64::from(self.ack_timeout_ms)),
            max_retry_after: Duration::from_millis(u64::from(self.max_retry_after_ms)),
            lane_block_ttl: Duration::from_millis(u64::from(self.lane_block_ttl_ms)),
            peer_window_limit: usize::from(self.peer_window_limit),
            max_blocked_lanes: usize::from(self.max_blocked_lanes),
            dedupe_window: usize::from(self.dedupe_window),
            dedupe_senders: usize::from(self.dedupe_senders),
            ..WireConfig::default()
        }
    }

    /// `H7_CHAOS_REPLAY` form: dot-separated numbers, then the faults.
    fn encode(&self) -> String {
        let mut s = format!(
            "v1.{}.{}.{}.{}.{}.{}.{}.{}.{}.{}.{}.{}.{}.{}.{}.{}.{}.{}.{}",
            self.seed,
            self.links,
            self.froms,
            self.tos,
            self.msgs,
            self.lane_window,
            self.dedupe_window,
            self.dedupe_senders,
            self.peer_window_limit,
            self.max_blocked_lanes,
            self.max_retry_after_ms,
            self.lane_block_ttl_ms,
            self.ack_timeout_ms,
            self.pending_cap,
            self.mailbox_cap,
            self.drain,
            self.bandwidth,
            self.retry_ms,
            self.horizon,
        );
        for (step, f) in &self.faults {
            let (tag, a, b, c, d) = match *f {
                Fault::Kill {
                    link,
                    cut_tx,
                    cut_rx,
                    down,
                } => (
                    'k',
                    u32::from(link),
                    u32::from(cut_tx),
                    u32::from(cut_rx),
                    u32::from(down),
                ),
                Fault::Jam { target, steps } => ('j', u32::from(target), u32::from(steps), 0, 0),
                Fault::SlowRetry { ms, steps } => ('r', ms, u32::from(steps), 0, 0),
                Fault::Stall { link, steps } => ('s', u32::from(link), u32::from(steps), 0, 0),
                Fault::Sleep { ms } => ('z', ms, 0, 0, 0),
            };
            write!(s, "_{step}{tag}{a}.{b}.{c}.{d}").unwrap();
        }
        s
    }

    fn decode(s: &str) -> Plan {
        // Accept the string as printed: quoted, maybe with proptest's full stop.
        let s = s.trim().trim_end_matches('.').trim_matches('\'');
        let mut parts = s.split('_');
        let head: Vec<u64> = parts
            .next()
            .unwrap()
            .strip_prefix("v1.")
            .expect("replay string starts with v1.")
            .split('.')
            .map(|n| n.parse().unwrap())
            .collect();
        assert_eq!(head.len(), 19, "replay string head");
        let n = |i: usize| head[i];
        let mut faults = Vec::new();
        for f in parts {
            let at = f.find(|c: char| c.is_ascii_alphabetic()).unwrap();
            let step: u16 = f[..at].parse().unwrap();
            let tag = f.as_bytes()[at];
            let v: Vec<u32> = f[at + 1..].split('.').map(|n| n.parse().unwrap()).collect();
            let fault = match tag {
                b'k' => Fault::Kill {
                    link: v[0] as u8,
                    cut_tx: v[1] as u8,
                    cut_rx: v[2] as u8,
                    down: v[3] as u8,
                },
                b'j' => Fault::Jam {
                    target: v[0] as u8,
                    steps: v[1] as u16,
                },
                b'r' => Fault::SlowRetry {
                    ms: v[0],
                    steps: v[1] as u16,
                },
                b's' => Fault::Stall {
                    link: v[0] as u8,
                    steps: v[1] as u16,
                },
                b'z' => Fault::Sleep { ms: v[0] },
                _ => panic!("unknown fault tag in replay string"),
            };
            faults.push((step, fault));
        }
        Plan {
            seed: n(0),
            links: n(1) as u8,
            froms: n(2) as u8,
            tos: n(3) as u8,
            msgs: n(4) as u16,
            lane_window: n(5) as u8,
            dedupe_window: n(6) as u16,
            dedupe_senders: n(7) as u8,
            peer_window_limit: n(8) as u16,
            max_blocked_lanes: n(9) as u16,
            max_retry_after_ms: n(10) as u32,
            lane_block_ttl_ms: n(11) as u32,
            ack_timeout_ms: n(12) as u32,
            pending_cap: n(13) as u16,
            mailbox_cap: n(14) as u8,
            drain: n(15) as u8,
            bandwidth: n(16) as u8,
            retry_ms: n(17) as u16,
            horizon: n(18) as u16,
            faults,
        }
    }
}

// ---------------------------------------------------------------- mailboxes (fake Deliver)

/// The receiving node's mailboxes plus the delivery oracle.
///
/// Kept local on purpose: besides refusing past `cap` like the shared
/// `fake_mailbox`, it records duplicates and per-lane disorder for the I2
/// and I3 checks. Swapping it for the shared fake would drop that oracle.
struct Mailboxes {
    st: Mutex<Mail>,
}

struct Mail {
    targets: HashMap<Address, usize>,
    queued: Vec<usize>,
    cap: usize,
    retry_after: Duration,
    /// The last `try_deliver` answer: `Some(true)` delivered.
    last: Option<bool>,
    delivered: HashSet<MsgId>,
    next_seq: HashMap<(Address, Address), u32>,
    duplicates: Vec<String>,
    disorder: Vec<String>,
}

impl Deliver for Mailboxes {
    fn try_deliver(&self, env: Envelope) -> Result<(), Refused> {
        let mut m = self.st.lock().unwrap();
        let t = m.targets[&env.to];
        if m.queued[t] >= m.cap {
            m.last = Some(false);
            let retry_after = m.retry_after;
            return Err(Refused { env, retry_after });
        }
        m.last = Some(true);
        m.queued[t] += 1;
        let seq = u32::from_le_bytes(env.payload[..4].try_into().unwrap());
        if !m.delivered.insert(env.id) {
            let note = format!(
                "I2: {} delivered twice ({} -> {} seq {seq})",
                env.id, env.from, env.to
            );
            m.duplicates.push(note);
            return Ok(());
        }
        let lane = (env.from.clone(), env.to.clone());
        let want = m.next_seq.get(&lane).copied().unwrap_or(0);
        if seq != want {
            let note = format!(
                "I3: {} -> {} got seq {seq}, wanted {want}",
                env.from, env.to
            );
            m.disorder.push(note);
        }
        m.next_seq.insert(lane, want.max(seq + 1));
        Ok(())
    }
}

// ---------------------------------------------------------------- simulator

struct Link {
    out: Outbox,
    inbox: Inbox,
    /// Data frames, sender to receiver, with the virtual ms they were written.
    s2r: VecDeque<(Envelope, u64)>,
    /// Acks and busies, receiver to sender.
    r2s: VecDeque<(Envelope, u64)>,
    up: bool,
    /// Virtual ms at which the next connection is up.
    up_at_ms: u64,
    /// Envelopes not yet submitted to the Outbox.
    todo: VecDeque<Envelope>,
    stalled_until: u64,
    /// Shadow of the inbox's blocked lanes (the Inbox exposes no gauge).
    blocks: HashMap<(Address, Address), Instant>,
}

#[derive(Debug, Default)]
struct Report {
    pushed: usize,
    delivered: usize,
    lost: usize,
    duplicates: Vec<String>,
    disorder: Vec<String>,
    overruns: Vec<String>,
    caps: Vec<String>,
    drained: bool,
    drain_steps: u64,
    drain_bound: u64,
    kills: u64,
    timeouts: u64,
    /// Connections closed because a frame was older than lane_block_ttl / 2.
    stale: u64,
    refused: u64,
}

impl Report {
    fn first(v: &[String]) -> &str {
        v.first().map_or("", String::as_str)
    }
}

struct Sim {
    plan: Plan,
    cfg: WireConfig,
    rng: Rng,
    base: Instant,
    now_ms: u64,
    step: u64,
    links: Vec<Link>,
    mail: Mailboxes,
    lane_idx: HashMap<(Address, Address), u64>,
    jams: Vec<u64>,
    slow_until: u64,
    pushed: HashSet<MsgId>,
    report: Report,
}

fn addr(s: &str) -> Address {
    s.parse().unwrap()
}

fn sender_addr(link: usize, f: usize) -> Address {
    addr(&format!("h7://o/n{link}/thread/{f}"))
}

fn target_addr(t: usize) -> Address {
    addr(&format!("h7://o/rx/thread/{t}"))
}

impl Sim {
    fn new(plan: Plan) -> Sim {
        let cfg = plan.config();
        let mut rng = Rng(plan.seed);
        let tos = usize::from(plan.tos.max(1));
        let froms = usize::from(plan.froms.max(1));
        let targets: HashMap<Address, usize> = (0..tos).map(|t| (target_addr(t), t)).collect();
        let mut lane_idx = HashMap::new();
        let mut links = Vec::new();
        for l in 0..usize::from(plan.links.max(1)) {
            let mut seqs: HashMap<(usize, usize), u32> = HashMap::new();
            let mut todo = VecDeque::new();
            for f in 0..froms {
                for t in 0..tos {
                    let n = lane_idx.len() as u64;
                    lane_idx.insert((sender_addr(l, f), target_addr(t)), n);
                }
            }
            for i in 0..u64::from(plan.msgs) {
                let f = rng.below(froms as u64) as usize;
                let t = rng.below(tos as u64) as usize;
                let seq = seqs.entry((f, t)).or_default();
                let mut env = Envelope::new(
                    Kind::Event,
                    sender_addr(l, f),
                    target_addr(t),
                    Bytes::copy_from_slice(&seq.to_le_bytes()),
                );
                *seq += 1;
                env.id = MsgId::from_u128(((l as u128 + 1) << 96) | u128::from(i + 1));
                todo.push_back(env);
            }
            links.push(Link {
                out: Outbox::new(&cfg),
                inbox: Inbox::new(&cfg),
                s2r: VecDeque::new(),
                r2s: VecDeque::new(),
                up: true,
                up_at_ms: 0,
                todo,
                stalled_until: 0,
                blocks: HashMap::new(),
            });
        }
        let mail = Mailboxes {
            st: Mutex::new(Mail {
                targets,
                queued: vec![0; tos],
                cap: usize::from(plan.mailbox_cap.max(1)),
                retry_after: Duration::from_millis(u64::from(plan.retry_ms)),
                last: None,
                delivered: HashSet::new(),
                next_seq: HashMap::new(),
                duplicates: Vec::new(),
                disorder: Vec::new(),
            }),
        };
        Sim {
            cfg,
            rng,
            base: Instant::from_std(std::time::Instant::now()),
            now_ms: 0,
            step: 0,
            links,
            mail,
            lane_idx,
            jams: vec![0; tos],
            slow_until: 0,
            pushed: HashSet::new(),
            report: Report::default(),
            plan,
        }
    }

    /// The modelled transport carries a frame within lane_block_ttl / 2 or
    /// the connection is gone. Then a follower written before the busy
    /// reached the sender is read within lane_block_ttl of the refusal, so it
    /// never meets an expired block; a slower link breaks lane order
    /// (owner decision: hkfe/h7#1254).
    fn is_stale(&self, written_ms: u64) -> bool {
        2 * (self.now_ms - written_ms) >= u64::from(self.plan.lane_block_ttl_ms)
    }

    /// The oldest unacked envelope of link `l` waited `ack_timeout`.
    fn ack_timed_out(&self, l: usize) -> bool {
        self.links[l]
            .out
            .oldest_unacked()
            .is_some_and(|t| self.now().saturating_duration_since(t) >= self.cfg.ack_timeout)
    }

    /// Link `l` holds an unread frame, either way, past the staleness bound.
    fn holds_stale(&self, l: usize) -> bool {
        let link = &self.links[l];
        [link.s2r.front().map(|f| f.1), link.r2s.front().map(|f| f.1)]
            .into_iter()
            .flatten()
            .any(|written| self.is_stale(written))
    }

    fn now(&self) -> Instant {
        self.base + Duration::from_millis(self.now_ms)
    }

    fn kill(&mut self, l: usize, cut_tx: usize, cut_rx: usize, down: u64) {
        if !self.links[l].up {
            return;
        }
        self.report.kills += 1;
        for _ in 0..cut_tx {
            if !self.receive_one(l) {
                break;
            }
        }
        if !self.links[l].up {
            return; // an Overrun during the cut already closed it
        }
        for _ in 0..cut_rx {
            if !self.reply_one(l) {
                break;
            }
        }
        // A scripted kill reconnects after `down` ms: faster than any real
        // redial, on purpose.
        self.close(l, down);
    }

    /// The link driver closes the connection (timeout, stale frame, Overrun)
    /// and redials after its initial backoff.
    fn redial(&mut self, l: usize) {
        let backoff = u64::try_from(self.cfg.redial_initial.as_millis()).unwrap();
        self.close(l, backoff);
    }

    fn close(&mut self, l: usize, down_ms: u64) {
        let link = &mut self.links[l];
        link.s2r.clear();
        link.r2s.clear();
        link.up = false;
        link.up_at_ms = self.now_ms + down_ms;
    }

    /// The receiver reads one frame. False when nothing was read or the
    /// link closed.
    fn receive_one(&mut self, l: usize) -> bool {
        let now = self.now();
        let Some((env, written)) = self.links[l].s2r.pop_front() else {
            return false;
        };
        if self.is_stale(written) {
            self.report.stale += 1;
            self.redial(l);
            return false;
        }
        let lane = (env.from.clone(), env.to.clone());
        let id = env.id;
        self.mail.st.lock().unwrap().last = None;
        let (reply, outcome) = self.links[l].inbox.receive(env, &self.mail, now);
        let last = self.mail.st.lock().unwrap().last.take();
        match (last, outcome) {
            (Some(true), _) => {
                self.links[l].blocks.remove(&lane);
            }
            (Some(false), Outcome::Refused) => {
                self.links[l].blocks.insert(lane.clone(), now);
            }
            _ => {}
        }
        if outcome == Outcome::Refused {
            self.report.refused += 1;
        }
        if outcome == Outcome::Overrun {
            let note = format!(
                "I4: Overrun at step {} on {} -> {} (id {id}, mailbox call {last:?})",
                self.step, lane.0, lane.1
            );
            self.report.overruns.push(note);
            // The link driver closes the link (Decision 4).
            self.redial(l);
            return false;
        }
        let at = self.now_ms;
        self.links[l].r2s.push_back((reply, at));
        true
    }

    /// The sender reads one ack or busy.
    fn reply_one(&mut self, l: usize) -> bool {
        let now = self.now();
        let Some((reply, written)) = self.links[l].r2s.pop_front() else {
            return false;
        };
        if self.is_stale(written) {
            self.report.stale += 1;
            self.redial(l);
            return false;
        }
        let cause = reply.cause.unwrap();
        match reply.kind {
            Kind::Ack => self.links[l].out.on_ack(cause),
            Kind::Busy => {
                let ra = busy_retry_after(&reply).unwrap();
                self.links[l].out.on_busy(cause, ra, now);
            }
            k => panic!("unexpected reply kind {k:?}"),
        }
        true
    }

    fn apply(&mut self, f: Fault) {
        let links = self.links.len();
        let tos = self.jams.len();
        match f {
            Fault::Kill {
                link,
                cut_tx,
                cut_rx,
                down,
            } => self.kill(
                usize::from(link) % links,
                usize::from(cut_tx),
                usize::from(cut_rx),
                u64::from(down),
            ),
            Fault::Jam { target, steps } => {
                self.jams[usize::from(target) % tos] = self.step + u64::from(steps);
            }
            Fault::SlowRetry { ms, steps } => {
                self.mail.st.lock().unwrap().retry_after = Duration::from_millis(u64::from(ms));
                self.slow_until = self.step + u64::from(steps);
            }
            Fault::Stall { link, steps } => {
                self.links[usize::from(link) % links].stalled_until = self.step + u64::from(steps);
            }
            Fault::Sleep { ms } => self.now_ms += u64::from(ms),
        }
    }

    fn calm(&mut self) {
        self.jams.iter_mut().for_each(|j| *j = 0);
        self.slow_until = 0;
        for link in &mut self.links {
            link.stalled_until = 0;
        }
        self.mail.st.lock().unwrap().retry_after =
            Duration::from_millis(u64::from(self.plan.retry_ms));
    }

    /// One step of every link, the mailboxes and the clock.
    fn tick(&mut self, faulty: bool) {
        let floor = u64::from(!faulty);
        let bw = u64::from(self.plan.bandwidth.max(1));
        let pending_cap = usize::from(self.plan.pending_cap.max(1));
        for l in 0..self.links.len() {
            if !self.links[l].up && self.now_ms >= self.links[l].up_at_ms {
                self.links[l].up = true;
                self.links[l].out.reset();
            }
            let now = self.now();
            let submit = self.rng.below(4) + floor;
            for _ in 0..submit {
                let link = &mut self.links[l];
                if link.out.pending() >= pending_cap {
                    break;
                }
                let Some(env) = link.todo.pop_front() else {
                    break;
                };
                self.pushed.insert(env.id);
                link.out.push(env);
            }
            if !self.links[l].up {
                continue;
            }
            // Before anything is sent: the link driver checks its ack timer
            // ahead of `poll_send` (link.rs), and a connection that holds a
            // frame older than the staleness bound is already gone. A
            // virtual time jump (Sleep) must not let a follower out on such
            // a connection, ahead of a busy the sender never read.
            if self.ack_timed_out(l) {
                self.report.timeouts += 1;
                self.redial(l);
                continue;
            }
            if self.holds_stale(l) {
                self.report.stale += 1;
                self.redial(l);
                continue;
            }
            // poll_send walks a HashMap: give lanes a seeded order (each
            // lane's own order is kept), so the case replays exactly.
            let mut frames = self.links[l].out.poll_send(now);
            let salt = mix(self.plan.seed ^ self.step.wrapping_mul(0x1000_0001));
            frames.sort_by_key(|e| mix(salt ^ self.lane_idx[&(e.from.clone(), e.to.clone())]));
            let at = self.now_ms;
            self.links[l]
                .s2r
                .extend(frames.into_iter().map(|e| (e, at)));
            if self.step >= self.links[l].stalled_until {
                let n = self.rng.below(bw + 1).max(floor);
                for _ in 0..n {
                    if !self.receive_one(l) {
                        break;
                    }
                }
            }
            if !self.links[l].up {
                continue;
            }
            let n = self.rng.below(bw + 1).max(floor);
            for _ in 0..n {
                if !self.reply_one(l) {
                    break;
                }
            }
            // The link driver's liveness check.
            if self.ack_timed_out(l) {
                self.report.timeouts += 1;
                self.redial(l);
            }
        }
        {
            let drain = u64::from(self.plan.drain.max(1));
            let mut m = self.mail.st.lock().unwrap();
            for t in 0..m.queued.len() {
                if self.jams[t] > self.step {
                    continue;
                }
                let n = self.rng.below(drain + 1).max(floor) as usize;
                m.queued[t] = m.queued[t].saturating_sub(n);
            }
            if self.slow_until != 0 && self.step >= self.slow_until {
                m.retry_after = Duration::from_millis(u64::from(self.plan.retry_ms));
                self.slow_until = 0;
            }
        }
        self.check_caps();
        self.now_ms += 1 + self.rng.below(4);
        self.step += 1;
    }

    /// I5: the bounded structures stay under their caps.
    fn check_caps(&mut self) {
        let now = self.now();
        let pending_cap = usize::from(self.plan.pending_cap.max(1));
        let lanes = usize::from(self.plan.froms.max(1)) * usize::from(self.plan.tos.max(1));
        let ttl = self.cfg.lane_block_ttl;
        for (l, link) in self.links.iter().enumerate() {
            if link.out.pending() > pending_cap {
                let note = format!(
                    "I5: link {l} outbox pending {} > {pending_cap}",
                    link.out.pending()
                );
                self.report.caps.push(note);
            }
            if link.out.lanes() > lanes {
                let note = format!("I5: link {l} outbox lanes {} > {lanes}", link.out.lanes());
                self.report.caps.push(note);
            }
            let live = link
                .blocks
                .values()
                .filter(|&&since| now.saturating_duration_since(since) < ttl)
                .count();
            if live > self.cfg.max_blocked_lanes {
                let note = format!(
                    "I5: link {l} blocked lanes {live} > {}",
                    self.cfg.max_blocked_lanes
                );
                self.report.caps.push(note);
            }
        }
    }

    fn idle(&self) -> bool {
        self.links.iter().all(|l| {
            l.todo.is_empty() && l.out.pending() == 0 && l.s2r.is_empty() && l.r2s.is_empty()
        })
    }

    fn run(mut self) -> Report {
        let mut faults = self.plan.faults.clone();
        faults.sort_by_key(|(s, _)| *s);
        let mut faults: VecDeque<(u16, Fault)> = faults.into();
        let horizon = u64::from(self.plan.horizon);
        while self.step < horizon {
            while let Some(&(s, f)) = faults.front()
                && u64::from(s) <= self.step
            {
                faults.pop_front();
                self.apply(f);
            }
            self.tick(true);
        }
        self.calm();
        // I4 bound: every envelope can wait out one clamped pause and one
        // block ttl, plus slack for the queues to move.
        let total = self
            .links
            .iter()
            .map(|l| l.todo.len() + l.out.pending())
            .sum::<usize>() as u64;
        let pause = u64::from(self.plan.max_retry_after_ms)
            + u64::from(self.plan.lane_block_ttl_ms)
            + u64::from(self.plan.ack_timeout_ms);
        let bound = 2_000 + (total + 1) * (pause + 50);
        self.report.drain_bound = bound;
        let start = self.step;
        while !self.idle() && self.step - start < bound {
            self.tick(false);
        }
        self.report.drained = self.idle();
        self.report.drain_steps = self.step - start;
        let m = self.mail.st.into_inner().unwrap();
        self.report.pushed = self.pushed.len();
        self.report.delivered = m.delivered.len();
        self.report.lost = self
            .pushed
            .iter()
            .filter(|id| !m.delivered.contains(id))
            .count();
        self.report.duplicates = m.duplicates;
        self.report.disorder = m.disorder;
        let stats: u64 = self.links.iter().map(|l| l.inbox.stats().delivered).sum();
        if stats != m.delivered.len() as u64 + self.report.duplicates.len() as u64 {
            let note = format!("inbox stats delivered {stats} != mailbox deliveries");
            self.report.caps.push(note);
        }
        self.report
    }
}

// ---------------------------------------------------------------- strategies

fn fault() -> impl Strategy<Value = Fault> {
    prop_oneof![
        4 => (0u8..3, 0u8..16, 0u8..16, 0u8..4).prop_map(|(link, cut_tx, cut_rx, down)| {
            Fault::Kill { link, cut_tx, cut_rx, down }
        }),
        2 => (0u8..12, 1u16..200).prop_map(|(target, steps)| Fault::Jam { target, steps }),
        1 => (100u32..5_000, 1u16..300).prop_map(|(ms, steps)| Fault::SlowRetry { ms, steps }),
        1 => (0u8..3, 1u16..200).prop_map(|(link, steps)| Fault::Stall { link, steps }),
        1 => (1u32..3_000).prop_map(|ms| Fault::Sleep { ms }),
    ]
}

/// A compliant system: per-sender unacked <= dedupe_window, every sender
/// remembered, a refused window fits the busy budget, every lane fits the
/// blocked-lane cap.
fn plan(max_msgs: u16, max_tos: u8) -> impl Strategy<Value = Plan> {
    (
        (
            any::<u64>(),
            1u8..=3,
            1u8..=3,
            1u8..=max_tos,
            1u16..=max_msgs,
        ),
        (1u8..=8, 0u16..=16, 0u8..=2, 0u16..=8, 0u16..=2),
        (20u32..=300, 200u32..=2_000, 100u32..=2_000, 1u16..=64),
        (1u8..=6, 1u8..=3, 1u8..=8, 1u16..=50, 50u16..=600),
        proptest::collection::vec((0u16..600, fault()), 0..12),
    )
        .prop_map(
            |(
                (seed, links, froms, tos, msgs),
                (lane_window, dd_extra, ds_extra, pwl_extra, mbl_extra),
                (max_retry_after_ms, lane_block_ttl_ms, ack_timeout_ms, pending_cap),
                (mailbox_cap, drain, bandwidth, retry_ms, horizon),
                faults,
            )| Plan {
                seed,
                links,
                froms,
                tos,
                msgs,
                lane_window,
                dedupe_window: u16::from(tos) * u16::from(lane_window) + dd_extra,
                dedupe_senders: froms + ds_extra,
                // The default ratio (1024 / 64): a compliant sender's early
                // head resends after reconnects carry the busy count over
                // (owner decision: hkfe/h7#1253), so the budget must cover
                // a full window per reconnect.
                peer_window_limit: 16 * u16::from(lane_window) + pwl_extra,
                max_blocked_lanes: u16::from(froms) * u16::from(tos) + mbl_extra,
                max_retry_after_ms,
                lane_block_ttl_ms,
                ack_timeout_ms,
                pending_cap,
                mailbox_cap,
                drain,
                bandwidth,
                retry_ms,
                horizon,
                faults,
            },
        )
}

fn fail(plan: &Plan, what: &str, r: &Report) -> TestCaseError {
    TestCaseError::fail(format!(
        "{what}\n  report: pushed {} delivered {} lost {} dups {} disorder {} overruns {} caps {} drained {} in {} of {} steps, kills {} timeouts {} stale {} refused {}\n  H7_CHAOS_REPLAY='{}'\n",
        r.pushed,
        r.delivered,
        r.lost,
        r.duplicates.len(),
        r.disorder.len(),
        r.overruns.len(),
        r.caps.len(),
        r.drained,
        r.drain_steps,
        r.drain_bound,
        r.kills,
        r.timeouts,
        r.stale,
        r.refused,
        plan.encode()
    ))
}

/// I1 to I5 on one finished run.
fn check_invariants(plan: &Plan, r: &Report) -> Result<(), TestCaseError> {
    if r.lost != 0 {
        let what = format!("I1: {} pushed ids never delivered", r.lost);
        return Err(fail(plan, &what, r));
    }
    // Each note already names its invariant (I2, I3, I4 or I5).
    for found in [&r.duplicates, &r.disorder, &r.overruns, &r.caps] {
        if !found.is_empty() {
            return Err(fail(plan, Report::first(found), r));
        }
    }
    if !r.drained {
        let what = "I4: not drained within the bound after faults stopped";
        return Err(fail(plan, what, r));
    }
    Ok(())
}

// ---------------------------------------------------------------- properties

proptest! {
    #![proptest_config(config(32))]

    /// I1 to I5 hold under faults: every pushed id is delivered once, in
    /// lane order, the system drains, no compliant sender sees Overrun, and
    /// the caps hold.
    #[test]
    fn delivery_invariants_hold_under_faults(p in plan(120, 4)) {
        let r = Sim::new(p.clone()).run();
        check_invariants(&p, &r)?;
    }

    /// The same invariants with many lanes per sender (up to 12 targets per `from`).
    #[test]
    fn many_lanes_all_invariants(p in plan(200, 12)) {
        let r = Sim::new(p.clone()).run();
        check_invariants(&p, &r)?;
    }
}

proptest! {
    #![proptest_config(config(20_000))]

    /// Soak: every invariant, the default plan shape.
    #[test]
    #[ignore = "nightly"]
    fn soak_all_invariants(p in plan(160, 4)) {
        let r = Sim::new(p.clone()).run();
        check_invariants(&p, &r)?;
    }

    /// Soak: every invariant, wide fan-out and longer runs.
    #[test]
    #[ignore = "nightly"]
    fn soak_wide_all_invariants(p in plan(400, 12)) {
        let r = Sim::new(p.clone()).run();
        check_invariants(&p, &r)?;
    }
}

/// Replays one printed case: `H7_CHAOS_REPLAY=<plan> ... replay -- --ignored --nocapture`.
#[test]
#[ignore = "nightly"]
fn replay() {
    let Ok(s) = std::env::var("H7_CHAOS_REPLAY") else {
        eprintln!("set H7_CHAOS_REPLAY to a printed plan");
        return;
    };
    let p = Plan::decode(&s);
    let r = Sim::new(p.clone()).run();
    eprintln!("{p:#?}\n{r:#?}");
    if let Err(e) = check_invariants(&p, &r) {
        panic!("{e}");
    }
}

// ---------------------------------------------------------------- targeted: dedupe vs credit gap

/// Pushes a full window on `lanes` lanes of one sender, delivers it, drops
/// every ack (a kill), resets and resends. Returns (unacked at the kill,
/// duplicate deliveries after the resend). Used by the control test at
/// the dedupe window limit; past that limit see hkfe/h7#1252.
fn dedupe_gap(cfg: &WireConfig, lanes: usize) -> (usize, usize) {
    let from = sender_addr(0, 0);
    let tos: Vec<Address> = (0..lanes).map(target_addr).collect();
    let mail = mailboxes(&tos, usize::MAX, Duration::from_millis(50));
    let mut out = Outbox::new(cfg);
    let mut inbox = Inbox::new(cfg);
    let mut n = 0u128;
    for (t, to) in tos.iter().enumerate() {
        for seq in 0..cfg.lane_window as u32 {
            let mut env = Envelope::new(
                Kind::Event,
                from.clone(),
                to.clone(),
                Bytes::copy_from_slice(&seq.to_le_bytes()),
            );
            n += 1;
            env.id = MsgId::from_u128(((t as u128) << 64) | n);
            out.push(env);
        }
    }
    let now = Instant::from_std(std::time::Instant::now());
    // First connection: everything is delivered, then the connection dies
    // before any ack reaches the sender.
    let first = out.poll_send(now);
    for env in first {
        let (_ack, outcome) = inbox.receive(env, &mail, now);
        assert_eq!(outcome, Outcome::Delivered);
    }
    let unacked = out.pending();
    // New connection: reset, resend every unacked envelope.
    out.reset();
    let later = now + Duration::from_millis(10);
    let resent = out.poll_send(later);
    assert_eq!(resent.len(), unacked);
    for env in resent {
        let (ack, _) = inbox.receive(env, &mail, later);
        out.on_ack(ack.cause.unwrap());
    }
    assert_eq!(out.pending(), 0);
    let dups = mail.st.lock().unwrap().duplicates.len();
    (unacked, dups)
}

/// Control: at exactly dedupe_window / lane_window lanes the window covers
/// every unacked id and the resend is fully deduped.
#[test]
fn dedupe_gap_control_at_the_limit_is_exactly_once() {
    let cfg = WireConfig::default();
    let lanes = cfg.dedupe_window / cfg.lane_window;
    let (unacked, dups) = dedupe_gap(&cfg, lanes);
    assert_eq!(unacked, cfg.dedupe_window);
    assert_eq!(dups, 0);
}

// ---------------------------------------------------------------- targeted: busy accounting

fn one(from: &Address, to: &Address, seq: u32, id: u128) -> Envelope {
    let mut env = Envelope::new(
        Kind::Event,
        from.clone(),
        to.clone(),
        Bytes::copy_from_slice(&seq.to_le_bytes()),
    );
    env.id = MsgId::from_u128(id);
    env
}

fn mailboxes(tos: &[Address], cap: usize, retry_after: Duration) -> Mailboxes {
    Mailboxes {
        st: Mutex::new(Mail {
            targets: tos
                .iter()
                .cloned()
                .enumerate()
                .map(|(i, a)| (a, i))
                .collect(),
            queued: vec![0; tos.len()],
            cap,
            retry_after,
            last: None,
            delivered: HashSet::new(),
            next_seq: HashMap::new(),
            duplicates: Vec::new(),
            disorder: Vec::new(),
        }),
    }
}

/// Drives one full lane window over a jammed mailbox for `rounds` rounds.
/// The sender reads every busy and waits its pause before resending.
/// Returns the outcomes the Inbox gave.
fn jammed_rounds(cfg: &WireConfig, hint: Duration, rounds: usize) -> Vec<Outcome> {
    let from = sender_addr(0, 0);
    let to = target_addr(0);
    let mail = mailboxes(std::slice::from_ref(&to), 0, hint);
    let mut out = Outbox::new(cfg);
    let mut inbox = Inbox::new(cfg);
    for seq in 0..cfg.lane_window as u32 {
        out.push(one(&from, &to, seq, u128::from(seq) + 1));
    }
    let base = Instant::from_std(std::time::Instant::now());
    let mut ms = 0u64;
    let mut outcomes = Vec::new();
    for _ in 0..rounds {
        let now = base + Duration::from_millis(ms);
        let mut replies = Vec::new();
        for env in out.poll_send(now) {
            let (reply, outcome) = inbox.receive(env, &mail, now);
            outcomes.push(outcome);
            replies.push(reply);
        }
        ms += 1;
        let now = base + Duration::from_millis(ms);
        for reply in replies {
            let ra = busy_retry_after(&reply).unwrap();
            out.on_busy(reply.cause.unwrap(), ra, now);
        }
        // Wait exactly as long as the Outbox pauses, then resend.
        let wake = out.next_deadline().unwrap();
        ms = u64::try_from((wake - base).as_millis()).unwrap();
    }
    outcomes
}

/// The Outbox clamps a busy's retry_after to max_retry_after, so the Inbox
/// judges an early head resend by the clamped wait: a compliant sender
/// facing a mailbox that asks for more than max_retry_after is never closed
/// with Overrun (h7/wire_credit_exceeded).
#[test]
fn clamped_retry_after_is_not_an_overrun() {
    let cfg = WireConfig {
        lane_window: 4,
        peer_window_limit: 4,
        max_retry_after: Duration::from_millis(100),
        ..WireConfig::default()
    };
    let outcomes = jammed_rounds(&cfg, Duration::from_secs(1), 20);
    assert!(
        outcomes.iter().all(|o| *o == Outcome::Refused),
        "{outcomes:?}"
    );
}

/// Control: a hint under max_retry_after never overruns either.
#[test]
fn honoured_retry_after_is_not_an_overrun() {
    let cfg = WireConfig {
        lane_window: 4,
        peer_window_limit: 4,
        ..WireConfig::default()
    };
    let outcomes = jammed_rounds(&cfg, Duration::from_millis(50), 20);
    assert!(
        outcomes.iter().all(|o| *o == Outcome::Refused),
        "{outcomes:?}"
    );
}
