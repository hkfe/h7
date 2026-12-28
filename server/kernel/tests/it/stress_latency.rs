#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Kernel stress track: router latency alarms at 10x the spike report
//! (section 2). Spike `local_msg_us` p50 0.44 us and p99 5.10 us give
//! one-way alarms of 4.4 us and 51 us, checked against half the measured
//! actor-to-actor round trip; "send accepted, 50 busy" p50 0.091 ms and p99
//! 0.43 ms give 0.91 ms and 4.3 ms. An alarm is not the spec limit: it
//! fires long before a slow layer reaches spec 1.2.
//!
//! Every test uses a pass-through gate and no span hook. The real path
//! (WardenGate plus CauseSpans) is measured by Plan 13.
//!
//! Every test times real round trips on many threads, so all of them are
//! nightly (`#[ignore = "nightly"]`). Run them with `cargo test -p h7-kernel
//! --release --test it stress_latency -- --ignored --nocapture
//! --test-threads=1` (one at a time, so the alarms do not disturb each
//! other). Each prints one JSON line.

use crate::common;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use common::*;
use h7_kernel::gate::Gate;
use h7_kernel::store::BoxFuture;
use h7_kernel::{
    ActorFault, Address, Behaviour, Body, Ctx, Envelope, Factory, Kernel, KernelConfig, Kind,
    Letter, SendError,
};
use tokio::sync::oneshot;

const WARMUP: usize = 1_000;
const QUIET_ROUNDS: usize = 20_000;
const PAIRS: usize = 50;
const PAIR_WARMUP: usize = 500;
const PAIR_ROUNDS: usize = 5_000;
const BUSY_TARGETS: usize = 50;
const BUSY_LETTERS: usize = 2_000;
const SPIN: Duration = Duration::from_micros(100);
const FAN_IN: usize = 1_000;
const FAN_IN_WARMUP: usize = 20;
const FAN_IN_ROUNDS: usize = 200;
/// A batch that has not finished by then is a failure, not a hang.
const DEADLINE: Duration = Duration::from_secs(120);

// 10x the spike report (section 2).
const ONE_WAY_P50: Duration = Duration::from_nanos(4_400);
const ONE_WAY_P99: Duration = Duration::from_micros(51);
/// Spec 1.2: local actor-to-actor < 20 us.
const RTT_P50_SPEC: Duration = Duration::from_micros(20);
const ACCEPT_P50: Duration = Duration::from_micros(910);
const ACCEPT_P99: Duration = Duration::from_micros(4_300);

// ---- real-clock helpers (every caller is a nightly test)

/// Sleeps on the real clock.
async fn nap(d: Duration) {
    // test-rules: allow(sleep): nightly-only latency helper on a real multi-thread clock
    tokio::time::sleep(d).await;
}

/// `f`, or `Err` once `limit` passes: a wedged batch fails with a message.
async fn within<F: Future>(
    limit: Duration,
    f: F,
) -> Result<F::Output, tokio::time::error::Elapsed> {
    // test-rules: allow(timeout): nightly-only latency helper; a wedge fails with a message
    tokio::time::timeout(limit, f).await
}

/// Admits everything and keeps nothing: `fake_gate()` records every letter
/// behind one lock, which would add to every measured round trip.
struct Open;

impl Gate<Body> for Open {
    fn admit(
        &self,
        env: Letter,
        _remote: Option<(u64, [u8; 32])>,
    ) -> Result<Letter, (&'static str, String)> {
        Ok(env)
    }
}

// ---- behaviours (copied from the Task 9 probe, plus busy handling)

struct Start {
    peer: Address,
    rounds: usize,
    done: oneshot::Sender<Vec<Duration>>,
}

/// Times round trips to `peer`: one `call` out, wait for the `reply`.
struct Pinger {
    peer: Option<Address>,
    left: usize,
    t0: Instant,
    samples: Vec<Duration>,
    done: Option<oneshot::Sender<Vec<Duration>>>,
    busy: Arc<AtomicU64>,
}

impl Pinger {
    fn finish(&mut self) {
        if let Some(done) = self.done.take() {
            let _ = done.send(std::mem::take(&mut self.samples));
        }
    }

    /// One call to the peer. A busy answer is waited out and sent again
    /// (the round trip includes the wait).
    async fn ping(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        let Some(peer) = self.peer.clone() else {
            return Ok(());
        };
        self.left = self.left.saturating_sub(1);
        self.t0 = Instant::now();
        let mut letter = ctx.letter(peer, Kind::Call, Body::local(()));
        loop {
            match ctx.send_letter(letter) {
                Ok(_) => return Ok(()),
                Err(SendError::Busy {
                    retry_after,
                    letter: back,
                }) => {
                    self.busy.fetch_add(1, Ordering::Relaxed);
                    letter = *back;
                    nap(retry_after).await;
                }
                Err(e) => return Err(ActorFault::failed("h7/internal", e)),
            }
        }
    }
}

impl Behaviour for Pinger {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            if letter.kind == Kind::Reply {
                self.samples.push(self.t0.elapsed());
                if self.left == 0 {
                    self.finish();
                    return Ok(());
                }
                return self.ping(ctx).await;
            }
            let Ok(start) = letter.payload.take::<Start>() else {
                return Ok(());
            };
            self.peer = Some(start.peer);
            self.left = start.rounds;
            self.samples = Vec::with_capacity(start.rounds);
            self.done = Some(start.done);
            if start.rounds == 0 {
                self.finish();
                return Ok(());
            }
            self.ping(ctx).await
        })
    }
}

/// Replies to every call, waiting out a busy answer.
struct Echo {
    busy: Arc<AtomicU64>,
}

impl Behaviour for Echo {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            if letter.kind != Kind::Call {
                return Ok(());
            }
            let mut reply = Envelope::new(
                Kind::Reply,
                ctx.addr().clone(),
                letter.from.clone(),
                Body::local(()),
            )
            .caused_by(letter.id);
            loop {
                match ctx.send_letter(reply) {
                    Ok(_) => return Ok(()),
                    Err(SendError::Busy {
                        retry_after,
                        letter: back,
                    }) => {
                        self.busy.fetch_add(1, Ordering::Relaxed);
                        reply = *back;
                        nap(retry_after).await;
                    }
                    Err(e) => return Err(ActorFault::failed("h7/internal", e)),
                }
            }
        })
    }
}

/// Spins `SPIN` per letter: a target that is always busy.
struct Spinner {
    handled: Arc<AtomicU64>,
}

impl Behaviour for Spinner {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        _letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            let t0 = Instant::now();
            while t0.elapsed() < SPIN {
                std::hint::spin_loop();
            }
            self.handled.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })
    }
}

// ---- harness

/// A kernel with `pinger/*` and `echo/*` routes; `busy` counts busy
/// answers either side saw.
fn ping_kernel(busy: &Arc<AtomicU64>) -> Kernel {
    let k = Kernel::start(KernelConfig::new(fake_store(), Arc::new(Open))).unwrap();
    let b = Arc::clone(busy);
    let pinger: Arc<dyn Factory> = Arc::new(move |_: &Address| {
        Box::new(Pinger {
            peer: None,
            left: 0,
            t0: Instant::now(),
            samples: Vec::new(),
            done: None,
            busy: Arc::clone(&b),
        }) as Box<dyn Behaviour>
    });
    let b = Arc::clone(busy);
    let echo: Arc<dyn Factory> = Arc::new(move |_: &Address| {
        Box::new(Echo {
            busy: Arc::clone(&b),
        }) as Box<dyn Behaviour>
    });
    k.register("h7://t/n/pinger/*".parse().unwrap(), pinger);
    k.register("h7://t/n/echo/*".parse().unwrap(), echo);
    k
}

fn pinger(i: usize) -> Address {
    a(&format!("h7://t/n/pinger/{i}"))
}

fn echo(i: usize) -> Address {
    a(&format!("h7://t/n/echo/{i}"))
}

/// Starts one batch of `rounds` on `from` against `to`; the receiver gets
/// the samples.
fn batch(
    k: &Kernel,
    from: &Address,
    to: &Address,
    rounds: usize,
) -> oneshot::Receiver<Vec<Duration>> {
    let (tx, rx) = oneshot::channel();
    let start = Start {
        peer: to.clone(),
        rounds,
        done: tx,
    };
    k.router()
        .send(Envelope::new(
            Kind::Call,
            client(),
            from.clone(),
            Body::local(start),
        ))
        .unwrap();
    rx
}

/// Waits for one batch, failing instead of hanging.
async fn collect(rx: oneshot::Receiver<Vec<Duration>>, what: &str) -> Vec<Duration> {
    within(DEADLINE, rx)
        .await
        .unwrap_or_else(|_| panic!("{what} did not finish within {DEADLINE:?}"))
        .unwrap_or_else(|_| panic!("{what}: the pinger dropped its done channel"))
}

/// Runs every pinger/echo pair in `pairs` for `warmup` and then `rounds`
/// round trips at once; returns each pair's sorted measured samples.
async fn run_pairs(
    k: &Kernel,
    pairs: &[(Address, Address)],
    warmup: usize,
    rounds: usize,
) -> Vec<Vec<Duration>> {
    for (p, e) in pairs {
        within(DEADLINE, k.ensure(p))
            .await
            .expect("ensure pinger timed out")
            .unwrap();
        within(DEADLINE, k.ensure(e))
            .await
            .expect("ensure echo timed out")
            .unwrap();
    }
    let mut out = Vec::with_capacity(pairs.len());
    for (n, label) in [(warmup, "warmup"), (rounds, "measured")] {
        let rxs: Vec<_> = pairs.iter().map(|(p, e)| batch(k, p, e, n)).collect();
        out.clear();
        for (i, rx) in rxs.into_iter().enumerate() {
            let mut s = collect(rx, &format!("pair {i} {label} batch of {n}")).await;
            assert_eq!(s.len(), n, "pair {i} {label}: samples");
            s.sort();
            out.push(s);
        }
    }
    out
}

/// One quiet pinger/echo pair: sorted round trips after the warmup.
async fn quiet_pair(k: &Kernel, id: usize, warmup: usize, rounds: usize) -> Vec<Duration> {
    run_pairs(k, &[(pinger(id), echo(id))], warmup, rounds)
        .await
        .pop()
        .unwrap()
}

/// Nearest-rank percentile of sorted samples, in parts per thousand.
fn pct(sorted: &[Duration], per_mille: usize) -> Duration {
    assert!(!sorted.is_empty(), "no samples");
    sorted[(sorted.len() * per_mille)
        .div_ceil(1000)
        .saturating_sub(1)
        .min(sorted.len() - 1)]
}

fn us(d: Duration) -> f64 {
    d.as_secs_f64() * 1e6
}

/// Percentiles of sorted samples.
struct Stats {
    p50: Duration,
    p99: Duration,
    p999: Duration,
    max: Duration,
    n: usize,
}

impl Stats {
    fn of(sorted: &[Duration]) -> Stats {
        Stats {
            p50: pct(sorted, 500),
            p99: pct(sorted, 990),
            p999: pct(sorted, 999),
            max: *sorted.last().unwrap(),
            n: sorted.len(),
        }
    }

    /// Half of every number: one-way from round trips.
    fn half(&self) -> Stats {
        Stats {
            p50: self.p50 / 2,
            p99: self.p99 / 2,
            p999: self.p999 / 2,
            max: self.max / 2,
            n: self.n,
        }
    }

    /// The JSON line, with `extra` (already `"key":value` pairs) appended.
    fn line(&self, name: &str, extra: &str) -> String {
        let sep = if extra.is_empty() { "" } else { "," };
        format!(
            "{{\"name\":\"{name}\",\"p50_us\":{:.3},\"p99_us\":{:.3},\"p999_us\":{:.3},\"max_us\":{:.3},\"rounds\":{}{sep}{extra}}}",
            us(self.p50),
            us(self.p99),
            us(self.p999),
            us(self.max),
            self.n
        )
    }
}

// ---- smoke (a quick run of the harness itself)

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "nightly"]
async fn quiet_pair_completes_in_debug() {
    let busy = Arc::new(AtomicU64::new(0));
    let k = ping_kernel(&busy);
    let s = quiet_pair(&k, 1, 50, 500).await;
    assert_eq!(s.len(), 500);
    let p50 = pct(&s, 500);
    assert!(p50 < Duration::from_millis(1), "debug RTT p50 {p50:?}");
}

// ---- release alarms

/// (1) One quiet pair, 20,000 round trips after a 1,000-round warmup.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "nightly"]
async fn quiet_pair_one_way_is_under_10x_spike() {
    let busy = Arc::new(AtomicU64::new(0));
    let k = ping_kernel(&busy);
    let rtt = Stats::of(&quiet_pair(&k, 1, WARMUP, QUIET_ROUNDS).await);
    let one = rtt.half();
    println!(
        "\n{}",
        one.line(
            "quiet_pair_one_way",
            &format!(
                "\"rtt_p50_us\":{:.3},\"rtt_p99_us\":{:.3},\"busy\":{}",
                us(rtt.p50),
                us(rtt.p99),
                busy.load(Ordering::Relaxed)
            )
        )
    );
    assert!(
        one.p50 < ONE_WAY_P50,
        "one-way p50 {:?} >= {ONE_WAY_P50:?}",
        one.p50
    );
    assert!(
        one.p99 < ONE_WAY_P99,
        "one-way p99 {:?} >= {ONE_WAY_P99:?}",
        one.p99
    );
    assert!(
        rtt.p50 < RTT_P50_SPEC,
        "spec 1.2: RTT p50 {:?} >= {RTT_P50_SPEC:?}",
        rtt.p50
    );
}

/// (2) 50 pairs at once, 5,000 round trips each, on 8 workers.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "nightly"]
async fn fifty_pairs_one_way_is_under_10x_spike() {
    let busy = Arc::new(AtomicU64::new(0));
    let k = ping_kernel(&busy);
    let pairs: Vec<_> = (0..PAIRS).map(|i| (pinger(i), echo(i))).collect();
    let per_pair = run_pairs(&k, &pairs, PAIR_WARMUP, PAIR_ROUNDS).await;
    let mut p50s: Vec<Duration> = per_pair.iter().map(|s| pct(s, 500) / 2).collect();
    p50s.sort();
    let median_pair_p50 = p50s[p50s.len() / 2];
    let mut all: Vec<Duration> = per_pair.into_iter().flatten().collect();
    all.sort();
    let one = Stats::of(&all).half();
    println!(
        "\n{}",
        one.line(
            "fifty_pairs_one_way",
            &format!(
                "\"median_pair_p50_us\":{:.3},\"worst_pair_p50_us\":{:.3},\"pairs\":{PAIRS},\"busy\":{}",
                us(median_pair_p50),
                us(*p50s.last().unwrap()),
                busy.load(Ordering::Relaxed)
            )
        )
    );
    assert!(
        median_pair_p50 < ONE_WAY_P50,
        "median pair one-way p50 {median_pair_p50:?} >= {ONE_WAY_P50:?}"
    );
    assert!(
        one.p99 < ONE_WAY_P99,
        "overall one-way p99 {:?} >= {ONE_WAY_P99:?}",
        one.p99
    );
}

/// (3) `Router::send` call-to-return time with 50 targets kept busy
/// (100 us per letter) by 50 senders. Busy answers are samples too.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "nightly"]
async fn send_accepted_under_50_busy_is_under_10x_spike() {
    let k = Kernel::start(KernelConfig::new(fake_store(), Arc::new(Open))).unwrap();
    let handled = Arc::new(AtomicU64::new(0));
    let h = Arc::clone(&handled);
    k.register(
        "h7://t/n/spin/*".parse().unwrap(),
        Arc::new(move |_: &Address| {
            Box::new(Spinner {
                handled: Arc::clone(&h),
            }) as Box<dyn Behaviour>
        }),
    );
    let targets: Vec<Address> = (0..BUSY_TARGETS)
        .map(|i| a(&format!("h7://t/n/spin/{i}")))
        .collect();
    for t in &targets {
        within(DEADLINE, k.ensure(t))
            .await
            .expect("ensure timed out")
            .unwrap();
    }
    let mut tasks = Vec::new();
    for to in targets {
        let router = k.router().clone();
        tasks.push(tokio::spawn(async move {
            let (mut ok, mut busy) = (Vec::new(), Vec::new());
            for _ in 0..BUSY_LETTERS {
                let mut letter = Envelope::new(Kind::Event, client(), to.clone(), Body::local(()));
                loop {
                    let t0 = Instant::now();
                    let r = router.send(letter);
                    let took = t0.elapsed();
                    match r {
                        Ok(()) => {
                            ok.push(took);
                            break;
                        }
                        Err(SendError::Busy {
                            retry_after,
                            letter: back,
                        }) => {
                            busy.push(took);
                            letter = *back;
                            nap(retry_after).await;
                        }
                        Err(e) => panic!("send to {to}: {e}"),
                    }
                }
                // Let the other senders and the spinners run.
                tokio::task::yield_now().await;
            }
            (ok, busy)
        }));
    }
    let (mut ok, mut busy) = (Vec::new(), Vec::new());
    for t in tasks {
        let (o, b) = within(DEADLINE, t)
            .await
            .expect("a sender did not finish")
            .unwrap();
        ok.extend(o);
        busy.extend(b);
    }
    let want = u64::try_from(BUSY_TARGETS * BUSY_LETTERS).unwrap();
    within(DEADLINE, async {
        while handled.load(Ordering::Relaxed) < want {
            nap(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the spinners did not handle every accepted letter");
    assert_eq!(ok.len(), BUSY_TARGETS * BUSY_LETTERS);
    let mut all: Vec<Duration> = ok.iter().chain(busy.iter()).copied().collect();
    all.sort();
    ok.sort();
    busy.sort();
    let s = Stats::of(&all);
    let ok_s = Stats::of(&ok);
    let busy_extra = if busy.is_empty() {
        "\"busy_p50_us\":null,\"busy_p99_us\":null,\"busy_max_us\":null".to_string()
    } else {
        let b = Stats::of(&busy);
        format!(
            "\"busy_p50_us\":{:.3},\"busy_p99_us\":{:.3},\"busy_max_us\":{:.3}",
            us(b.p50),
            us(b.p99),
            us(b.max)
        )
    };
    println!(
        "\n{}",
        s.line(
            "send_accepted_50_busy",
            &format!(
                "\"accepted\":{},\"busy\":{},\"ok_p50_us\":{:.3},\"ok_p99_us\":{:.3},{busy_extra}",
                ok.len(),
                busy.len(),
                us(ok_s.p50),
                us(ok_s.p99)
            )
        )
    );
    assert!(s.p50 < ACCEPT_P50, "send p50 {:?} >= {ACCEPT_P50:?}", s.p50);
    assert!(s.p99 < ACCEPT_P99, "send p99 {:?} >= {ACCEPT_P99:?}", s.p99);
}

/// (4) 1,000 pingers against one echo (mailbox 1024). Alarm: the fan-in
/// RTT p99 stays under 10x the quiet-pair RTT p99 of the same run.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "nightly"]
async fn fan_in_of_1000_is_under_10x_quiet_p99() {
    let busy = Arc::new(AtomicU64::new(0));
    let k = ping_kernel(&busy);
    let quiet = Stats::of(&quiet_pair(&k, 1_000_000, WARMUP, QUIET_ROUNDS).await);
    let hub = echo(0);
    let pairs: Vec<_> = (0..FAN_IN).map(|i| (pinger(i), hub.clone())).collect();
    let per = run_pairs(&k, &pairs, FAN_IN_WARMUP, FAN_IN_ROUNDS).await;
    let mut all: Vec<Duration> = per.into_iter().flatten().collect();
    all.sort();
    let s = Stats::of(&all);
    let alarm = quiet.p99 * 10;
    // Every sender keeps one call in flight, so a round trip waits behind
    // about `FAN_IN` letters at the echo (Little's law): RTT p50 / FAN_IN
    // estimates the echo's time per letter.
    println!(
        "\n{}",
        s.line(
            "fan_in_1000_rtt",
            &format!(
                "\"quiet_rtt_p50_us\":{:.3},\"quiet_rtt_p99_us\":{:.3},\"alarm_us\":{:.3},\"senders\":{FAN_IN},\"echo_us_per_letter\":{:.3},\"busy\":{}",
                us(quiet.p50),
                us(quiet.p99),
                us(alarm),
                us(s.p50) / FAN_IN as f64,
                busy.load(Ordering::Relaxed)
            )
        )
    );
    assert!(
        s.p99 < alarm,
        "fan-in RTT p99 {:?} >= 10x quiet RTT p99 {alarm:?}",
        s.p99
    );
}
