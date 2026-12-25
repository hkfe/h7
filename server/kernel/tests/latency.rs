#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 1B Task 9: true actor-to-actor latency. A pinger actor sends a
//! `call` to an echo actor by address; the echo replies by address; the
//! pinger times each round trip. Everything goes through the router (gate,
//! admission, ractor mailbox), with local values and no encoding.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use h7_kernel::store::BoxFuture;
use h7_kernel::{
    ActorFault, Address, Behaviour, Body, Ctx, Envelope, Factory, Kernel, KernelConfig, Kind,
    Letter,
};
use tokio::sync::oneshot;

const WARMUP: usize = 1_000;
const ROUNDS: usize = 20_000;
/// A batch that has not finished by then is a failure, not a hang.
const DEADLINE: Duration = Duration::from_secs(30);

struct Start {
    peer: Address,
    rounds: usize,
    done: oneshot::Sender<Vec<Duration>>,
}

struct Pinger {
    peer: Option<Address>,
    left: usize,
    t0: Instant,
    samples: Vec<Duration>,
    done: Option<oneshot::Sender<Vec<Duration>>>,
}

impl Pinger {
    fn new() -> Pinger {
        Pinger {
            peer: None,
            left: 0,
            t0: Instant::now(),
            samples: Vec::new(),
            done: None,
        }
    }

    fn finish(&mut self) {
        if let Some(done) = self.done.take() {
            let _ = done.send(std::mem::take(&mut self.samples));
        }
    }

    fn ping(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        let Some(peer) = self.peer.clone() else {
            return Ok(());
        };
        self.left = self.left.saturating_sub(1);
        self.t0 = Instant::now();
        ctx.send(peer, Kind::Call, Body::local(()))
            .map_err(|e| ActorFault::failed("h7/internal", e))?;
        Ok(())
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
                return self.ping(ctx);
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
            self.ping(ctx)
        })
    }
}

struct Echo;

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
            if letter.kind == Kind::Call {
                ctx.reply(&letter, Body::local(()))
                    .map_err(|e| ActorFault::failed("h7/internal", e))?;
            }
            Ok(())
        })
    }
}

/// Swallows every letter: a peer that never replies.
struct Mute;

impl Behaviour for Mute {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        _letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }
}

fn echo() -> Arc<dyn Factory> {
    Arc::new(|_: &Address| Box::new(Echo) as Box<dyn Behaviour>)
}

/// Sorted round-trip times of `rounds` pings, after a warm-up.
async fn round_trips(rounds: usize) -> Vec<Duration> {
    try_round_trips(echo(), &[WARMUP, rounds], DEADLINE)
        .await
        .unwrap()
}

/// Runs each batch in `batches` against a peer made by `peer`, and returns
/// the sorted samples of the last batch. A batch that does not finish within
/// `deadline` is an error instead of a hang.
async fn try_round_trips(
    peer: Arc<dyn Factory>,
    batches: &[usize],
    deadline: Duration,
) -> Result<Vec<Duration>, String> {
    let k = Kernel::start(KernelConfig::new(
        Arc::new(MemStore::new()),
        Arc::new(AllowAll),
    ))
    .unwrap();
    k.register(
        "h7://t/n/pinger/*".parse().unwrap(),
        Arc::new(|_: &Address| Box::new(Pinger::new()) as Box<dyn Behaviour>),
    );
    k.register("h7://t/n/echo/*".parse().unwrap(), peer);
    let (pinger, echo) = (a("h7://t/n/pinger/1"), a("h7://t/n/echo/1"));
    k.ensure(&pinger).await.unwrap();
    k.ensure(&echo).await.unwrap();
    let mut samples = Vec::new();
    for &n in batches {
        let (tx, rx) = oneshot::channel();
        let start = Start {
            peer: echo.clone(),
            rounds: n,
            done: tx,
        };
        k.router()
            .send(Envelope::new(
                Kind::Call,
                client(),
                pinger.clone(),
                Body::local(start),
            ))
            .unwrap();
        samples = tokio::time::timeout(deadline, rx)
            .await
            .map_err(|_| format!("{n} round trips did not finish within {deadline:?}"))?
            .map_err(|_| format!("pinger dropped its done channel during {n} round trips"))?;
    }
    samples.sort();
    Ok(samples)
}

/// Nearest-rank percentile of sorted samples.
fn pct(sorted: &[Duration], p: usize) -> Duration {
    sorted[(sorted.len() * p).div_ceil(100).saturating_sub(1)]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn actor_to_actor_round_trips_work_in_debug() {
    let s = round_trips(2_000).await;
    assert_eq!(s.len(), 2_000);
    assert!(
        pct(&s, 50) < Duration::from_millis(1),
        "debug p50 {:?}",
        pct(&s, 50)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_peer_that_never_replies_fails_instead_of_hanging() {
    let mute = Arc::new(|_: &Address| Box::new(Mute) as Box<dyn Behaviour>);
    let err = try_round_trips(mute, &[1], Duration::from_millis(200))
        .await
        .unwrap_err();
    assert!(err.contains("did not finish"), "{err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn zero_rounds_finish_at_once_with_no_samples() {
    let s = try_round_trips(echo(), &[0, 3, 0], Duration::from_secs(5))
        .await
        .unwrap();
    assert!(s.is_empty(), "{s:?}");
    let s = try_round_trips(echo(), &[0, 3], Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(s.len(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "latency gate: cargo test -p h7-kernel --release --test latency -- --ignored --nocapture"]
async fn actor_to_actor_round_trip_is_under_20_us() {
    let s = round_trips(ROUNDS).await;
    let (p50, p99) = (pct(&s, 50), pct(&s, 99));
    println!(
        "{{\"actor_to_actor_rtt_us_p50\":{:.2},\"actor_to_actor_rtt_us_p99\":{:.2},\"rounds\":{ROUNDS}}}",
        p50.as_secs_f64() * 1e6,
        p99.as_secs_f64() * 1e6
    );
    assert!(
        p50 < Duration::from_micros(20),
        "spec 1.2: round trip p50 {p50:?}"
    );
}
