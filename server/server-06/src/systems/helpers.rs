//! Helper completions for `backends.complete` (spec 10.1, Plan 9 Decision
//! 12): short one-off model calls for plugins (titles, summaries), 0.5's
//! `Model:Complete`. Each call waits for a place in the node's one
//! [`HelperQueue`] (the limits keeper reports who waits), then asks the
//! backend once ([`Asker`]: the real one runs its CLI headless through
//! `h7_backend_runtime::helper`). The tokens a call used are charged to the
//! caller's grant, so its `usage.budget` counts them.
//!
//! As in 0.5, only Claude Code answers helper calls; a call that names no
//! backend uses it, and one that names no model uses its small model.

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
use h7_services_api::rt;
use h7_services_host::CallCtx;
use h7_svc_backends::Helper;
use h7_threads::limits::HelperQueue;
use h7_warden::{Budgets, Vault, budget_chain};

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
        }
    }

    /// Charges what a call used to every level of the caller's grant.
    fn charge(&self, ctx: &CallCtx, usage: &HelperUsage) {
        let tokens = usage.input_tokens.saturating_add(usage.output_tokens);
        if tokens > 0 {
            self.budgets
                .record_tokens(&budget_chain(ctx.grant()), tokens);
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
            let ask = HelperAsk {
                model: req.model.unwrap_or_else(|| asker.small_model().to_owned()),
                prompt: req.prompt,
                system: req.system,
                max_tokens: req.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
            };
            match self.queue.run(asker.ask(&ask)).await {
                Ok(Ok(answer)) => {
                    self.charge(ctx, &answer.usage);
                    Ok(b::CompleteReply {
                        text: answer.text,
                        input_tokens: answer.usage.input_tokens,
                        output_tokens: answer.usage.output_tokens,
                    })
                }
                Ok(Err(e)) => {
                    if let Some(usage) = e.usage() {
                        self.charge(ctx, usage);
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
