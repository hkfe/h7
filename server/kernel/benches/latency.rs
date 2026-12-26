//! Criterion bench for the Plan 1B runtime, group `kernel.runtime`
//! (Task 9, spec 1.2 "Local actor-to-actor message < 20 µs"). One sample is
//! a round trip: a pinger actor sends a `call` to an echo actor by address,
//! the echo replies by address. Both letters go through the router (gate,
//! admission, ractor mailbox) as local values, with no encoding. The id is
//! `kernel.runtime/actor_to_actor_rtt`; the nightly job compares it with
//! `bench/baselines/h7-kernel.json` (no `#[test]` asserts a time).

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../tests/common/mod.rs"]
mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{AllowAll, MemStore, a, client};
use criterion::{Criterion, criterion_group, criterion_main};
use h7_kernel::store::BoxFuture;
use h7_kernel::{
    ActorFault, Address, Behaviour, Body, Ctx, Envelope, Kernel, KernelConfig, Kind, Letter,
};
use tokio::sync::oneshot;

/// Run `rounds` round trips to `peer`, then send the time they took.
struct Start {
    peer: Address,
    rounds: u64,
    done: oneshot::Sender<Duration>,
}

#[derive(Default)]
struct Pinger {
    peer: Option<Address>,
    left: u64,
    t0: Option<Instant>,
    done: Option<oneshot::Sender<Duration>>,
}

impl Pinger {
    fn ping(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        let Some(peer) = self.peer.clone() else {
            return Ok(());
        };
        self.left -= 1;
        ctx.send(peer, Kind::Call, Body::local(()))
            .map_err(|e| ActorFault::failed("h7/internal", e))?;
        Ok(())
    }

    fn finish(&mut self) {
        let took = self.t0.take().map_or(Duration::ZERO, |t0| t0.elapsed());
        if let Some(done) = self.done.take() {
            let _ = done.send(took);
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
            self.done = Some(start.done);
            self.t0 = Some(Instant::now());
            if self.left == 0 {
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

/// The time `rounds` round trips take, pinger to echo and back.
async fn round_trips(k: &Kernel, pinger: &Address, echo: &Address, rounds: u64) -> Duration {
    let (tx, rx) = oneshot::channel();
    let start = Start {
        peer: echo.clone(),
        rounds,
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
    rx.await.unwrap()
}

fn actor_to_actor(c: &mut Criterion) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let (k, pinger, echo) = rt.block_on(setup());
    let mut g = c.benchmark_group("kernel.runtime");
    g.bench_function("actor_to_actor_rtt", |b| {
        b.iter_custom(|iters| rt.block_on(round_trips(&k, &pinger, &echo, iters)))
    });
    g.finish();
    rt.block_on(async move { drop(k) });
    rt.shutdown_timeout(Duration::from_secs(1));
}

async fn setup() -> (Kernel, Address, Address) {
    let k = Kernel::start(KernelConfig::new(
        Arc::new(MemStore::new()),
        Arc::new(AllowAll),
    ))
    .unwrap();
    k.register(
        "h7://t/n/pinger/*".parse().unwrap(),
        Arc::new(|_: &Address| Box::new(Pinger::default()) as Box<dyn Behaviour>),
    );
    k.register(
        "h7://t/n/echo/*".parse().unwrap(),
        Arc::new(|_: &Address| Box::new(Echo) as Box<dyn Behaviour>),
    );
    let (pinger, echo) = (a("h7://t/n/pinger/1"), a("h7://t/n/echo/1"));
    k.ensure(&pinger).await.unwrap();
    k.ensure(&echo).await.unwrap();
    // Warm up: both incarnations are live and their mailboxes are hot.
    round_trips(&k, &pinger, &echo, 1_000).await;
    (k, pinger, echo)
}

criterion_group!(benches, actor_to_actor);
criterion_main!(benches);
