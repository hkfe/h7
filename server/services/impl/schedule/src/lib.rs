//! The schedule service (plugin API v3 23.5): timers and recurring jobs a
//! plugin owns, kept by the server so they survive a restart and a reload.
//! Plugin `<name>`'s jobs are the log at `svc/schedule/jobs/<name>`
//! ([`store`]); the service folds every such log the first time it is
//! used, then keeps the jobs in memory and writes each change to the log.
//!
//! A [`Clock`] drives firing. A job fires only while its plugin is live
//! ([`Owners::live`]): a stopped, disabled or revoked plugin keeps its jobs
//! and they wait. Runs lost while the server was down or the plugin was off
//! are made up once (`catch_up = once`, with `missed` counting them) or not
//! at all (`skip`). A job whose last run is still going skips the next.
//! Each run of a recurring job is moved by a fixed jitter per job, up to
//! 10 % of its period and at most 60 s, so jobs set together do not all
//! wake at once.

pub mod clock;
pub mod cron;
pub mod store;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard as StdGuard, OnceLock, PoisonError};

use h7_kernel::{Address, AddressError};
use h7_services_api::errors::ScheduleError;
use h7_services_api::pb::schedule as s;
use h7_services_api::rt;
use h7_services_api::schedule::{self, ScheduleService};
use h7_services_host::own_log::append_event;
use h7_services_host::{CallCtx, Hosted};
use h7_store::store::Store;
use tokio::sync::{Mutex, MutexGuard, Notify};

pub use clock::{Clock, FakeClock, SystemClock, Wait};
pub use cron::Cron;
use store::{ADVANCED, CANCELLED, CLEARED, Jobs, SET, log_of};

/// The schema key.
pub const KEY: &str = "schedule";
/// Jobs one plugin may have.
pub const MAX_PER_PLUGIN: usize = 16;
/// Jobs the server keeps in all.
pub const MAX_PER_SERVER: usize = 256;
/// The shortest period of a recurring job.
pub const MIN_PERIOD_MS: u64 = 60_000;
/// The shortest period for a plugin of dev origin.
pub const MIN_DEV_PERIOD_MS: u64 = 5_000;
/// How far ahead an `at` job may be set.
pub const MAX_AHEAD_DAYS: u64 = 366;
/// A job's payload.
pub const MAX_PAYLOAD: usize = 16 * 1024;
/// The most a run is moved by jitter.
pub const MAX_JITTER_MS: u64 = 60_000;
/// How long a run may hold its job before the next one may start. The
/// plugin runtime ends the handler itself at this deadline.
pub const RUN_DEADLINE_MS: u64 = 30_000;
/// The longest the service sleeps, so a plugin that came back is seen
/// even if nobody wakes the service.
pub const POLL_MS: u64 = 60_000;
const DAY_MS: u64 = 86_400_000;
/// Lost runs of a cron job counted one by one; more count as this many.
const MAX_COUNTED: u32 = 100_000;

/// What the service needs from the plugin host.
pub trait Owners: Send + Sync + 'static {
    /// Whether the plugin's jobs may fire now. A stopped, disabled or
    /// revoked plugin's may not. A lazy plugin not loaded yet may: its
    /// firing wakes it.
    fn live(&self, plugin: &str) -> bool;
    /// Whether the plugin's manifest declares the job `[schedule.<name>]`.
    fn declares(&self, plugin: &str, name: &str) -> bool;
    /// Whether the plugin is of dev origin, which may use shorter periods.
    fn dev(&self, plugin: &str) -> bool;
    /// Gives a run to its plugin. The wait ends when the run's handler
    /// does.
    fn fire(&self, fired: s::FiredEvent) -> Wait;
}

/// All plugins' jobs, by plugin.
type All = BTreeMap<String, Jobs>;

pub struct Schedule {
    store: Arc<Store>,
    node: Address,
    /// `svc/schedule`: the actor of the entries the service writes itself.
    at: Address,
    clock: Arc<dyn Clock>,
    /// The plugin host, once it starts. Until then nothing fires and no
    /// job is declared.
    owners: OnceLock<Arc<dyn Owners>>,
    /// Every plugin's jobs, folded from the logs on first use.
    jobs: Mutex<Option<All>>,
    /// The jobs whose run is still going.
    running: Arc<StdMutex<BTreeSet<(String, String)>>>,
    /// Since when each plugin has been seen live. A run due before then
    /// was lost: the server was down or the plugin was off.
    live_since: StdMutex<BTreeMap<String, u64>>,
    wake: Notify,
}

fn lock<T>(m: &StdMutex<T>) -> StdGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Schedule {
    pub fn new(
        store: Arc<Store>,
        node: &Address,
        clock: Arc<dyn Clock>,
    ) -> Result<Schedule, AddressError> {
        Ok(Schedule {
            store,
            node: node.clone(),
            at: node.child("svc", KEY)?,
            clock,
            owners: OnceLock::new(),
            jobs: Mutex::new(None),
            running: Arc::default(),
            live_since: StdMutex::default(),
            wake: Notify::new(),
        })
    }

    /// Gives the service the plugin host. Once only: false when it
    /// already had one.
    pub fn attach(&self, owners: Arc<dyn Owners>) -> bool {
        let set = self.owners.set(owners).is_ok();
        self.wake();
        set
    }

    /// Looks again now: a plugin started, stopped or changed its trust.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// How many runs are still going.
    pub fn running(&self) -> usize {
        lock(&self.running).len()
    }

    /// The jobs, folded from the logs if this is the first use.
    async fn loaded(&self) -> Result<MutexGuard<'_, Option<All>>, rt::ServiceError> {
        let mut guard = self.jobs.lock().await;
        if guard.is_none() {
            *guard = Some(store::fold_all(&self.store, &self.node).await?);
        }
        Ok(guard)
    }

    /// Folds every plugin's jobs now, and says how many there are.
    pub async fn load(&self) -> Result<usize, rt::ServiceError> {
        let guard = self.loaded().await?;
        Ok(guard
            .iter()
            .flat_map(|all| all.values())
            .map(Jobs::len)
            .sum())
    }

    /// A plugin's jobs, by name (for `/plugin`).
    pub async fn jobs_of(&self, plugin: &str) -> Result<Vec<s::Job>, rt::ServiceError> {
        let guard = self.loaded().await?;
        let Some(jobs) = guard.as_ref().and_then(|all| all.get(plugin)) else {
            return Ok(Vec::new());
        };
        Ok(jobs
            .iter()
            .map(|(name, job)| view(plugin, name, job))
            .collect())
    }

    /// Deletes every job of a plugin that was uninstalled. False when it
    /// had none.
    pub async fn clear(&self, plugin: &str) -> Result<bool, rt::ServiceError> {
        let mut guard = self.loaded().await?;
        let all = guard.get_or_insert_with(BTreeMap::new);
        if all.get(plugin).is_none_or(Jobs::is_empty) {
            return Ok(false);
        }
        append_event(
            &self.store,
            &log_of(&self.node, plugin)?,
            &self.at,
            CLEARED,
            &s::JobsClearedEvent {
                reason: "uninstalled".to_owned(),
            },
            None,
            0,
        )
        .await?;
        all.remove(plugin);
        lock(&self.live_since).remove(plugin);
        Ok(true)
    }

    /// When the next job of a live plugin is due, if any.
    pub async fn next_due(&self) -> Result<Option<u64>, rt::ServiceError> {
        let Some(owners) = self.owners.get() else {
            return Ok(None);
        };
        let guard = self.loaded().await?;
        Ok(guard
            .iter()
            .flat_map(|all| all.iter())
            .filter(|(plugin, _)| owners.live(plugin))
            .flat_map(|(plugin, jobs)| {
                jobs.iter()
                    .filter_map(move |(name, job)| due_of(plugin, name, job))
            })
            .min())
    }

    /// Fires every job that is due now, and says how many it started.
    pub async fn fire_due(&self) -> Result<usize, rt::ServiceError> {
        let Some(owners) = self.owners.get().cloned() else {
            return Ok(0);
        };
        let now = self.clock.now_ms();
        let mut guard = self.loaded().await?;
        let all = guard.get_or_insert_with(BTreeMap::new);
        let mut started = 0;
        for (plugin, jobs) in all.iter_mut() {
            if !owners.live(plugin) {
                lock(&self.live_since).remove(plugin);
                continue;
            }
            let since = *lock(&self.live_since).entry(plugin.clone()).or_insert(now);
            let names: Vec<String> = jobs.keys().cloned().collect();
            for name in names {
                let Some(job) = jobs.get(&name) else {
                    continue;
                };
                let spec = job.spec.clone().unwrap_or_default();
                let Ok(when) = When::of(&spec) else {
                    continue;
                };
                let t = when.tally(plugin, &name, job.base_ms, now, since);
                if t.due == 0 {
                    continue;
                }
                let key = (plugin.clone(), name.clone());
                let busy = lock(&self.running).contains(&key);
                let skip = spec.catch_up == Some(s::CatchUp::Skip as i32);
                let run = !busy && !(skip && t.due == t.lost);
                let ev = s::JobAdvancedEvent {
                    name: name.clone(),
                    base_ms: t.next,
                    ran_ms: run.then_some(now),
                };
                append_event(
                    &self.store,
                    &log_of(&self.node, plugin)?,
                    &self.at,
                    ADVANCED,
                    &ev,
                    None,
                    0,
                )
                .await?;
                store::advance(jobs, &ev);
                if run {
                    let fired = s::FiredEvent {
                        plugin: plugin.clone(),
                        name,
                        due_ms: t.last,
                        late_ms: now.saturating_sub(t.last),
                        missed: t.due - 1,
                        payload: spec.payload,
                    };
                    self.start(&owners, key, fired);
                    started += 1;
                }
            }
        }
        Ok(started)
    }

    /// Hands a run to its plugin. The job counts as running until the run
    /// ends or its deadline passes.
    fn start(&self, owners: &Arc<dyn Owners>, key: (String, String), fired: s::FiredEvent) {
        lock(&self.running).insert(key.clone());
        let running = self.running.clone();
        let deadline = self
            .clock
            .sleep_until(self.clock.now_ms().saturating_add(RUN_DEADLINE_MS));
        let run = owners.fire(fired);
        tokio::spawn(async move {
            tokio::select! {
                () = run => {}
                () = deadline => {
                    tracing::warn!(plugin = %key.0, job = %key.1, "a scheduled run passed its deadline");
                }
            }
            lock(&running).remove(&key);
        });
    }

    /// Fires jobs as they come due, until the task is ended. The first
    /// round folds every plugin's jobs from their logs.
    pub async fn run(self: Arc<Self>) {
        loop {
            let next = match self.fire_due().await {
                Ok(_) => self.next_due().await.unwrap_or_else(|e| {
                    tracing::warn!("the schedule could not find its next job: {e}");
                    None
                }),
                Err(e) => {
                    tracing::warn!("the schedule could not fire its jobs: {e}");
                    None
                }
            };
            let now = self.clock.now_ms();
            let until = next.unwrap_or(u64::MAX).min(now.saturating_add(POLL_MS));
            tokio::select! {
                () = self.clock.sleep_until(until) => {}
                () = self.wake.notified() => {}
            }
        }
    }
}

/// When a job runs, read from its spec.
enum When {
    At(u64),
    Every(u64),
    Cron(Cron),
}

/// The runs of a job due by now.
struct Tally {
    /// How many are due.
    due: u32,
    /// How many of those were due before the plugin was seen live.
    lost: u32,
    /// When the last of them was due.
    last: u64,
    /// The next run after them, before jitter. `None`: the job is done.
    next: Option<u64>,
}

impl When {
    /// Its first of `at`, `every_ms` and `cron`; `check` refuses a spec
    /// with more than one.
    fn of(spec: &s::JobSpec) -> Result<When, ScheduleError> {
        let bad = |why: &str| ScheduleError::ScheduleBadSpec {
            why: why.to_owned(),
        };
        if let Some(at) = spec.at {
            return Ok(When::At(at));
        }
        if let Some(every) = spec.every_ms {
            if every == 0 {
                return Err(bad("every_ms is 0"));
            }
            return Ok(When::Every(every));
        }
        match &spec.cron {
            Some(line) => Cron::parse(line).map(When::Cron),
            None => Err(bad("it gives none of at, every_ms and cron")),
        }
    }

    /// The first run of a job set at `now`, before jitter.
    fn first(&self, now: u64) -> Option<u64> {
        match self {
            When::At(at) => Some(*at),
            When::Every(every) => Some(now.saturating_add(*every)),
            When::Cron(cron) => cron.next_after(now),
        }
    }

    /// The run after the one at `base`, before jitter.
    fn next(&self, base: u64) -> Option<u64> {
        match self {
            When::At(_) => None,
            When::Every(every) => Some(base.saturating_add(*every)),
            When::Cron(cron) => cron.next_after(base),
        }
    }

    /// How far the run at `base` is moved.
    fn jitter(&self, plugin: &str, name: &str, base: u64) -> u64 {
        match self {
            When::At(_) => 0,
            When::Every(every) => jitter_ms(plugin, name, *every),
            When::Cron(cron) => cron
                .next_after(base)
                .map_or(0, |after| jitter_ms(plugin, name, after - base)),
        }
    }

    /// The runs due by `now`, from the one at `base`.
    fn tally(&self, plugin: &str, name: &str, base: u64, now: u64, since: u64) -> Tally {
        let count = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
        match self {
            When::Every(every) => {
                let first = base.saturating_add(jitter_ms(plugin, name, *every));
                if first > now {
                    return Tally {
                        due: 0,
                        lost: 0,
                        last: first,
                        next: Some(base),
                    };
                }
                let due = (now - first) / every + 1;
                let lost = if first >= since {
                    0
                } else {
                    due.min((since - 1 - first) / every + 1)
                };
                Tally {
                    due: count(due),
                    lost: count(lost),
                    last: first + (due - 1) * every,
                    next: Some(base.saturating_add(due.saturating_mul(*every))),
                }
            }
            _ => {
                let mut t = Tally {
                    due: 0,
                    lost: 0,
                    last: 0,
                    next: Some(base),
                };
                while let Some(at) = t.next {
                    let due = at + self.jitter(plugin, name, at);
                    if due > now {
                        break;
                    }
                    if t.due == MAX_COUNTED {
                        // Far behind: jump to the first run after now.
                        let mut at = self.next(now.saturating_sub(MAX_JITTER_MS));
                        while let Some(b) = at {
                            if b + self.jitter(plugin, name, b) > now {
                                break;
                            }
                            at = self.next(b);
                        }
                        t.next = at;
                        break;
                    }
                    t.due += 1;
                    if due < since {
                        t.lost += 1;
                    }
                    t.last = due;
                    t.next = self.next(at);
                }
                t
            }
        }
    }
}

/// The fixed jitter of a job with this period: up to 10 % of it, at most
/// [`MAX_JITTER_MS`], spread by the plugin's and the job's names.
pub fn jitter_ms(plugin: &str, name: &str, period_ms: u64) -> u64 {
    let cap = (period_ms / 10).min(MAX_JITTER_MS);
    if cap == 0 {
        return 0;
    }
    // FNV-1a: stable across runs and builds, unlike the std hasher.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in plugin.bytes().chain([0]).chain(name.bytes()) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h % (cap + 1)
}

/// When a job's next run is due, jitter included.
fn due_of(plugin: &str, name: &str, job: &s::JobRecord) -> Option<u64> {
    let when = When::of(job.spec.as_ref()?).ok()?;
    Some(job.base_ms + when.jitter(plugin, name, job.base_ms))
}

fn view(plugin: &str, name: &str, job: &s::JobRecord) -> s::Job {
    s::Job {
        name: name.to_owned(),
        next_ms: due_of(plugin, name, job).unwrap_or(job.base_ms),
        last_ms: job.last_ms,
        runs: job.runs,
    }
}

/// A spec within the limits, and its first run before jitter.
fn check(spec: &s::JobSpec, dev: bool, now: u64) -> Result<u64, ScheduleError> {
    let given = [
        spec.at.is_some(),
        spec.every_ms.is_some(),
        spec.cron.is_some(),
    ]
    .into_iter()
    .filter(|g| *g)
    .count();
    if given != 1 {
        return Err(ScheduleError::ScheduleBadSpec {
            why: format!("it gives {given} of at, every_ms and cron, not one"),
        });
    }
    let size = spec.payload.as_ref().map_or(0, Vec::len);
    if size > MAX_PAYLOAD {
        return Err(ScheduleError::ScheduleLimit {
            what: format!("a payload of {size} bytes"),
            max: MAX_PAYLOAD as u64,
        });
    }
    let when = When::of(spec)?;
    match &when {
        When::At(at) if *at > now.saturating_add(MAX_AHEAD_DAYS * DAY_MS) => {
            return Err(ScheduleError::ScheduleLimit {
                what: format!("a run {} days ahead", (at - now).div_ceil(DAY_MS)),
                max: MAX_AHEAD_DAYS,
            });
        }
        When::Every(every) => {
            let min = if dev {
                MIN_DEV_PERIOD_MS
            } else {
                MIN_PERIOD_MS
            };
            if *every < min {
                return Err(ScheduleError::ScheduleLimit {
                    what: format!("a period of {every} ms is shorter than allowed"),
                    max: min,
                });
            }
        }
        _ => {}
    }
    when.first(now)
        .ok_or_else(|| ScheduleError::ScheduleBadSpec {
            why: "the cron line never runs".to_owned(),
        })
}

/// The caller's plugin.
fn owner(ctx: &CallCtx) -> Result<String, ScheduleError> {
    ctx.plugin_name()
        .map(str::to_owned)
        .ok_or_else(|| ScheduleError::ScheduleNoOwner {
            caller: ctx.caller().to_string(),
        })
}

fn other(e: rt::ServiceError) -> ScheduleError {
    ScheduleError::Other(e)
}

impl ScheduleService<CallCtx> for Schedule {
    fn set<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: s::SetRequest,
    ) -> rt::BoxFuture<'a, Result<s::SetReply, ScheduleError>> {
        Box::pin(async move {
            let plugin = owner(ctx)?;
            let owners = self.owners.get();
            if !owners.is_some_and(|o| o.declares(&plugin, &req.name)) {
                return Err(ScheduleError::ScheduleUndeclared { name: req.name });
            }
            let spec = req.spec.unwrap_or_default();
            let dev = owners.is_some_and(|o| o.dev(&plugin));
            let now = self.clock.now_ms();
            let base = check(&spec, dev, now)?;
            let mut guard = self.loaded().await.map_err(other)?;
            let all = guard.get_or_insert_with(BTreeMap::new);
            let old = all.get(&plugin).and_then(|jobs| jobs.get(&req.name));
            // A plugin sets its jobs each time it loads: the same spec
            // keeps the job, so a reload does not push its next run away.
            if let Some(job) = old.filter(|job| job.spec.as_ref() == Some(&spec)) {
                return Ok(s::SetReply {
                    job: Some(view(&plugin, &req.name, job)),
                });
            }
            if old.is_none() {
                let mine = all.get(&plugin).map_or(0, Jobs::len);
                if mine >= MAX_PER_PLUGIN {
                    return Err(ScheduleError::ScheduleLimit {
                        what: format!("{} jobs for one plugin", mine + 1),
                        max: MAX_PER_PLUGIN as u64,
                    });
                }
                let total: usize = all.values().map(Jobs::len).sum();
                if total >= MAX_PER_SERVER {
                    return Err(ScheduleError::ScheduleLimit {
                        what: format!("{} jobs on this server", total + 1),
                        max: MAX_PER_SERVER as u64,
                    });
                }
            }
            append_event(
                &self.store,
                &log_of(&self.node, &plugin).map_err(other)?,
                ctx.caller(),
                SET,
                &s::JobSetEvent {
                    name: req.name.clone(),
                    spec: Some(spec.clone()),
                    base_ms: base,
                },
                Some(ctx.trace()),
                ctx.taint().bits(),
            )
            .await
            .map_err(other)?;
            let job = s::JobRecord {
                spec: Some(spec),
                base_ms: base,
                last_ms: None,
                runs: 0,
            };
            let shown = view(&plugin, &req.name, &job);
            all.entry(plugin).or_default().insert(req.name, job);
            drop(guard);
            self.wake();
            Ok(s::SetReply { job: Some(shown) })
        })
    }

    fn cancel<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: s::CancelRequest,
    ) -> rt::BoxFuture<'a, Result<s::CancelReply, ScheduleError>> {
        Box::pin(async move {
            let plugin = owner(ctx)?;
            let mut guard = self.loaded().await.map_err(other)?;
            let all = guard.get_or_insert_with(BTreeMap::new);
            let Some(jobs) = all.get_mut(&plugin).filter(|j| j.contains_key(&req.name)) else {
                return Ok(s::CancelReply { cancelled: false });
            };
            append_event(
                &self.store,
                &log_of(&self.node, &plugin).map_err(other)?,
                ctx.caller(),
                CANCELLED,
                &s::JobCancelledEvent {
                    name: req.name.clone(),
                },
                Some(ctx.trace()),
                ctx.taint().bits(),
            )
            .await
            .map_err(other)?;
            jobs.remove(&req.name);
            drop(guard);
            self.wake();
            Ok(s::CancelReply { cancelled: true })
        })
    }

    fn list<'a>(
        &'a self,
        ctx: &'a CallCtx,
        _req: s::ListRequest,
    ) -> rt::BoxFuture<'a, Result<s::ListReply, ScheduleError>> {
        Box::pin(async move {
            let plugin = owner(ctx)?;
            Ok(s::ListReply {
                jobs: self.jobs_of(&plugin).await.map_err(other)?,
            })
        })
    }
}

impl Hosted for Schedule {
    fn key(&self) -> &'static str {
        KEY
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        schedule::dispatch(self, ctx, method, args)
    }
}
