//! One function per measurement. Every phase builds its own store
//! directory, runtime and gateway and drops them when it ends, so phases
//! do not skew each other. Memory phases run in a child process so the
//! earlier phases do not inflate its RSS.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures::StreamExt;
use serde_json::{Map, Value, json};
use spike_core::{Address, LogStore, Runtime};
use spike_gateway::Gateway;
use spike_store::FileStore;
use tokio::io::AsyncBufReadExt;

use crate::rig::{self, ActorStore, BenchHandler, Kind, PublishingStore, WINDOW};
use crate::stats::{self, ms, nanos, us};

pub type Res = Map<String, Value>;

/// Line prefix a child process prints its results after.
const CHILD_RESULT: &str = "CHILD-RESULT ";
/// Line prefix the startup child prints once the gateway listens.
const LISTENING: &str = "LISTENING ";
/// How long a memory child may run before the bench gives up on it.
const CHILD_TIMEOUT: Duration = Duration::from_secs(600);

/// What every phase needs to know.
pub struct Ctx {
    pub kind: Kind,
    pub quick: bool,
    pub fixture: PathBuf,
    pub work: PathBuf,
}

impl Ctx {
    /// `full` normally, `quick` in quick mode.
    pub fn n(&self, full: usize, quick: usize) -> usize {
        if self.quick { quick } else { full }
    }

    fn dir(&self, name: &str) -> anyhow::Result<PathBuf> {
        rig::subdir(&self.work, name)
    }
}

fn put(res: &mut Res, key: &str, v: impl Into<Value>) {
    res.insert(key.to_owned(), v.into());
}

/// Counts recorded in `meta.counts`, so a result file says what it ran.
pub fn counts(ctx: &Ctx) -> Value {
    json!({
        "local_msg_warmup": ctx.n(10_000, 100),
        "local_msg_iters": ctx.n(1_000_000, 2_000),
        "send_probe_warmup": ctx.n(50, 5),
        "send_probe_samples": ctx.n(500, 20),
        "send_concurrent_rounds": ctx.n(100, 5),
        "syncs_tasks": SYNC_TASKS,
        "syncs_windows": sync_windows(ctx),
        "wake_threads": ctx.n(200, 5),
        "wake_entries": ctx.n(2_000, 200),
        "cold_threads": ctx.n(100_000, 1_000),
        "warm_threads": ctx.n(10_000, 200),
        "reconnect_first": ctx.n(1_000, 50),
        "reconnect_more": ctx.n(100, 5),
        "startup_threads": ctx.n(100_000, 1_000),
        "startup_runs": ctx.n(5, 2),
    })
}

/// A store, gateway and runtime wired like the real pipeline, with the
/// bench handler answering sends over the gateway pipe.
struct Rig {
    fs: FileStore,
    gw: Gateway,
    rt: Arc<dyn Runtime>,
    handler: Arc<BenchHandler>,
    pipe: String,
    server: tokio::task::JoinHandle<anyhow::Result<()>>,
}

impl Rig {
    fn new(ctx: &Ctx, tag: &str) -> anyhow::Result<Rig> {
        let fs = FileStore::open(&ctx.dir(tag)?, WINDOW)?;
        let gw = Gateway::new(Arc::new(fs.clone()));
        let store = Arc::new(PublishingStore {
            fs: fs.clone(),
            gw: gw.clone(),
        });
        let rt = rig::runtime(ctx.kind, store);
        let handler = Arc::new(BenchHandler::new(rt.clone()));
        gw.set_handler(handler.clone());
        let pipe = rig::pipe_name(tag);
        let server = tokio::spawn({
            let (gw, pipe) = (gw.clone(), pipe.clone());
            async move { gw.serve_pipe(&pipe).await }
        });
        Ok(Rig {
            fs,
            gw,
            rt,
            handler,
            pipe,
            server,
        })
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// `local_msg_us_*`: ping round trips to one live actor. The `Runtime`
/// trait has no actor-to-actor send, so this is bench task to actor and
/// back over the runtime's real path: an upper bound on actor-to-actor.
/// The measuring task runs on a tokio worker (see `main`), not on the
/// `block_on` thread, so no cross-thread wake back is timed.
pub async fn local(ctx: &Ctx, res: &mut Res) -> anyhow::Result<()> {
    let fs = FileStore::open(&ctx.dir("local")?, WINDOW)?;
    let rt = rig::runtime(ctx.kind, Arc::new(fs));
    let a = rig::addr("local", 0);
    rt.ensure(&a).await?;
    for _ in 0..ctx.n(10_000, 100) {
        rig::ping(&*rt, &a).await?;
    }
    let iters = ctx.n(1_000_000, 2_000);
    let mut samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t = Instant::now();
        rig::ping(&*rt, &a).await?;
        samples.push(nanos(t.elapsed()));
    }
    let s = stats::summarize(samples)?;
    put(res, "local_msg_us_p50", us(s.p50));
    put(res, "local_msg_us_p99", us(s.p99));
    put(res, "local_msg_us_mean", s.mean / 1e3);
    put(res, "local_msg_iters", s.n);
    rt.park(&a).await?;
    Ok(())
}

/// `send_accepted_ms_*_{n}`: a client `CALL` over the pipe to the reply
/// carrying the seq, while `n` threads replay a fixture at 10x through
/// their actors' mailboxes and a watcher drains every delta.
pub async fn send_accepted(ctx: &Ctx, n: usize, res: &mut Res) -> anyhow::Result<()> {
    let p = Rig::new(ctx, &format!("send-{n}"))?;
    let mut watcher = rig::connect(&p.pipe).await?;
    let sub = watcher.subscribe("**", 0, 0).await?;
    anyhow::ensure!(sub.epoch == p.gw.epoch(), "watcher got a foreign epoch");
    let watched = Arc::new(AtomicU64::new(0));
    let watch = tokio::spawn({
        let watched = watched.clone();
        async move {
            while watcher.next_delta().await.is_ok() {
                watched.fetch_add(1, Ordering::Relaxed);
            }
        }
    });

    let busy: Vec<Address> = (0..n).map(|i| rig::addr("busy", i)).collect();
    for a in &busy {
        p.rt.ensure(a).await?;
    }
    let stop = Arc::new(AtomicBool::new(false));
    // Stops the load tasks on every exit, an early `?` included.
    let _stop_on_exit = StopOnDrop(stop.clone());
    let load_store = Arc::new(ActorStore::new(p.rt.clone()));
    let loads: Vec<_> = busy
        .iter()
        .cloned()
        .map(|a| {
            let (stop, store, fixture) = (stop.clone(), load_store.clone(), ctx.fixture.clone());
            tokio::spawn(async move {
                let mut loops = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    spike_fakeback::replay(&fixture, &a, &*store, 10.0).await?;
                    loops += 1;
                }
                anyhow::Ok(loops)
            })
        })
        .collect();

    let mut probe = rig::connect(&p.pipe).await?;
    let warmup = ctx.n(50, 5);
    let count = ctx.n(500, 20);
    let mut samples = Vec::with_capacity(count);
    for i in 0..warmup + count {
        let to = &busy[i % n];
        let call = json!({ "send": to.to_string(), "text": "probe" });
        let t = Instant::now();
        let reply = probe.call(&call).await?;
        let took = nanos(t.elapsed());
        anyhow::ensure!(
            reply["seq"].as_u64().is_some(),
            "reply without seq: {reply}"
        );
        if i >= warmup {
            samples.push(took);
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let s = stats::summarize(samples)?;
    put(res, &format!("send_accepted_ms_p50_{n}"), ms(s.p50));
    put(res, &format!("send_accepted_ms_p99_{n}"), ms(s.p99));
    put(res, &format!("send_accepted_ms_mean_{n}"), s.mean / 1e6);

    if n > 1 {
        let conc = concurrent_probe(ctx, &p.pipe, &busy).await?;
        put(
            res,
            &format!("send_accepted_concurrent_ms_p50_{n}"),
            ms(conc.p50),
        );
        put(
            res,
            &format!("send_accepted_concurrent_ms_p99_{n}"),
            ms(conc.p99),
        );
    }

    stop.store(true, Ordering::Relaxed);
    let mut loops = 0;
    for l in loads {
        loops += l.await??;
    }
    watch.abort();
    put(
        res,
        &format!("send_busy_retries_{n}"),
        p.handler.busy_retries.load(Ordering::Relaxed),
    );
    put(
        res,
        &format!("send_load_busy_retries_{n}"),
        load_store.busy_retries.load(Ordering::Relaxed),
    );
    put(res, &format!("send_load_replays_{n}"), loops);
    put(
        res,
        &format!("send_watched_deltas_{n}"),
        watched.load(Ordering::Relaxed),
    );
    for a in &busy {
        p.rt.park(a).await?;
    }
    Ok(())
}

/// Sets its flag when dropped.
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// `n` clients on `n` connections, each sending to its own busy thread at
/// the same time.
async fn concurrent_probe(
    ctx: &Ctx,
    pipe: &str,
    busy: &[Address],
) -> anyhow::Result<stats::Summary> {
    let rounds = ctx.n(100, 5);
    let mut clients = Vec::new();
    for a in busy {
        let mut c = rig::connect(pipe).await?;
        let to = a.to_string();
        clients.push(tokio::spawn(async move {
            let mut out = Vec::with_capacity(rounds);
            for _ in 0..rounds {
                let call = json!({ "send": to, "text": "probe" });
                let t = Instant::now();
                c.call(&call).await?;
                out.push(nanos(t.elapsed()));
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            anyhow::Ok(out)
        }));
    }
    let mut samples = Vec::new();
    for c in clients {
        samples.extend(c.await??);
    }
    stats::summarize(samples)
}

/// Tasks sending in the `syncs` burst, one thread each.
const SYNC_TASKS: usize = 10;

/// Sync windows the `syncs` burst lasts at least.
fn sync_windows(ctx: &Ctx) -> usize {
    ctx.n(20, 4)
}

/// `syncs_on_send_path`: fsyncs during a burst of sends, per send. The
/// burst is time-bounded (every task sends until `sync_windows` windows
/// have passed), so the background syncer ticks inside it:
/// `syncs_in_burst > 0` shows it ran, `syncs_per_window` how often, and a
/// tiny `syncs_on_send_path` that no send waited for one.
pub async fn syncs(ctx: &Ctx, res: &mut Res) -> anyhow::Result<()> {
    let p = Rig::new(ctx, "syncs")?;
    let threads: Vec<Address> = (0..SYNC_TASKS).map(|i| rig::addr("syncs", i)).collect();
    for a in &threads {
        p.rt.ensure(a).await?;
    }
    let length = WINDOW * u32::try_from(sync_windows(ctx))?;
    let before = p.fs.syncs();
    let t = Instant::now();
    let until = t + length;
    let mut jobs = Vec::new();
    for a in &threads {
        let (rt, a) = (p.rt.clone(), a.clone());
        jobs.push(tokio::spawn(async move {
            let mut sent = 0u64;
            while Instant::now() < until {
                rig::send_text(&*rt, &a, "burst").await?;
                sent += 1;
            }
            anyhow::Ok(sent)
        }));
    }
    let mut sends = 0u64;
    for j in jobs {
        sends += j.await??;
    }
    let burst = t.elapsed();
    let during = p.fs.syncs() - before;
    anyhow::ensure!(sends > 0, "the burst sent nothing");
    let windows = burst.as_secs_f64() / WINDOW.as_secs_f64();
    put(res, "syncs_on_send_path", during as f64 / sends as f64);
    put(res, "syncs_in_burst", during);
    put(res, "syncs_per_window", during as f64 / windows);
    put(res, "burst_windows", windows);
    put(res, "burst_sends", sends);
    put(res, "burst_ms", ms(nanos(burst)));
    for a in &threads {
        p.rt.park(a).await?;
    }
    p.fs.flush_all().await?;
    Ok(())
}

/// `wake_cold_ms_*`: the first send to a thread whose log has `entries`
/// entries and nothing in memory (spawn, verified scan, append). "Cold"
/// means not in H7's memory: `plant` just wrote the files, so they are
/// still in the OS page cache and no disk read is timed.
pub async fn wake(ctx: &Ctx, res: &mut Res) -> anyhow::Result<()> {
    let n = ctx.n(200, 5);
    let entries = ctx.n(2_000, 200);
    let fs = FileStore::open(&ctx.dir("wake")?, WINDOW)?;
    let threads: Vec<Address> = (0..n).map(|i| rig::addr("wake", i)).collect();
    rig::plant(&fs, &threads, rig::template(entries).await?).await?;
    let rt = rig::runtime(ctx.kind, Arc::new(fs.clone()));

    let mut first = Vec::with_capacity(n);
    for a in &threads {
        let t = Instant::now();
        let (seq, _) = rig::send_text(&*rt, a, "wake").await?;
        first.push(nanos(t.elapsed()));
        anyhow::ensure!(seq == entries as u64 + 1, "{a}: woke at seq {seq}");
    }
    let s = stats::summarize(first)?;
    put(res, "wake_cold_ms_p50", ms(s.p50));
    put(res, "wake_cold_ms_p99", ms(s.p99));

    // Park and evict, then wake again: a wake after a park.
    fs.flush_all().await?;
    let mut evicted = 0;
    for a in &threads {
        rt.park(a).await?;
        evicted += usize::from(fs.evict(a));
    }
    let mut again = Vec::with_capacity(n);
    for a in &threads {
        let t = Instant::now();
        rig::send_text(&*rt, a, "wake again").await?;
        again.push(nanos(t.elapsed()));
    }
    let s = stats::summarize(again)?;
    put(res, "wake_recold_ms_p50", ms(s.p50));
    put(res, "wake_recold_ms_p99", ms(s.p99));
    put(res, "wake_recold_evicted", evicted);
    for a in &threads {
        rt.park(a).await?;
    }
    fs.flush_all().await?;
    Ok(())
}

/// `reconnect_*`: what a client that saw the first `first` sends must
/// fetch after `more` further sends.
///
/// `reconnect_entries` is the store's `since` over the server's own head
/// at disconnect time, called in-process: it checks that `since` returns
/// exactly the missed tail (hash-verified) and is `more` by construction.
/// It does not go over the wire. Wire catch-up is measured only by
/// `reconnect_deltas` (gateway props changed since the version the client
/// last saw) against `reconnect_deltas_full` (a fresh subscribe).
pub async fn reconnect(ctx: &Ctx, res: &mut Res) -> anyhow::Result<()> {
    let p = Rig::new(ctx, "reconnect")?;
    let r = rig::addr("reconnect", 0);
    let pattern = "thread/reconnect-0/**";
    let (first, more) = (ctx.n(1_000, 50), ctx.n(100, 5));
    for _ in 0..first {
        rig::send_text(&*p.rt, &r, "before").await?;
    }
    let mut c = rig::connect(&p.pipe).await?;
    let sub = c.subscribe(pattern, 0, 0).await?;
    let mut last = sub.seq;
    for _ in 0..sub.count {
        last = last.max(c.next_delta().await?.seq);
    }
    let (seen_seq, seen_hash) = p.fs.head(&r).await?;
    drop(c);

    for _ in 0..more {
        rig::send_text(&*p.rt, &r, "after").await?;
    }
    // The log: entries after the last one seen, checked against its hash.
    let missed = p.fs.since(&r, seen_seq, seen_hash).await?;
    let (total, _) = p.fs.head(&r).await?;
    put(res, "reconnect_entries", missed.len());
    put(res, "reconnect_total", total);
    // The gateway: props changed since the last version seen, vs all.
    let mut c = rig::connect(&p.pipe).await?;
    let resumed = c.subscribe(pattern, last, sub.epoch).await?;
    let mut c = rig::connect(&p.pipe).await?;
    let full = c.subscribe(pattern, 0, 0).await?;
    put(res, "reconnect_deltas", resumed.count);
    put(res, "reconnect_deltas_full", full.count);
    p.rt.park(&r).await?;
    p.fs.flush_all().await?;
    Ok(())
}

/// Runs this binary as `--child <which>` and returns the object it prints.
async fn child(ctx: &Ctx, which: &str, extra: &[&str]) -> anyhow::Result<Res> {
    let mut cmd = tokio::process::Command::new(std::env::current_exe()?);
    cmd.args(["--child", which, "--runtime", ctx.kind.name(), "--work"])
        .arg(ctx.dir(which)?)
        .args(extra)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    if ctx.quick {
        cmd.arg("--quick");
    }
    // A wedged child fails the run instead of hanging it (kill_on_drop
    // ends the child when the timeout drops the future).
    let out = tokio::time::timeout(CHILD_TIMEOUT, cmd.output())
        .await
        .map_err(|_| anyhow::anyhow!("child {which} timed out after {CHILD_TIMEOUT:?}"))??;
    let stdout = String::from_utf8_lossy(&out.stdout);
    anyhow::ensure!(
        out.status.success(),
        "child {which} failed: {}\n{stdout}",
        out.status
    );
    let line = stdout
        .lines()
        .find_map(|l| l.strip_prefix(CHILD_RESULT))
        .ok_or_else(|| anyhow::anyhow!("child {which} printed no result:\n{stdout}"))?;
    match serde_json::from_str(line)? {
        Value::Object(m) => Ok(m),
        other => anyhow::bail!("child {which} printed {other}"),
    }
}

/// `cold_threads`, `rss_mb_cold` (child process).
pub async fn cold(ctx: &Ctx, res: &mut Res) -> anyhow::Result<()> {
    res.extend(child(ctx, "cold", &[]).await?);
    Ok(())
}

/// `warm_kb_per_thread` (child process).
pub async fn warm(ctx: &Ctx, res: &mut Res) -> anyhow::Result<()> {
    res.extend(child(ctx, "warm", &[]).await?);
    Ok(())
}

fn kb_to_mb(kb: u64) -> f64 {
    kb as f64 / 1024.0
}

/// Child: ensure, park and evict `n` threads with a one-entry log each,
/// then read RSS.
pub async fn child_cold(ctx: &Ctx) -> anyhow::Result<Res> {
    let n = ctx.n(100_000, 1_000);
    let fs = FileStore::open(&ctx.work, WINDOW)?;
    let threads: Vec<Address> = (0..n).map(|i| rig::addr("cold", i)).collect();
    rig::plant(&fs, &threads, rig::template(1).await?).await?;
    let rt = rig::runtime(ctx.kind, Arc::new(fs.clone()));
    let before = rig::rss_kb();
    let (cycled, errors, evicted) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
    let t = Instant::now();
    futures::stream::iter(&threads)
        .for_each_concurrent(256, |a| {
            let (rt, fs) = (&rt, &fs);
            let (cycled, errors, evicted) = (&cycled, &errors, &evicted);
            async move {
                let ok = rt.ensure(a).await.is_ok() && rt.park(a).await.is_ok();
                if ok {
                    cycled.fetch_add(1, Ordering::Relaxed);
                } else {
                    errors.fetch_add(1, Ordering::Relaxed);
                }
                if fs.evict(a) {
                    evicted.fetch_add(1, Ordering::Relaxed);
                }
            }
        })
        .await;
    let took = t.elapsed();
    let after = rig::rss_kb();
    let mut out = Res::new();
    put(&mut out, "cold_threads", cycled.load(Ordering::Relaxed));
    put(&mut out, "cold_errors", errors.load(Ordering::Relaxed));
    put(&mut out, "cold_evicted", evicted.load(Ordering::Relaxed));
    put(&mut out, "cold_live_after", rt.live());
    put(&mut out, "cold_store_loaded_after", fs.loaded_threads());
    put(&mut out, "cold_ms", ms(nanos(took)));
    let ((after_t, after_u), (before_t, _)) = (after.unwrap_or((0, 0)), before.unwrap_or((0, 0)));
    put(&mut out, "rss_mb_cold", kb_to_mb(after_t));
    put(&mut out, "rss_mb_cold_untrimmed", kb_to_mb(after_u));
    put(&mut out, "rss_mb_cold_before", kb_to_mb(before_t));
    put(
        &mut out,
        "cold_bytes_per_thread",
        (after_t as f64 - before_t as f64) * 1024.0 / n as f64,
    );
    Ok(out)
}

/// Child: RSS before and after `n` live idle actors.
pub async fn child_warm(ctx: &Ctx) -> anyhow::Result<Res> {
    let n = ctx.n(10_000, 200);
    let fs = FileStore::open(&ctx.work, WINDOW)?;
    let rt = rig::runtime(ctx.kind, Arc::new(fs.clone()));
    let threads: Vec<Address> = (0..n).map(|i| rig::addr("warm", i)).collect();
    let before = rig::rss_kb();
    let errors = AtomicU64::new(0);
    futures::stream::iter(&threads)
        .for_each_concurrent(256, |a| {
            let (rt, errors) = (&rt, &errors);
            async move {
                if rt.ensure(a).await.is_err() {
                    errors.fetch_add(1, Ordering::Relaxed);
                }
            }
        })
        .await;
    let after = rig::rss_kb();
    let mut out = Res::new();
    let ((after_t, after_u), (before_t, before_u)) =
        (after.unwrap_or((0, 0)), before.unwrap_or((0, 0)));
    put(
        &mut out,
        "warm_kb_per_thread",
        (after_t as f64 - before_t as f64) / n as f64,
    );
    put(
        &mut out,
        "warm_kb_per_thread_untrimmed",
        (after_u as f64 - before_u as f64) / n as f64,
    );
    put(&mut out, "warm_threads", rt.live());
    put(&mut out, "warm_errors", errors.load(Ordering::Relaxed));
    Ok(out)
}

/// Prints a child's result line.
pub fn print_child(out: &Res) {
    println!("{CHILD_RESULT}{}", Value::Object(out.clone()));
}

/// `startup_ms`: spawning `--child startup` over a directory of `n`
/// thread files until it prints that the gateway listens. Median of a
/// few runs; `startup_scan_ms` adds the eager scan of every file.
///
/// The lazy child never touches a thread file, so `startup_ms` does not
/// depend on `n`: it is process spawn, tokio init, store open and bind.
/// It is not like for like with 0.5's startup (which loaded every
/// thread); `startup_scan_ms` is the closer comparison.
pub async fn startup(ctx: &Ctx, res: &mut Res) -> anyhow::Result<()> {
    let n = ctx.n(100_000, 1_000);
    let dir = ctx.dir("startup")?;
    {
        let fs = FileStore::open(&dir, WINDOW)?;
        let threads: Vec<Address> = (0..n).map(|i| rig::addr("startup", i)).collect();
        rig::plant(&fs, &threads, rig::template(1).await?).await?;
    }
    // Let the dropped store's syncer let go of the directory lock.
    tokio::time::sleep(WINDOW * 2).await;
    let runs = ctx.n(5, 2);
    let mut lazy = Vec::with_capacity(runs);
    let mut eager = Vec::with_capacity(runs);
    for _ in 0..runs {
        lazy.push(spawn_until_listening(ctx, &dir, false).await?);
        eager.push(spawn_until_listening(ctx, &dir, true).await?);
    }
    put(res, "startup_ms", ms(stats::median(lazy)?));
    put(res, "startup_scan_ms", ms(stats::median(eager)?));
    put(res, "startup_threads", n);
    Ok(())
}

async fn spawn_until_listening(ctx: &Ctx, dir: &Path, scan: bool) -> anyhow::Result<u64> {
    let mut cmd = tokio::process::Command::new(std::env::current_exe()?);
    cmd.args(["--child", "startup", "--runtime", ctx.kind.name(), "--work"])
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    if scan {
        cmd.arg("--scan");
    }
    let t = Instant::now();
    let mut proc = cmd.spawn()?;
    let stdout = proc
        .stdout
        .take()
        .ok_or_else(|| anyhow::anyhow!("no child stdout"))?;
    let mut lines = tokio::io::BufReader::new(stdout).lines();
    let took = loop {
        let line = tokio::time::timeout(Duration::from_secs(120), lines.next_line())
            .await??
            .ok_or_else(|| anyhow::anyhow!("startup child exited before listening"))?;
        if line.starts_with(LISTENING) {
            break nanos(t.elapsed());
        }
    };
    proc.kill().await?;
    Ok(took)
}

/// Child: open the store, build the runtime and gateway, bind, say so,
/// then wait to be killed.
pub async fn child_startup(ctx: &Ctx, scan: bool) -> anyhow::Result<()> {
    let fs = FileStore::open(&ctx.work, WINDOW)?;
    if scan {
        fs.scan_heads()?;
    }
    let gw = Gateway::new(Arc::new(fs.clone()));
    let store = Arc::new(PublishingStore {
        fs: fs.clone(),
        gw: gw.clone(),
    });
    let rt = rig::runtime(ctx.kind, store);
    gw.set_handler(Arc::new(BenchHandler::new(rt)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn({
        let gw = gw.clone();
        async move { gw.serve_ws_listener(listener).await }
    });
    {
        use std::io::Write as _;
        let mut out = std::io::stdout().lock();
        writeln!(out, "{LISTENING}{port}")?;
        out.flush()?;
    }
    std::future::pending::<()>().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_on_drop_sets_the_flag_on_an_early_return() {
        fn bail_early(stop: &Arc<AtomicBool>) -> anyhow::Result<()> {
            let _guard = StopOnDrop(stop.clone());
            anyhow::bail!("probe failed")
        }
        let stop = Arc::new(AtomicBool::new(false));
        assert!(bail_early(&stop).is_err());
        assert!(
            stop.load(Ordering::Relaxed),
            "load tasks would keep running"
        );
    }

    #[test]
    fn sync_burst_spans_several_windows() {
        let ctx = Ctx {
            kind: Kind::Ractor,
            quick: true,
            fixture: PathBuf::new(),
            work: PathBuf::new(),
        };
        assert!(sync_windows(&ctx) >= 4);
    }
}
