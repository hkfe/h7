//! Context providers (plugin API v3 23.3): the host's registry of the
//! running plugins that provide context sources, and the context
//! service's port ([`h7_svc_context::Providers`]).
//!
//! A source is listed from its plugin's manifest (`[context.<source>]`)
//! as `<plugin>.<source>`, so a lazy plugin's sources are listed before it
//! loads. A plugin whose last incarnation stopped (it crashed, was parked
//! or stopped) is left out until it starts again, as its tools are.
//!
//! A search or fetch of a lazy plugin that has not loaded wakes it first,
//! by its `context:<source>` trigger (derived from the declaration, plugin
//! API v3 12). The call then goes to the running incarnation: the
//! registry numbers it, wakes the plugin's actor, and the actor runs the
//! Luau handler as a task ([`h7_plugins_runtime::context::serve`]).
//! `Search` has [`SEARCH_MS`] and `Fetch` [`FETCH_MS`]: past it the caller
//! hears `h7/context_timeout`, and a handler that started is stopped
//! ([`h7_plugins_runtime::context::stop`]).
//!
//! A provider that fails (an error, an answer of the wrong shape, no
//! provider for a declared source, a timeout) is its author's fault. It
//! is counted in the books per plugin version and source, and the first
//! goes to its log ([`crate::books::Books::context_fault`]). A search
//! gives no results, and a fetch fails `h7/context_failed`. An item's
//! text is cut at [`MAX_TEXT`].

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h7_kernel::{Body, Ctx};
use h7_plugins_runtime::context::{Ask, Outcome};
use h7_plugins_runtime::future::Failure;
use h7_plugins_runtime::scrub::redact;
use h7_services_api::errors::ContextError;
use h7_services_api::pb::context as c;
use h7_services_api::pb::intents::AskChoice;
use h7_services_api::rt;
pub use h7_svc_context::{FETCH_MS, MAX_RESULTS, MAX_TEXT, SEARCH_MS, cut};
use tokio::sync::oneshot;

use crate::actor::{Stamped, Wake};
use crate::books::HookFaults;
use crate::host::{HostState, PluginHost};
use crate::manifest::Manifest;
use crate::redact::LogRedact;

/// What running one search or fetch gave.
#[derive(Debug, Clone, PartialEq)]
pub enum Ran {
    /// The handler ran (or the source had no provider after all).
    Outcome(Outcome),
    /// The handler did not answer within its deadline, in ms.
    TimedOut(u64),
    /// The plugin is not running.
    NotRunning,
    /// The plugin declares no such source.
    Unknown,
}

/// A call waiting for its plugin's incarnation to take it.
pub(crate) struct Pending {
    plugin: String,
    inc: u64,
    pub(crate) source: String,
    pub(crate) kinds: Vec<String>,
    pub(crate) ask: Ask,
    pub(crate) thread: String,
    pub(crate) reply: oneshot::Sender<Outcome>,
}

/// A running incarnation: its stamp, context and sources with their
/// kinds.
struct Live {
    inc: u64,
    ctx: Ctx,
    sources: BTreeMap<String, Vec<String>>,
}

#[derive(Default)]
struct Inner {
    /// By plugin.
    live: BTreeMap<String, Live>,
    calls: BTreeMap<u64, Pending>,
    next: u64,
}

/// The host's context registry. One per plugin host, shared by its
/// actors. It is the context service's port once the host runs.
#[derive(Default)]
pub struct ContextRegistry {
    inner: Mutex<Inner>,
    /// The host, once it runs: it lists the sources and wakes a lazy
    /// provider. Weak, as the host holds this registry.
    host: OnceLock<Weak<HostState>>,
}

/// The sources `m` declares, each with its kinds.
pub fn sources_of(m: &Manifest) -> BTreeMap<String, Vec<String>> {
    (m.context.iter())
        .map(|(name, d)| (name.clone(), d.kinds.clone()))
        .collect()
}

/// The sources `m` declares, as the service lists them.
pub fn listed(m: &Manifest) -> Vec<c::ContextSource> {
    (m.context.iter())
        .map(|(name, d)| c::ContextSource {
            id: format!("{}.{name}", m.name),
            plugin: m.name.clone(),
            name: name.clone(),
            doc: d.doc.clone(),
            model_doc: d.model_doc.clone(),
            kinds: d.kinds.clone(),
        })
        .collect()
}

impl ContextRegistry {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The host that lists the sources and wakes lazy providers. Set once.
    pub(crate) fn attach(&self, host: Weak<HostState>) {
        let _ = self.host.set(host);
    }

    fn host(&self) -> Option<PluginHost> {
        self.host.get().and_then(Weak::upgrade).map(PluginHost)
    }

    /// Incarnation `inc` of `plugin` started with `sources` (name to
    /// kinds). A plugin with none is not listed.
    pub fn started(
        &self,
        plugin: &str,
        inc: u64,
        ctx: Ctx,
        sources: BTreeMap<String, Vec<String>>,
    ) {
        let mut g = self.lock();
        if sources.is_empty() {
            g.live.remove(plugin);
        } else {
            g.live
                .insert(plugin.to_string(), Live { inc, ctx, sources });
        }
    }

    /// Incarnation `inc` of `plugin` went away: its waiting calls end
    /// unanswered.
    pub fn stopped(&self, plugin: &str, inc: u64) {
        let mut g = self.lock();
        if g.live.get(plugin).is_some_and(|l| l.inc == inc) {
            g.live.remove(plugin);
        }
        g.calls.retain(|_, c| !(c.plugin == plugin && c.inc == inc));
    }

    /// Runs `plugin`'s handler of `source` for `ask` and `thread`, within
    /// its deadline. A lazy plugin that has not loaded is woken first, if
    /// its manifest declares `source`; the deadline starts once it runs.
    pub async fn run(&self, plugin: &str, source: &str, ask: Ask, thread: String) -> Ran {
        let running = self.lock().live.contains_key(plugin);
        if !running && let Some(host) = self.host() {
            // No trigger matches an undeclared source, so it would not wake.
            let declared =
                (host.spec(plugin)).is_some_and(|spec| spec.manifest.context.contains_key(source));
            if !declared {
                return Ran::Unknown;
            }
            host.source_called(plugin, source).await;
        }
        let ms = match ask {
            Ask::Search { .. } => SEARCH_MS,
            Ask::Fetch { .. } => FETCH_MS,
        };
        let (rx, id, inc, ctx) = {
            let mut g = self.lock();
            let Some(live) = g.live.get(plugin) else {
                return Ran::NotRunning;
            };
            let Some(kinds) = live.sources.get(source).cloned() else {
                return Ran::Unknown;
            };
            let (inc, ctx) = (live.inc, live.ctx.clone());
            g.next += 1;
            let id = g.next;
            let (tx, rx) = oneshot::channel();
            g.calls.insert(
                id,
                Pending {
                    plugin: plugin.to_string(),
                    inc,
                    source: source.to_string(),
                    kinds,
                    ask,
                    thread,
                    reply: tx,
                },
            );
            let wake = Stamped {
                inc,
                wake: Wake::Context(id),
            };
            // An incarnation that ends first drops the call (`stopped`),
            // so the wait below ends too.
            let _ = ctx.timer_after(Duration::ZERO, Body::local(wake));
            (rx, id, inc, ctx)
        };
        match tokio::time::timeout(Duration::from_millis(ms), rx).await {
            Ok(Ok(outcome)) => Ran::Outcome(outcome),
            Ok(Err(_)) => Ran::NotRunning,
            Err(_) => {
                // Not taken yet: it never runs. Taken: its handler is
                // stopped, and an answer it gave meanwhile is dropped.
                let taken = self.lock().calls.remove(&id).is_none();
                if taken {
                    let stop = Stamped {
                        inc,
                        wake: Wake::ContextStop(id),
                    };
                    let _ = ctx.timer_after(Duration::ZERO, Body::local(stop));
                }
                Ran::TimedOut(ms)
            }
        }
    }

    /// The call `id`, for incarnation `inc` of `plugin` to serve.
    pub(crate) fn take(&self, id: u64, plugin: &str, inc: u64) -> Option<Pending> {
        let mut g = self.lock();
        let mine = g
            .calls
            .get(&id)
            .is_some_and(|c| c.plugin == plugin && c.inc == inc);
        if mine { g.calls.remove(&id) } else { None }
    }

    /// Searches `plugin`'s `source` for `query`, giving at most `limit`
    /// choices. A provider that fails gives none, and the fault is
    /// counted as its author's.
    pub async fn search(
        &self,
        plugin: &str,
        source: &str,
        query: &str,
        limit: u32,
        thread: &str,
    ) -> Result<Vec<AskChoice>, ContextError> {
        let limit = limit.min(MAX_RESULTS);
        let ask = Ask::Search {
            query: query.to_string(),
            limit,
        };
        let named = format!("{plugin}.{source}");
        match self.run(plugin, source, ask, thread.to_string()).await {
            Ran::Outcome(Outcome::Choices(mut choices)) => {
                choices.truncate(limit as usize);
                Ok(choices)
            }
            Ran::Outcome(Outcome::Item(_)) => {
                self.fault(plugin, source, "Search answered as a Fetch");
                Ok(Vec::new())
            }
            Ran::Outcome(Outcome::Failed(f)) => {
                self.failed(plugin, source, &f);
                Ok(Vec::new())
            }
            Ran::Outcome(Outcome::NoProvider) => {
                self.fault(plugin, source, &no_provider(plugin, source));
                Ok(Vec::new())
            }
            Ran::NotRunning => Ok(Vec::new()),
            Ran::TimedOut(ms) => Err(self.timed_out(plugin, source, ms)),
            Ran::Unknown => Err(unknown(&named)),
        }
    }

    /// Fetches the item `id` from `plugin`'s `source`, its text cut at
    /// [`MAX_TEXT`].
    pub async fn fetch(
        &self,
        plugin: &str,
        source: &str,
        id: &str,
        thread: &str,
    ) -> Result<c::ContextItem, ContextError> {
        let ask = Ask::Fetch { id: id.to_string() };
        let named = format!("{plugin}.{source}");
        let why = match self.run(plugin, source, ask, thread.to_string()).await {
            Ran::Outcome(Outcome::Item(item)) => {
                let (text, truncated) = cut(item.text);
                return Ok(c::ContextItem {
                    source: named,
                    id: id.to_string(),
                    kind: item.kind,
                    title: item.title,
                    text,
                    truncated,
                });
            }
            Ran::Outcome(Outcome::Choices(_)) => {
                let why = "Fetch answered as a Search".to_string();
                self.fault(plugin, source, &why);
                why
            }
            Ran::Outcome(Outcome::Failed(f)) => {
                self.failed(plugin, source, &f);
                return Err(ContextError::ContextFailed {
                    name: named,
                    why: f.message,
                });
            }
            Ran::Outcome(Outcome::NoProvider) => {
                let why = no_provider(plugin, source);
                self.fault(plugin, source, &why);
                why
            }
            Ran::NotRunning => format!("{plugin} is not running"),
            Ran::TimedOut(ms) => return Err(self.timed_out(plugin, source, ms)),
            Ran::Unknown => return Err(unknown(&named)),
        };
        Err(ContextError::ContextFailed { name: named, why })
    }

    /// Counts a provider's fault, as `h7/context_failed`.
    fn fault(&self, plugin: &str, source: &str, why: &str) {
        let code = h7_errors::codes::CONTEXT_FAILED;
        let why = format!("{plugin}.{source} failed: {why}");
        self.book(plugin, source, code.as_str(), &why);
    }

    /// Counts what a provider raised, with its code.
    fn failed(&self, plugin: &str, source: &str, f: &Failure) {
        self.book(plugin, source, &f.code, &f.message);
    }

    fn timed_out(&self, plugin: &str, source: &str, ms: u64) -> ContextError {
        let code = h7_errors::codes::CONTEXT_TIMEOUT;
        let named = format!("{plugin}.{source}");
        let why = format!("{named} took longer than {ms} ms");
        self.book(plugin, source, code.as_str(), &why);
        ContextError::ContextTimeout { name: named, ms }
    }

    /// Counts a fault of `plugin`'s `source` in the books as its author's
    /// (plugin API v3 23.3): the first of its version and source goes to
    /// its log.
    fn book(&self, plugin: &str, source: &str, code: &str, why: &str) {
        let Some(host) = self.host() else {
            return;
        };
        let shared = &host.0.shared;
        // Vault values first, then the scrubber: an error can quote a
        // secret.
        let why = redact(&LogRedact::new(shared.secrets_file.clone()).line(why));
        let version = (host.spec(plugin))
            .map(|s| s.manifest.version.to_string())
            .unwrap_or_default();
        (shared.books).context_fault(plugin, &version, source, code, &why, now_ms());
    }

    /// `plugin`'s provider faults, a row per source.
    pub fn faults(&self, plugin: &str) -> Vec<HookFaults> {
        (self.host())
            .map(|h| h.0.shared.books.context_faults(plugin))
            .unwrap_or_default()
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Why a declared source answered nothing.
fn no_provider(plugin: &str, source: &str) -> String {
    format!("{plugin} declares it but never calls Context:Provide({source:?}, ...)")
}

fn unknown(named: &str) -> ContextError {
    ContextError::ContextUnknownSource {
        name: named.to_string(),
        why: String::new(),
    }
}

impl h7_svc_context::Providers for ContextRegistry {
    fn sources(&self) -> Vec<c::ContextSource> {
        self.host().map(|h| h.context_sources()).unwrap_or_default()
    }

    fn search<'a>(
        &'a self,
        source: &'a c::ContextSource,
        query: &'a str,
        limit: u32,
        thread: &'a str,
    ) -> rt::BoxFuture<'a, Result<Vec<AskChoice>, ContextError>> {
        Box::pin(ContextRegistry::search(
            self,
            &source.plugin,
            &source.name,
            query,
            limit,
            thread,
        ))
    }

    fn fetch<'a>(
        &'a self,
        source: &'a c::ContextSource,
        id: &'a str,
        thread: &'a str,
    ) -> rt::BoxFuture<'a, Result<c::ContextItem, ContextError>> {
        Box::pin(ContextRegistry::fetch(
            self,
            &source.plugin,
            &source.name,
            id,
            thread,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_call_to_a_plugin_not_running_answers_at_once() {
        let context = ContextRegistry::default();
        let ran = context
            .run(
                "notes",
                "tickets",
                Ask::Search {
                    query: String::new(),
                    limit: 5,
                },
                "h7://you/laptop/thread/t1".into(),
            )
            .await;
        assert_eq!(ran, Ran::NotRunning);
        let found = context
            .search("notes", "tickets", "", 5, "h7://you/laptop/thread/t1")
            .await;
        assert_eq!(found.ok(), Some(Vec::new()));
        let fetched = context
            .fetch("notes", "tickets", "T-1", "h7://you/laptop/thread/t1")
            .await;
        assert!(matches!(
            fetched,
            Err(ContextError::ContextFailed { ref why, .. }) if why == "notes is not running"
        ));
    }
}
