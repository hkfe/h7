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
    ActorFault, Address, Behaviour, Body, Ctx, Envelope, Kernel, KernelConfig, Kind, Letter,
};
use tokio::sync::oneshot;

const WARMUP: usize = 1_000;
const ROUNDS: usize = 20_000;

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

    fn ping(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        let Some(peer) = self.peer.clone() else {
            return Ok(());
        };
        self.left -= 1;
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
                    if let Some(done) = self.done.take() {
                        let _ = done.send(std::mem::take(&mut self.samples));
                    }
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

/// Sorted round-trip times of `rounds` pings, after a warm-up.
async fn round_trips(rounds: usize) -> Vec<Duration> {
    let k = Kernel::start(KernelConfig::new(
        Arc::new(MemStore::new()),
        Arc::new(AllowAll),
    ))
    .unwrap();
    k.register(
        "h7://t/n/pinger/*".parse().unwrap(),
        Arc::new(|_: &Address| Box::new(Pinger::new()) as Box<dyn Behaviour>),
    );
    k.register(
        "h7://t/n/echo/*".parse().unwrap(),
        Arc::new(|_: &Address| Box::new(Echo) as Box<dyn Behaviour>),
    );
    let (pinger, echo) = (a("h7://t/n/pinger/1"), a("h7://t/n/echo/1"));
    k.ensure(&pinger).await.unwrap();
    k.ensure(&echo).await.unwrap();
    let mut samples = Vec::new();
    for n in [WARMUP, rounds] {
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
        samples = rx.await.unwrap();
    }
    samples.sort();
    samples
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
