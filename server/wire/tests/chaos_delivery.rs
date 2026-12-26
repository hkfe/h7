//! Deterministic delivery simulator: the real `Outbox` and `Inbox` over
//! virtual connections, with proptest-chosen faults (test track
//! wire-chaos, item delivery-sim).
//!
//! The simulator is single threaded and needs no runtime. Virtual time is a
//! fixed `Instant` plus an offset, so a case replays exactly. Each link is
//! one peer: a sender `Outbox`, a receiver `Inbox` that outlives the
//! connection, and two ordered FIFOs for the connection (data one way, acks
//! and busies the other). A fake `Deliver` holds one bounded mailbox per
//! target that drains at a random rate and refuses with `retry_after` when
//! full.
//!
//! Faults: connection kill at a cut point (a prefix of each FIFO is
//! processed, the rest is dropped both ways, then `Outbox::reset` on the
//! new connection), jammed mailboxes (full, busy), long `retry_after`
//! pauses, a stalled reader, and time jumps past `lane_block_ttl` and
//! `ack_timeout`. Many lanes per sender and several senders per link come
//! from the plan itself.
//!
//! Invariants (track notes): I1 at-least-once, I2 no duplicate effect while
//! per-sender unacked <= dedupe_window, I3 per-lane order 0,1,2,..., I4 the
//! system drains in a bounded number of steps once faults stop and never
//! answers `Overrun` to a compliant sender, I5 the bounded structures stay
//! under their caps.
//!
//! A failing case prints `H7_CHAOS_REPLAY=<plan>`; replay it with
//! `H7_CHAOS_REPLAY=<plan> cargo test -p h7-wire --test chaos_delivery replay -- --ignored --nocapture`.
//! Soak: `H7_CHAOS_CASES=200000 cargo test -p h7-wire --test chaos_delivery soak -- --ignored`.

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
#[derive(Clone, Debug, PartialEq, Eq)]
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
    /// never meets an expired block; a slower link breaks lane order (see
    /// `ttl_expiry_with_frames_in_flight`).
    fn is_stale(&self, written_ms: u64) -> bool {
        2 * (self.now_ms - written_ms) >= u64::from(self.plan.lane_block_ttl_ms)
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
            let now = self.now();
            if let Some(t) = self.links[l].out.oldest_unacked()
                && now.saturating_duration_since(t) >= self.cfg.ack_timeout
            {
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
                // (see `flapping_link_overruns`), so the budget must cover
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

fn check_i1(plan: &Plan, r: &Report) -> Result<(), TestCaseError> {
    if r.lost != 0 {
        return Err(fail(
            plan,
            &format!("I1: {} pushed ids never delivered", r.lost),
            r,
        ));
    }
    Ok(())
}

fn check_i2(plan: &Plan, r: &Report) -> Result<(), TestCaseError> {
    if !r.duplicates.is_empty() {
        return Err(fail(plan, Report::first(&r.duplicates), r));
    }
    Ok(())
}

fn check_i3(plan: &Plan, r: &Report) -> Result<(), TestCaseError> {
    if !r.disorder.is_empty() {
        return Err(fail(plan, Report::first(&r.disorder), r));
    }
    Ok(())
}

fn check_i4(plan: &Plan, r: &Report) -> Result<(), TestCaseError> {
    if !r.drained {
        return Err(fail(
            plan,
            "I4: not drained within the bound after faults stopped",
            r,
        ));
    }
    if !r.overruns.is_empty() {
        return Err(fail(plan, Report::first(&r.overruns), r));
    }
    Ok(())
}

fn check_i5(plan: &Plan, r: &Report) -> Result<(), TestCaseError> {
    if !r.caps.is_empty() {
        return Err(fail(plan, Report::first(&r.caps), r));
    }
    Ok(())
}

fn check_all(plan: &Plan, r: &Report) -> Result<(), TestCaseError> {
    check_i1(plan, r)?;
    check_i2(plan, r)?;
    check_i3(plan, r)?;
    check_i4(plan, r)?;
    check_i5(plan, r)
}

fn quick() -> PtConfig {
    PtConfig {
        cases: 256,
        failure_persistence: None,
        ..PtConfig::default()
    }
}

fn soak_cases() -> u32 {
    std::env::var("H7_CHAOS_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200_000)
}

fn soak() -> PtConfig {
    PtConfig {
        cases: soak_cases(),
        failure_persistence: None,
        ..PtConfig::default()
    }
}

// ---------------------------------------------------------------- properties

proptest! {
    #![proptest_config(quick())]

    /// I1: once faults stop, every pushed id is delivered.
    #[test]
    fn i1_every_pushed_id_is_delivered(p in plan(120, 4)) {
        let r = Sim::new(p.clone()).run();
        check_i1(&p, &r)?;
    }

    /// I2: no id is delivered twice while per-sender unacked <= dedupe_window.
    #[test]
    fn i2_no_duplicate_delivery(p in plan(120, 4)) {
        let r = Sim::new(p.clone()).run();
        check_i2(&p, &r)?;
    }

    /// I3: each (from, to) lane delivers seq 0, 1, 2, ... with no gap or repeat.
    #[test]
    fn i3_lane_order(p in plan(120, 4)) {
        let r = Sim::new(p.clone()).run();
        check_i3(&p, &r)?;
    }

    /// I4: the system drains within the bound once faults stop (busy and
    /// credit never deadlock) and a compliant sender never sees Overrun.
    #[test]
    fn i4_drains_and_never_overruns(p in plan(120, 4)) {
        let r = Sim::new(p.clone()).run();
        check_i4(&p, &r)?;
    }

    /// I5: outbox pending, outbox lanes and blocked lanes stay under the caps.
    #[test]
    fn i5_caps_hold(p in plan(120, 4)) {
        let r = Sim::new(p.clone()).run();
        check_i5(&p, &r)?;
    }

    /// Many lanes per sender (up to 12 targets per `from`).
    #[test]
    fn many_lanes_all_invariants(p in plan(200, 12)) {
        let r = Sim::new(p.clone()).run();
        check_all(&p, &r)?;
    }
}

proptest! {
    #![proptest_config(soak())]

    /// Soak: every invariant, the default plan shape. H7_CHAOS_CASES sets the count.
    #[test]
    #[ignore = "soak: run on the devbox with H7_CHAOS_CASES"]
    fn soak_all_invariants(p in plan(160, 4)) {
        let r = Sim::new(p.clone()).run();
        check_all(&p, &r)?;
    }

    /// Soak: every invariant, wide fan-out and longer runs.
    #[test]
    #[ignore = "soak: run on the devbox with H7_CHAOS_CASES"]
    fn soak_wide_all_invariants(p in plan(400, 12)) {
        let r = Sim::new(p.clone()).run();
        check_all(&p, &r)?;
    }
}

/// Replays one printed case: `H7_CHAOS_REPLAY=<plan> ... replay -- --ignored --nocapture`.
#[test]
#[ignore = "replays H7_CHAOS_REPLAY"]
fn replay() {
    let Ok(s) = std::env::var("H7_CHAOS_REPLAY") else {
        eprintln!("set H7_CHAOS_REPLAY to a printed plan");
        return;
    };
    let p = Plan::decode(&s);
    let r = Sim::new(p.clone()).run();
    eprintln!("{p:#?}\n{r:#?}");
    if let Err(e) = check_all(&p, &r) {
        panic!("{e}");
    }
}

#[test]
fn replay_string_round_trips() {
    let p = Plan {
        seed: u64::MAX,
        links: 3,
        froms: 2,
        tos: 4,
        msgs: 120,
        lane_window: 8,
        dedupe_window: 40,
        dedupe_senders: 3,
        peer_window_limit: 9,
        max_blocked_lanes: 9,
        max_retry_after_ms: 300,
        lane_block_ttl_ms: 1000,
        ack_timeout_ms: 2000,
        pending_cap: 64,
        mailbox_cap: 3,
        drain: 2,
        bandwidth: 8,
        retry_ms: 50,
        horizon: 600,
        faults: vec![
            (
                3,
                Fault::Kill {
                    link: 1,
                    cut_tx: 2,
                    cut_rx: 0,
                    down: 3,
                },
            ),
            (
                9,
                Fault::Jam {
                    target: 2,
                    steps: 40,
                },
            ),
            (12, Fault::SlowRetry { ms: 4000, steps: 9 }),
            (13, Fault::Stall { link: 0, steps: 7 }),
            (20, Fault::Sleep { ms: 2500 }),
        ],
    };
    assert_eq!(Plan::decode(&p.encode()), p);
}

/// The same plan gives the same report (the simulator is deterministic).
#[test]
fn simulator_is_deterministic() {
    let p = Plan::decode(
        "v1.7.2.2.3.100.4.12.2.4.6.200.300.500.16.2.1.4.20.300_10k0.3.1.2_40j1.80.0.0_90z700.0.0.0_120k1.0.5.0",
    );
    let a = Sim::new(p.clone()).run();
    let b = Sim::new(p).run();
    assert_eq!(format!("{a:?}"), format!("{b:?}"));
    assert!(a.drained && a.lost == 0, "{a:#?}");
}

// ---------------------------------------------------------------- targeted: dedupe vs credit gap

/// Finding candidate: dedupe is per sender (`dedupe_window` ids per `from`)
/// but credit is per lane (`lane_window` per `(from, to)`). One sender with
/// more than `dedupe_window / lane_window` target lanes can hold more
/// unacked ids than the receiver remembers; if a kill drops the acks, the
/// resend after `Outbox::reset` delivers the oldest ones a second time.
/// Returns (unacked at the kill, duplicate deliveries after the resend).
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

/// FINDING (delivery-sim, dedupe vs credit gap): with the default config
/// (dedupe_window 4096, lane_window 64) one sender with 65+ target lanes
/// has more unacked ids than the dedupe window; a kill before the acks
/// arrive makes the resend deliver ids a second time. Owner decision:
/// enlarge the dedupe window (for example to lane_window * max lanes per
/// sender) or cap per-sender unacked in the Outbox at dedupe_window. Kept
/// ignored until then; run with `-- --ignored` to see the count.
#[test]
#[ignore = "finding: per-sender dedupe window smaller than per-sender unacked (owner decision)"]
fn dedupe_gap_more_lanes_than_window_is_exactly_once() {
    let cfg = WireConfig::default();
    let lanes = cfg.dedupe_window / cfg.lane_window + 1;
    let (unacked, dups) = dedupe_gap(&cfg, lanes);
    eprintln!(
        "dedupe gap: {lanes} lanes x {} window = {unacked} unacked, dedupe_window {}, duplicate deliveries {dups}",
        cfg.lane_window, cfg.dedupe_window
    );
    assert_eq!(dups, 0, "{dups} duplicate deliveries of {unacked} resent");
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
/// Without `kill` the sender reads every busy and waits its pause; with
/// `kill` the connection dies after each round, before the busies arrive.
/// Returns the outcomes the Inbox gave.
fn jammed_rounds(cfg: &WireConfig, hint: Duration, rounds: usize, kill: bool) -> Vec<Outcome> {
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
        if kill {
            // The connection dies before the busies arrive; the next one
            // resends at once (Outbox::reset clears every pause).
            out.reset();
            continue;
        }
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

/// Regression (fixed in inbox.rs): the Outbox clamps a busy's retry_after to
/// max_retry_after, but the Inbox judged "the head came back early" by the
/// unclamped hint. A compliant sender facing a mailbox that asks for more
/// than max_retry_after carried the busy count from round to round and was
/// closed with Overrun (h7/wire_credit_exceeded) after a few rounds.
#[test]
fn clamped_retry_after_is_not_an_overrun() {
    let cfg = WireConfig {
        lane_window: 4,
        peer_window_limit: 4,
        max_retry_after: Duration::from_millis(100),
        ..WireConfig::default()
    };
    let outcomes = jammed_rounds(&cfg, Duration::from_secs(1), 20, false);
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
    let outcomes = jammed_rounds(&cfg, Duration::from_millis(50), 20, false);
    assert!(
        outcomes.iter().all(|o| *o == Outcome::Refused),
        "{outcomes:?}"
    );
}

/// FINDING (delivery-sim, busy count across reconnects): a connection that
/// dies before the busies arrive makes the Outbox resend the refused head at
/// once on the next connection (`reset` clears the pause, and the busy was
/// lost anyway). The Inbox outlives the connection and counts that resend as
/// early, so it carries the lane's busy count over; after about
/// peer_window_limit / (lane_window - 1) quick reconnects (16 with the
/// defaults) a compliant sender is closed with Overrun. Owner decision:
/// reset the per-lane busy counts when a new connection starts (an Inbox
/// hook the Task 10 link driver calls), or keep the pause across `reset`.
/// The simulator's plans use the default ratio (16 x lane_window) and at
/// most 12 kills, so they stay under it.
#[test]
#[ignore = "finding: busy count carries across reconnects (owner decision)"]
fn flapping_link_overruns() {
    let cfg = WireConfig::default();
    let outcomes = jammed_rounds(&cfg, cfg.busy_hint, 40, true);
    let first = outcomes.iter().position(|o| *o == Outcome::Overrun);
    eprintln!(
        "flapping link: first Overrun after {:?} receives ({} per connection)",
        first, cfg.lane_window
    );
    assert_eq!(first, None);
}

/// FINDING (delivery-sim, lane_block_ttl with frames in flight): the lane
/// block expires lane_block_ttl after the refusal, even when later frames
/// of the same lane, written before the busy reached the sender, are still
/// unread on the live connection. A receiver that reads them after the ttl
/// (a stalled reader, a suspended process) delivers them ahead of the
/// refused head, which the sender resends later: per-lane order breaks.
/// Owner decision: expire blocks only after a reconnect (an Inbox hook the
/// link driver calls), or make the link close when a read stalls past
/// lane_block_ttl. The simulator closes such connections (`stale`).
#[test]
#[ignore = "finding: lane block ttl expiry with frames in flight reorders (owner decision)"]
fn ttl_expiry_with_frames_in_flight() {
    let cfg = WireConfig {
        lane_window: 2,
        lane_block_ttl: Duration::from_millis(100),
        ..WireConfig::default()
    };
    let from = sender_addr(0, 0);
    let to = target_addr(0);
    let mail = mailboxes(std::slice::from_ref(&to), 0, Duration::from_millis(50));
    let mut out = Outbox::new(&cfg);
    let mut inbox = Inbox::new(&cfg);
    out.push(one(&from, &to, 0, 1));
    out.push(one(&from, &to, 1, 2));
    let t0 = Instant::from_std(std::time::Instant::now());
    let mut wire: VecDeque<Envelope> = out.poll_send(t0).into();
    let (busy, outcome) = inbox.receive(wire.pop_front().unwrap(), &mail, t0);
    assert_eq!(outcome, Outcome::Refused);
    out.on_busy(busy.cause.unwrap(), busy_retry_after(&busy).unwrap(), t0);
    // The mailbox drains; the reader comes back after the ttl.
    mail.st.lock().unwrap().cap = 8;
    let late = t0 + Duration::from_millis(150);
    let (_, outcome) = inbox.receive(wire.pop_front().unwrap(), &mail, late);
    // The head (seq 0) has not been delivered yet, so seq 1 must not be.
    let disorder = mail.st.lock().unwrap().disorder.clone();
    eprintln!("seq 1 read after the ttl: {outcome:?}, {disorder:?}");
    assert_eq!(outcome, Outcome::Refused, "{disorder:?}");
}

/// FINDING (delivery-sim, stale busies vs peer_window_limit): with no fault
/// at all, a stale busy (one for a follower, read after the sender already
/// resent the lane) makes the Outbox resend the followers once more while
/// the previous copies are still in flight, so one blocked lane can see
/// about 2 x (lane_window - 1) refusals before its head comes back. With
/// peer_window_limit == lane_window a compliant sender is closed with
/// Overrun. The defaults (1024 vs 64) leave a wide margin, but nothing
/// checks the ratio. Owner decision: validate peer_window_limit >=
/// 2 x lane_window when Plan 11 maps `[limits]`, or ignore busies for an id
/// that was resent after the busy's refusal. Found by i4 (shrunk case).
#[test]
#[ignore = "finding: stale busies exceed a tight peer_window_limit (owner decision)"]
fn stale_busies_overrun_a_tight_budget() {
    let ra = Duration::from_millis(50);
    let cfg = WireConfig {
        lane_window: 3,
        peer_window_limit: 3,
        ..WireConfig::default()
    };
    let from = sender_addr(0, 0);
    let to = target_addr(0);
    let mail = mailboxes(std::slice::from_ref(&to), 0, ra);
    let mut out = Outbox::new(&cfg);
    let mut inbox = Inbox::new(&cfg);
    for seq in 0..3u32 {
        out.push(one(&from, &to, seq, u128::from(seq) + 1));
    }
    let t0 = Instant::from_std(std::time::Instant::now());
    let mut outcomes = Vec::new();
    let mut busies = VecDeque::new();
    let mut deliver = |frames: Vec<Envelope>, now: Instant, busies: &mut VecDeque<Envelope>| {
        for env in frames {
            let (reply, outcome) = inbox.receive(env, &mail, now);
            outcomes.push(outcome);
            busies.push_back(reply);
        }
    };
    // Round 1: head and followers refused; the sender reads only the head's busy.
    deliver(out.poll_send(t0), t0, &mut busies);
    let b = busies.pop_front().unwrap();
    out.on_busy(b.cause.unwrap(), ra, t0);
    // Round 2 after the pause; the two stale follower busies arrive after it.
    let t1 = t0 + ra;
    let resent = out.poll_send(t1);
    for b in busies.drain(..) {
        out.on_busy(b.cause.unwrap(), ra, t1);
    }
    deliver(resent, t1, &mut busies);
    // Round 3: the stale busies resend the followers while their round 2
    // copies were already refused on the same block.
    let t2 = t1 + ra;
    deliver(out.poll_send(t2), t2, &mut busies);
    eprintln!("tight budget: {outcomes:?}");
    assert!(!outcomes.contains(&Outcome::Overrun), "{outcomes:?}");
}
