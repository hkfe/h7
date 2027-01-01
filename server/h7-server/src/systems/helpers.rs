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
//!
//! The `backends` service says which login a call runs on; the limit is the
//! one of that login, and its CLI starts with the environment of that login
//! ([`HelperLogins::place`]), or not at all.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use h7_backend_runtime::BoxFuture;
use h7_backend_runtime::helper::{
    self, HelperAnswer, HelperAsk, HelperCli, HelperError, HelperUsage,
};
use h7_services_api::errors::BackendsError;
use h7_services_api::pb::backends as b;
use h7_services_api::pb::usage as u;
use h7_services_api::rt;
use h7_services_host::{CallCtx, now_ms};
use h7_svc_backends::{Helper, Login};
use h7_svc_usage::PluginLedger;
use h7_threads::limits::HelperQueue;
use h7_warden::{Budgets, Vault, budget_chain};

use super::helper_logins::HelperLogins;
use super::plan_limits::PlanLimits;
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
pub const LIMITED: &str = h7_errors::codes::BACKEND_LIMITED.as_str();

/// Why a backend gave no answer.
#[derive(Debug)]
pub enum AskError {
    /// The login cannot be used: nothing was started.
    Login(rt::ServiceError),
    Run(HelperError),
}

impl From<HelperError> for AskError {
    fn from(e: HelperError) -> AskError {
        AskError::Run(e)
    }
}

/// How one backend answers a helper call.
pub trait Asker: Send + Sync + 'static {
    /// The model a call that names none uses.
    fn small_model(&self) -> &str;
    /// `login` is the only login this may start a process on.
    fn ask<'a>(
        &'a self,
        login: &'a Login,
        ask: &'a HelperAsk,
    ) -> BoxFuture<'a, Result<HelperAnswer, AskError>>;
}

/// A backend's CLI, run once per call in `cwd` with the vault's secrets
/// and stopped after `timeout`. `cwd` is the H7 home, whose `config.toml`
/// may name the program.
pub struct CliAsker {
    cli: Arc<dyn HelperCli>,
    logins: Arc<HelperLogins>,
    vault: Arc<Vault>,
    cwd: PathBuf,
    timeout: Duration,
}

impl CliAsker {
    pub fn new(
        cli: Arc<dyn HelperCli>,
        logins: Arc<HelperLogins>,
        vault: Arc<Vault>,
        cwd: PathBuf,
    ) -> CliAsker {
        CliAsker {
            cli,
            logins,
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

    /// The login is checked here, when the call has its slot: it may have
    /// waited, and the account may be gone since.
    fn ask<'a>(
        &'a self,
        login: &'a Login,
        ask: &'a HelperAsk,
    ) -> BoxFuture<'a, Result<HelperAnswer, AskError>> {
        Box::pin(async move {
            let cli = self.cli.as_ref();
            let mut launch = helper::prepare(cli, ask, &self.cwd)?;
            if let Some(program) = crate::programs::program_for(&self.cwd, login.backend()) {
                launch.spec.program = program;
            }
            launch.spec = (self.logins.place(login, launch.spec).await).map_err(AskError::Login)?;
            Ok(helper::run(cli, ask, launch, &self.vault, self.timeout).await?)
        })
    }
}

/// The backends that answer helper calls, by id, each run in `cwd` (the
/// H7 home: a call belongs to no folder) on the login `logins` places it.
/// The binary names the agents (spec 15, I4).
pub fn helper_askers(
    logins: Arc<HelperLogins>,
    vault: Arc<Vault>,
    cwd: PathBuf,
) -> Result<BTreeMap<String, Arc<dyn Asker>>, ServerError> {
    let claude = h7_backend_claude::ClaudeBackend::new()
        .map_err(|e| ServerError::start("the claude backend", e))?;
    let mut askers: BTreeMap<String, Arc<dyn Asker>> = BTreeMap::new();
    askers.insert(
        DEFAULT_BACKEND.into(),
        Arc::new(CliAsker::new(Arc::new(claude), logins, vault, cwd)),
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
    fn default_backend(&self) -> &str {
        DEFAULT_BACKEND
    }

    fn answers(&self, backend: &str) -> bool {
        self.askers.contains_key(backend)
    }

    fn complete<'a>(
        &'a self,
        ctx: &'a CallCtx,
        login: &'a Login,
        req: b::CompleteRequest,
    ) -> rt::BoxFuture<'a, Result<b::CompleteReply, BackendsError>> {
        Box::pin(async move {
            let backend = login.backend();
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
                .and_then(|l| l.limited_until(login.id(), now_ms()))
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
            match self.queue.run(asker.ask(login, &ask)).await {
                Ok(Ok(answer)) => {
                    self.charge(ctx, &answer.usage, &ask.model).await;
                    Ok(b::CompleteReply {
                        text: answer.text,
                        input_tokens: answer.usage.input_tokens,
                        output_tokens: answer.usage.output_tokens,
                    })
                }
                Ok(Err(AskError::Login(e))) => Err(BackendsError::Other(e)),
                Ok(Err(AskError::Run(e))) => {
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
