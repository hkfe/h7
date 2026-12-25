//! kameo-only probes of its native supervision, for the spike report.
//! They print numbers and assert nothing hard. Run on the devbox with
//! `cargo test -p actors-kameo --test probe -- --ignored --nocapture`.

use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use kameo::Actor;
use kameo::actor::{ActorRef, Spawn};
use kameo::mailbox;
use kameo::message::{Context, Message};
use kameo::supervision::RestartPolicy;
use tokio::sync::oneshot;

const N: usize = 10_000;

/// A supervisor that does nothing but hold children.
struct Sup;

impl Actor for Sup {
    type Args = ();
    type Error = Infallible;

    async fn on_start(_: (), _: ActorRef<Self>) -> Result<Self, Infallible> {
        Ok(Sup)
    }
}

/// A child that counts its incarnations.
struct Child;

impl Actor for Child {
    type Args = Arc<AtomicUsize>;
    type Error = Infallible;

    async fn on_start(starts: Arc<AtomicUsize>, _: ActorRef<Self>) -> Result<Self, Infallible> {
        starts.fetch_add(1, Ordering::Relaxed);
        Ok(Child)
    }
}

enum Cmd {
    Panic,
    Echo(oneshot::Sender<()>),
}

impl Message<Cmd> for Child {
    type Reply = ();

    async fn handle(&mut self, cmd: Cmd, _ctx: &mut Context<Self, Self::Reply>) {
        match cmd {
            Cmd::Panic => panic!("probe panic"),
            Cmd::Echo(tx) => {
                let _ = tx.send(());
            }
        }
    }
}

/// Resident set size in KiB (Linux only; 0 elsewhere).
fn rss_kib() -> u64 {
    std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok())
        .map_or(0, |pages| pages * 4)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "probe for the spike report"]
async fn native_supervisor_releases_children() {
    let starts = Arc::new(AtomicUsize::new(0));

    let before = rss_kib();
    let t = Instant::now();
    for _ in 0..N {
        let child = Child::spawn_with_mailbox(starts.clone(), mailbox::bounded(4));
        let _ = child.stop_gracefully().await;
        child.wait_for_shutdown().await;
    }
    let plain = (rss_kib().saturating_sub(before), t.elapsed());

    let sup = Sup::spawn(());
    let before = rss_kib();
    let t = Instant::now();
    for _ in 0..N {
        let child = Child::supervise(&sup, starts.clone())
            .restart_policy(RestartPolicy::Transient)
            .spawn_with_mailbox(mailbox::bounded(4))
            .await;
        let _ = child.stop_gracefully().await;
        child.wait_for_shutdown().await;
    }
    let supervised = (rss_kib().saturating_sub(before), t.elapsed());

    println!(
        "PROBE native_supervisor n={N} plain_rss_growth_kib={} plain_ms={} \
         supervised_rss_growth_kib={} supervised_ms={} starts={}",
        plain.0,
        plain.1.as_millis(),
        supervised.0,
        supervised.1.as_millis(),
        starts.load(Ordering::Relaxed),
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "probe for the spike report"]
async fn native_restart_keeps_queued() {
    let starts = Arc::new(AtomicUsize::new(0));
    let sup = Sup::spawn(());
    let child = Child::supervise(&sup, starts.clone())
        .restart_policy(RestartPolicy::Permanent)
        .spawn_with_mailbox(mailbox::bounded(8))
        .await;
    child.wait_for_startup().await;
    child.tell(Cmd::Panic).try_send().ok();
    let (tx, rx) = oneshot::channel();
    child.tell(Cmd::Echo(tx)).try_send().ok();
    let kept = matches!(
        tokio::time::timeout(Duration::from_secs(5), rx).await,
        Ok(Ok(()))
    );
    println!(
        "PROBE native_restart keeps_queued={kept} starts={}",
        starts.load(Ordering::Relaxed)
    );
}
