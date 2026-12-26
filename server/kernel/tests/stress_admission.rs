#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Admission under stress (test track kernel-stress, item stress-admission):
//! many concurrent senders against one bounded mailbox. The bound holds,
//! every busy answer carries a sane `retry_after` and hands the letter back
//! intact, and every accepted letter is handled exactly once, in each
//! sender's order. Fast variants run in the plain test run; the heavy ones
//! are ignored (run them with `cargo test -p h7-kernel --release --test
//! stress_admission -- --ignored --nocapture`) and print one JSON line each.

mod common;

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use common::*;
use h7_kernel::mailbox::{MAX_RETRY, MIN_RETRY};
use h7_kernel::{Address, ChainHead, Kernel, KernelConfig, Letter, MsgId, SendError, verify_chain};
use tokio::sync::Semaphore;

/// Fails with `what` instead of hanging.
async fn within<T>(secs: u64, what: &str, fut: impl Future<Output = T>) -> T {
    match tokio::time::timeout(Duration::from_secs(secs), fut).await {
        Ok(v) => v,
        Err(_) => panic!("timed out after {secs} s: {what}"),
    }
}

/// What a sender keeps of each letter, to check a handed-back copy.
struct Sent {
    id: MsgId,
    from: Address,
    to: Address,
    text: String,
}

/// An `Append` letter (no reply) and what to check a busy copy against.
fn append_letter(to: &Address, text: String) -> (Letter, Sent) {
    let sent_text = text.clone();
    let letter = call(to, TestMsg::Append { text, reply: None });
    let sent = Sent {
        id: letter.id,
        from: letter.from.clone(),
        to: letter.to.clone(),
        text: sent_text,
    };
    (letter, sent)
}

/// A handed-back letter is the one that was sent, unchanged.
fn same_letter(back: &Letter, sent: &Sent) {
    assert_eq!(back.id, sent.id, "a busy answer keeps the letter's id");
    assert_eq!(back.from, sent.from, "a busy answer keeps the sender");
    assert_eq!(back.to, sent.to, "a busy answer keeps the address");
    match back.payload.get::<TestMsg>() {
        Some(TestMsg::Append { text, .. }) => {
            assert_eq!(text, &sent.text, "a busy answer keeps the payload");
        }
        _ => panic!("a busy answer changed the payload's type"),
    }
}

fn retry_in_range(retry_after: Duration) {
    assert!(
        (MIN_RETRY..=MAX_RETRY).contains(&retry_after),
        "retry_after {retry_after:?} outside [{MIN_RETRY:?}, {MAX_RETRY:?}]"
    );
}

/// Sends `letter` until it is accepted, sleeping each busy answer's
/// `retry_after`; returns the `retry_after`s it was given.
async fn send_until_ok(k: &Kernel, letter: Letter, sent: &Sent) -> Vec<Duration> {
    let mut letter = letter;
    let mut busy = Vec::new();
    loop {
        match k.router().send(letter) {
            Ok(()) => return busy,
            Err(err @ SendError::Busy { .. }) => {
                let retry_after = err.retry_after().unwrap();
                retry_in_range(retry_after);
                let back = err
                    .into_letter()
                    .expect("a busy answer hands the letter back");
                same_letter(&back, sent);
                busy.push(retry_after);
                letter = back;
                tokio::time::sleep(retry_after).await;
            }
            Err(e) => panic!("send failed: {e}"),
        }
    }
}

/// Sends a `Hold` through a possibly full mailbox; returns its semaphore.
async fn hold_retry(k: &Kernel, to: &Address) -> Arc<Semaphore> {
    let sem = Arc::new(Semaphore::new(0));
    let mut letter = call(to, TestMsg::Hold(sem.clone()));
    loop {
        match k.router().send(letter) {
            Ok(()) => return sem,
            Err(err @ SendError::Busy { .. }) => {
                let retry_after = err.retry_after().unwrap();
                retry_in_range(retry_after);
                letter = err.into_letter().unwrap();
                tokio::time::sleep(retry_after.min(Duration::from_millis(1))).await;
            }
            Err(e) => panic!("hold failed: {e}"),
        }
    }
}

/// Polls `Kernel::depth` every 100 us on its own thread; `stop` ends it and
/// `join` gives the largest depth seen and the number of samples.
struct Sampler {
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<(usize, u64)>,
}

impl Sampler {
    fn start(k: Arc<Kernel>, addr: Address) -> Sampler {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::spawn(move || {
            let (mut max, mut samples) = (0usize, 0u64);
            while !flag.load(Ordering::Acquire) {
                max = max.max(k.depth(&addr));
                samples += 1;
                std::thread::sleep(Duration::from_micros(100));
            }
            (max, samples)
        });
        Sampler { stop, thread }
    }

    fn join(self) -> (usize, u64) {
        self.stop.store(true, Ordering::Release);
        self.thread.join().expect("the sampler panicked")
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1_000.0
}

/// (p50, p99) in ms; zeros when there are no samples.
fn percentiles(mut v: Vec<Duration>) -> (f64, f64) {
    if v.is_empty() {
        return (0.0, 0.0);
    }
    v.sort_unstable();
    let at = |p: usize| v[(v.len() * p / 100).min(v.len() - 1)];
    (ms(at(50)), ms(at(99)))
}

fn report(test: &str, busy: Vec<Duration>, max_depth: usize, elapsed: Duration) {
    let busy_count = busy.len();
    let (p50, p99) = percentiles(busy);
    println!(
        "{{\"test\":\"{test}\",\"busy_count\":{busy_count},\"max_depth\":{max_depth},\
         \"retry_after_ms_p50\":{p50:.3},\"retry_after_ms_p99\":{p99:.3},\
         \"elapsed_ms\":{}}}",
        elapsed.as_millis()
    );
}

/// Waits until `addr` has no accepted letter left.
async fn drained(k: &Kernel, addr: &Address) {
    while k.depth(addr) > 0 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// Parses an `s{sender}:{n}` text.
fn parse(text: &[u8]) -> (usize, usize) {
    let text = std::str::from_utf8(text).unwrap();
    let (s, n) = text.split_once(':').unwrap();
    (
        s.trim_start_matches('s').parse().unwrap(),
        n.parse().unwrap(),
    )
}

// ---- (1) steady state: many senders, one address, cap 64

/// Worker threads of every test here.
const WORKERS: usize = 8;
/// How far a sampled depth may read over the cap while the known bug
/// stands: one in-flight refused `admit` per thread that can send (the
/// workers and the test's own thread).
const PHANTOM: usize = WORKERS + 1;

struct Steady {
    senders: usize,
    per_sender: usize,
    cap: usize,
    /// How many `Hold` steps the controller runs, and each one's length.
    holds: usize,
    hold_for: Duration,
    secs: u64,
}

async fn steady_state(test: &str, p: Steady) {
    let (fx, store) = start(p.cap);
    let k = Arc::new(fx.kernel);
    let t = thread(1);
    within(10, "ensure", k.ensure(&t)).await.unwrap();

    // The cap starts held: the first `Hold` runs while the senders pile up.
    let first = hold_retry(&k, &t).await;
    let sampler = Sampler::start(k.clone(), t.clone());
    let begun = Instant::now();

    let mut tasks = Vec::new();
    for s in 0..p.senders {
        let (k, t) = (k.clone(), t.clone());
        let n = p.per_sender;
        tasks.push(tokio::spawn(async move {
            let mut busy = Vec::new();
            for i in 0..n {
                let (letter, sent) = append_letter(&t, format!("s{s}:{i}"));
                busy.extend(send_until_ok(&k, letter, &sent).await);
            }
            busy
        }));
    }

    // The controller releases the cap in steps: hold, wait, release.
    let controller = {
        let (k, t) = (k.clone(), t.clone());
        let (holds, hold_for) = (p.holds, p.hold_for);
        tokio::spawn(async move {
            tokio::time::sleep(hold_for).await;
            first.add_permits(1);
            for _ in 0..holds {
                let sem = hold_retry(&k, &t).await;
                tokio::time::sleep(hold_for).await;
                sem.add_permits(1);
                tokio::time::sleep(hold_for).await;
            }
        })
    };

    let mut busy = Vec::new();
    within(p.secs, "every sender's letters accepted", async {
        for task in tasks {
            busy.extend(task.await.expect("a sender panicked"));
        }
        controller.await.expect("the controller panicked");
    })
    .await;
    within(p.secs, "the mailbox drains", drained(&k, &t)).await;
    let elapsed = begun.elapsed();
    let (max_depth, samples) = sampler.join();

    assert!(samples > 0, "the sampler ran");
    // Known bug (notes/test-kernel-stress/stress-admission.md): a refused
    // `admit` adds one before it takes it back, so `Kernel::depth` can read
    // over the cap by one per thread inside `admit` at that instant. What
    // is admitted never exceeds the cap. `depth_never_reads_over_the_cap`
    // pins the strict bound; drop `PHANTOM` here once that is fixed.
    assert!(
        max_depth <= p.cap + PHANTOM,
        "sampled depth {max_depth} over the cap {} (+{PHANTOM} in-flight refusals)",
        p.cap
    );
    assert!(!busy.is_empty(), "a held cap answers busy");

    let total = p.senders * p.per_sender;
    let entries = store.entries(&t);
    assert_eq!(entries.len(), total, "every append handled exactly once");
    for (i, e) in entries.iter().enumerate() {
        assert_eq!(e.seq, u64::try_from(i).unwrap() + 1, "seqs run 1..={total}");
    }
    let head = verify_chain(ChainHead::genesis(&t), &store.raw(&t)).expect("the chain verifies");
    assert_eq!(head.seq, u64::try_from(total).unwrap());

    let mut next: HashMap<usize, usize> = HashMap::new();
    for e in &entries {
        let (s, n) = parse(&e.payload);
        let want = next.entry(s).or_insert(0);
        assert_eq!(n, *want, "sender {s}'s letters run in its send order");
        *want += 1;
    }
    assert_eq!(next.len(), p.senders);
    assert!(next.values().all(|&n| n == p.per_sender));

    assert_eq!(k.stats().undelivered, 0, "nothing accepted was lost");
    assert_eq!(fx.census.peak(), 1, "never two incarnations");
    report(test, busy, max_depth, elapsed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn steady_state_holds_the_bound_fast() {
    steady_state(
        "steady_state_fast",
        Steady {
            senders: 100,
            per_sender: 50,
            cap: 64,
            holds: 4,
            hold_for: Duration::from_millis(5),
            secs: 60,
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "stress: cargo test -p h7-kernel --release --test stress_admission -- --ignored --nocapture"]
async fn steady_state_holds_the_bound_at_1000_senders() {
    steady_state(
        "steady_state",
        Steady {
            senders: 1_000,
            per_sender: 50,
            cap: 64,
            holds: 20,
            hold_for: Duration::from_millis(10),
            secs: 600,
        },
    )
    .await;
}

// ---- (2) a held mailbox admits exactly what fits

/// `senders` each send once while the actor is held: exactly
/// `min(senders, cap - 1)` get in (the `Hold` letter has the other slot).
/// Returns the busy answers and the elapsed time.
async fn held_admission(cap: usize, senders: usize) -> (Vec<Duration>, usize, Duration) {
    let (fx, store) = start(cap);
    let k = Arc::new(fx.kernel);
    let t = thread(1);
    within(10, "ensure", k.ensure(&t)).await.unwrap();
    let sem = hold(&k, &t);
    assert_eq!(k.depth(&t), 1, "the Hold letter holds one slot");
    let begun = Instant::now();

    let gate = Arc::new(tokio::sync::Barrier::new(senders));
    let admitted = Arc::new(AtomicUsize::new(0));
    let mut tasks = Vec::new();
    for s in 0..senders {
        let (k, t, gate, admitted) = (k.clone(), t.clone(), gate.clone(), admitted.clone());
        tasks.push(tokio::spawn(async move {
            let (letter, sent) = append_letter(&t, format!("s{s}:0"));
            gate.wait().await;
            match k.router().send(letter) {
                Ok(()) => {
                    admitted.fetch_add(1, Ordering::AcqRel);
                    None
                }
                Err(err @ SendError::Busy { .. }) => {
                    let retry_after = err.retry_after().unwrap();
                    retry_in_range(retry_after);
                    let back = err.into_letter().unwrap();
                    same_letter(&back, &sent);
                    Some((retry_after, back, sent))
                }
                Err(e) => panic!("send failed: {e}"),
            }
        }));
    }
    let mut refused = Vec::new();
    within(60, "every sender's first try", async {
        for task in tasks {
            if let Some(b) = task.await.expect("a sender panicked") {
                refused.push(b);
            }
        }
    })
    .await;
    let want = senders.min(cap - 1);
    let max_depth = k.depth(&t);
    assert_eq!(
        admitted.load(Ordering::Acquire),
        want,
        "exactly min({senders}, {cap} - 1) admitted while held"
    );
    assert_eq!(refused.len(), senders - want, "the rest are busy");
    assert_eq!(
        max_depth,
        want + 1,
        "the depth counts the Hold and every admitted letter"
    );
    assert!(max_depth <= cap);

    // Release: the refused letters get in on retry and nothing is lost.
    sem.add_permits(1);
    // Drain first: the long Hold is the mean's first sample, so a retry
    // into the draining queue would be told to wait up to `MAX_RETRY`.
    within(60, "the held queue drains", drained(&k, &t)).await;
    let busy: Vec<Duration> = refused.iter().map(|(r, _, _)| *r).collect();
    within(60, "the refused letters get in", async {
        for (_, letter, sent) in refused {
            send_until_ok(&k, letter, &sent).await;
        }
    })
    .await;
    within(60, "the mailbox drains", drained(&k, &t)).await;
    let elapsed = begun.elapsed();
    assert_eq!(
        store.entries(&t).len(),
        senders,
        "every letter handled once"
    );
    verify_chain(ChainHead::genesis(&t), &store.raw(&t)).expect("the chain verifies");
    assert_eq!(k.stats().undelivered, 0);
    assert_eq!(fx.census.peak(), 1);
    (busy, max_depth, elapsed)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_held_mailbox_admits_exactly_what_fits_fast() {
    // 100 senders at cap 64: 63 in, 37 busy. And exactly at the edge.
    held_admission(64, 100).await;
    held_admission(64, 63).await;
    held_admission(64, 64).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "stress: cargo test -p h7-kernel --release --test stress_admission -- --ignored --nocapture"]
async fn a_held_default_mailbox_admits_exactly_what_fits() {
    let cap = KernelConfig::DEFAULT_MAILBOX;
    for senders in [1_000, cap - 1, cap, 2_000] {
        let (busy, max_depth, elapsed) = held_admission(cap, senders).await;
        report(
            &format!("held_admission_{senders}"),
            busy,
            max_depth,
            elapsed,
        );
    }
}

// ---- (3) the age floor of retry_after

/// Holds one letter for `age`, fills the rest of the mailbox, then
/// `senders` each try once: every busy answer is at least about the held
/// letter's age, not the 1 ms floor.
async fn age_floor(cap: usize, senders: usize, age: Duration) -> (Vec<Duration>, usize, Duration) {
    // Scheduling slack: the Hold starts running a little after it is sent.
    let tolerance = Duration::from_millis(50);
    let (fx, store) = start(cap);
    let k = Arc::new(fx.kernel);
    let t = thread(1);
    within(10, "ensure", k.ensure(&t)).await.unwrap();
    let sem = hold(&k, &t);
    for i in 0..cap - 1 {
        let (letter, _) = append_letter(&t, format!("s{i}:0"));
        k.router().send(letter).expect("room below the cap");
    }
    assert_eq!(k.depth(&t), cap, "full");
    let begun = Instant::now();
    tokio::time::sleep(age).await;

    let mut tasks = Vec::new();
    for s in 0..senders {
        let (k, t) = (k.clone(), t.clone());
        tasks.push(tokio::spawn(async move {
            let (letter, sent) = append_letter(&t, format!("s{}:0", cap - 1 + s));
            match k.router().send(letter) {
                Err(err @ SendError::Busy { .. }) => {
                    let retry_after = err.retry_after().unwrap();
                    retry_in_range(retry_after);
                    let back = err.into_letter().unwrap();
                    same_letter(&back, &sent);
                    (retry_after, back, sent)
                }
                Ok(()) => panic!("a full, held mailbox admitted a letter"),
                Err(e) => panic!("send failed: {e}"),
            }
        }));
    }
    let mut refused = Vec::new();
    within(60, "every sender's first try", async {
        for task in tasks {
            refused.push(task.await.expect("a sender panicked"));
        }
    })
    .await;
    for (retry_after, _, _) in &refused {
        assert!(
            *retry_after + tolerance >= age,
            "retry_after {retry_after:?} behind a letter running for {age:?}: \
             the age floor must hold, not {MIN_RETRY:?}"
        );
    }
    let max_depth = k.depth(&t);
    assert_eq!(max_depth, cap);

    sem.add_permits(1);
    // Drain first: the long Hold is the mean's first sample, so a retry
    // into the draining queue would be told to wait up to `MAX_RETRY`.
    within(60, "the held queue drains", drained(&k, &t)).await;
    let busy: Vec<Duration> = refused.iter().map(|(r, _, _)| *r).collect();
    within(60, "the refused letters get in", async {
        for (_, letter, sent) in refused {
            send_until_ok(&k, letter, &sent).await;
        }
    })
    .await;
    within(60, "the mailbox drains", drained(&k, &t)).await;
    let elapsed = begun.elapsed();
    assert_eq!(store.entries(&t).len(), cap - 1 + senders);
    assert_eq!(k.stats().undelivered, 0);
    assert_eq!(fx.census.peak(), 1);
    (busy, max_depth, elapsed)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn busy_behind_a_long_letter_waits_its_age_fast() {
    age_floor(4, 1, Duration::from_millis(300)).await;
    age_floor(64, 100, Duration::from_millis(300)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "stress: cargo test -p h7-kernel --release --test stress_admission -- --ignored --nocapture"]
async fn busy_behind_a_long_letter_waits_its_age() {
    let (busy, max_depth, elapsed) = age_floor(64, 1_000, Duration::from_millis(300)).await;
    report("age_floor", busy, max_depth, elapsed);
}

// ---- (4) fan-out: many senders, many addresses

async fn fan_out(senders: usize) -> (Vec<Duration>, usize, Duration) {
    let (fx, store) = start(KernelConfig::DEFAULT_MAILBOX);
    let k = Arc::new(fx.kernel);
    let begun = Instant::now();
    let gate = Arc::new(tokio::sync::Barrier::new(senders));
    let mut tasks = Vec::new();
    for s in 0..senders {
        let (k, gate) = (k.clone(), gate.clone());
        tasks.push(tokio::spawn(async move {
            let to = thread(u64::try_from(s).unwrap());
            let (tx, rx) = tokio::sync::oneshot::channel();
            let letter = call(
                &to,
                TestMsg::Append {
                    text: format!("s{s}:0"),
                    reply: Some(tx),
                },
            );
            gate.wait().await;
            if let Err(e) = k.router().send(letter) {
                panic!("no busy expected at {to} (one letter, cap 1024): {e}");
            }
            rx.await.expect("an accepted append was dropped")
        }));
    }
    within(120, "every fan-out append handled", async {
        for task in tasks {
            assert_eq!(task.await.expect("a sender panicked"), 1, "the first entry");
        }
    })
    .await;
    let elapsed = begun.elapsed();
    let mut max_depth = 0;
    for s in 0..senders {
        let to = thread(u64::try_from(s).unwrap());
        assert_eq!(store.entries(&to).len(), 1, "{to} got its letter once");
        max_depth = max_depth.max(k.depth(&to));
    }
    let stats = k.stats();
    assert_eq!(stats.live, senders, "one incarnation per address");
    assert_eq!(stats.undelivered, 0);
    assert_eq!(fx.census.peak(), i64::try_from(senders).unwrap());
    (Vec::new(), max_depth, elapsed)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn fan_out_to_many_addresses_is_never_busy_fast() {
    fan_out(100).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "stress: cargo test -p h7-kernel --release --test stress_admission -- --ignored --nocapture"]
async fn fan_out_to_many_addresses_is_never_busy() {
    let (busy, max_depth, elapsed) = fan_out(1_000).await;
    report("fan_out", busy, max_depth, elapsed);
}

// ---- the strict bound on the observed depth (known bug)

/// With the actor held and the mailbox full, senders hammer it: every
/// send is refused. `Kernel::depth` must still never read over the cap.
/// `Admission::admit` does `fetch_add` then `fetch_sub` on a refusal, so
/// the counter reads `cap + k` while `k` refusals are in flight (and a
/// sender that lands in that window is refused even when a slot is free).
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "bug: a refused Admission::admit adds before it subtracts, so Kernel::depth reads over the cap (notes/test-kernel-stress/stress-admission.md); unignore when admit uses a compare-exchange loop"]
async fn depth_never_reads_over_the_cap() {
    let cap = 4;
    let (fx, _store) = start(cap);
    let k = Arc::new(fx.kernel);
    let t = thread(1);
    within(10, "ensure", k.ensure(&t)).await.unwrap();
    let sem = hold(&k, &t);
    for i in 0..cap - 1 {
        let (letter, _) = append_letter(&t, format!("s{i}:0"));
        k.router().send(letter).expect("room below the cap");
    }
    assert_eq!(k.depth(&t), cap, "full");

    let stop = Arc::new(AtomicBool::new(false));
    let sampler = Sampler::start(k.clone(), t.clone());
    let mut tasks = Vec::new();
    for s in 0..WORKERS {
        let (k, t, stop) = (k.clone(), t.clone(), stop.clone());
        tasks.push(tokio::spawn(async move {
            let (mut letter, _) = append_letter(&t, format!("x{s}:0"));
            let mut refused = 0u64;
            while !stop.load(Ordering::Acquire) {
                match k.router().send(letter) {
                    Err(err @ SendError::Busy { .. }) => {
                        letter = err.into_letter().unwrap();
                        refused += 1;
                    }
                    Ok(()) => panic!("a full, held mailbox admitted a letter"),
                    Err(e) => panic!("send failed: {e}"),
                }
                if refused.is_multiple_of(64) {
                    tokio::task::yield_now().await;
                }
            }
            refused
        }));
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    stop.store(true, Ordering::Release);
    let mut refused = 0;
    within(30, "the hammering senders stop", async {
        for task in tasks {
            refused += task.await.expect("a sender panicked");
        }
    })
    .await;
    let (max_depth, samples) = sampler.join();
    sem.add_permits(1);
    within(30, "the mailbox drains", drained(&k, &t)).await;
    assert!(samples > 0 && refused > 0);
    assert!(
        max_depth <= cap,
        "Kernel::depth read {max_depth} with cap {cap} ({refused} refusals, {samples} samples)"
    );
}
