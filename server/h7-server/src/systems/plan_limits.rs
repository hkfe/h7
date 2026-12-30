//! What each backend and account last said of its plan's usage limits. A
//! log follower keeps it, over a restart too, from the `thread.limits` of
//! every thread. A report belongs to the backend or account its thread was
//! on when it came: a thread can move (`thread.backend_swapped`), and what the old
//! one said must not count for the new one.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use h7_kernel::{Address, genesis_hash};
use h7_services_api::pb::{thread as t, usage as u};
use h7_services_api::rt;
use h7_services_host::follow::{FollowError, FollowSink};
use h7_store::catchup::CatchUp;
use h7_store::frame::StoredEntry;
use h7_store::store::Store;
use h7_svc_usage::LimitsReader;
use prost::Message;

/// How long a hit limit that names no reset time holds: the plan's short
/// (5-hour) window, as in 0.5. A newer report replaces it sooner.
pub const UNKNOWN_RESET: Duration = Duration::from_secs(5 * 60 * 60);

/// Log entries read at a time.
const PAGE: usize = 512;

/// Where the reports are kept over a restart.
const KEY: &str = "plan_limits/last";

type Tell = Box<dyn Fn() + Send + Sync>;

/// The last plan limits by backend or account id.
pub struct PlanLimits {
    store: Arc<Store>,
    /// The backend each thread is on, and the entry that put it there.
    on: Mutex<HashMap<String, (u64, String)>>,
    last: Mutex<Last>,
    /// Runs when a login reported something new.
    tell: Tell,
}

#[derive(Default)]
struct Last {
    reports: BTreeMap<String, u::PlanLimits>,
    /// They were not stored since the last change.
    unsaved: bool,
    /// Clients were not told of the last change.
    untold: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// When the limit that `r` tells of is over; `None` when it tells of none.
fn over_at(r: &u::PlanLimits) -> Option<u64> {
    let hold = u64::try_from(UNKNOWN_RESET.as_millis()).unwrap_or(u64::MAX);
    let guess = r.limited.then(|| r.at_ms.saturating_add(hold));
    r.resets_at_ms.or(guess)
}

impl PlanLimits {
    /// With what was stored when the server last ran. A store that cannot be
    /// read gives none: the next report is as good.
    pub fn new(store: Arc<Store>) -> PlanLimits {
        let stored = store.index().state(KEY).unwrap_or_else(|e| {
            tracing::warn!(
                code = e.code().as_str(),
                "reading the last plan limits failed: {e}"
            );
            None
        });
        let book = stored.and_then(|b| u::PlanLimitsBook::decode(b.as_slice()).ok());
        let reports = book.unwrap_or_default().limits.into_iter();
        PlanLimits {
            store,
            on: Mutex::new(HashMap::new()),
            last: Mutex::new(Last {
                reports: reports.map(|r| (r.backend.clone(), r)).collect(),
                ..Last::default()
            }),
            tell: Box::new(|| {}),
        }
    }

    /// `tell` runs after a round in which a login reported other limits.
    #[must_use]
    pub fn telling(mut self, tell: impl Fn() + Send + Sync + 'static) -> PlanLimits {
        self.tell = Box::new(tell);
        self
    }

    /// `backend` reported `ev` at `at_ms`; a later report replaces an
    /// earlier one, an older one is ignored.
    pub fn seen(&self, backend: &str, ev: &t::LimitsEvent, at_ms: u64) {
        let mut last = lock(&self.last);
        let old = last.reports.get(backend);
        if old.is_some_and(|r| r.at_ms > at_ms) {
            return;
        }
        let report = u::PlanLimits {
            backend: backend.to_owned(),
            session: ev.session,
            weekly: ev.weekly,
            resets_at_ms: ev.resets_at_ms,
            limited: ev.limited,
            paid_extra: ev.paid_extra,
            at_ms,
        };
        let same = |r: &u::PlanLimits| u::PlanLimits { at_ms, ..r.clone() } == report;
        last.untold |= !old.is_some_and(same);
        last.unsaved = true;
        last.reports.insert(backend.to_owned(), report);
    }

    /// When `backend`'s hit limit resets, if it is hit at `now_ms`: its last
    /// report said so and the reset it named (else [`UNKNOWN_RESET`] after
    /// the report) has not come.
    pub fn limited_until(&self, backend: &str, now_ms: u64) -> Option<u64> {
        let last = lock(&self.last);
        let r = last.reports.get(backend).filter(|r| r.limited)?;
        over_at(r).filter(|until| now_ms < *until)
    }

    /// Stores the reports, if there are new ones.
    async fn save(&self) -> Result<(), FollowError> {
        let limits: Vec<_> = {
            let last = lock(&self.last);
            if !last.unsaved {
                return Ok(());
            }
            last.reports.values().cloned().collect()
        };
        let book = u::PlanLimitsBook { limits }.encode_to_vec();
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || store.index().put_state(KEY, &book))
            .await
            .map_err(|e| FollowError::Task(e.to_string()))??;
        // Only this follower's rounds report, and they come one by one.
        lock(&self.last).unsaved = false;
        Ok(())
    }

    /// Remembers what `e` says of the backend `thread` is on.
    fn follow(&self, thread: &str, e: &StoredEntry) {
        if let Some(backend) = moved_to(e) {
            lock(&self.on).insert(thread.to_owned(), (e.entry.seq, backend));
        }
    }

    /// The backend `thread` was on at the entry `seq`: remembered, else read
    /// from its log. A failed round feeds entries again, so one from before
    /// the last move can come after it.
    async fn backend(&self, thread: &Address, seq: u64) -> Result<Option<String>, FollowError> {
        let key = thread.to_string();
        if let Some((since, backend)) = lock(&self.on).get(&key)
            && *since < seq
        {
            return Ok(Some(backend.clone()));
        }
        lock(&self.on).remove(&key);
        let (mut at, mut hash) = (0, genesis_hash(thread));
        loop {
            let got = self.store.logs().catch_up(thread, at, hash, PAGE).await?;
            let CatchUp::Entries { entries, more } = got else {
                break;
            };
            for e in entries.iter().take_while(|e| e.entry.seq < seq) {
                self.follow(&key, e);
            }
            match entries.last() {
                Some(last) if more && last.entry.seq < seq => {
                    (at, hash) = (last.entry.seq, last.hash);
                }
                _ => break,
            }
        }
        Ok(lock(&self.on).get(&key).map(|(_, b)| b.clone()))
    }
}

/// Whether an entry puts its thread on a backend.
pub(super) fn moves(e: &StoredEntry) -> bool {
    matches!(
        e.entry.kind.as_str(),
        "thread.created" | "thread.backend_swapped"
    )
}

/// The backend an entry puts its thread on.
pub(super) fn moved_to(e: &StoredEntry) -> Option<String> {
    let payload = e.entry.payload.as_ref();
    let backend = match e.entry.kind.as_str() {
        "thread.created" => t::CreatedEvent::decode(payload).ok()?.backend,
        "thread.backend_swapped" => t::BackendSwappedEvent::decode(payload).ok()?.backend,
        _ => return None,
    };
    (!backend.is_empty()).then_some(backend)
}

impl FollowSink for PlanLimits {
    fn name(&self) -> &'static str {
        "plan_limits"
    }

    fn entries<'a>(
        &'a self,
        thread: &'a Address,
        entries: &'a [StoredEntry],
    ) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async move {
            let key = thread.to_string();
            for e in entries {
                self.follow(&key, e);
                if e.entry.kind != "thread.limits" {
                    continue;
                }
                // An undecodable payload is skipped: a bad entry must not
                // stall the follower.
                let Ok(ev) = t::LimitsEvent::decode(e.entry.payload.as_ref()) else {
                    continue;
                };
                if let Some(backend) = self.backend(thread, e.entry.seq).await? {
                    self.seen(&backend, &ev, e.entry.time_ms);
                }
            }
            Ok(())
        })
    }

    fn reset<'a>(&'a self, thread: &'a Address) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async move {
            lock(&self.on).remove(&thread.to_string());
            Ok(())
        })
    }

    fn done<'a>(&'a self) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async move {
            self.save().await?;
            if std::mem::take(&mut lock(&self.last).untold) {
                (self.tell)();
            }
            Ok(())
        })
    }
}

impl LimitsReader for PlanLimits {
    /// Without a report whose limit has reset: it is from before that, and
    /// says nothing of what is used since.
    fn plan_limits(&self, now_ms: u64) -> Vec<u::PlanLimits> {
        let last = lock(&self.last);
        let holds = |r: &&u::PlanLimits| over_at(r).is_none_or(|at| now_ms < at);
        last.reports.values().filter(holds).cloned().collect()
    }
}
