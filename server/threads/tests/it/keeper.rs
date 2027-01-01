#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_kernel::Address;
use h7_kernel::notice::{Notice, NoticeSink};
use h7_kernel::store::{BoxFuture, StoreFault};
use h7_placement::NodeAdvert;
use h7_services_api::pb;
use h7_threads::codes;
use h7_threads::keeper::{Keeper, KeeperActions, KeeperConfig, MemoryProbe, OpenNotice};
use h7_threads::kinds::{limits, tree};
use h7_threads::signals::{TierEvent, TierSink};
use prost::Message;

const MB: u64 = 1024 * 1024;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn home() -> Address {
    a("h7://you/laptop")
}

#[derive(Default)]
struct Actions {
    cooled: Mutex<Vec<Address>>,
    parked: Mutex<Vec<Address>>,
    records: Mutex<Vec<(&'static str, Vec<u8>)>>,
    adverts: Mutex<Vec<NodeAdvert>>,
    /// What `limits/main` has open from before.
    open: Mutex<Vec<OpenNotice>>,
}

impl Actions {
    fn kinds(&self, kind: &str) -> Vec<Vec<u8>> {
        self.records
            .lock()
            .unwrap()
            .iter()
            .filter(|(k, _)| *k == kind)
            .map(|(_, p)| p.clone())
            .collect()
    }
    fn notice_codes(&self) -> Vec<String> {
        self.kinds(tree::NOTICE)
            .iter()
            .map(|p| pb::tree::NoticeEvent::decode(p.as_slice()).unwrap().code)
            .collect()
    }
}

impl KeeperActions for Actions {
    fn cool(&self, thread: &Address) {
        self.cooled.lock().unwrap().push(thread.clone());
    }
    fn park(&self, thread: &Address) -> BoxFuture<'static, bool> {
        self.parked.lock().unwrap().push(thread.clone());
        Box::pin(async { true })
    }
    fn record(
        &self,
        kind: &'static str,
        payload: Vec<u8>,
    ) -> BoxFuture<'static, Result<(), StoreFault>> {
        self.records.lock().unwrap().push((kind, payload));
        Box::pin(async { Ok(()) })
    }
    fn open_notices(&self) -> BoxFuture<'static, Result<Vec<OpenNotice>, StoreFault>> {
        let open = self.open.lock().unwrap().clone();
        Box::pin(async { Ok(open) })
    }
    fn advertise(&self, advert: NodeAdvert) {
        self.adverts.lock().unwrap().push(advert);
    }
}

struct Probe(u64);

impl MemoryProbe for Probe {
    fn rss(&mut self, pids: &[u32]) -> HashMap<u32, u64> {
        pids.iter().map(|p| (*p, self.0)).collect()
    }
}

fn cfg() -> KeeperConfig {
    KeeperConfig {
        budget_bytes: 400 * MB,
        warm_max: 100,
        ..KeeperConfig::default()
    }
}

fn keeper(cfg: KeeperConfig) -> (Keeper, h7_threads::keeper::KeeperHandle, Arc<Actions>) {
    let actions = Arc::new(Actions::default());
    let (k, h) = Keeper::new(cfg, home(), Box::new(Probe(300 * MB)), actions.clone());
    (k.with_backends(vec!["fake".into()]), h, actions)
}

fn heat(h: &h7_threads::keeper::KeeperHandle, t: &str, user_facing: bool, pid: u32) {
    h.tier(TierEvent::Woke {
        thread: a(t),
        user_facing,
    });
    h.tier(TierEvent::Heated {
        thread: a(t),
        user_facing,
        pid: Some(pid),
    });
}

#[tokio::test]
async fn over_the_budget_background_threads_cool_first() {
    let (mut k, h, act) = keeper(cfg());
    heat(&h, "h7://you/laptop/thread/1", true, 1);
    heat(&h, "h7://you/laptop/thread/2", false, 2);
    k.tick(1_000).await;
    assert_eq!(
        act.cooled.lock().unwrap().as_slice(),
        [a("h7://you/laptop/thread/2")]
    );
    assert_eq!(k.snapshot().hot_mb, 600, "measured before the cool lands");
    let recorded = act.kinds(limits::CHANGED);
    let ev = pb::limits::ChangedEvent::decode(recorded[0].as_slice()).unwrap();
    assert_eq!(ev.hot_mb, 600, "the recorded numbers are the measured ones");
}

#[tokio::test]
async fn warm_threads_beyond_the_cap_are_parked() {
    let (mut k, h, act) = keeper(KeeperConfig {
        warm_max: 1,
        ..cfg()
    });
    h.tier(TierEvent::Woke {
        thread: a("h7://you/laptop/thread/1"),
        user_facing: false,
    });
    k.tick(1_000).await;
    h.tier(TierEvent::Woke {
        thread: a("h7://you/laptop/thread/2"),
        user_facing: false,
    });
    k.tick(2_000).await;
    assert_eq!(
        act.parked.lock().unwrap().as_slice(),
        [a("h7://you/laptop/thread/1")]
    );
    let s = k.snapshot();
    assert_eq!((s.warm, s.parked), (1, 1));
}

#[tokio::test]
async fn nothing_to_cool_is_reported_once_a_minute() {
    let (mut k, h, act) = keeper(cfg());
    heat(&h, "h7://you/laptop/thread/1", false, 1);
    heat(&h, "h7://you/laptop/thread/2", false, 2);
    h.tier(TierEvent::Busy {
        thread: a("h7://you/laptop/thread/1"),
        busy: true,
    });
    h.tier(TierEvent::Busy {
        thread: a("h7://you/laptop/thread/2"),
        busy: true,
    });
    k.tick(1_000).await;
    k.tick(2_000).await;
    assert_eq!(act.notice_codes(), [codes::HOT_OVER_BUDGET]);
    k.tick(62_000).await;
    assert_eq!(act.notice_codes().len(), 2);
}

fn notice(code: &'static str) -> Notice {
    Notice {
        code,
        addr: a("h7://you/laptop/thread/9"),
        detail: "it broke".into(),
        next: "retry",
        id: None,
    }
}

#[tokio::test]
async fn notices_become_tree_notices_once_per_window() {
    let (mut k, h, act) = keeper(cfg());
    NoticeSink::notice(&h, notice("h7/store_trouble"));
    NoticeSink::notice(&h, notice("h7/store_trouble"));
    k.tick(1_000).await;
    NoticeSink::notice(&h, notice("h7/store_trouble"));
    k.tick(20_000).await;
    assert_eq!(act.notice_codes(), ["h7/store_trouble"]);
    NoticeSink::notice(&h, notice("h7/store_trouble"));
    k.tick(40_000).await;
    assert_eq!(act.notice_codes().len(), 2, "the window passed");
    let n = pb::tree::NoticeEvent::decode(act.kinds(tree::NOTICE)[0].as_slice()).unwrap();
    assert_eq!(n.next, "retry");
    assert!(
        n.message.contains("thread/9") && n.message.contains("it broke"),
        "{}",
        n.message
    );
    // The envelope beside the old fields; the old level is its severity's.
    let p = n.problem.as_ref().expect("the notice carries problem");
    assert_eq!(
        (p.code.as_str(), p.from.as_str()),
        ("h7/store_trouble", "server")
    );
    assert_eq!(
        (n.code.as_str(), n.level.as_str()),
        ("h7/store_trouble", "error")
    );
}

#[tokio::test]
async fn limits_are_recorded_when_they_change_at_most_once_a_second() {
    let (mut k, h, act) = keeper(cfg());
    k.tick(1_000).await;
    assert_eq!(act.kinds(limits::CHANGED).len(), 1, "the first snapshot");
    k.tick(3_000).await;
    assert_eq!(act.kinds(limits::CHANGED).len(), 1, "nothing changed");
    h.tier(TierEvent::Woke {
        thread: a("h7://you/laptop/thread/1"),
        user_facing: false,
    });
    k.tick(3_100).await;
    h.tier(TierEvent::SpawnsWaiting {
        thread: a("h7://you/laptop/thread/1"),
        waiting: 2,
    });
    k.tick(3_500).await;
    assert_eq!(
        act.kinds(limits::CHANGED).len(),
        2,
        "changed; the second one waits for the next second"
    );
    k.tick(4_600).await;
    let all = act.kinds(limits::CHANGED);
    assert_eq!(all.len(), 3);
    let last = pb::limits::ChangedEvent::decode(all[2].as_slice()).unwrap();
    assert_eq!(
        (last.warm, last.spawns_waiting, last.budget_mb),
        (1, 2, 400)
    );
}

#[tokio::test]
async fn the_home_node_is_advertised_every_ten_seconds() {
    let (mut k, _h, act) = keeper(cfg());
    k.tick(1_000).await;
    k.tick(5_000).await;
    k.tick(11_000).await;
    let ads = act.adverts.lock().unwrap().clone();
    assert_eq!(ads.len(), 2);
    assert_eq!(ads[0].node, home());
    assert_eq!(ads[0].backends, ["fake"]);
    assert_eq!(ads[1].at_ms, 11_000);
}

#[tokio::test]
async fn an_address_that_works_again_takes_its_notices_back() {
    let (mut k, h, act) = keeper(cfg());
    let left = |id: &str, about: &str| OpenNotice {
        id: id.into(),
        about: about.into(),
    };
    // One of an earlier run, and one about another address.
    *act.open.lock().unwrap() = vec![
        left("old", "h7://you/laptop/thread/9"),
        left("other", "h7://you/laptop/thread/90"),
    ];
    let cleared = || -> Vec<String> {
        (act.kinds(tree::NOTICE_CLEARED).iter())
            .map(|p| {
                pb::tree::NoticeClearedEvent::decode(p.as_slice())
                    .unwrap()
                    .id
            })
            .collect()
    };
    h.recovered(&a("h7://you/laptop/thread/9"));
    k.tick(1_000).await;
    assert_eq!(cleared(), ["old"]);
    // Broken again at once: that is news, and it goes the same way.
    NoticeSink::notice(&h, notice("h7/store_trouble"));
    h.recovered(&a("h7://you/laptop/thread/9"));
    NoticeSink::notice(&h, notice("h7/store_trouble"));
    k.tick(2_000).await;
    let raised: Vec<String> = (act.kinds(tree::NOTICE).iter())
        .map(|p| pb::tree::NoticeEvent::decode(p.as_slice()).unwrap().id)
        .collect();
    assert_eq!(raised.len(), 2);
    assert_eq!(cleared(), ["old", raised[0].as_str()]);
    // Nothing is cleared twice.
    h.recovered(&a("h7://you/laptop/thread/9"));
    h.recovered(&a("h7://you/laptop/thread/9"));
    k.tick(3_000).await;
    assert_eq!(cleared().len(), 3);
}

#[tokio::test]
async fn a_once_key_keeps_one_notice() {
    let (mut k, h, act) = keeper(cfg());
    let thread = a("h7://you/laptop/thread/9");
    // Read the open notices first, so the keeper tracks the new ones.
    h.recovered(&thread);
    k.tick(1_000).await;
    let once = || Notice {
        id: Some("once-1".into()),
        ..notice("h7/plugin_refused")
    };
    NoticeSink::notice(&h, once());
    k.tick(2_000).await;
    NoticeSink::notice(&h, once());
    k.tick(40_000).await;
    let raised: Vec<String> = (act.kinds(tree::NOTICE).iter())
        .map(|p| pb::tree::NoticeEvent::decode(p.as_slice()).unwrap().id)
        .collect();
    assert_eq!(raised, ["once-1", "once-1"], "the id is the once key's");
    h.recovered(&thread);
    k.tick(41_000).await;
    let cleared = act.kinds(tree::NOTICE_CLEARED);
    assert_eq!(cleared.len(), 1, "one open notice, cleared once");
}

#[tokio::test]
async fn store_errors_become_notices() {
    let (k, _h, act) = keeper(cfg());
    let mut k = k.with_store_errors(|| Some("disk full".into()));
    k.tick(1_000).await;
    k.tick(2_000).await;
    assert_eq!(act.notice_codes(), [codes::STORE_TROUBLE]);
}

struct Silent;

impl h7_statetree::replicator::NoticeSink for Silent {
    fn notice(&self, _code: &'static str, _message: String) {}
}

#[tokio::test]
async fn the_spawned_keeper_ticks_on_its_own() {
    let (k, h, act) = keeper(KeeperConfig {
        tick: Duration::from_millis(20),
        ..cfg()
    });
    let task = k.spawn(Arc::new(Silent));
    heat(&h, "h7://you/laptop/thread/1", true, 1);
    heat(&h, "h7://you/laptop/thread/2", false, 2);
    for _ in 0..250 {
        if !act.cooled.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        act.cooled.lock().unwrap().as_slice(),
        [a("h7://you/laptop/thread/2")]
    );
    drop(h);
    tokio::time::timeout(Duration::from_secs(5), task.join())
        .await
        .expect("ends once every handle is gone");
}

#[tokio::test]
async fn stop_ends_the_keeper_while_handles_live() {
    let (k, h, act) = keeper(KeeperConfig {
        tick: Duration::from_millis(10),
        advert_every: Duration::from_millis(10),
        ..cfg()
    });
    let task = k.spawn(Arc::new(Silent));
    for _ in 0..250 {
        if !act.adverts.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::timeout(Duration::from_secs(5), task.stop())
        .await
        .expect("stop returns");
    let adverts = act.adverts.lock().unwrap().len();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        act.adverts.lock().unwrap().len(),
        adverts,
        "no tick after stop, though a handle is still alive"
    );
    drop(h);
}

#[tokio::test]
async fn dropping_the_task_does_not_stop_the_keeper() {
    let (k, h, act) = keeper(KeeperConfig {
        tick: Duration::from_millis(10),
        advert_every: Duration::from_millis(10),
        ..cfg()
    });
    let task = k.spawn(Arc::new(Silent));
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(task);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let before = act.adverts.lock().unwrap().len();
    let mut after = before;
    for _ in 0..250 {
        after = act.adverts.lock().unwrap().len();
        if after > before {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        after > before,
        "the keeper stopped when its task was dropped: {before} -> {after}"
    );
    drop(h);
}

/// Actions whose park and record can fail.
#[derive(Default)]
struct Flaky {
    park_ok: AtomicBool,
    fail_records: AtomicUsize,
    parked: Mutex<Vec<Address>>,
    records: Mutex<Vec<&'static str>>,
}

impl KeeperActions for Flaky {
    fn cool(&self, _thread: &Address) {}
    fn park(&self, thread: &Address) -> BoxFuture<'static, bool> {
        self.parked.lock().unwrap().push(thread.clone());
        let ok = self.park_ok.load(Ordering::SeqCst);
        Box::pin(async move { ok })
    }
    fn record(
        &self,
        kind: &'static str,
        _payload: Vec<u8>,
    ) -> BoxFuture<'static, Result<(), StoreFault>> {
        if self.fail_records.load(Ordering::SeqCst) > 0 {
            self.fail_records.fetch_sub(1, Ordering::SeqCst);
            return Box::pin(async {
                Err(StoreFault::Busy {
                    retry_after: Duration::from_millis(1),
                })
            });
        }
        self.records.lock().unwrap().push(kind);
        Box::pin(async { Ok(()) })
    }
    fn open_notices(&self) -> BoxFuture<'static, Result<Vec<OpenNotice>, StoreFault>> {
        let open = Vec::new();
        Box::pin(async { Ok(open) })
    }
    fn advertise(&self, _advert: NodeAdvert) {}
}

#[tokio::test]
async fn a_failed_park_leaves_the_thread_warm_and_is_tried_again() {
    let act = Arc::new(Flaky::default());
    let (mut k, h) = Keeper::new(
        KeeperConfig {
            warm_max: 1,
            ..cfg()
        },
        home(),
        Box::new(Probe(300 * MB)),
        act.clone(),
    );
    for t in ["h7://you/laptop/thread/1", "h7://you/laptop/thread/2"] {
        h.tier(TierEvent::Woke {
            thread: a(t),
            user_facing: false,
        });
    }
    k.tick(1_000).await;
    assert_eq!(act.parked.lock().unwrap().len(), 1);
    let s = k.snapshot();
    assert_eq!((s.warm, s.parked), (2, 0));
    k.tick(2_000).await;
    assert_eq!(act.parked.lock().unwrap().len(), 2, "tried again next tick");
}

#[tokio::test]
async fn a_failed_limits_record_is_tried_again() {
    let act = Arc::new(Flaky::default());
    act.fail_records.store(1, Ordering::SeqCst);
    let (mut k, _h) = Keeper::new(cfg(), home(), Box::new(Probe(300 * MB)), act.clone());
    k.tick(1_000).await;
    assert!(act.records.lock().unwrap().is_empty());
    k.tick(1_100).await;
    assert_eq!(act.records.lock().unwrap().as_slice(), [limits::CHANGED]);
}

/// A probe whose reading the test moves.
struct Dial(Arc<AtomicU64>);

impl MemoryProbe for Dial {
    fn rss(&mut self, pids: &[u32]) -> HashMap<u32, u64> {
        let v = self.0.load(Ordering::SeqCst);
        pids.iter().map(|p| (*p, v)).collect()
    }
}

#[tokio::test]
async fn rss_jitter_is_not_recorded_every_second() {
    let rss = Arc::new(AtomicU64::new(100 * MB));
    let actions = Arc::new(Actions::default());
    let (mut k, h) = Keeper::new(cfg(), home(), Box::new(Dial(rss.clone())), actions.clone());
    heat(&h, "h7://you/laptop/thread/1", true, 1);
    k.tick(1_000).await;
    assert_eq!(actions.kinds(limits::CHANGED).len(), 1);
    for (at, mb) in [(2_000, 101), (3_000, 103), (4_000, 99), (5_000, 110)] {
        rss.store(mb * MB, Ordering::SeqCst);
        k.tick(at).await;
    }
    assert_eq!(
        actions.kinds(limits::CHANGED).len(),
        1,
        "a few MB is jitter"
    );
    rss.store(130 * MB, Ordering::SeqCst);
    k.tick(10_000).await;
    let all = actions.kinds(limits::CHANGED);
    assert_eq!(all.len(), 2, "a real move is recorded");
    let last = pb::limits::ChangedEvent::decode(all[1].as_slice()).unwrap();
    assert_eq!(last.hot_mb, 130);
}

/// `h7/keeper_lagging` is `show = "log"`: a slow tick goes to server.log
/// and is never recorded as a notice (error codes spec 6.6).
#[tokio::test]
async fn a_slow_tick_logs_keeper_lagging_but_records_no_notice() {
    let (k, h, act) = keeper(KeeperConfig {
        tick: Duration::from_millis(10),
        lag_after: Duration::ZERO,
        ..cfg()
    });
    let task = k.spawn(Arc::new(Silent));
    for _ in 0..250 {
        if !act.adverts.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!act.adverts.lock().unwrap().is_empty(), "the keeper ticked");
    // A few more slow ticks, each one late.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !act.notice_codes()
            .iter()
            .any(|c| c == codes::KEEPER_LAGGING),
        "{:?}",
        act.notice_codes()
    );
    tokio::time::timeout(Duration::from_secs(5), task.stop())
        .await
        .expect("stop returns");
    drop(h);
}

#[test]
fn the_config_sets_the_budget_and_the_warm_cap() {
    let (l, _) = h7_config::Partial::default()
        .resolve(
            &h7_config::Origins::default(),
            h7_config::Host {
                total_ram_mb: 10_000,
            },
        )
        .unwrap();
    let c = KeeperConfig::from_limits(&l);
    assert_eq!(c.budget_bytes, l.hot_memory_mb * MB);
    assert_eq!(c.budget_bytes, 4_000 * MB, "40% of RAM by default");
    assert_eq!(c.warm_max, usize::try_from(l.warm_threads).unwrap());
}
