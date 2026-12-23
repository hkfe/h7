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
//!   before anything runs, so plugins do not burn retries.
//! - `Complete` blocks: the Luau glue runs it off the plugin's thread and
//!   resolves its Future with the result.

pub mod ledger;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use h7_lua::error::H7Error;
use tokio::sync::watch;

use self::ledger::{Ledger, Row};
use super::backends::{BackendInfo, BackendsHost};
use super::{Caller, TOO_MANY, UNAVAILABLE, bad_argument, error, time_limit};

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

    /// `Model:List()`: the models of every enabled backend, live once the
    /// hub calls [`ModelHost::refresh`] after the backends change.
    pub fn list(&self) -> watch::Receiver<Vec<ModelInfo>> {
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
            return Err(bad_argument("Model:Complete needs a Prompt"));
        }
        let max_tokens = max_tokens(spec.max_tokens)?;
        let timeout = time_limit(spec.timeout_ms, DEFAULT_TIMEOUT, MAX_TIMEOUT)?;
        if let Some(model) = &spec.model {
            check_model(model)?;
        }
        if spec.backend.as_deref().is_some_and(|b| b.trim().is_empty()) {
            return Err(bad_argument("Backend is a backend id, not empty"));
        }
        // No Backend given: the thread's, if it can answer, else Claude Code.
        let backend = (spec.backend.clone())
            .or_else(|| {
                (session.and_then(|s| self.backends.backend_of(s)))
                    .filter(|b| (self.completers)(b).is_some())
            })
            .unwrap_or_else(|| h7_core::backends::DEFAULT.to_string());
        let Some(info) = self.backends.get(&backend) else {
            return Err(bad_argument(format!("no backend {backend:?}")));
        };
        if !info.enabled {
            let why = info.why.unwrap_or_else(|| "it is not enabled".into());
            return Err(error(UNAVAILABLE, format!("{backend}: {why}")));
        }
        let Some(completer) = (self.completers)(&backend) else {
            return Err(error(
                UNAVAILABLE,
                format!("{} cannot answer one-off questions yet", info.name),
            ));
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

/// `MaxTokens` as Luau gives it: a whole number from 1 to [`MOST_TOKENS`].
fn max_tokens(n: Option<f64>) -> Result<u32, H7Error> {
    let Some(n) = n else {
        return Ok(DEFAULT_MAX_TOKENS);
    };
    if !n.is_finite() || n < 1.0 || n.fract() != 0.0 || n > f64::from(MOST_TOKENS) {
        return Err(bad_argument(format!(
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
    Err(bad_argument(format!(
        "Model is a model name or alias such as haiku (letters, digits, . _ - [ ] :, at most {MODEL_CHARS}), not {model:?}"
    )))
}

fn now_secs() -> u64 {
    (h7_core::testkit::now().duration_since(UNIX_EPOCH))
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests;
