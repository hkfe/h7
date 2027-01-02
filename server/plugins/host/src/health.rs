//! A plugin's `health()` (plugin API v3 16.3), host side: the registry of
//! running plugins that have a `src/health.luau`, and the way to run one.
//!
//! [`HealthRegistry::check`] posts a run to the plugin's incarnation and
//! waits up to [`DEADLINE`]. Past it the run is stopped and the answer is
//! one `error` item, `h7/plugin_health_timeout` (class `plugin`). Each
//! item with a code gets its class: from the plugin's `[errors]` for its
//! own code, from H7's registry for an `h7/` code. A code nobody declares
//! keeps no class, so it never counts against the author.
//!
//! The host runs it after load, every [`EVERY`] while the plugin runs, on
//! `/plugin` and on `h7 plugin health` (`plugins.health`), and a client
//! through `plugin.health`. Each answer is kept here before the run
//! returns; when it changed it also goes to the incarnation, which writes
//! it to the plugin's node.
//!
//! Each run counts in the daily plugin report ([`crate::reports`]): a run
//! that timed out or gave an `error` item is one of its errors.
//!
//! A run that timed out or gave an `error` item of class `plugin` or `h7`
//! ([`rolls_back`]), and a load that failed, go to the host's
//! [`Failures`]: within 10 minutes of an update they roll the plugin back
//! (plugin API v3 17.1).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h7_errors::{Class, codes};
use h7_kernel::{Body, Ctx};
use h7_plugins_runtime::health::Outcome;
use h7_services_api::pb::plugins::HealthItem;
use tokio::sync::oneshot;

use crate::actor::{Stamped, Wake};
use crate::manifest::Manifest;
use crate::reports::Reports;

/// How long one run may take.
pub const DEADLINE: Duration = Duration::from_secs(1);
/// How often the host runs it while the plugin runs.
pub const EVERY: Duration = Duration::from_secs(600);

/// A run waiting for its plugin's incarnation to take it.
pub(crate) struct Pending {
    plugin: String,
    inc: u64,
    pub(crate) reply: oneshot::Sender<Outcome>,
}

/// A running incarnation that has a `health()`.
struct Live {
    inc: u64,
    ctx: Ctx,
    /// The class of each of its own codes, by the name after the slash.
    classes: BTreeMap<String, Class>,
}

/// What a plugin's health() said last, and when.
#[derive(Debug, Clone, PartialEq)]
pub struct Checked {
    pub items: Vec<HealthItem>,
    pub at_ms: u64,
}

#[derive(Default)]
struct Inner {
    live: BTreeMap<String, Live>,
    calls: BTreeMap<u64, Pending>,
    next: u64,
    /// By plugin, while its incarnation runs.
    last: BTreeMap<String, Checked>,
}

/// Who hears that a plugin failed in a way that rolls a fresh update
/// back (plugin API v3 17.1): the plugin host.
pub trait Failures: Send + Sync {
    /// `plugin` failed; `why` says how, with codes only: it goes in a
    /// notice.
    fn failed(&self, plugin: &str, why: String);
}

/// The host's health registry. One per plugin host, shared by its actors.
#[derive(Default)]
pub struct HealthRegistry {
    inner: Mutex<Inner>,
    /// None until the host sets it (and in tests that need none).
    failures: Mutex<Option<Arc<dyn Failures>>>,
    /// Where each run is counted; none until the host sets it.
    reports: Mutex<Option<Arc<Reports>>>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

impl HealthRegistry {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Failures that may roll a plugin back go to `to` from now on.
    pub fn set_failures(&self, to: Arc<dyn Failures>) {
        *self.failures.lock().unwrap_or_else(PoisonError::into_inner) = Some(to);
    }

    /// Each run is counted in `to` from now on.
    pub fn set_reports(&self, to: Arc<Reports>) {
        *self.reports.lock().unwrap_or_else(PoisonError::into_inner) = Some(to);
    }

    /// Tells the host that `plugin` failed.
    fn fail(&self, plugin: &str, why: String) {
        let to = (self.failures.lock())
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(to) = to {
            to.failed(plugin, why);
        }
    }

    /// `plugin` failed to load: `why` says how, with codes only.
    pub fn load_failed(&self, plugin: &str, why: String) {
        self.fail(plugin, why);
    }

    /// Incarnation `inc` of the plugin `m` names started, and has a
    /// `src/health.luau`.
    pub fn started(&self, m: &Manifest, inc: u64, ctx: Ctx) {
        let classes = (m.errors.iter())
            .map(|(name, spec)| (name.clone(), spec.class))
            .collect();
        let mut g = self.lock();
        g.last.remove(&m.name);
        g.live.insert(m.name.clone(), Live { inc, ctx, classes });
    }

    /// Incarnation `inc` of `plugin` went away. Its waiting runs end
    /// unanswered, and what it said last goes with it.
    pub fn stopped(&self, plugin: &str, inc: u64) {
        let mut g = self.lock();
        if g.live.get(plugin).is_some_and(|l| l.inc == inc) {
            g.live.remove(plugin);
            g.last.remove(plugin);
        }
        g.calls.retain(|_, c| !(c.plugin == plugin && c.inc == inc));
    }

    /// What `plugin`'s health() said last, while it runs.
    pub fn last(&self, plugin: &str) -> Option<Checked> {
        self.lock().last.get(plugin).cloned()
    }

    /// Keeps what incarnation `inc` of `plugin` said. True when the items
    /// differ from the last ones, so the node needs them.
    fn record(&self, plugin: &str, inc: u64, checked: Checked) -> bool {
        let mut g = self.lock();
        if !g.live.get(plugin).is_some_and(|l| l.inc == inc) {
            return false;
        }
        let changed = g.last.get(plugin).is_none_or(|l| l.items != checked.items);
        g.last.insert(plugin.to_string(), checked);
        changed
    }

    /// The run `id`, for incarnation `inc` of `plugin` to serve.
    pub(crate) fn take(&self, id: u64, plugin: &str, inc: u64) -> Option<Pending> {
        let mut g = self.lock();
        let mine = g
            .calls
            .get(&id)
            .is_some_and(|c| c.plugin == plugin && c.inc == inc);
        if mine { g.calls.remove(&id) } else { None }
    }

    /// Runs `plugin`'s health() now, with [`DEADLINE`]. None when it is
    /// not running, has no health(), or stopped before it answered.
    pub async fn check(&self, plugin: &str) -> Option<Checked> {
        let (id, inc, ctx, classes, rx) = {
            let mut g = self.lock();
            let live = g.live.get(plugin)?;
            let (inc, ctx, classes) = (live.inc, live.ctx.clone(), live.classes.clone());
            g.next += 1;
            let id = g.next;
            let (tx, rx) = oneshot::channel();
            g.calls.insert(
                id,
                Pending {
                    plugin: plugin.to_string(),
                    inc,
                    reply: tx,
                },
            );
            (id, inc, ctx, classes, rx)
        };
        // An incarnation that ends first drops the run (`stopped`), so the
        // wait below ends too.
        post(&ctx, inc, Wake::Health(id));
        let items = match tokio::time::timeout(DEADLINE, rx).await {
            Ok(Ok(outcome)) => items_of(plugin, &classes, outcome),
            Ok(Err(_)) => return None,
            Err(_) => {
                self.lock().calls.remove(&id);
                post(&ctx, inc, Wake::HealthStop(id));
                vec![timeout_item(plugin)]
            }
        };
        let reports = (self.reports.lock())
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(reports) = reports {
            reports.health(plugin, items.iter().any(|i| i.level == "error"));
        }
        // Only the code: the text is the plugin's, and the node has it.
        if let Some(code) = rolls_back(&items).and_then(|i| i.code.clone()) {
            self.fail(plugin, format!("its health() reported {code}"));
        }
        let checked = Checked {
            items,
            at_ms: now_ms(),
        };
        // Kept before the answer goes back, so a list read right after
        // this run shows it. The incarnation only writes the log entry.
        if self.record(plugin, inc, checked.clone()) {
            post(&ctx, inc, Wake::HealthSeen(checked.clone()));
        }
        Some(checked)
    }
}

/// Wakes incarnation `inc`, whose context is `ctx`, with `wake`.
fn post(ctx: &Ctx, inc: u64, wake: Wake) {
    let _ = ctx.timer_after(Duration::ZERO, Body::local(Stamped { inc, wake }));
}

/// The class of `code` as `plugin`'s health() wrote it: a bare name or
/// `<plugin>/<name>` is its own, from `classes`; an `h7/` code is H7's.
/// None for a code nobody declares.
pub fn class_of(plugin: &str, classes: &BTreeMap<String, Class>, code: &str) -> Option<Class> {
    match code.split_once('/') {
        None => classes.get(code).copied(),
        Some((owner, name)) if owner == plugin => classes.get(name).copied(),
        Some(("h7", _)) => h7_errors::global().by_text(code).map(|s| s.class),
        Some(_) => None,
    }
}

/// The full code: a bare name is `<plugin>/<name>`.
fn full_code(plugin: &str, code: &str) -> String {
    if code.contains('/') {
        code.to_string()
    } else {
        format!("{plugin}/{code}")
    }
}

/// What one run gave, as the items the node shows.
pub fn items_of(
    plugin: &str,
    classes: &BTreeMap<String, Class>,
    outcome: Outcome,
) -> Vec<HealthItem> {
    match outcome {
        Outcome::Items(items) => items
            .into_iter()
            .map(|i| {
                let class = (i.code.as_deref()).and_then(|c| class_of(plugin, classes, c));
                HealthItem {
                    level: i.level,
                    text: i.text,
                    next: i.next,
                    code: i.code.map(|c| full_code(plugin, &c)),
                    class: class.map(|c| c.as_str().to_string()),
                }
            })
            .collect(),
        // What it raised: one error item, with the code it carried.
        Outcome::Failed(f) => {
            let class = class_of(plugin, classes, &f.code);
            vec![HealthItem {
                level: "error".into(),
                text: f.message,
                next: (!f.next.is_empty()).then_some(f.next),
                code: Some(full_code(plugin, &f.code)),
                class: class.map(|c| c.as_str().to_string()),
            }]
        }
    }
}

/// The one item of a run past its deadline: the author's to fix.
pub fn timeout_item(plugin: &str) -> HealthItem {
    let code = codes::PLUGIN_HEALTH_TIMEOUT;
    let spec = h7_errors::global().get(code);
    HealthItem {
        level: "error".into(),
        text: format!(
            "{plugin}'s health() took longer than {} ms",
            DEADLINE.as_millis()
        ),
        next: spec.map(|s| s.next.to_string()).filter(|n| !n.is_empty()),
        code: Some(code.to_string()),
        class: Some(Class::Plugin.as_str().to_string()),
    }
}

/// The first item that rolls a fresh update back (plugin API v3 16.3,
/// 17.1): an `error` whose class is `plugin` (the author's) or `h7`. The
/// timeout item is one. An `error` of another class, or with no code, is
/// the world's, and never rolls back.
pub fn rolls_back(items: &[HealthItem]) -> Option<&HealthItem> {
    let author = [Class::Plugin.as_str(), Class::H7.as_str()];
    items
        .iter()
        .find(|i| i.level == "error" && i.class.as_deref().is_some_and(|c| author.contains(&c)))
}

/// True when any item is `warn` or `error`: the plugin shows red.
pub fn red(items: &[HealthItem]) -> bool {
    items
        .iter()
        .any(|i| i.level == "warn" || i.level == "error")
}
