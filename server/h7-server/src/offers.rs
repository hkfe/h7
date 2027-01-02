//! Fills the catalog's providers from the real providers (client parity
//! design, section 2): each backend starts once with no prompt, reports what
//! it offers (`ModelsOffered`, `CommandsOffered`) and is stopped. A backend
//! that cannot start is offered disabled, with its error as the reason
//! (a CLI that is missing or too old: what to install).
//! Nothing here guesses a model or an effort.

use std::error::Error as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use h7_backend_contract::{
    BackendManifest, EventBody, ProviderCommand, ProviderModel, mode_option, with_option,
};
use h7_backend_runtime::launch::{DetectError, SpawnError};
use h7_backend_runtime::{SessionEvent, SessionStart};
use h7_backend_services::offers::{hook_coverage, plugin_tools, provider_down, provider_set};
use h7_services_api::pb::catalog as c;
use h7_svc_catalog::Catalog;
use h7_threads::ThreadError;
use h7_threads::host::{CliNotReady, EngineFactory};
use tokio::task::JoinHandle;

use crate::backend_switch::{ALWAYS_ON, Switches};
use tokio::time::Instant;

/// How long a backend may take, from its start, to list its models.
pub const PROBE_WAIT: Duration = Duration::from_secs(30);
/// Once the models are in, how long to wait for the commands, which some
/// providers send a little later and some never send.
pub const COMMANDS_WAIT: Duration = Duration::from_secs(3);
/// Grace for stopping the probe's process.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// What one probe learned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probed {
    /// It started. Each list is the provider's last whole report, empty
    /// when it sent none before the wait ran out.
    Offered {
        models: Vec<ProviderModel>,
        commands: Vec<ProviderCommand>,
    },
    /// It could not start, or ended before it listed its models.
    Down(String),
}

fn start_failure(e: &ThreadError, label: &str) -> String {
    let Some(source) = e.source() else {
        return e.to_string();
    };
    match source.downcast_ref::<CliNotReady>() {
        Some(not_ready) => not_ready_reason(label, not_ready),
        None => source.to_string(),
    }
}

/// What the picker says of a backend whose CLI cannot run, in a line: not
/// installed, or too old, with the install hint as the next step.
pub fn not_ready_reason(label: &str, e: &CliNotReady) -> String {
    let hint = e.hint.trim();
    match &e.cause {
        DetectError::Spawn(SpawnError::NotFound { .. }) if hint.is_empty() => {
            format!("{label} is not installed")
        }
        DetectError::Spawn(SpawnError::NotFound { .. }) => {
            format!("{label} is not installed. {hint}")
        }
        DetectError::TooOld { found, min, .. } => {
            // "Install the Codex CLI: npm install -g @openai/codex": the command.
            let command = hint.split_once(": ").map_or(hint, |(_, c)| c.trim());
            if command.is_empty() {
                format!("{label} {found} is too old: H7 needs {min} or newer")
            } else {
                format!("{label} {found} is too old: H7 needs {min} or newer. Update it: {command}")
            }
        }
        _ => e.to_string(),
    }
}

/// Starts `factory`'s backend in `cwd` with no prompt and reads its offers
/// until it has listed its models (and its commands, or [`COMMANDS_WAIT`]
/// more), then stops it. Times are tokio's, so tests can pause the clock.
pub async fn probe(factory: &dyn EngineFactory, cwd: &Path) -> Probed {
    let id = factory.manifest().backend.id.clone();
    let start = SessionStart::new(id.clone(), cwd);
    let deadline = Instant::now() + PROBE_WAIT;
    let pre = match tokio::time::timeout_at(deadline, factory.start(&start)).await {
        Ok(Ok(pre)) => pre,
        Ok(Err(e)) => return Probed::Down(start_failure(&e, &factory.manifest().backend.name)),
        Err(_) => {
            return Probed::Down(format!(
                "{id} did not start within {} s",
                PROBE_WAIT.as_secs()
            ));
        }
    };
    let mut events = pre.events;
    let mut models: Option<Vec<ProviderModel>> = None;
    let mut commands: Option<Vec<ProviderCommand>> = None;
    let mut until = deadline;
    let mut ended: Option<String> = None;
    while models.is_none() || commands.is_none() {
        match tokio::time::timeout_at(until, events.recv()).await {
            Ok(Some(SessionEvent::Backend(e))) if e.agent.is_none() => match e.body {
                EventBody::ModelsOffered { models: m } => {
                    if models.is_none() {
                        until = until.min(Instant::now() + COMMANDS_WAIT);
                    }
                    models = Some(m);
                }
                EventBody::CommandsOffered { commands: c } => commands = Some(c),
                _ => {}
            },
            Ok(Some(SessionEvent::Backend(_))) => {}
            Ok(Some(SessionEvent::Exited {
                code, stderr_tail, ..
            })) => {
                let code = code.map_or_else(|| "a signal".to_owned(), |c| format!("code {c}"));
                let tail = stderr_tail.trim();
                ended = Some(if tail.is_empty() {
                    format!("{id} ended with {code} before it listed its models")
                } else {
                    format!("{id} ended with {code} before it listed its models: {tail}")
                });
                break;
            }
            Ok(None) | Err(_) => break,
        }
    }
    drop(events);
    let _ = pre.engine.stop(STOP_GRACE).await;
    match (models, ended) {
        (None, Some(why)) => Probed::Down(why),
        (models, _) => Probed::Offered {
            models: models.unwrap_or_default(),
            commands: commands.unwrap_or_default(),
        },
    }
}

/// `report` with the provider facts clients used to hard-code (contract
/// spec 6.2): whether its agent takes over a thread in place, from the
/// manifest (every backend with a `[seed]` table does, routes spec 12,
/// T3), whether a new thread starts on it, how much each hook point sees
/// on it (plugin API v3 8.6) and how its agent gets plugin tools (14.1).
fn with_facts(mut report: c::ProviderSetEvent, manifest: &BackendManifest) -> c::ProviderSetEvent {
    report.takes_over = Some(manifest.takes_over());
    report.hook_coverage = hook_coverage(manifest);
    report.plugin_tools = Some(plugin_tools(manifest) as i32);
    // New threads start on the backend that is always on, not on the
    // helpers' backend, which may change on its own.
    report.default = Some(manifest.backend.id == ALWAYS_ON);
    report
}

/// Probes one backend and offers what it learned as provider `order`.
pub async fn offer(catalog: &Catalog, factory: &dyn EngineFactory, order: u32, cwd: &Path) {
    let manifest = factory.manifest();
    let (id, label) = (&manifest.backend.id, &manifest.backend.name);
    let report = match probe(factory, cwd).await {
        Probed::Offered { models, commands } => {
            if models.is_empty() {
                tracing::warn!(backend = %id, "the backend listed no models");
            }
            // Modes from the manifest where the provider reports none.
            let models = with_option(models, mode_option(&manifest.modes));
            provider_set(id, label, order, models, commands)
        }
        Probed::Down(why) => {
            tracing::info!(backend = %id, "the backend cannot run now: {why}");
            provider_down(id, label, order, why)
        }
    };
    let report = with_facts(report, manifest);
    if let Err(e) = catalog.offer_provider(report).await {
        tracing::warn!(backend = %id, "the catalog did not take the provider: {e}");
    }
}

/// Offers a backend `config.toml` turns off: disabled, with `why`, and
/// never started.
pub async fn offer_off(catalog: &Catalog, factory: &dyn EngineFactory, order: u32, why: String) {
    let manifest = factory.manifest();
    let (id, label) = (&manifest.backend.id, &manifest.backend.name);
    let report = with_facts(provider_down(id, label, order, why), manifest);
    if let Err(e) = catalog.offer_provider(report).await {
        tracing::warn!(backend = %id, "the catalog did not take the provider: {e}");
    }
}

/// One background probe per backend, in parallel; provider order is the
/// backends' order. The caller aborts the tasks when it stops.
pub fn offer_all(
    catalog: Arc<Catalog>,
    engines: Vec<Arc<dyn EngineFactory>>,
    cwd: PathBuf,
) -> Vec<JoinHandle<()>> {
    offer_switched(catalog, engines, cwd, None)
}

/// [`offer_all`], but a backend `switches` turns off is offered disabled
/// ([`offer_off`]) instead of probed. `None` probes every one.
pub fn offer_switched(
    catalog: Arc<Catalog>,
    engines: Vec<Arc<dyn EngineFactory>>,
    cwd: PathBuf,
    switches: Option<Switches>,
) -> Vec<JoinHandle<()>> {
    (0u32..)
        .zip(engines)
        .map(|(order, factory)| {
            let (catalog, cwd) = (catalog.clone(), cwd.clone());
            let off = switches
                .as_ref()
                .and_then(|s| s.why_off(&factory.manifest().backend.id));
            tokio::spawn(async move {
                match off {
                    None => offer(&catalog, factory.as_ref(), order, &cwd).await,
                    Some(why) => offer_off(&catalog, factory.as_ref(), order, why).await,
                }
            })
        })
        .collect()
}
