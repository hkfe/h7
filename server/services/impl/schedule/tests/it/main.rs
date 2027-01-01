#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use h7_identity::Level;
use h7_services_api::pb::schedule as s;
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted};
use h7_store::store::Store;
use h7_svc_schedule::{
    Cron, FakeClock, MAX_JITTER_MS, MAX_PER_PLUGIN, MAX_PER_SERVER, Owners, Schedule, Wait,
    jitter_ms,
};
use prost::Message;
use tokio::sync::Notify;

const MIN: u64 = 60_000;
const HOUR: u64 = 60 * MIN;
const DAY: u64 = 24 * HOUR;
/// 2027-01-04T00:00:00Z, a Monday.
const MONDAY: u64 = 1_799_020_800_000;

#[derive(Default)]
struct Plugin {
    live: bool,
    dev: bool,
}

/// The plugin host, as the schedule sees it: every plugin declares every
/// name except `secret`, and a run ends at once unless runs are held.
#[derive(Default)]
struct FakeOwners {
    plugins: Mutex<BTreeMap<String, Plugin>>,
    fired: Mutex<Vec<s::FiredEvent>>,
    hold: Mutex<Option<Arc<Notify>>>,
    /// Told each time a run starts.
    on_fire: Notify,
}

impl FakeOwners {
    fn new(live: &[&str]) -> Arc<FakeOwners> {
        let owners = FakeOwners::default();
        for p in live {
            owners.put(p, true, false);
        }
        Arc::new(owners)
    }

    fn put(&self, plugin: &str, live: bool, dev: bool) {
        self.plugins
            .lock()
            .unwrap()
            .insert(plugin.to_owned(), Plugin { live, dev });
    }

    fn fired(&self) -> Vec<s::FiredEvent> {
        std::mem::take(&mut *self.fired.lock().unwrap())
    }
}

impl Owners for FakeOwners {
    fn live(&self, plugin: &str) -> bool {
        self.plugins
            .lock()
            .unwrap()
            .get(plugin)
            .is_some_and(|p| p.live)
    }

    fn declares(&self, plugin: &str, name: &str) -> bool {
        self.plugins.lock().unwrap().contains_key(plugin) && name != "secret"
    }

    fn dev(&self, plugin: &str) -> bool {
        self.plugins
            .lock()
            .unwrap()
            .get(plugin)
            .is_some_and(|p| p.dev)
    }

    fn fire(&self, fired: s::FiredEvent) -> Wait {
        self.fired.lock().unwrap().push(fired);
        self.on_fire.notify_one();
        let hold = self.hold.lock().unwrap().clone();
        Box::pin(async move {
            if let Some(hold) = hold {
                hold.notified().await;
            }
        })
    }
}

struct Rig {
    env: TestEnv,
    store: Arc<Store>,
    clock: Arc<FakeClock>,
    owners: Arc<FakeOwners>,
    svc: Arc<Schedule>,
}

impl Rig {
    fn new(live: &[&str]) -> Rig {
        let env = TestEnv::new();
        let store = env.store();
        let clock = FakeClock::new(MONDAY);
        let owners = FakeOwners::new(live);
        let svc = Rig::open(&env, &store, &clock, &owners);
        Rig {
            env,
            store,
            clock,
            owners,
            svc,
        }
    }

    fn open(
        env: &TestEnv,
        store: &Arc<Store>,
        clock: &Arc<FakeClock>,
        owners: &Arc<FakeOwners>,
    ) -> Arc<Schedule> {
        let svc = Schedule::new(store.clone(), &env.node, clock.clone()).unwrap();
        assert!(svc.attach(owners.clone()));
        Arc::new(svc)
    }

    /// Waits until no run is still going. A run's task ends on its own
    /// thread.
    async fn idle(&self) {
        for _ in 0..100_000 {
            if self.svc.running() == 0 {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("a run is still going");
    }

    /// A new service over the same store, as after a restart.
    fn restart(&mut self) {
        self.svc = Rig::open(&self.env, &self.store, &self.clock, &self.owners);
    }

    fn plugin(&self, name: &str) -> CallCtx {
        self.env.ctx(
            &format!("plugin/{name}"),
            self.env.limits(Level::I1, &["*"], false),
        )
    }

    async fn set(&self, plugin: &str, name: &str, spec: s::JobSpec) -> Result<s::Job, String> {
        call::<s::SetReply>(
            &self.svc,
            &self.plugin(plugin),
            "set",
            s::SetRequest {
                name: name.into(),
                spec: Some(spec),
            },
        )
        .await
        .map(|r| r.job.unwrap())
    }

    async fn list(&self, plugin: &str) -> Vec<s::Job> {
        call::<s::ListReply>(&self.svc, &self.plugin(plugin), "list", s::ListRequest {})
            .await
            .unwrap()
            .jobs
    }

    async fn fire(&self) -> Vec<s::FiredEvent> {
        self.svc.fire_due().await.unwrap();
        self.owners.fired()
    }
}

async fn call<R: Message + Default>(
    svc: &Schedule,
    ctx: &CallCtx,
    method: &str,
    req: impl Message,
) -> Result<R, String> {
    unary(svc.dispatch(ctx, method, &req.encode_to_vec()))
        .await
        .map(|b| R::decode(b.as_slice()).unwrap())
        .map_err(|e| e.code)
}

fn every(ms: u64) -> s::JobSpec {
    s::JobSpec {
        every_ms: Some(ms),
        ..Default::default()
    }
}

fn skip(mut spec: s::JobSpec) -> s::JobSpec {
    spec.catch_up = Some(s::CatchUp::Skip as i32);
    spec
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_runs_on_its_period_with_its_payload() {
    let rig = Rig::new(&["notes"]);
    let mut spec = every(HOUR);
    spec.payload = Some(b"tickets".to_vec());
    let job = rig.set("notes", "refresh", spec).await.unwrap();
    let jitter = jitter_ms("notes", "refresh", HOUR);
    assert_eq!(job.next_ms, MONDAY + HOUR + jitter);
    assert_eq!((job.runs, job.last_ms), (0, None));
    assert!(rig.fire().await.is_empty(), "not due yet");
    rig.clock.set(job.next_ms - 1);
    assert!(rig.fire().await.is_empty(), "a ms early");
    rig.clock.set(job.next_ms);
    let fired = rig.fire().await;
    assert_eq!(fired.len(), 1);
    let f = &fired[0];
    assert_eq!((f.plugin.as_str(), f.name.as_str()), ("notes", "refresh"));
    assert_eq!((f.due_ms, f.late_ms, f.missed), (job.next_ms, 0, 0));
    assert_eq!(f.payload.as_deref(), Some(&b"tickets"[..]));
    let listed = rig.list("notes").await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].runs, 1);
    assert_eq!(listed[0].last_ms, Some(job.next_ms));
    assert_eq!(listed[0].next_ms, job.next_ms + HOUR, "the grid holds");
    assert!(rig.fire().await.is_empty(), "once per run");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_fires_after_a_restart_from_the_log() {
    let mut rig = Rig::new(&["notes"]);
    let job = rig.set("notes", "refresh", every(HOUR)).await.unwrap();
    rig.clock.set(job.next_ms);
    assert_eq!(rig.fire().await.len(), 1);
    rig.restart();
    let listed = rig.list("notes").await;
    assert_eq!(listed.len(), 1, "folded from the log");
    assert_eq!(listed[0].runs, 1);
    assert_eq!(listed[0].next_ms, job.next_ms + HOUR);
    rig.clock.set(job.next_ms + HOUR);
    let fired = rig.fire().await;
    assert_eq!(fired.len(), 1);
    assert_eq!(fired[0].missed, 0);
    // Again: from the derived value, and the entries after it.
    rig.restart();
    assert_eq!(rig.svc.load().await.unwrap(), 1);
    assert_eq!(rig.list("notes").await[0].runs, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn catch_up_once_runs_one_run_and_counts_the_missed() {
    let mut rig = Rig::new(&["notes"]);
    let job = rig.set("notes", "refresh", every(HOUR)).await.unwrap();
    rig.svc.fire_due().await.unwrap();
    // The server is down for five runs.
    rig.restart();
    rig.clock.set(job.next_ms + 4 * HOUR + 30 * MIN);
    let fired = rig.fire().await;
    assert_eq!(fired.len(), 1, "one run, not five");
    assert_eq!(fired[0].missed, 4);
    assert_eq!(fired[0].due_ms, job.next_ms + 4 * HOUR, "the last one due");
    assert_eq!(fired[0].late_ms, 30 * MIN);
    let listed = rig.list("notes").await;
    assert_eq!(listed[0].next_ms, job.next_ms + 5 * HOUR);
    assert!(rig.fire().await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn catch_up_skip_runs_none_of_the_missed() {
    let mut rig = Rig::new(&["notes"]);
    let job = rig
        .set("notes", "refresh", skip(every(HOUR)))
        .await
        .unwrap();
    rig.restart();
    rig.clock.set(job.next_ms + 2 * HOUR + 10 * MIN);
    assert!(rig.fire().await.is_empty(), "the lost runs are dropped");
    let listed = rig.list("notes").await;
    assert_eq!(listed[0].runs, 0);
    assert_eq!(listed[0].next_ms, job.next_ms + 3 * HOUR);
    rig.clock.set(job.next_ms + 3 * HOUR);
    let fired = rig.fire().await;
    assert_eq!(fired.len(), 1, "the next one on time runs");
    assert_eq!(fired[0].missed, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_still_going_skips_the_next() {
    let rig = Rig::new(&[]);
    rig.owners.put("dev", true, true);
    let hold = Arc::new(Notify::new());
    *rig.owners.hold.lock().unwrap() = Some(hold.clone());
    let job = rig.set("dev", "tick", every(5_000)).await.unwrap();
    rig.clock.set(job.next_ms);
    assert_eq!(rig.fire().await.len(), 1);
    rig.clock.advance(5_000);
    assert!(rig.fire().await.is_empty(), "the last run is still going");
    let listed = rig.list("dev").await;
    assert_eq!(listed[0].runs, 1, "a skipped run is not a run");
    assert_eq!(listed[0].next_ms, job.next_ms + 10_000);
    *rig.owners.hold.lock().unwrap() = None;
    hold.notify_one();
    rig.idle().await;
    rig.clock.advance(5_000);
    assert_eq!(rig.fire().await.len(), 1, "it ended, so the next runs");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_past_its_deadline_frees_its_job() {
    let rig = Rig::new(&["notes"]);
    *rig.owners.hold.lock().unwrap() = Some(Arc::new(Notify::new()));
    let job = rig.set("notes", "refresh", every(MIN)).await.unwrap();
    rig.clock.set(job.next_ms);
    assert_eq!(rig.fire().await.len(), 1);
    // Past the 30 s deadline the job is free, though the run never ended.
    rig.clock.advance(MIN);
    rig.idle().await;
    assert_eq!(rig.fire().await.len(), 1);
}

#[test]
fn jitter_stays_within_a_tenth_of_the_period_and_a_minute() {
    let names = ["refresh", "sync", "digest", "a", "b", "c", "d", "e"];
    for period in [5_000, MIN, 10 * MIN, HOUR, DAY] {
        let cap = (period / 10).min(MAX_JITTER_MS);
        let spread: std::collections::BTreeSet<u64> = names
            .iter()
            .map(|n| jitter_ms("notes", n, period))
            .inspect(|j| assert!(*j <= cap, "{j} over {cap} for {period}"))
            .collect();
        assert!(spread.len() > 1, "jobs of one plugin spread out");
    }
    assert_eq!(
        jitter_ms("notes", "refresh", HOUR),
        jitter_ms("notes", "refresh", HOUR),
        "fixed per job"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_shows_its_jitter() {
    let rig = Rig::new(&["notes"]);
    for name in ["a", "b", "c", "d"] {
        let job = rig.set("notes", name, every(DAY)).await.unwrap();
        let off = job.next_ms - (MONDAY + DAY);
        assert!(off <= MAX_JITTER_MS, "{name}: {off}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_limit_holds() {
    let rig = Rig::new(&["notes"]);
    let code = |r: Result<s::Job, String>| r.unwrap_err();
    // 16 jobs per plugin.
    for i in 0..MAX_PER_PLUGIN {
        rig.set("notes", &format!("j{i}"), every(HOUR))
            .await
            .unwrap();
    }
    assert_eq!(
        code(rig.set("notes", "one_more", every(HOUR)).await),
        "h7/schedule_limit"
    );
    // Setting a job it has again is not one more.
    rig.set("notes", "j0", every(2 * HOUR)).await.unwrap();
    // A period of at least 60 s, or 5 s for a dev plugin.
    rig.owners.put("small", true, false);
    assert_eq!(
        code(rig.set("small", "fast", every(MIN - 1)).await),
        "h7/schedule_limit"
    );
    rig.set("small", "fast", every(MIN)).await.unwrap();
    rig.owners.put("dev", true, true);
    rig.set("dev", "fast", every(5_000)).await.unwrap();
    assert_eq!(
        code(rig.set("dev", "faster", every(4_999)).await),
        "h7/schedule_limit"
    );
    // At most 366 days ahead.
    let at = |ms: u64| s::JobSpec {
        at: Some(ms),
        ..Default::default()
    };
    rig.set("small", "far", at(MONDAY + 366 * DAY))
        .await
        .unwrap();
    assert_eq!(
        code(
            rig.set("small", "farther", at(MONDAY + 366 * DAY + 1))
                .await
        ),
        "h7/schedule_limit"
    );
    // A payload of at most 16 KB.
    let mut big = every(HOUR);
    big.payload = Some(vec![0; 16 * 1024]);
    rig.set("small", "big", big.clone()).await.unwrap();
    big.payload = Some(vec![0; 16 * 1024 + 1]);
    assert_eq!(
        code(rig.set("small", "bigger", big).await),
        "h7/schedule_limit"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_keeps_at_most_256_jobs() {
    let rig = Rig::new(&[]);
    let plugins = MAX_PER_SERVER / MAX_PER_PLUGIN;
    for p in 0..plugins {
        let plugin = format!("p{p}");
        rig.owners.put(&plugin, true, false);
        for j in 0..MAX_PER_PLUGIN {
            rig.set(&plugin, &format!("j{j}"), every(HOUR))
                .await
                .unwrap();
        }
    }
    rig.owners.put("late", true, false);
    assert_eq!(
        rig.set("late", "j", every(HOUR)).await.unwrap_err(),
        "h7/schedule_limit"
    );
    assert!(
        call::<s::CancelReply>(
            &rig.svc,
            &rig.plugin("p0"),
            "cancel",
            s::CancelRequest { name: "j0".into() }
        )
        .await
        .unwrap()
        .cancelled
    );
    rig.set("late", "j", every(HOUR)).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_spec_an_undeclared_name_and_a_non_plugin_are_refused() {
    let rig = Rig::new(&["notes"]);
    let mut two = every(HOUR);
    two.cron = Some("0 * * * *".into());
    let mut specs = vec![s::JobSpec::default(), two, every(0)];
    for line in [
        "0 * * *",
        "61 * * * *",
        "* * 0 * *",
        "*/0 * * * *",
        "0 0 31 2 *",
    ] {
        specs.push(s::JobSpec {
            cron: Some(line.into()),
            ..Default::default()
        });
    }
    for spec in specs {
        let shown = format!("{spec:?}");
        let refused = rig.set("notes", "j", spec).await.unwrap_err();
        assert_eq!(refused, "h7/schedule_bad_spec", "{shown}");
    }
    assert_eq!(
        rig.set("notes", "secret", every(HOUR)).await.unwrap_err(),
        "h7/schedule_undeclared"
    );
    let thread = rig
        .env
        .ctx("thread/t1", rig.env.limits(Level::I1, &["*"], false));
    let refused = call::<s::ListReply>(&rig.svc, &thread, "list", s::ListRequest {}).await;
    assert_eq!(refused.unwrap_err(), "h7/schedule_no_owner");
}

#[tokio::test(flavor = "multi_thread")]
async fn setting_the_same_spec_keeps_the_job() {
    let rig = Rig::new(&["notes"]);
    let first = rig.set("notes", "refresh", every(HOUR)).await.unwrap();
    rig.clock.advance(10 * MIN);
    let again = rig.set("notes", "refresh", every(HOUR)).await.unwrap();
    assert_eq!(
        again.next_ms, first.next_ms,
        "a reload does not push it away"
    );
    let other = rig.set("notes", "refresh", every(2 * HOUR)).await.unwrap();
    assert_eq!(
        other.next_ms,
        MONDAY + 10 * MIN + 2 * HOUR + jitter_ms("notes", "refresh", 2 * HOUR)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_at_job_runs_once_and_goes() {
    let mut rig = Rig::new(&["notes"]);
    let spec = s::JobSpec {
        at: Some(MONDAY + HOUR),
        ..Default::default()
    };
    let job = rig.set("notes", "remind", spec).await.unwrap();
    assert_eq!(job.next_ms, MONDAY + HOUR, "no jitter on a set time");
    rig.clock.set(MONDAY + 2 * HOUR);
    let fired = rig.fire().await;
    assert_eq!(fired.len(), 1);
    assert_eq!(fired[0].late_ms, HOUR);
    assert!(rig.list("notes").await.is_empty());
    rig.restart();
    assert!(rig.list("notes").await.is_empty(), "gone from the log too");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cron_job_runs_on_its_line() {
    let rig = Rig::new(&["notes"]);
    let spec = s::JobSpec {
        cron: Some("30 9 * * 1-5".into()),
        ..Default::default()
    };
    let job = rig.set("notes", "standup", spec).await.unwrap();
    let base = MONDAY + 9 * HOUR + 30 * MIN;
    // The gap to the next run is a day, so up to 60 s of jitter.
    assert!((base..=base + MAX_JITTER_MS).contains(&job.next_ms));
    rig.svc.fire_due().await.unwrap();
    rig.clock.set(job.next_ms);
    assert_eq!(rig.fire().await.len(), 1);
    let next = rig.list("notes").await[0].next_ms;
    assert!((base + DAY..=base + DAY + MAX_JITTER_MS).contains(&next));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_plugins_job_is_kept_and_does_not_fire() {
    let rig = Rig::new(&["notes"]);
    let job = rig.set("notes", "refresh", every(HOUR)).await.unwrap();
    rig.svc.fire_due().await.unwrap();
    rig.owners.put("notes", false, false);
    rig.clock.set(job.next_ms + HOUR);
    assert!(rig.fire().await.is_empty(), "it does not fire");
    assert_eq!(rig.svc.next_due().await.unwrap(), None);
    assert_eq!(rig.svc.jobs_of("notes").await.unwrap().len(), 1, "kept");
    // Back on: the runs lost while it was off are made up once.
    rig.owners.put("notes", true, false);
    let fired = rig.fire().await;
    assert_eq!(fired.len(), 1);
    assert_eq!(fired[0].missed, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn uninstall_deletes_the_jobs() {
    let mut rig = Rig::new(&["notes", "other"]);
    rig.set("notes", "refresh", every(HOUR)).await.unwrap();
    rig.set("other", "refresh", every(HOUR)).await.unwrap();
    assert!(rig.svc.clear("notes").await.unwrap());
    assert!(!rig.svc.clear("notes").await.unwrap(), "nothing left");
    assert!(rig.list("notes").await.is_empty());
    rig.restart();
    assert!(rig.list("notes").await.is_empty());
    assert_eq!(rig.list("other").await.len(), 1, "only its own");
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_fires_before_the_plugin_host_attaches() {
    let env = TestEnv::new();
    let clock = FakeClock::new(MONDAY);
    let svc = Schedule::new(env.store(), &env.node, clock.clone()).unwrap();
    let ctx = env.ctx("plugin/notes", env.limits(Level::I1, &["*"], false));
    let req = s::SetRequest {
        name: "refresh".into(),
        spec: Some(every(HOUR)),
    };
    let refused = call::<s::SetReply>(&svc, &ctx, "set", req).await;
    assert_eq!(refused.unwrap_err(), "h7/schedule_undeclared");
    assert_eq!(svc.fire_due().await.unwrap(), 0);
    assert_eq!(svc.next_due().await.unwrap(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_loop_fires_on_the_clock() {
    let rig = Rig::new(&["notes"]);
    let task = tokio::spawn(rig.svc.clone().run());
    let job = rig.set("notes", "refresh", every(MIN)).await.unwrap();
    rig.clock.set(job.next_ms);
    rig.owners.on_fire.notified().await;
    task.abort();
    let fired = rig.owners.fired();
    assert_eq!(fired.len(), 1);
    assert_eq!(fired[0].name, "refresh");
}

#[test]
fn cron_lines_find_their_next_run() {
    let next = |line: &str, after: u64| Cron::parse(line).unwrap().next_after(after);
    assert_eq!(
        next("* * * * *", MONDAY),
        Some(MONDAY + MIN),
        "strictly after"
    );
    assert_eq!(next("*/15 * * * *", MONDAY + MIN), Some(MONDAY + 15 * MIN));
    assert_eq!(next("0 9 * * *", MONDAY), Some(MONDAY + 9 * HOUR));
    // Saturday and Sunday are not 1-5.
    let friday = MONDAY + 4 * DAY + 10 * HOUR;
    assert_eq!(
        next("0 9 * * 1-5", friday),
        Some(MONDAY + 7 * DAY + 9 * HOUR)
    );
    // 0 and 7 are both Sunday.
    assert_eq!(next("0 0 * * 7", MONDAY), next("0 0 * * 0", MONDAY));
    assert_eq!(next("0 0 * * 0", MONDAY), Some(MONDAY + 6 * DAY));
    // Both day fields restricted: either one runs.
    assert_eq!(next("0 0 10 * 2", MONDAY), Some(MONDAY + DAY));
    // 1 February 2027, then the next 29 February, in 2028.
    assert_eq!(next("0 0 1 2 *", MONDAY), Some(MONDAY + 28 * DAY));
    let leap = next("0 0 29 2 *", MONDAY).unwrap();
    assert_eq!(leap, MONDAY + (365 + 56) * DAY);
    assert_eq!(next("0 0 31 2 *", MONDAY), None, "never");
    assert_eq!(
        next("5,10-12 * * * *", MONDAY + 10 * MIN),
        Some(MONDAY + 11 * MIN)
    );
    assert_eq!(
        next("5/20 * * * *", MONDAY + 6 * MIN),
        Some(MONDAY + 25 * MIN)
    );
    for bad in [
        "",
        "* * * *",
        "* * * * * *",
        "60 * * * *",
        "* 24 * * *",
        "* * 32 * *",
        "* * * 13 *",
        "* * * * 8",
        "5-1 * * * *",
        "a * * * *",
        "5/4294967295 * * * *",
    ] {
        assert!(Cron::parse(bad).is_err(), "{bad:?}");
    }
}
