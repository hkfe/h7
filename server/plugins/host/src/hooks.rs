//! Who holds each hook point (plugin API v3 8.3): the host's registry of
//! `(point, plugin, tier, priority)`, and the way to run one plugin's
//! handler.
//!
//! A plugin is listed for a point when its manifest declares the point
//! (`[hooks.<key>]`, which grants the scope) and its load registered a
//! handler (`Hooks:On`). It leaves the list when the person stops,
//! reloads, updates or removes it. A plugin stopped by faults or crashed
//! (a panic, a store fault, any drop the host did not ask for) stays listed
//! as lost: it counts as its `fail` choice on every run until the person
//! fixes, disables or removes it, so a crashed guard's deny does not
//! vanish. The chain runner (`run_hook`) reads [`HookRegistry::chain`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use h7_kernel::{Body, Ctx};
use h7_plugins_runtime::hooks::Outcome;
use h7_services_api::registry;
use tokio::sync::oneshot;

use crate::actor::{Stamped, Wake};
use crate::manifest::Manifest;

/// Which plugins run first in a chain: everything the person installed
/// (agent-written and team pack plugins too), then H7's default plugins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    User,
    Builtin,
}

impl Tier {
    /// A default plugin is `builtin`; any other is `user`.
    pub fn of(m: &Manifest) -> Tier {
        if m.default { Tier::Builtin } else { Tier::User }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Tier::User => "user",
            Tier::Builtin => "builtin",
        }
    }
}

/// One plugin's place in one point's chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    /// The point's dotted name: `tool.check`.
    pub point: &'static str,
    pub plugin: String,
    pub tier: Tier,
    /// From -100 to 100; higher runs first within its tier.
    pub priority: i32,
    /// What a fault or a lost holder counts as, by `HookVerdict` value
    /// name: the manifest's `fail`, else the point's.
    pub fail: String,
    /// Stopped by faults or crashed: it counts as `fail` and runs nothing.
    pub lost: bool,
}

/// The holders `m` declares that its load gave a handler (`registered`,
/// by dotted name), in no order.
pub fn holders(m: &Manifest, registered: &[&str]) -> Vec<Holder> {
    let tier = Tier::of(m);
    (m.hooks.iter())
        .filter_map(|(key, decl)| {
            let point = registry::hook(key)?;
            registered.contains(&point.name).then(|| Holder {
                point: point.name,
                plugin: m.name.clone(),
                tier,
                priority: decl.priority,
                fail: decl.fail.clone().unwrap_or_else(|| point.fail.to_string()),
                lost: false,
            })
        })
        .collect()
}

/// What running one plugin's handler gave.
#[derive(Debug, Clone, PartialEq)]
pub enum Ran {
    /// The handler ran (or the plugin had no handler after all).
    Outcome(Outcome),
    /// The plugin is lost: it counts as its `fail` choice.
    Lost,
    /// The plugin does not hold the point, or stopped before it answered.
    Stopped,
}

/// A handler call waiting for its plugin's incarnation to take it.
pub(crate) struct Pending {
    plugin: String,
    inc: u64,
    pub(crate) point: &'static str,
    pub(crate) input: Vec<u8>,
    pub(crate) reply: oneshot::Sender<Outcome>,
}

#[derive(Default)]
struct Inner {
    /// By plugin.
    holders: BTreeMap<String, Vec<Holder>>,
    /// The running incarnation of each plugin: its stamp and context.
    live: BTreeMap<String, (u64, Ctx)>,
    calls: BTreeMap<u64, Pending>,
    next: u64,
    /// Plugins the host is parking on purpose: see [`HookRegistry::parking`].
    parking: BTreeSet<String>,
}

/// The host's hook registry. One per plugin host, shared by its actors.
#[derive(Default)]
pub struct HookRegistry {
    inner: Mutex<Inner>,
}

impl HookRegistry {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Incarnation `inc` of `plugin` started with `holders`: they replace
    /// what it held before, lost or not.
    pub fn started(&self, plugin: &str, inc: u64, ctx: Ctx, holders: Vec<Holder>) {
        let mut g = self.lock();
        g.live.insert(plugin.to_string(), (inc, ctx));
        if holders.is_empty() {
            g.holders.remove(plugin);
        } else {
            g.holders.insert(plugin.to_string(), holders);
        }
    }

    /// Incarnation `inc` of `plugin` was stopped by faults or crashed:
    /// its holders stay, lost. Its waiting calls end unanswered.
    pub fn lose(&self, plugin: &str, inc: u64) {
        let mut g = self.lock();
        for h in g.holders.get_mut(plugin).into_iter().flatten() {
            h.lost = true;
        }
        end(&mut g, plugin, inc);
    }

    /// Incarnation `inc` of `plugin` went away (parked, stopped or freed):
    /// its holders go, unless it was lost. Its waiting calls end
    /// unanswered.
    pub fn stopped(&self, plugin: &str, inc: u64) {
        let mut g = self.lock();
        if g.live.get(plugin).is_some_and(|(i, _)| *i == inc)
            && let Some(hs) = g.holders.get_mut(plugin)
        {
            hs.retain(|h| h.lost);
            if hs.is_empty() {
                g.holders.remove(plugin);
            }
        }
        end(&mut g, plugin, inc);
    }

    /// The host is about to park `plugin` on purpose (the person stops,
    /// reloads, updates or removes it). While the guard lives, a drop of
    /// its behaviour lets its holders go. Any other drop leaves them lost.
    pub fn parking(&self, plugin: &str) -> Parking<'_> {
        self.lock().parking.insert(plugin.to_string());
        Parking {
            hooks: self,
            plugin: plugin.to_string(),
        }
    }

    /// Whether the host is parking `plugin` on purpose right now.
    pub fn is_parking(&self, plugin: &str) -> bool {
        self.lock().parking.contains(plugin)
    }

    /// The person reloaded, updated or removed `plugin`: whatever it held
    /// goes, lost or not. A running incarnation lists its holders again
    /// when it starts.
    pub fn forget(&self, plugin: &str) {
        self.lock().holders.remove(plugin);
    }

    /// The chain for `point` (dotted name): tier first (`user`, then
    /// `builtin`), then priority, higher first, then plugin name. Lost
    /// holders included.
    pub fn chain(&self, point: &str) -> Vec<Holder> {
        let mut out: Vec<Holder> = (self.lock().holders.values())
            .flatten()
            .filter(|h| h.point == point)
            .cloned()
            .collect();
        out.sort_by(|a, b| (a.tier, -a.priority, &a.plugin).cmp(&(b.tier, -b.priority, &b.plugin)));
        out
    }

    /// How many plugins hold `point`, lost ones included.
    pub fn held(&self, point: &str) -> usize {
        (self.lock().holders.values())
            .flatten()
            .filter(|h| h.point == point)
            .count()
    }

    /// Runs `plugin`'s handler for `point` (dotted name) with `input`,
    /// the point's input message encoded. No deadline: the chain runner
    /// sets one.
    pub async fn run(&self, plugin: &str, point: &str, input: Vec<u8>) -> Ran {
        let rx = {
            let mut g = self.lock();
            let holder = (g.holders.get(plugin).into_iter().flatten()).find(|h| h.point == point);
            let point = match holder {
                None => return Ran::Stopped,
                Some(h) if h.lost => return Ran::Lost,
                Some(h) => h.point,
            };
            let Some((inc, ctx)) = g.live.get(plugin).cloned() else {
                return Ran::Stopped;
            };
            g.next += 1;
            let id = g.next;
            let (tx, rx) = oneshot::channel();
            g.calls.insert(
                id,
                Pending {
                    plugin: plugin.to_string(),
                    inc,
                    point,
                    input,
                    reply: tx,
                },
            );
            let wake = Stamped {
                inc,
                wake: Wake::Hook(id),
            };
            // An incarnation that ends first drops the call (`end`), so
            // the wait below ends too.
            let _ = ctx.timer_after(Duration::ZERO, Body::local(wake));
            rx
        };
        match rx.await {
            Ok(outcome) => Ran::Outcome(outcome),
            Err(_) => Ran::Stopped,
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

/// A park the host asked for, from [`HookRegistry::parking`]. It ends
/// when dropped.
#[must_use = "the park counts as asked for only while this lives"]
pub struct Parking<'a> {
    hooks: &'a HookRegistry,
    plugin: String,
}

impl Drop for Parking<'_> {
    fn drop(&mut self) {
        self.hooks.lock().parking.remove(&self.plugin);
    }
}

/// Incarnation `inc` of `plugin` ended: it is no longer live, and its
/// waiting calls are dropped, so their callers hear it stopped.
fn end(g: &mut Inner, plugin: &str, inc: u64) {
    if g.live.get(plugin).is_some_and(|(i, _)| *i == inc) {
        g.live.remove(plugin);
    }
    g.calls.retain(|_, c| !(c.plugin == plugin && c.inc == inc));
}
