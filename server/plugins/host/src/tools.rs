//! Plugin tools (plugin API v3 14.1): the host's registry of the running
//! plugins that give tools, and [`PluginToolRunner`], the tools service's
//! runner.
//!
//! The host lists every plugin's `[tools]` in the catalog listing
//! ([`crate::listing`]); the server writes them to `svc/tools` as
//! `<plugin>.<tool>`, owned by `plugin/<plugin>`. So a lazy plugin's tools
//! are listed before it loads, and a removed plugin's go. A plugin whose
//! incarnation stopped (it crashed, was parked or stopped) is in
//! [`ToolRegistry::down`], and its tools go until it starts again.
//!
//! A call to a lazy plugin that has not loaded wakes it first, when one of
//! its `tool:` triggers (written or derived) names the tool (plugin API v3
//! 12): the host starts it and the call goes on to it.
//!
//! A call goes to the running incarnation of the plugin: the registry
//! numbers it, wakes the plugin's actor, and the actor runs the Luau
//! handler as a task ([`h7_plugins_runtime::tools::serve`]). The call has
//! the tool's `timeout_ms`: past it the caller hears a timeout, and a
//! handler that started is stopped ([`h7_plugins_runtime::tools::stop`]),
//! so it never runs again, whatever it waits on. What comes back is
//! worded for a model:
//! errors by their class ([`h7_svc_tools::model_text`]), never with the
//! next step written for people.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, Weak};
use std::time::Duration;

use h7_errors::{Class, H7Error, PluginCode, PluginKeys, Retry, Show, codes};
use h7_kernel::{Address, Body, Ctx};
use h7_plugins_runtime::future::Failure;
use h7_plugins_runtime::tools::Outcome;
use h7_services_api::pb::tools as t;
use h7_services_api::rt;
use tokio::sync::{oneshot, watch};

use crate::actor::{Stamped, Wake};
use crate::host::{HostState, PluginHost};

/// What running one tool call gave.
#[derive(Debug, Clone, PartialEq)]
pub enum Ran {
    /// The handler ran (or the plugin had no handler after all).
    Outcome(Outcome),
    /// The handler did not answer within the tool's `timeout_ms`.
    TimedOut(u64),
    /// The plugin is not running.
    NotRunning,
    /// The running plugin declares no such tool.
    Unknown,
}

/// A tool call waiting for its plugin's incarnation to take it.
pub(crate) struct Pending {
    plugin: String,
    inc: u64,
    pub(crate) tool: String,
    pub(crate) input: String,
    pub(crate) thread: Option<String>,
    pub(crate) reply: oneshot::Sender<Outcome>,
}

/// A running incarnation: its stamp, context and tools with their
/// timeouts in ms.
struct Live {
    inc: u64,
    ctx: Ctx,
    tools: BTreeMap<String, u64>,
}

#[derive(Default)]
struct Inner {
    /// By plugin.
    live: BTreeMap<String, Live>,
    calls: BTreeMap<u64, Pending>,
    next: u64,
    /// By plugin: the incarnation that started last, tools or not.
    last: BTreeMap<String, u64>,
}

/// The host's tool registry. One per plugin host, shared by its actors.
pub struct ToolRegistry {
    inner: Mutex<Inner>,
    /// The plugins whose last incarnation stopped: their tools are not
    /// offered. A lazy plugin that never ran is not in it.
    down: watch::Sender<BTreeSet<String>>,
    /// The host, once it runs: it wakes a lazy plugin on its tool's first
    /// call. Weak, as the host holds this registry.
    host: OnceLock<Weak<HostState>>,
}

impl Default for ToolRegistry {
    fn default() -> ToolRegistry {
        ToolRegistry {
            inner: Mutex::default(),
            down: watch::Sender::new(BTreeSet::new()),
            host: OnceLock::new(),
        }
    }
}

impl ToolRegistry {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The host that wakes lazy plugins for their tools. Set once.
    pub(crate) fn attach(&self, host: Weak<HostState>) {
        let _ = self.host.set(host);
    }

    /// Wakes `plugin` for a call of `tool` when it is a lazy plugin that
    /// has not loaded and a `tool:` trigger of it names the tool; true once
    /// it started.
    async fn wake(&self, plugin: &str, tool: &str) -> bool {
        let Some(state) = self.host.get().and_then(Weak::upgrade) else {
            return false;
        };
        PluginHost(state).tool_called(plugin, tool).await
    }

    /// Incarnation `inc` of `plugin` started with `tools` (name to
    /// timeout in ms). A plugin with none is not listed.
    pub fn started(&self, plugin: &str, inc: u64, ctx: Ctx, tools: BTreeMap<String, u64>) {
        {
            let mut g = self.lock();
            if tools.is_empty() {
                g.live.remove(plugin);
            } else {
                g.live.insert(plugin.to_string(), Live { inc, ctx, tools });
            }
        }
        self.up(plugin, inc);
    }

    /// Incarnation `inc` of `plugin` is the last one to start: it is not
    /// down.
    fn up(&self, plugin: &str, inc: u64) {
        self.lock().last.insert(plugin.to_string(), inc);
        self.down.send_if_modified(|d| d.remove(plugin));
    }

    /// Incarnation `inc` of `plugin` went away, for whatever reason. Its
    /// waiting calls end unanswered, and its tools are no longer offered
    /// unless a later incarnation started.
    pub fn stopped(&self, plugin: &str, inc: u64) {
        let last = {
            let mut g = self.lock();
            if g.live.get(plugin).is_some_and(|l| l.inc == inc) {
                g.live.remove(plugin);
            }
            g.calls.retain(|_, c| !(c.plugin == plugin && c.inc == inc));
            g.last.get(plugin) == Some(&inc)
        };
        if last {
            self.down.send_if_modified(|d| d.insert(plugin.to_string()));
        }
    }

    /// The person reloaded, updated or removed `plugin`, after its
    /// incarnation was parked: it is no longer down. A lazy one is offered
    /// again before it loads; an eager one starts again.
    pub fn forget(&self, plugin: &str) {
        self.lock().last.remove(plugin);
        self.down.send_if_modified(|d| d.remove(plugin));
    }

    /// The plugins whose tools are not offered, because their last
    /// incarnation stopped. It changes as plugins start and stop.
    pub fn down(&self) -> watch::Receiver<BTreeSet<String>> {
        self.down.subscribe()
    }

    /// The timeout in ms of `plugin`'s `tool`, while the plugin runs.
    pub fn timeout_ms(&self, plugin: &str, tool: &str) -> Option<u64> {
        self.lock().live.get(plugin)?.tools.get(tool).copied()
    }

    /// Runs `plugin`'s handler for `tool` (its name in `[tools]`) with
    /// `input` (JSON) and `thread` (a hint: the caller's claim, not
    /// checked), within the tool's timeout. A lazy plugin that has not
    /// loaded is woken first when a `tool:` trigger names the tool; the
    /// timeout starts once it runs.
    pub async fn run(
        &self,
        plugin: &str,
        tool: &str,
        input: String,
        thread: Option<String>,
    ) -> Ran {
        let running = self.lock().live.contains_key(plugin);
        if !running {
            self.wake(plugin, tool).await;
        }
        let (rx, id, ms, inc, ctx) = {
            let mut g = self.lock();
            let Some(live) = g.live.get(plugin) else {
                return Ran::NotRunning;
            };
            let Some(ms) = live.tools.get(tool).copied() else {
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
                    tool: tool.to_string(),
                    input,
                    thread,
                    reply: tx,
                },
            );
            let wake = Stamped {
                inc,
                wake: Wake::Tool(id),
            };
            // An incarnation that ends first drops the call (`stopped`),
            // so the wait below ends too.
            let _ = ctx.timer_after(Duration::ZERO, Body::local(wake));
            (rx, id, ms, inc, ctx)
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
                        wake: Wake::ToolStop(id),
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
}

/// `name` (`<plugin>.<tool>`) split, when it is one.
pub fn split(name: &str) -> Option<(&str, &str)> {
    name.split_once('.')
}

/// What the model reads for a call of `name` (`<plugin>.<tool>`) that
/// gave `ran`, and whether it reads it as an error. Every error is
/// worded by its class (plugin API v3 7.3).
pub fn answer(name: &str, ran: Ran) -> (String, bool) {
    let plugin = split(name).map_or(name, |(p, _)| p);
    let err = match ran {
        Ran::Outcome(Outcome::Output { text, is_error }) => return (text, is_error),
        Ran::Outcome(Outcome::Failed(f)) => error_of(name, &f),
        Ran::Outcome(Outcome::NoHandler) => failed(name, &format!("{plugin} gives it no handler")),
        Ran::TimedOut(ms) => H7Error::new(
            codes::TOOLS_TIMEOUT,
            format!("{name} took longer than {ms} ms"),
        ),
        Ran::NotRunning => failed(name, &format!("{plugin} is not running")),
        Ran::Unknown => failed(name, &format!("{plugin} does not declare it")),
    };
    (h7_svc_tools::model_text(&err), true)
}

/// `h7/tools_failed` for `name`.
fn failed(name: &str, why: &str) -> H7Error {
    H7Error::new(codes::TOOLS_FAILED, format!("{name} failed: {why}"))
}

/// What the handler raised, as an error with the keys its code has: a
/// plugin's own code with its manifest's keys, an `h7/` code with the
/// registry's. A plugin code no manifest declares counts as the plugin's
/// fault.
fn error_of(name: &str, f: &Failure) -> H7Error {
    if let Ok(code) = PluginCode::parse(&f.code) {
        let keys = match crate::codes::get(&f.code) {
            Some(spec) => PluginKeys {
                class: spec.class,
                retry: spec.retry,
                show: spec.show,
                title: spec.title.clone(),
            },
            None => PluginKeys {
                class: Class::Plugin,
                retry: Retry::No,
                show: Show::Message,
                title: String::new(),
            },
        };
        return H7Error::plugin(code, keys, f.message.clone());
    }
    match h7_errors::global().by_text(&f.code) {
        Some(spec) => H7Error::new(spec.code, f.message.clone()),
        None => failed(name, &format!("{}: {}", f.code, f.message)),
    }
}

/// The tools service's runner: runs a plugin's tool in the plugin that
/// owns it. It holds the host's registry once the host runs; until then,
/// and after it stops, every call answers that the plugin is not running.
#[derive(Default)]
pub struct PluginToolRunner {
    tools: RwLock<Option<Arc<ToolRegistry>>>,
}

impl PluginToolRunner {
    pub fn new() -> PluginToolRunner {
        PluginToolRunner::default()
    }

    /// The host's registry, or `None` when the host stops.
    pub fn set(&self, tools: Option<Arc<ToolRegistry>>) {
        *self.tools.write().unwrap_or_else(PoisonError::into_inner) = tools;
    }

    fn registry(&self) -> Option<Arc<ToolRegistry>> {
        self.tools
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl h7_svc_tools::ToolRunner for PluginToolRunner {
    fn invoke<'a>(
        &'a self,
        tool: &'a t::ToolInfo,
        input_json: &'a str,
        thread: Option<&'a Address>,
        _by: &'a Address,
    ) -> rt::BoxFuture<'a, Result<(String, bool), rt::ServiceError>> {
        Box::pin(async move {
            // Only the plugin host makes a name with a dot, for the plugin
            // that owns it; anything else has no runner here.
            let owner = tool.owner.parse::<Address>().ok();
            let plugin = owner
                .as_ref()
                .filter(|a| a.kind() == Some("plugin"))
                .and_then(Address::id);
            let (Some((named, short)), Some(plugin)) = (split(&tool.name), plugin) else {
                let err = failed(&tool.name, "no plugin runs it");
                return Ok((h7_svc_tools::model_text(&err), true));
            };
            if named != plugin {
                let err = failed(&tool.name, &format!("{plugin} does not own it"));
                return Ok((h7_svc_tools::model_text(&err), true));
            }
            let ran = match self.registry() {
                Some(tools) => {
                    let thread = thread.map(ToString::to_string);
                    tools
                        .run(plugin, short, input_json.to_string(), thread)
                        .await
                }
                None => Ran::NotRunning,
            };
            Ok(answer(&tool.name, ran))
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn output_goes_to_the_model_as_it_is() {
        let ran = Ran::Outcome(Outcome::Output {
            text: "3 notes".into(),
            is_error: false,
        });
        assert_eq!(answer("notes.search", ran), ("3 notes".into(), false));
        let ran = Ran::Outcome(Outcome::Output {
            text: "no such note".into(),
            is_error: true,
        });
        assert_eq!(answer("notes.search", ran), ("no such note".into(), true));
    }

    #[test]
    fn a_timeout_is_worded_for_a_model() {
        let (text, is_error) = answer("notes.search", Ran::TimedOut(50));
        assert!(is_error);
        assert!(
            text.starts_with("notes.search took longer than 50 ms: h7/tools_timeout."),
            "{text}"
        );
        assert!(
            text.ends_with("This tool is broken; tell the person."),
            "{text}"
        );
    }

    #[test]
    fn an_uncoded_failure_is_the_tools_fault() {
        let f = Failure {
            code: codes::TOOLS_FAILED.to_string(),
            message: "notes.search failed: attempt to index nil".into(),
            next: "a step for people".into(),
        };
        let (text, is_error) = answer("notes.search", Ran::Outcome(Outcome::Failed(f)));
        assert!(is_error);
        assert_eq!(
            text,
            "notes.search failed: attempt to index nil: h7/tools_failed. This tool is broken; tell the person."
        );
        assert!(!text.contains("a step for people"));
    }

    #[test]
    fn a_plugin_code_no_manifest_declares_is_the_plugins_fault() {
        let f = Failure {
            code: "ghost/gone".into(),
            message: "it went".into(),
            next: String::new(),
        };
        let (text, _) = answer("ghost.look", Ran::Outcome(Outcome::Failed(f)));
        assert_eq!(
            text,
            "it went: ghost/gone. This tool is broken; tell the person."
        );
    }

    #[test]
    fn a_stopped_plugin_and_a_missing_handler_say_so() {
        let (text, is_error) = answer("notes.search", Ran::NotRunning);
        assert!(is_error);
        assert!(
            text.starts_with("notes.search failed: notes is not running"),
            "{text}"
        );
        let (text, _) = answer("notes.search", Ran::Outcome(Outcome::NoHandler));
        assert!(text.contains("notes gives it no handler"), "{text}");
    }

    #[test]
    fn a_stopped_plugin_is_down_until_it_starts_or_is_forgotten() {
        let tools = ToolRegistry::default();
        let down = tools.down();
        // Never started (a lazy plugin that has not loaded): not down.
        tools.stopped("notes", 1);
        assert!(down.borrow().is_empty());
        tools.up("notes", 1);
        tools.stopped("notes", 1);
        assert!(down.borrow().contains("notes"));
        tools.up("notes", 2);
        assert!(down.borrow().is_empty());
        // An old incarnation that ends late changes nothing.
        tools.stopped("notes", 1);
        assert!(down.borrow().is_empty());
        tools.stopped("notes", 2);
        tools.forget("notes");
        assert!(down.borrow().is_empty());
        // A stop seen after the forget does not put it back.
        tools.stopped("notes", 2);
        assert!(down.borrow().is_empty());
    }

    #[tokio::test]
    async fn a_call_to_a_plugin_not_running_answers_at_once() {
        let tools = ToolRegistry::default();
        let ran = tools.run("notes", "search", "{}".into(), None).await;
        assert_eq!(ran, Ran::NotRunning);
    }
}
