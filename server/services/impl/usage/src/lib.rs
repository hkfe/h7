//! The usage service: H7's own token use from thread logs (a derived
//! index fed by a `Follower`), and the caller's grant budget.
//!
//! State, all derived and rebuilt from the logs, in the index's `state`
//! table: `usage/all` (the node's book, sorted by day then model),
//! `usage/thread/<thread>` (that thread's own book, so a reset can
//! subtract it) and `usage/model/<thread>` (the model the thread runs).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use h7_identity::VerifiedGrant;
use h7_kernel::Address;
use h7_services_api::errors::UsageError;
use h7_services_api::pb::{thread as t, usage as u};
use h7_services_api::rt;
use h7_services_api::usage::{self, UsageService};
use h7_services_host::follow::{FollowError, FollowSink};
use h7_services_host::{CallCtx, Hosted};
use h7_store::Store;
use h7_store::frame::StoredEntry;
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

const ALL: &str = "usage/all";
const UNKNOWN_MODEL: &str = "unknown";

fn thread_key(thread: &str) -> String {
    format!("usage/thread/{thread}")
}

fn model_key(thread: &str) -> String {
    format!("usage/model/{thread}")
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

fn row<'b>(book: &'b mut u::UsageBook, day: &str, model: &str) -> &'b mut u::DayUsage {
    let i = match book.rows.iter().position(|r| r.day == day && r.model == model) {
        Some(i) => i,
        None => {
            book.rows.push(u::DayUsage {
                day: day.to_owned(),
                model: model.to_owned(),
                ..Default::default()
            });
            book.rows.len() - 1
        }
    };
    &mut book.rows[i]
}

/// Adds one ended turn to the `(day, model)` row of `book`.
pub fn add(book: &mut u::UsageBook, day: &str, model: &str, ev: &t::TurnEndedEvent) {
    let usage = ev.usage.clone().unwrap_or_default();
    let r = row(book, day, model);
    r.input_tokens = r.input_tokens.saturating_add(usage.input_tokens);
    r.output_tokens = r.output_tokens.saturating_add(usage.output_tokens);
    r.cache_read_tokens = r.cache_read_tokens.saturating_add(usage.cache_read_tokens);
    r.cache_write_tokens = r.cache_write_tokens.saturating_add(usage.cache_write_tokens);
    r.cost_usd += ev.cost_usd.unwrap_or(0.0);
    r.turns = r.turns.saturating_add(1);
}

fn merge(book: &mut u::UsageBook, p: &u::DayUsage) {
    let r = row(book, &p.day, &p.model);
    r.input_tokens = r.input_tokens.saturating_add(p.input_tokens);
    r.output_tokens = r.output_tokens.saturating_add(p.output_tokens);
    r.cache_read_tokens = r.cache_read_tokens.saturating_add(p.cache_read_tokens);
    r.cache_write_tokens = r.cache_write_tokens.saturating_add(p.cache_write_tokens);
    r.cost_usd += p.cost_usd;
    r.turns = r.turns.saturating_add(p.turns);
}

/// Takes `part` out of `total`, never below zero; rows left with no
/// turns are dropped.
pub fn subtract(total: &mut u::UsageBook, part: &u::UsageBook) {
    for p in &part.rows {
        let r = row(total, &p.day, &p.model);
        r.input_tokens = r.input_tokens.saturating_sub(p.input_tokens);
        r.output_tokens = r.output_tokens.saturating_sub(p.output_tokens);
        r.cache_read_tokens = r.cache_read_tokens.saturating_sub(p.cache_read_tokens);
        r.cache_write_tokens = r.cache_write_tokens.saturating_sub(p.cache_write_tokens);
        r.cost_usd = (r.cost_usd - p.cost_usd).max(0.0);
        r.turns = r.turns.saturating_sub(p.turns);
    }
    total.rows.retain(|r| r.turns > 0);
}

/// A stored book; a missing or undecodable one reads as empty (it is
/// derived, and the next write replaces it).
fn book(store: &Store, key: &str) -> Result<u::UsageBook, FollowError> {
    Ok(store
        .index()
        .state(key)?
        .map(|b| u::UsageBook::decode(b.as_slice()).unwrap_or_default())
        .unwrap_or_default())
}

/// Changes seen in one round, written by `done`.
#[derive(Default)]
struct Pending {
    books: BTreeMap<String, u::UsageBook>,
    models: BTreeMap<String, String>,
    resets: Vec<String>,
}

/// Writes one round. Runs on a blocking thread: every `put_state` is a
/// redb commit.
fn apply(store: &Store, pending: Pending) -> Result<(), FollowError> {
    let index = store.index();
    let mut all = book(store, ALL)?;
    for thread in &pending.resets {
        let key = thread_key(thread);
        subtract(&mut all, &book(store, &key)?);
        index.put_state(&key, &u::UsageBook::default().encode_to_vec())?;
    }
    for (thread, part) in &pending.books {
        let key = thread_key(thread);
        let mut own = book(store, &key)?;
        for r in &part.rows {
            merge(&mut own, r);
            merge(&mut all, r);
        }
        index.put_state(&key, &own.encode_to_vec())?;
    }
    for (thread, model) in &pending.models {
        index.put_state(&model_key(thread), model.as_bytes())?;
    }
    all.rows.sort_by(|a, b| a.day.cmp(&b.day).then_with(|| a.model.cmp(&b.model)));
    index.put_state(ALL, &all.encode_to_vec())?;
    Ok(())
}

/// The usage index feed: a `FollowSink` named `"usage"`.
pub struct UsageSink {
    store: Arc<Store>,
    pending: Mutex<Pending>,
}

impl UsageSink {
    pub fn new(store: Arc<Store>) -> Arc<UsageSink> {
        Arc::new(UsageSink { store, pending: Mutex::new(Pending::default()) })
    }

    /// The model a thread runs now: this round's, else the stored one.
    fn model(&self, pending: &Pending, thread: &str) -> Result<String, FollowError> {
        if let Some(m) = pending.models.get(thread) {
            return Ok(m.clone());
        }
        Ok(self
            .store
            .index()
            .state(&model_key(thread))?
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_else(|| UNKNOWN_MODEL.into()))
    }
}

impl FollowSink for UsageSink {
    fn name(&self) -> &'static str {
        "usage"
    }

    fn entries<'a>(
        &'a self,
        thread: &'a Address,
        entries: &'a [StoredEntry],
    ) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async move {
            let key = thread.to_string();
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            for e in entries {
                let p = e.entry.payload.as_ref();
                // An undecodable payload is skipped: a bad entry must not
                // stall the follower.
                let model = match e.entry.kind.as_str() {
                    "thread.created" => t::CreatedEvent::decode(p).ok().and_then(|ev| ev.model),
                    "thread.session_started" => t::SessionStartedEvent::decode(p)
                        .ok()
                        .map(|ev| ev.model)
                        .filter(|m| !m.is_empty()),
                    "thread.model_changed" => {
                        t::ModelChangedEvent::decode(p).ok().map(|ev| ev.model)
                    }
                    "thread.turn_ended" => {
                        if let Ok(ev) = t::TurnEndedEvent::decode(p) {
                            let model = self.model(&pending, &key)?;
                            let book = pending.books.entry(key.clone()).or_default();
                            add(book, &day_of(e.entry.time_ms), &model, &ev);
                        }
                        None
                    }
                    _ => None,
                };
                if let Some(m) = model {
                    pending.models.insert(key.clone(), m);
                }
            }
            Ok(())
        })
    }

    fn reset<'a>(&'a self, thread: &'a Address) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async move {
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            let key = thread.to_string();
            pending.books.remove(&key);
            pending.models.remove(&key);
            pending.resets.push(key);
            Ok(())
        })
    }

    fn done<'a>(&'a self) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async move {
            let pending =
                std::mem::take(&mut *self.pending.lock().unwrap_or_else(PoisonError::into_inner));
            let store = Arc::clone(&self.store);
            tokio::task::spawn_blocking(move || apply(&store, pending))
                .await
                .map_err(|e| FollowError::Task(e.to_string()))?
        })
    }
}

/// The `usage` service (hosted under the key `"usage"`).
pub struct Usage {
    store: Arc<Store>,
    budgets: Arc<dyn BudgetReader>,
}

impl Usage {
    pub fn new(store: Arc<Store>, budgets: Arc<dyn BudgetReader>) -> Usage {
        Usage { store, budgets }
    }
}

fn failed(e: impl std::fmt::Display) -> UsageError {
    UsageError::UsageFailed { why: e.to_string() }
}

impl UsageService<CallCtx> for Usage {
    fn days<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        req: u::DaysRequest,
    ) -> rt::BoxFuture<'a, Result<u::DaysReply, UsageError>> {
        Box::pin(async move {
            let book = match self.store.index().state(ALL).map_err(failed)? {
                Some(bytes) => u::UsageBook::decode(bytes.as_slice()).map_err(failed)?,
                None => u::UsageBook::default(),
            };
            // Zero-padded ISO dates compare as strings.
            let since = req.since_day.unwrap_or_default();
            Ok(u::DaysReply { rows: book.rows.into_iter().filter(|r| r.day >= since).collect() })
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
