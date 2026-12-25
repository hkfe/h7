//! Model (apis/model, design spec 5.5 and 11): one-off completions outside
//! any thread, run with the user's own backend CLI and no tools.
//!
//! - Any model, no cap (decision D11): the install prompt is the only
//!   control. Every call that ran is recorded under the plugin in the
//!   [`ledger`], shown only in `/usage` → Plugins: an answer, an error
//!   result with what it used, and a time-out (one call, nothing known
//!   of its cost).
//! - A backend answers through its [`Completer`]; today only Claude Code
//!   has one ([`ClaudeCompleter`], h7-claude's headless `ask`). The default
//!   backend is the invoking thread's, else Claude Code; the default model
//!   is the backend's small one.
//! - A call while the backend's plan limit is hit fails with `h7/limited`
//!   before anything runs, so plugins do not burn retries: [`PlanLimits`]
//!   keeps the last limits each backend reported.
//! - A spec the contract refuses (a blank Prompt, a bad Model, MaxTokens or
//!   TimeoutMs, a Backend that is not an enabled one that serves Model)
//!   fails with `h7/model_invalid` before anything runs. With no Backend
//!   given, a default backend that is off is `h7/unavailable`.
//! - `Complete` blocks: the Luau glue runs it off the plugin's thread and
//!   resolves its Future with the result.

pub mod ledger;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use h7_backend::Limits;
use h7_lua::error::H7Error;
use tokio::sync::watch;

use self::ledger::{Ledger, Row};
use super::backends::{BackendInfo, BackendsHost};
use super::{Caller, TOO_MANY, UNAVAILABLE, error};

/// A spec the contract refuses: what it names is fixed before any CLI runs.
pub const INVALID: &str = "h7/model_invalid";
pub const FAILED: &str = "h7/model_failed";
pub const TIMEOUT: &str = "h7/model_timeout";
pub const LIMITED: &str = "h7/limited";

/// A call's limit when it gives none, and the most it may give.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
pub const MAX_TIMEOUT: Duration = Duration::from_secs(600);
/// `MaxTokens` when the call gives none, and the most it may give.
pub const DEFAULT_MAX_TOKENS: u32 = 1024;
pub const MOST_TOKENS: u32 = 64_000;
/// The longest model name or alias.
const MODEL_CHARS: usize = 64;

/// `Model:Complete(spec)`, as Luau gives it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CompleteSpec {
    pub prompt: String,
    pub system: Option<String>,
    pub model: Option<String>,
    pub backend: Option<String>,
    pub max_tokens: Option<f64>,
    pub timeout_ms: Option<f64>,
}

/// `apis/model` `Answer`.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub text: String,
    /// The model that answered, as the backend reports it, else the one
    /// asked for.
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: Option<f64>,
}

/// `apis/model` `ModelInfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub alias: Option<String>,
    pub label: String,
    pub backend: String,
}

/// One call, checked and with its defaults.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub model: String,
    pub prompt: String,
    pub system: Option<String>,
    pub max_tokens: u32,
    pub timeout: Duration,
    /// Where the CLI runs: the thread's folder, else the H7 home.
    pub folder: PathBuf,
}

/// What a call that got no answer used, as the backend tells it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Spent {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: Option<f64>,
}

/// Why a [`Completer`] has no answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    /// Too many calls run at once; nothing started.
    Busy(String),
    TimedOut(Duration),
    /// The backend did not start, or told nothing of what it used.
    Failed(String),
    /// The backend answered with an error, and what that used.
    Billed(String, Spent),
}

/// How one backend answers a one-off question.
pub trait Completer: Send + Sync {
    /// The model a call that names none uses.
    fn small_model(&self) -> &str;
    fn complete(&self, request: &Request) -> Result<Answer, Failure>;
}

/// Claude Code's: `claude -p` with no tools, no hooks and no folder
/// settings (h7-claude's `ask`).
pub struct ClaudeCompleter {
    pub program: PathBuf,
}

impl Completer for ClaudeCompleter {
    fn small_model(&self) -> &str {
        "haiku"
    }

    fn complete(&self, request: &Request) -> Result<Answer, Failure> {
        use h7_claude::complete::{Ask, AskError, ask};
        let question = Ask {
            model: request.model.clone(),
            prompt: request.prompt.clone(),
            system: request.system.clone(),
            max_tokens: request.max_tokens,
        };
        match ask(&self.program, &request.folder, &question, request.timeout) {
            Ok(reply) => Ok(Answer {
                text: reply.text,
                model: (reply.usage.model).unwrap_or_else(|| request.model.clone()),
                input_tokens: reply.usage.input_tokens,
                output_tokens: reply.usage.output_tokens,
                cost_usd: reply.usage.cost_usd,
            }),
            Err(e @ AskError::Busy) => Err(Failure::Busy(e.to_string())),
            Err(AskError::TimedOut(limit)) => Err(Failure::TimedOut(limit)),
            Err(AskError::Failed(why)) => Err(Failure::Failed(why)),
            Err(AskError::Billed(why, usage)) => Err(Failure::Billed(
                why,
                Spent {
                    input_tokens: usage.input_tokens,
                    output_tokens: usage.output_tokens,
                    cost_usd: usage.cost_usd,
                },
            )),
        }
    }
}

/// The completer of each backend that has one, by id.
pub type Completers = Arc<dyn Fn(&str) -> Option<Arc<dyn Completer>> + Send + Sync>;

/// Whether backend `id`'s plan limit is hit now.
pub type Limited = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// How long a hit limit that tells no reset time holds: the plan's short
/// (5-hour) window. A newer report of the backend replaces it sooner.
pub const UNKNOWN_RESET: Duration = Duration::from_secs(5 * 60 * 60);

/// The last plan limits each backend reported (`Event::Limits` of any of
/// its threads), by backend id: Model's [`Limited`] check.
#[derive(Clone, Default)]
pub struct PlanLimits(Arc<Mutex<BTreeMap<String, (Limits, u64)>>>);

impl PlanLimits {
    /// A thread of `backend` reported `limits` at `now_ms`; the last
    /// report is the state.
    pub fn seen(&self, backend: &str, limits: &Limits, now_ms: u64) {
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        all.insert(backend.to_string(), (limits.clone(), now_ms));
    }

    /// Whether `backend`'s plan limit is hit at `now_ms`: its last report
    /// said so and the reset it named (else [`UNKNOWN_RESET`] after the
    /// report) has not come.
    pub fn limited_at(&self, backend: &str, now_ms: u64) -> bool {
        let all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some((limits, seen_ms)) = all.get(backend) else {
            return false;
        };
        let unknown = u64::try_from(UNKNOWN_RESET.as_millis()).unwrap_or(u64::MAX);
        let until = (limits.resets_at_ms).unwrap_or_else(|| seen_ms.saturating_add(unknown));
        limits.limited && now_ms < until
    }

    /// What `backend` last reported, unless a limit in it is over by now.
    pub fn last(&self, backend: &str, now_ms: u64) -> Option<Limits> {
        let limited = self.limited_at(backend, now_ms);
        let all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        (all.get(backend))
            .map(|(limits, _)| limits.clone())
            .filter(|limits| limits.limited == limited)
    }

    /// The check for [`ModelHost::new`], on the real clock.
    pub fn check(&self) -> Limited {
        let limits = self.clone();
        Arc::new(move |backend: &str| limits.limited_at(backend, now_ms()))
    }
}

/// The Model host.
#[derive(Clone)]
pub struct ModelHost {
    home: PathBuf,
    backends: BackendsHost,
    completers: Completers,
    limited: Limited,
    ledger: Ledger,
    list: watch::Sender<Vec<ModelInfo>>,
}

impl ModelHost {
    pub fn new(
        home: &Path,
        backends: BackendsHost,
        completers: Completers,
        limited: Limited,
    ) -> ModelHost {
        let host = ModelHost {
            home: home.to_path_buf(),
            ledger: Ledger::new(home),
            list: watch::channel(Vec::new()).0,
            backends,
            completers,
            limited,
        };
        host.refresh();
        // The ledger gains a line a call: fold the old ones into sums.
        if let Err(e) = host.ledger.compact() {
            crate::log::write(format!("plugin usage ledger: {e}"));
        }
        host
    }

    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    /// `Model:List()`: the models of every enabled backend. It follows
    /// the backends: the runtime calls [`ModelHost::refresh`] when they
    /// change (`Core::backends_changed`), and each read here catches up.
    pub fn list(&self) -> watch::Receiver<Vec<ModelInfo>> {
        self.refresh();
        self.list.subscribe()
    }

    /// The backends changed: `List` follows.
    pub fn refresh(&self) {
        let backends = self.backends.all().borrow().clone();
        let models: Vec<ModelInfo> = (backends.iter())
            .filter(|b| b.enabled)
            .flat_map(|b| self.models_of(b))
            .collect();
        self.list.send_if_modified(|list| {
            let changed = *list != models;
            *list = models;
            changed
        });
    }

    fn models_of(&self, backend: &BackendInfo) -> Vec<ModelInfo> {
        (backend.models.iter())
            .map(|m| ModelInfo {
                id: m.id.clone(),
                alias: None,
                label: self.backends.model_label(&backend.id, &m.id),
                backend: backend.id.clone(),
            })
            .collect()
    }

    /// `Model:Complete(spec)` for `caller`, whose entry runs for thread
    /// `session` (if any).
    pub fn complete(
        &self,
        caller: &Caller,
        session: Option<&str>,
        spec: CompleteSpec,
    ) -> Result<Answer, H7Error> {
        if spec.prompt.trim().is_empty() {
            return Err(invalid("Model:Complete needs a Prompt"));
        }
        let max_tokens = max_tokens(spec.max_tokens)?;
        let timeout = timeout(spec.timeout_ms)?;
        if let Some(model) = &spec.model {
            check_model(model)?;
        }
        if spec.backend.as_deref().is_some_and(|b| b.trim().is_empty()) {
            return Err(invalid("Backend is a backend id, not empty"));
        }
        // A Backend the call names must be an enabled one that serves
        // Model (h7/model_invalid); a default one that is off is
        // h7/unavailable.
        let named = spec.backend.is_some();
        let refuse = |why: String| {
            if named {
                invalid(why)
            } else {
                error(UNAVAILABLE, why)
            }
        };
        // No Backend given: the thread's, if it can answer, else Claude Code.
        let backend = (spec.backend.clone())
            .or_else(|| {
                (session.and_then(|s| self.backends.backend_of(s)))
                    .filter(|b| (self.completers)(b).is_some())
            })
            .unwrap_or_else(|| h7_core::backends::DEFAULT.to_string());
        let Some(info) = self.backends.get(&backend) else {
            return Err(refuse(format!("no backend {backend:?}")));
        };
        if !info.enabled {
            let why = info.why.unwrap_or_else(|| "it is not enabled".into());
            return Err(refuse(format!("{backend}: {why}")));
        }
        let Some(completer) = (self.completers)(&backend) else {
            return Err(refuse(format!(
                "{} cannot answer one-off questions yet",
                info.name
            )));
        };
        if (self.limited)(&backend) {
            return Err(error(
                LIMITED,
                format!(
                    "{}'s plan limit is hit; try again after it resets",
                    info.name
                ),
            ));
        }
        let request = Request {
            model: (spec.model).unwrap_or_else(|| completer.small_model().to_string()),
            prompt: spec.prompt,
            system: spec.system.filter(|s| !s.trim().is_empty()),
            max_tokens,
            timeout,
            folder: caller.thread.clone().unwrap_or_else(|| self.home.clone()),
        };
        let result = completer.complete(&request);
        let spent = match &result {
            Ok(answer) => Some(Spent {
                input_tokens: answer.input_tokens,
                output_tokens: answer.output_tokens,
                cost_usd: answer.cost_usd,
            }),
            Err(Failure::Billed(_, spent)) => Some(spent.clone()),
            // It ran and may have cost something; how much is unknown.
            Err(Failure::TimedOut(_)) => Some(Spent::default()),
            Err(Failure::Busy(_) | Failure::Failed(_)) => None,
        };
        if let Some(spent) = spent {
            self.record(caller, backend, &request.model, spent);
        }
        result.map_err(|failure| match failure {
            Failure::Busy(why) => error(TOO_MANY, why),
            Failure::TimedOut(limit) => {
                error(TIMEOUT, format!("no answer in {:.1}s", limit.as_secs_f64()))
            }
            Failure::Failed(why) | Failure::Billed(why, _) => error(FAILED, why),
        })
    }

    /// Records one call of `caller` in the ledger, under the model it
    /// `asked` for: an answer and a failure of one call share a row.
    fn record(&self, caller: &Caller, backend: String, asked: &str, spent: Spent) {
        let row = Row {
            day: ledger::day(now_secs()),
            plugin: caller.plugin.clone(),
            origin: ledger::origin_name(&caller.origin),
            backend,
            model: asked.to_string(),
            calls: 1,
            input_tokens: spent.input_tokens,
            output_tokens: spent.output_tokens,
            cost_usd: spent.cost_usd,
        };
        // The answer is the plugin's either way; a full disk is in health.
        if let Err(e) = self.ledger.record(&row) {
            crate::log::write(format!("plugin usage ledger: {e}"));
        }
    }
}

fn invalid(why: impl Into<String>) -> H7Error {
    error(INVALID, why)
}

/// `TimeoutMs` as Luau gives it: above 0 and at most [`MAX_TIMEOUT`]. A
/// longer one is refused, not cut: the plugin would get a time-out it did
/// not ask for.
fn timeout(ms: Option<f64>) -> Result<Duration, H7Error> {
    let Some(ms) = ms else {
        return Ok(DEFAULT_TIMEOUT);
    };
    let most = MAX_TIMEOUT.as_secs_f64() * 1000.0;
    if !ms.is_finite() || ms <= 0.0 || ms > most {
        return Err(invalid(format!(
            "TimeoutMs is a number of milliseconds above 0 and at most {most}, not {ms}"
        )));
    }
    Ok(Duration::from_secs_f64(ms / 1000.0))
}

/// `MaxTokens` as Luau gives it: a whole number from 1 to [`MOST_TOKENS`].
fn max_tokens(n: Option<f64>) -> Result<u32, H7Error> {
    let Some(n) = n else {
        return Ok(DEFAULT_MAX_TOKENS);
    };
    if !n.is_finite() || n < 1.0 || n.fract() != 0.0 || n > f64::from(MOST_TOKENS) {
        return Err(invalid(format!(
            "MaxTokens is a whole number from 1 to {MOST_TOKENS}, not {n}"
        )));
    }
    Ok(n as u32)
}

/// A model name or alias: letters, digits and `. _ - [ ] :`, not starting
/// with `-` (it goes to the CLI as an argument), at most 64.
fn check_model(model: &str) -> Result<(), H7Error> {
    let ok = !model.is_empty()
        && model.chars().count() <= MODEL_CHARS
        && !model.starts_with('-')
        && (model.chars()).all(|c| c.is_ascii_alphanumeric() || "._-[]:".contains(c));
    if ok {
        return Ok(());
    }
    Err(invalid(format!(
        "Model is a model name or alias such as haiku (letters, digits, . _ - [ ] :, at most {MODEL_CHARS}), not {model:?}"
    )))
}

fn now_ms() -> u64 {
    (h7_core::testkit::now().duration_since(UNIX_EPOCH))
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn now_secs() -> u64 {
    (h7_core::testkit::now().duration_since(UNIX_EPOCH))
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests;
