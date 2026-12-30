//! Helper completions for `backends.complete` (spec 10.1, Plan 9 Decision
//! 12): short one-off model calls for plugins (titles, summaries), 0.5's
//! `Model:Complete`. Each call waits for a place in the node's one
//! [`HelperQueue`] (the limits keeper reports who waits), then asks the
//! backend once ([`Asker`]: the real one runs its CLI headless through
//! `h7_backend_runtime::helper`). The tokens a call used are charged to the
//! caller's grant, so its `usage.budget` counts them.
//!
//! As in 0.5, only Claude Code answers helper calls; a call that names no
//! backend uses it, and one that names no model uses its small model. And
//! as in 0.5, a call while the backend's plan limit is hit fails with
//! `h7/limited` before anything runs ([`PlanLimits`]), so a plugin does not
//! spend its retries on a CLI that will refuse.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use h7_backend_runtime::BoxFuture;
use h7_backend_runtime::helper::{
    self, HelperAnswer, HelperAsk, HelperCli, HelperError, HelperUsage,
};
use h7_kernel::{Address, genesis_hash};
use h7_services_api::errors::BackendsError;
use h7_services_api::pb::backends as b;
use h7_services_api::pb::thread as t;
use h7_services_api::pb::usage as u;
use h7_services_api::rt;
use h7_services_host::follow::{FollowError, FollowSink};
use h7_services_host::{CallCtx, now_ms};
use h7_store::catchup::CatchUp;
use h7_store::frame::StoredEntry;
use h7_store::store::Store;
use h7_svc_backends::Helper;
use h7_svc_usage::PluginLedger;
use h7_threads::limits::HelperQueue;
use h7_warden::{Budgets, Vault, budget_chain};
use prost::Message;

use crate::error::ServerError;

/// Helper calls that run at once, for every plugin together (0.5's
/// `MAX_IN_FLIGHT`). `[limits] helper_queue` more may wait.
pub const HELPER_SLOTS: usize = 4;
/// How long one helper run may take once it has a slot (0.5's default).
pub const RUN_TIMEOUT: Duration = Duration::from_secs(60);
/// `max_tokens` when a call gives none (0.5's default).
pub const DEFAULT_MAX_TOKENS: u32 = 1024;
/// The backend of a call that names none.
pub const DEFAULT_BACKEND: &str = "claude";

/// The code of a helper call refused while its backend's plan limit is hit.
pub const LIMITED: &str = h7_errors::codes::legacy::LIMITED.as_str();

/// How long a hit limit that names no reset time holds: the plan's short
/// (5-hour) window, as in 0.5. A newer report replaces it sooner.
pub const UNKNOWN_RESET: Duration = Duration::from_secs(5 * 60 * 60);

/// The last plan limits each backend reported (`thread.limits` in any of
/// its threads' logs), by backend id: a log follower keeps it, in memory
/// like 0.5's.
pub struct PlanLimits {
    store: Arc<Store>,
    /// Each thread's backend, from its `thread.created`.
    backend_of: Mutex<HashMap<String, String>>,
    /// The last report by backend id.
    last: Mutex<BTreeMap<String, Report>>,
}

/// One backend's last plan limits report.
#[derive(Clone, Copy)]
struct Report {
    limited: bool,
    resets_at_ms: Option<u64>,
    /// When it was reported (its log entry's time).
    at_ms: u64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl PlanLimits {
    pub fn new(store: Arc<Store>) -> Arc<PlanLimits> {
        Arc::new(PlanLimits {
            store,
            backend_of: Mutex::new(HashMap::new()),
            last: Mutex::new(BTreeMap::new()),
        })
    }

    /// `backend` reported `ev` at `at_ms`; a later report replaces an
    /// earlier one, an older one is ignored.
    pub fn seen(&self, backend: &str, ev: &t::LimitsEvent, at_ms: u64) {
        let mut last = lock(&self.last);
        if last.get(backend).is_some_and(|r| r.at_ms > at_ms) {
            return;
        }
        let report = Report {
            limited: ev.limited,
            resets_at_ms: ev.resets_at_ms,
            at_ms,
        };
        last.insert(backend.to_owned(), report);
    }

    /// When `backend`'s hit limit resets, if it is hit at `now_ms`: its last
    /// report said so and the reset it named (else [`UNKNOWN_RESET`] after
    /// the report) has not come.
    pub fn limited_until(&self, backend: &str, now_ms: u64) -> Option<u64> {
        let last = lock(&self.last);
        let r = last.get(backend).copied()?;
        let hold = u64::try_from(UNKNOWN_RESET.as_millis()).unwrap_or(u64::MAX);
        let until = r
            .resets_at_ms
            .unwrap_or_else(|| r.at_ms.saturating_add(hold));
        (r.limited && now_ms < until).then_some(until)
    }

    /// The backend of `thread`: remembered, else from its first entry.
    async fn backend(&self, thread: &Address) -> Result<Option<String>, FollowError> {
        let key = thread.to_string();
        if let Some(b) = lock(&self.backend_of).get(&key) {
            return Ok(Some(b.clone()));
        }
        let first = self
            .store
            .logs()
            .catch_up(thread, 0, genesis_hash(thread), 1)
            .await?;
        let CatchUp::Entries { entries, .. } = first else {
            return Ok(None);
        };
        let backend = entries.first().and_then(created_backend);
        if let Some(b) = &backend {
            lock(&self.backend_of).insert(key, b.clone());
        }
        Ok(backend)
    }
}

fn created_backend(e: &StoredEntry) -> Option<String> {
    (e.entry.kind == "thread.created")
        .then(|| t::CreatedEvent::decode(e.entry.payload.as_ref()).ok())
        .flatten()
        .map(|ev| ev.backend)
        .filter(|b| !b.is_empty())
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
            for e in entries {
                if let Some(b) = created_backend(e) {
                    lock(&self.backend_of).insert(thread.to_string(), b);
                    continue;
                }
                if e.entry.kind != "thread.limits" {
                    continue;
                }
                // An undecodable payload is skipped: a bad entry must not
                // stall the follower.
                let Ok(ev) = t::LimitsEvent::decode(e.entry.payload.as_ref()) else {
                    continue;
                };
                if let Some(backend) = self.backend(thread).await? {
                    self.seen(&backend, &ev, e.entry.time_ms);
                }
            }
            Ok(())
        })
    }

    fn reset<'a>(&'a self, _thread: &'a Address) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async { Ok(()) })
    }

    fn done<'a>(&'a self) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        Box::pin(async { Ok(()) })
    }
}

/// How one backend answers a helper call.
pub trait Asker: Send + Sync + 'static {
    /// The model a call that names none uses.
    fn small_model(&self) -> &str;
    fn ask<'a>(&'a self, ask: &'a HelperAsk) -> BoxFuture<'a, Result<HelperAnswer, HelperError>>;
}

/// A backend's CLI, run once per call in `cwd` with the vault's secrets
/// and stopped after `timeout`.
pub struct CliAsker {
    cli: Arc<dyn HelperCli>,
    vault: Arc<Vault>,
    cwd: PathBuf,
    timeout: Duration,
}

impl CliAsker {
    pub fn new(cli: Arc<dyn HelperCli>, vault: Arc<Vault>, cwd: PathBuf) -> CliAsker {
        CliAsker {
            cli,
            vault,
            cwd,
            timeout: RUN_TIMEOUT,
        }
    }
}

impl Asker for CliAsker {
    fn small_model(&self) -> &str {
        self.cli.small_model()
    }

    fn ask<'a>(&'a self, ask: &'a HelperAsk) -> BoxFuture<'a, Result<HelperAnswer, HelperError>> {
        Box::pin(helper::ask(
            self.cli.as_ref(),
            ask,
            &self.cwd,
            &self.vault,
            self.timeout,
        ))
    }
}

/// The backends that answer helper calls, by id, each run in `cwd` (the
/// H7 home: a call belongs to no folder). The binary names the agents
/// (spec 15, I4).
pub fn helper_askers(
    vault: Arc<Vault>,
    cwd: PathBuf,
) -> Result<BTreeMap<String, Arc<dyn Asker>>, ServerError> {
    let claude = h7_backend_claude::ClaudeBackend::new()
        .map_err(|e| ServerError::start("the claude backend", e))?;
    let mut askers: BTreeMap<String, Arc<dyn Asker>> = BTreeMap::new();
    askers.insert(
        DEFAULT_BACKEND.into(),
        Arc::new(CliAsker::new(Arc::new(claude), vault, cwd)),
    );
    Ok(askers)
}

/// The `backends` service's [`Helper`]: queued, asked once, charged.
pub struct QueuedHelper {
    queue: Arc<HelperQueue>,
    askers: BTreeMap<String, Arc<dyn Asker>>,
    budgets: Arc<dyn Budgets>,
    limits: Option<Arc<PlanLimits>>,
    ledger: Option<Arc<PluginLedger>>,
}

impl QueuedHelper {
    pub fn new(
        queue: Arc<HelperQueue>,
        askers: BTreeMap<String, Arc<dyn Asker>>,
        budgets: Arc<dyn Budgets>,
    ) -> QueuedHelper {
        QueuedHelper {
            queue,
            askers,
            budgets,
            limits: None,
            ledger: None,
        }
    }

    /// Refuses calls with `h7/limited` while `limits` says the backend's
    /// plan limit is hit.
    pub fn with_plan_limits(mut self, limits: Arc<PlanLimits>) -> QueuedHelper {
        self.limits = Some(limits);
        self
    }

    /// Books plugins' calls in the usage service's ledger (0.5's /usage
    /// Plugins tab).
    pub fn with_ledger(mut self, ledger: Arc<PluginLedger>) -> QueuedHelper {
        self.ledger = Some(ledger);
        self
    }

    /// Charges what a call used to every level of the caller's grant, and
    /// books a plugin's call (`model` when the CLI named none).
    async fn charge(&self, ctx: &CallCtx, usage: &HelperUsage, model: &str) {
        let tokens = usage.input_tokens.saturating_add(usage.output_tokens);
        if tokens > 0 {
            self.budgets
                .record_tokens(&budget_chain(ctx.grant()), tokens);
        }
        let (Some(ledger), Some(plugin)) = (&self.ledger, ctx.plugin_name()) else {
            return;
        };
        let call = u::PluginCalledEvent {
            plugin: plugin.to_owned(),
            model: usage.model.clone().unwrap_or_else(|| model.to_owned()),
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cost_usd: usage.cost_usd,
        };
        // The answer stands even when the ledger cannot be written.
        if let Err(e) = ledger.record(ctx.caller(), &call, ctx.taint().bits()).await {
            tracing::warn!(plugin, error = %e, "a plugin's helper call was not booked");
        }
    }
}

/// A coded service error; `next` defaults to the registry's for `code`.
fn service_error(code: &str, message: String, next: Option<String>) -> BackendsError {
    let next = next.unwrap_or_else(|| {
        h7_errors::Registry::builtin()
            .by_text(code)
            .map_or("", |spec| spec.next)
            .to_owned()
    });
    BackendsError::Other(rt::ServiceError::new(code, message, next))
}

impl Helper for QueuedHelper {
    fn complete<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: b::CompleteRequest,
    ) -> rt::BoxFuture<'a, Result<b::CompleteReply, BackendsError>> {
        Box::pin(async move {
            let backend = req.backend.as_deref().unwrap_or(DEFAULT_BACKEND);
            let Some(asker) = self.askers.get(backend).cloned() else {
                return Err(BackendsError::BackendsNoHelper {
                    why: format!(
                        "backend {backend} does not answer helper calls; leave the backend \
                         unset to use {DEFAULT_BACKEND}"
                    ),
                });
            };
            if let Some(until) = self
                .limits
                .as_ref()
                .and_then(|l| l.limited_until(backend, now_ms()))
            {
                return Err(service_error(
                    LIMITED,
                    format!(
                        "{backend}'s plan limit is hit; helper calls run again after it resets \
                         (unix ms {until})"
                    ),
                    None,
                ));
            }
            let ask = HelperAsk {
                model: req.model.unwrap_or_else(|| asker.small_model().to_owned()),
                prompt: req.prompt,
                system: req.system,
                max_tokens: req.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
            };
            match self.queue.run(asker.ask(&ask)).await {
                Ok(Ok(answer)) => {
                    self.charge(ctx, &answer.usage, &ask.model).await;
                    Ok(b::CompleteReply {
                        text: answer.text,
                        input_tokens: answer.usage.input_tokens,
                        output_tokens: answer.usage.output_tokens,
                    })
                }
                Ok(Err(e)) => {
                    if let Some(usage) = e.usage() {
                        self.charge(ctx, usage, &ask.model).await;
                    }
                    // A missing CLI names how to install it.
                    let next = h7_errors::Coded::next_step(&e);
                    Err(service_error(e.code(), e.to_string(), next))
                }
                // No slot within `[limits] helper_timeout_s`: nothing ran.
                Err(e) => Err(service_error(e.code(), e.to_string(), None)),
            }
        })
    }
}
