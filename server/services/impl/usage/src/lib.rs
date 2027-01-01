//! The usage service: H7's own token use from thread logs (a derived
//! index fed by a `Follower`), the plan limits each login last reported,
//! and the caller's grant budget.
//!
//! State, all derived and rebuilt from the logs, in the index's `state`
//! table:
//! - `usage2/thread/<thread>`: that thread's book, the model and backend it
//!   runs and the seq of the last entry counted, in one value. Each write
//!   is one redb commit, so a thread's book and its seq never disagree, and
//!   an entry fed again (after a failed round, or a crash before the
//!   follower saves its position) is skipped instead of counted twice.
//! - `usage2/threads`: the threads that have a value, written before them.
//!
//! The `2` is the version of the count: raise it, and the sink's name with
//! it, when the same logs must be counted anew.
//!
//! `days` sums the thread books when it is called. There is no node total
//! to keep in step with the threads, so a failed write can leave nothing
//! half done: the next round writes the same values again.
//!
//! Plugins' helper calls (0.5's per-plugin ledger) are a log at the
//! service's own address: [`PluginLedger`] appends `usage.plugin_called`,
//! and `plugins` folds it (the fold kept at `usage/plugins`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use h7_accounts::{backend_of, is_main};
use h7_identity::VerifiedGrant;
use h7_kernel::Address;
use h7_services_api::errors::UsageError;
use h7_services_api::pb::{thread as t, usage as u};
use h7_services_api::rt;
use h7_services_api::usage::{self, UsageService};
use h7_services_host::follow::{FollowError, FollowSink};
use h7_services_host::own_log::{append_event, folded};
use h7_services_host::{CallCtx, Hosted, now_ms};
use h7_store::frame::StoredEntry;
use h7_store::store::Store;
use prost::Message;

/// How many tokens a grant has used so far (Plan 9 keeps the count).
pub trait BudgetReader: Send + Sync + 'static {
    fn tokens_used(&self, grant: &VerifiedGrant) -> Option<u64>;
}

/// No budget accounting: `tokens_used` is always `None`.
pub struct NoBudgets;

impl BudgetReader for NoBudgets {
    fn tokens_used(&self, _grant: &VerifiedGrant) -> Option<u64> {
        None
    }
}

/// What each login last said of its plan's limits (the server keeps it).
pub trait LimitsReader: Send + Sync + 'static {
    /// The reports that still hold at `now_ms`, by backend or account id.
    fn plan_limits(&self, now_ms: u64) -> Vec<u::PlanLimits>;
}

/// Which accounts there are. Without it a caller sees backends only.
const ACCOUNTS_READ: &str = "accounts:read";

const THREADS: &str = "usage2/threads";
const PLUGIN_CALLED: &str = "usage.plugin_called";
/// The redb key of the folded plugin calls.
const PLUGINS: &str = "usage/plugins";
const UNKNOWN_MODEL: &str = "unknown";
const USAGE_FAILED: &str = h7_errors::codes::USAGE_FAILED.as_str();

fn thread_key(thread: &str) -> String {
    format!("usage2/thread/{thread}")
}

/// One thread's derived usage (the value at `usage2/thread/<thread>`).
#[derive(Clone, PartialEq, prost::Message)]
struct ThreadUsage {
    #[prost(message, optional, tag = "1")]
    book: Option<u::UsageBook>,
    /// The model the thread runs now; `None` books turns as "unknown".
    #[prost(string, optional, tag = "2")]
    model: Option<String>,
    /// The last entry counted; entries at or below it are skipped.
    #[prost(uint64, tag = "3")]
    seq: u64,
    /// The backend or account the thread is on.
    #[prost(string, optional, tag = "4")]
    backend: Option<String>,
}

/// The threads that have a `usage2/thread/<thread>` value, sorted.
#[derive(Clone, PartialEq, prost::Message)]
struct ThreadList {
    #[prost(string, repeated, tag = "1")]
    threads: Vec<String>,
}

/// UTC date (`YYYY-MM-DD`) of a Unix time in milliseconds
/// (days-from-civil, inverted).
pub fn day_of(ms: u64) -> String {
    let days = i64::try_from(ms / 86_400_000).unwrap_or(0) + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Whether `s` is a zero-padded `YYYY-MM-DD`, the only form that compares
/// correctly as a string.
fn is_day(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
}

fn row<'b>(
    book: &'b mut u::UsageBook,
    day: &str,
    model: &str,
    backend: Option<&str>,
) -> &'b mut u::DayUsage {
    let i = match book
        .rows
        .iter()
        .position(|r| r.day == day && r.model == model && r.backend.as_deref() == backend)
    {
        Some(i) => i,
        None => {
            book.rows.push(u::DayUsage {
                day: day.to_owned(),
                model: model.to_owned(),
                backend: backend.map(str::to_owned),
                ..Default::default()
            });
            book.rows.len() - 1
        }
    };
    &mut book.rows[i]
}

/// A cost a backend reported, if it is a real amount: NaN, infinite or
/// negative counts as none, so one bad value cannot poison a row.
fn cost(c: Option<f64>) -> f64 {
    c.filter(|c| c.is_finite() && *c >= 0.0).unwrap_or(0.0)
}

/// Adds one ended turn to the `(day, model, backend)` row of `book`. The
/// event's `cost_usd` is what this turn cost.
pub fn add(
    book: &mut u::UsageBook,
    day: &str,
    model: &str,
    backend: Option<&str>,
    ev: &t::TurnEndedEvent,
) {
    let usage = ev.usage.clone().unwrap_or_default();
    let r = row(book, day, model, backend);
    r.input_tokens = r.input_tokens.saturating_add(usage.input_tokens);
    r.output_tokens = r.output_tokens.saturating_add(usage.output_tokens);
    r.cache_read_tokens = r.cache_read_tokens.saturating_add(usage.cache_read_tokens);
    r.cache_write_tokens = r
        .cache_write_tokens
        .saturating_add(usage.cache_write_tokens);
    r.cost_usd += cost(ev.cost_usd);
    r.turns = r.turns.saturating_add(1);
}

fn merge(book: &mut u::UsageBook, p: &u::DayUsage) {
    let r = row(book, &p.day, &p.model, p.backend.as_deref());
    r.input_tokens = r.input_tokens.saturating_add(p.input_tokens);
    r.output_tokens = r.output_tokens.saturating_add(p.output_tokens);
    r.cache_read_tokens = r.cache_read_tokens.saturating_add(p.cache_read_tokens);
    r.cache_write_tokens = r.cache_write_tokens.saturating_add(p.cache_write_tokens);
    r.cost_usd += cost(Some(p.cost_usd));
    r.turns = r.turns.saturating_add(p.turns);
}

/// Takes `part` out of `total`, never below zero; rows left with no
/// turns are dropped.
pub fn subtract(total: &mut u::UsageBook, part: &u::UsageBook) {
    for p in &part.rows {
        let r = row(total, &p.day, &p.model, p.backend.as_deref());
        r.input_tokens = r.input_tokens.saturating_sub(p.input_tokens);
        r.output_tokens = r.output_tokens.saturating_sub(p.output_tokens);
        r.cache_read_tokens = r.cache_read_tokens.saturating_sub(p.cache_read_tokens);
        r.cache_write_tokens = r.cache_write_tokens.saturating_sub(p.cache_write_tokens);
        r.cost_usd = (r.cost_usd - cost(Some(p.cost_usd))).max(0.0);
        r.turns = r.turns.saturating_sub(p.turns);
    }
    total.rows.retain(|r| r.turns > 0);
}

/// Where the index keeps its values: the store's `state` table, or a fake
/// in the unit tests.
trait States {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, FollowError>;
    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), FollowError>;
}

impl States for Store {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, FollowError> {
        Ok(self.index().state(key)?)
    }

    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), FollowError> {
        Ok(self.index().put_state(key, bytes)?)
    }
}

/// The service's one error: the index could not be read.
fn failed(e: impl std::fmt::Display) -> UsageError {
    UsageError::UsageFailed { why: e.to_string() }
}

/// A thread's stored usage; missing or undecodable reads as empty (it is
/// derived, and the next write replaces it).
fn load<S: States + ?Sized>(s: &S, thread: &str) -> Result<ThreadUsage, FollowError> {
    Ok(s.get(&thread_key(thread))?
        .and_then(|b| ThreadUsage::decode(b.as_slice()).ok())
        .unwrap_or_default())
}

/// The thread list. An undecodable one is an error, not an empty list:
/// rewriting it empty would drop every other thread from `days`.
fn list<S: States + ?Sized>(s: &S) -> Result<ThreadList, UsageError> {
    match s.get(THREADS).map_err(failed)? {
        Some(b) => ThreadList::decode(b.as_slice()).map_err(|e| failed(format!("{THREADS}: {e}"))),
        None => Ok(ThreadList::default()),
    }
}

/// Counts one entry into a thread's usage, unless it was counted already.
fn feed(state: &mut ThreadUsage, e: &StoredEntry) {
    if e.entry.seq <= state.seq {
        return;
    }
    state.seq = e.entry.seq;
    let p = e.entry.payload.as_ref();
    // An undecodable payload is skipped: a bad entry must not stall the
    // follower.
    let model = match e.entry.kind.as_str() {
        "thread.created" => t::CreatedEvent::decode(p).ok().and_then(|ev| {
            state.backend = Some(ev.backend);
            ev.model
        }),
        "thread.session_started" => t::SessionStartedEvent::decode(p).ok().map(|ev| ev.model),
        // The old backend's model must not get the new one's turns. A new
        // chat in the same place keeps it.
        "thread.backend_swapped" => {
            if let Ok(ev) = t::BackendSwappedEvent::decode(p) {
                if ev.from != ev.backend || ev.model.is_some() {
                    state.model = ev.model;
                }
                state.backend = Some(ev.backend);
            }
            None
        }
        "thread.model_changed" => t::ModelChangedEvent::decode(p).ok().map(|ev| ev.model),
        "thread.turn_ended" => {
            if let Ok(ev) = t::TurnEndedEvent::decode(p) {
                let model = state.model.clone().unwrap_or_else(|| UNKNOWN_MODEL.into());
                let book = state.book.get_or_insert_default();
                add(
                    book,
                    &day_of(e.entry.time_ms),
                    &model,
                    state.backend.as_deref(),
                    &ev,
                );
            }
            None
        }
        _ => None,
    };
    if let Some(m) = model.filter(|m| !m.is_empty()) {
        state.model = Some(m);
    }
}

/// The threads touched since the last successful `done`, as they will be
/// stored.
#[derive(Default)]
struct Pending {
    threads: BTreeMap<String, ThreadUsage>,
}

/// Writes the touched threads: the list first (a listed thread with no
/// value yet reads as empty), then one commit per thread. Every value is
/// the thread's whole state, so writing it again after a failure part way
/// is harmless.
fn apply<S: States + ?Sized>(
    s: &S,
    threads: &BTreeMap<String, ThreadUsage>,
) -> Result<(), FollowError> {
    if threads.is_empty() {
        return Ok(());
    }
    let mut known = list(s).map_err(|e| FollowError::Sink {
        code: USAGE_FAILED,
        message: e.to_string(),
    })?;
    let have: BTreeSet<&str> = known.threads.iter().map(String::as_str).collect();
    let new: Vec<String> = threads
        .keys()
        .filter(|k| !have.contains(k.as_str()))
        .cloned()
        .collect();
    if !new.is_empty() {
        known.threads.extend(new);
        known.threads.sort();
        s.put(THREADS, &known.encode_to_vec())?;
    }
    for (thread, state) in threads {
        s.put(&thread_key(thread), &state.encode_to_vec())?;
    }
    Ok(())
}

/// After a successful write, forgets the threads written, except any that
/// changed meanwhile (a `reset` during the write): those are written by
/// the next `done`.
fn settle(pending: &mut Pending, written: BTreeMap<String, ThreadUsage>) {
    for (thread, state) in written {
        if pending.threads.get(&thread) == Some(&state) {
            pending.threads.remove(&thread);
        }
    }
}

/// The node's book: the sum of every thread's, sorted by day, model and
/// backend.
fn total<S: States + ?Sized>(s: &S) -> Result<u::UsageBook, UsageError> {
    let mut all = u::UsageBook::default();
    for thread in list(s)?.threads {
        let key = thread_key(&thread);
        let Some(bytes) = s.get(&key).map_err(failed)? else {
            continue;
        };
        let state =
            ThreadUsage::decode(bytes.as_slice()).map_err(|e| failed(format!("{key}: {e}")))?;
        for r in state.book.unwrap_or_default().rows {
            merge(&mut all, &r);
        }
    }
    all.rows
        .sort_by(|a, b| (&a.day, &a.model, &a.backend).cmp(&(&b.day, &b.model, &b.backend)));
    Ok(all)
}

/// `book` with the accounts of each backend summed under the backend's id.
fn by_backend(book: u::UsageBook) -> u::UsageBook {
    let mut all = u::UsageBook::default();
    for mut r in book.rows {
        r.backend = r
            .backend
            .map(|id| backend_of(&id).unwrap_or(&id).to_owned());
        merge(&mut all, &r);
    }
    all
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn task(e: tokio::task::JoinError) -> FollowError {
    FollowError::Task(e.to_string())
}

/// The usage index feed: a `FollowSink` named `"usage2"`.
///
/// Pending changes survive a failed round: they are dropped only once
/// `done` has written them, and entries already counted are skipped when
/// the follower feeds them again.
pub struct UsageSink {
    store: Arc<Store>,
    pending: Mutex<Pending>,
}

impl UsageSink {
    pub fn new(store: Arc<Store>) -> Arc<UsageSink> {
        Arc::new(UsageSink {
            store,
            pending: Mutex::new(Pending::default()),
        })
    }
}

impl FollowSink for UsageSink {
    fn name(&self) -> &'static str {
        "usage2"
    }

    fn entries<'a>(
        &'a self,
        thread: &'a Address,
        entries: &'a [StoredEntry],
    ) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async move {
            let key = thread.to_string();
            let cached = lock(&self.pending).threads.contains_key(&key);
            if !cached {
                // A redb read: off the async thread, and not under the lock.
                let store = Arc::clone(&self.store);
                let k = key.clone();
                let stored = tokio::task::spawn_blocking(move || load(&*store, &k))
                    .await
                    .map_err(task)??;
                lock(&self.pending)
                    .threads
                    .entry(key.clone())
                    .or_insert(stored);
            }
            let mut pending = lock(&self.pending);
            let state = pending.threads.entry(key).or_default();
            for e in entries {
                feed(state, e);
            }
            Ok(())
        })
    }

    fn reset<'a>(&'a self, thread: &'a Address) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async move {
            // An empty state (no book, no model, seq 0) replaces the stored
            // one at the next `done`, and the thread is fed from its start.
            lock(&self.pending)
                .threads
                .insert(thread.to_string(), ThreadUsage::default());
            Ok(())
        })
    }

    fn done<'a>(&'a self) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async move {
            let threads = lock(&self.pending).threads.clone();
            if threads.is_empty() {
                return Ok(());
            }
            let store = Arc::clone(&self.store);
            let written =
                tokio::task::spawn_blocking(move || apply(&*store, &threads).map(|()| threads))
                    .await
                    .map_err(task)??;
            settle(&mut lock(&self.pending), written);
            Ok(())
        })
    }
}

/// Writes plugins' helper calls to the usage service's log at `log`
/// (`svc/usage` on this node), where `plugins` reads them.
pub struct PluginLedger {
    store: Arc<Store>,
    log: Address,
}

impl PluginLedger {
    /// `node` is this node's address (or any address on it).
    pub fn new(store: Arc<Store>, node: &Address) -> Result<PluginLedger, rt::ServiceError> {
        Ok(PluginLedger {
            store,
            log: usage_log(node)?,
        })
    }

    /// Books one call: `actor` made it, `taint` is its entry taint bits.
    pub async fn record(
        &self,
        actor: &Address,
        call: &u::PluginCalledEvent,
        taint: u32,
    ) -> Result<(), rt::ServiceError> {
        append_event(
            &self.store,
            &self.log,
            actor,
            PLUGIN_CALLED,
            call,
            None,
            taint,
        )
        .await
        .map(|_| ())
    }
}

/// The usage service's own log on the node of `at`.
fn usage_log(at: &Address) -> Result<Address, rt::ServiceError> {
    at.node_address().child("svc", "usage").map_err(|e| {
        rt::ServiceError::new(
            USAGE_FAILED,
            format!("the usage log address: {e}"),
            "report it",
        )
    })
}

/// Counts one `usage.plugin_called` entry into the book, which stays
/// sorted by day, plugin and model.
fn book_call(book: &mut u::PluginBook, e: &StoredEntry) {
    if e.entry.kind != PLUGIN_CALLED {
        return;
    }
    // An undecodable payload is skipped, as in the thread books.
    let Ok(ev) = u::PluginCalledEvent::decode(e.entry.payload.as_ref()) else {
        return;
    };
    let day = day_of(e.entry.time_ms);
    let model = if ev.model.is_empty() {
        UNKNOWN_MODEL.to_owned()
    } else {
        ev.model
    };
    let key = (day.as_str(), ev.plugin.as_str(), model.as_str());
    let at = book
        .rows
        .binary_search_by(|r| (r.day.as_str(), r.plugin.as_str(), r.model.as_str()).cmp(&key));
    let i = match at {
        Ok(i) => i,
        Err(i) => {
            book.rows.insert(
                i,
                u::PluginUsage {
                    day: day.clone(),
                    plugin: ev.plugin.clone(),
                    model: model.clone(),
                    ..Default::default()
                },
            );
            i
        }
    };
    let r = &mut book.rows[i];
    r.calls = r.calls.saturating_add(1);
    r.input_tokens = r.input_tokens.saturating_add(ev.input_tokens);
    r.output_tokens = r.output_tokens.saturating_add(ev.output_tokens);
    r.cost_usd += cost(ev.cost_usd);
}

/// The `usage` service (hosted under the key `"usage"`).
pub struct Usage {
    store: Arc<Store>,
    budgets: Arc<dyn BudgetReader>,
    limits: Option<Arc<dyn LimitsReader>>,
}

impl Usage {
    pub fn new(store: Arc<Store>, budgets: Arc<dyn BudgetReader>) -> Usage {
        Usage {
            store,
            budgets,
            limits: None,
        }
    }

    #[must_use]
    pub fn with_limits(mut self, limits: Arc<dyn LimitsReader>) -> Usage {
        self.limits = Some(limits);
        self
    }
}

impl UsageService<CallCtx> for Usage {
    fn days<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: u::DaysRequest,
    ) -> rt::BoxFuture<'a, Result<u::DaysReply, UsageError>> {
        Box::pin(async move {
            let since = req.since_day.unwrap_or_default();
            if !since.is_empty() && !is_day(&since) {
                return Err(failed(format!("since_day {since:?} is not YYYY-MM-DD")));
            }
            // One redb read per thread: off the async thread.
            let store = Arc::clone(&self.store);
            let mut book = tokio::task::spawn_blocking(move || total(&*store))
                .await
                .map_err(failed)??;
            if !ctx.allows(ACCOUNTS_READ) {
                book = by_backend(book);
            }
            Ok(u::DaysReply {
                rows: book.rows.into_iter().filter(|r| r.day >= since).collect(),
            })
        })
    }

    fn plugins<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: u::PluginsRequest,
    ) -> rt::BoxFuture<'a, Result<u::PluginsReply, UsageError>> {
        Box::pin(async move {
            let since = req.since_day.unwrap_or_default();
            if !since.is_empty() && !is_day(&since) {
                return Err(failed(format!("since_day {since:?} is not YYYY-MM-DD")));
            }
            let log = usage_log(ctx.service()).map_err(UsageError::Other)?;
            let book: u::PluginBook = folded(&self.store, &log, PLUGINS, book_call)
                .await
                .map_err(UsageError::Other)?;
            Ok(u::PluginsReply {
                rows: book.rows.into_iter().filter(|r| r.day >= since).collect(),
            })
        })
    }

    fn limits<'a>(
        &'a self,
        ctx: &'a CallCtx,
        _req: u::LimitsRequest,
    ) -> rt::BoxFuture<'a, Result<u::LimitsReply, UsageError>> {
        Box::pin(async move {
            let limits = self.limits.as_ref();
            let mut limits = limits.map_or_else(Vec::new, |l| l.plan_limits(now_ms()));
            if !ctx.allows(ACCOUNTS_READ) {
                limits.retain(|l| is_main(&l.backend));
            }
            Ok(u::LimitsReply { limits })
        })
    }

    fn budget<'a>(
        &'a self,
        ctx: &'a CallCtx,
        _req: u::BudgetRequest,
    ) -> rt::BoxFuture<'a, Result<u::BudgetReply, UsageError>> {
        Box::pin(async move {
            let l = ctx.limits();
            Ok(u::BudgetReply {
                budget: Some(u::Budget {
                    token_budget: l.token_budget,
                    tokens_used: self.budgets.tokens_used(ctx.grant()),
                    wall_budget_ms: l.wall_budget_ms,
                    concurrency: l.concurrency,
                    // `Limits::expires_at` is Unix seconds; schema `time` is ms.
                    expires_at: l.expires_at.saturating_mul(1000),
                    isolation: ctx.runs_as().to_string(),
                }),
            })
        })
    }
}

impl Hosted for Usage {
    fn key(&self) -> &'static str {
        "usage"
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        usage::dispatch(self, ctx, method, args)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// An in-memory `States` whose puts fail once `puts_left` runs out.
    #[derive(Default)]
    struct Flaky {
        map: Mutex<BTreeMap<String, Vec<u8>>>,
        puts_left: Mutex<Option<usize>>,
    }

    impl States for Flaky {
        fn get(&self, key: &str) -> Result<Option<Vec<u8>>, FollowError> {
            Ok(lock(&self.map).get(key).cloned())
        }

        fn put(&self, key: &str, bytes: &[u8]) -> Result<(), FollowError> {
            let mut left = lock(&self.puts_left);
            if let Some(n) = left.as_mut() {
                if *n == 0 {
                    return Err(FollowError::Task("injected put failure".into()));
                }
                *n -= 1;
            }
            lock(&self.map).insert(key.to_owned(), bytes.to_vec());
            Ok(())
        }
    }

    fn state(model: &str, input: u64, seq: u64) -> ThreadUsage {
        let mut book = u::UsageBook::default();
        let ev = t::TurnEndedEvent {
            usage: Some(t::Usage {
                input_tokens: input,
                ..Default::default()
            }),
            cost_usd: Some(0.25),
            ..Default::default()
        };
        add(&mut book, "2026-12-26", model, Some("claude"), &ev);
        ThreadUsage {
            book: Some(book),
            model: Some(model.into()),
            seq,
            ..Default::default()
        }
    }

    fn inputs(s: &Flaky) -> Vec<(String, u64, u32)> {
        total(s)
            .unwrap()
            .rows
            .into_iter()
            .map(|r| (r.model, r.input_tokens, r.turns))
            .collect()
    }

    #[test]
    fn a_write_that_fails_part_way_is_finished_by_the_retry_without_double_counting() {
        let s = Flaky::default();
        let threads: BTreeMap<String, ThreadUsage> = [
            ("a".to_owned(), state("opus", 10, 3)),
            ("b".to_owned(), state("haiku", 1, 7)),
        ]
        .into();
        // The list and thread a are written, then thread b fails.
        *lock(&s.puts_left) = Some(2);
        assert!(apply(&s, &threads).is_err());
        assert_eq!(inputs(&s), [("opus".to_owned(), 10, 1)]);

        *lock(&s.puts_left) = None;
        apply(&s, &threads).unwrap();
        apply(&s, &threads).unwrap();
        assert_eq!(
            inputs(&s),
            [("haiku".to_owned(), 1, 1), ("opus".to_owned(), 10, 1)],
            "writing the same states again changes nothing"
        );
        assert_eq!(
            load(&s, "b").unwrap().seq,
            7,
            "the seq is stored with the book"
        );
    }

    #[test]
    fn an_undecodable_thread_list_fails_instead_of_dropping_threads() {
        let s = Flaky::default();
        lock(&s.map).insert(THREADS.into(), vec![0xff, 0xff, 0xff]);
        let threads: BTreeMap<String, ThreadUsage> = [("a".to_owned(), state("opus", 1, 1))].into();
        let err = apply(&s, &threads).unwrap_err();
        assert_eq!(err.code(), USAGE_FAILED);
        assert!(total(&s).is_err());
    }

    #[test]
    fn settle_keeps_a_thread_reset_during_the_write() {
        let written: BTreeMap<String, ThreadUsage> = [
            ("a".to_owned(), state("opus", 10, 3)),
            ("b".to_owned(), state("haiku", 1, 7)),
        ]
        .into();
        let mut pending = Pending {
            threads: written.clone(),
        };
        pending.threads.insert("b".into(), ThreadUsage::default());
        settle(&mut pending, written);
        assert_eq!(pending.threads.keys().collect::<Vec<_>>(), ["b"]);
        assert_eq!(pending.threads["b"], ThreadUsage::default());
    }

    #[test]
    fn days_must_be_zero_padded() {
        assert!(is_day("2026-01-05"));
        assert!(!is_day("2026-1-5"));
        assert!(!is_day("2026/01/05"));
        assert!(!is_day("20260105xx"));
    }

    #[test]
    fn a_bad_cost_counts_as_none() {
        for bad in [f64::NAN, f64::INFINITY, -1.0] {
            let mut book = u::UsageBook::default();
            let ev = t::TurnEndedEvent {
                cost_usd: Some(bad),
                ..Default::default()
            };
            add(&mut book, "2026-12-26", "opus", Some("claude"), &ev);
            add(
                &mut book,
                "2026-12-26",
                "opus",
                Some("claude"),
                &t::TurnEndedEvent {
                    cost_usd: Some(0.5),
                    ..Default::default()
                },
            );
            assert_eq!(book.rows[0].cost_usd, 0.5, "{bad}");
            assert_eq!(book.rows[0].turns, 2);
        }
    }

    #[test]
    fn subtract_drops_rows_with_no_turns_left() {
        let mut total = state("opus", 10, 1).book.unwrap();
        subtract(&mut total, &state("opus", 4, 1).book.unwrap());
        assert!(total.rows.is_empty());
    }
}
