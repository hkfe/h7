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
//! vanish.
//!
//! The chain runner ([`run_chain`], and `plugins.run_hook` over it) runs
//! a point's chain in that order under one deadline and combines the
//! answers as the point says. A fault (an error, a timeout, a verdict the
//! point does not take, a rewrite or chip past its cap) and a lost holder
//! count as the plugin's `fail` choice. Faults are booked loud-once
//! ([`crate::books::Books::hook_fault`]).

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h7_errors::{Code, codes};
use h7_kernel::notice::{Notice, NoticeSink};
use h7_kernel::{Body, Ctx};
use h7_plugins_runtime::hooks::Outcome;
use h7_plugins_runtime::scrub::redact;
use h7_services_api::pb::plugins::{HookAnswer, RunHookReply};
use h7_services_api::pb::thread as pb;
use h7_services_api::registry;
use h7_services_api::rt::{Combine, HookInfo, ServiceError};
use prost::Message;
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::actor::{Stamped, Wake};
use crate::host::PluginHost;
use crate::manifest::Manifest;
use crate::redact::LogRedact;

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

/// Puts `holders` in chain order: tier first (`user`, then `builtin`),
/// then priority, higher first, then plugin name.
pub fn order(holders: &mut [Holder]) {
    holders.sort_by(|a, b| (a.tier, -a.priority, &a.plugin).cmp(&(b.tier, -b.priority, &b.plugin)));
}

/// What running one plugin's handler gave.
#[derive(Debug, Clone, PartialEq)]
pub enum Ran {
    /// The handler ran (or the plugin had no handler after all).
    Outcome(Outcome),
    /// The plugin is lost: it counts as its `fail` choice.
    Lost,
    /// The plugin does not hold the point, or the host let it go on
    /// purpose before it answered.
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
        order(&mut out);
        out
    }

    /// How many plugins hold `point`, lost ones included.
    pub fn held(&self, point: &str) -> usize {
        (self.lock().holders.values())
            .flatten()
            .filter(|h| h.point == point)
            .count()
    }

    /// The strictest `fail` choice among `point`'s holders, lost ones
    /// included: what a chain that never ran counts as. `None` when
    /// nobody holds it.
    pub fn fail(&self, point: &str) -> Option<String> {
        (self.lock().holders.values())
            .flatten()
            .filter(|h| h.point == point)
            .max_by_key(|h| strictness(&h.fail))
            .map(|h| h.fail.clone())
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
            Err(_) => self.unanswered(plugin, point),
        }
    }

    /// What a call `plugin` dropped unanswered counts as. A crash or a
    /// stop by faults left its holder lost: it counts as `fail`, on this
    /// call too. Only a plugin the host let go on purpose (parked,
    /// disabled or removed) is left out. Any other drop (the VM gave up
    /// on the handler) is a fault.
    fn unanswered(&self, plugin: &str, point: &str) -> Ran {
        let g = self.lock();
        let holder = (g.holders.get(plugin).into_iter().flatten()).find(|h| h.point == point);
        match holder {
            Some(h) if h.lost => Ran::Lost,
            None => Ran::Stopped,
            Some(_) if g.parking.contains(plugin) => Ran::Stopped,
            Some(_) => Ran::Outcome(Outcome::Fault {
                code: codes::PLUGIN_HOOK_FAULT,
                why: "it stopped before it answered".into(),
            }),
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

/// A rewrite may not grow the text past this (plugin API v3 8.3).
pub const REWRITE_MAX: usize = 64 * 1024;
/// The chips a message may carry, as `thread.attach_context` allows.
pub const CHIPS_MAX: usize = 8;
/// The body of one chip, as `thread.attach_context` allows.
pub const CHIP_MAX: usize = 64 * 1024;
/// No chain runs longer, whatever its point or caller says.
pub const DEADLINE_MAX: Duration = Duration::from_secs(5);

/// One hook that faulted in a chain, for the books.
#[derive(Debug, Clone, PartialEq)]
pub struct HookFault {
    pub plugin: String,
    pub code: Code,
    pub why: String,
}

/// What a chain gave: the `plugins.run_hook` reply and the faults.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Chain {
    pub reply: RunHookReply,
    pub faults: Vec<HookFault>,
}

/// `HookVerdict`'s value for its name; unspecified for any other.
pub fn verdict_value(name: &str) -> i32 {
    let v = match name {
        "pass" => pb::HookVerdict::Pass,
        "ask" => pb::HookVerdict::Ask,
        "deny" => pb::HookVerdict::Deny,
        "rewrite" => pb::HookVerdict::Rewrite,
        "add_context" => pb::HookVerdict::AddContext,
        "block" => pb::HookVerdict::Block,
        "continue" => pb::HookVerdict::Continue,
        _ => pb::HookVerdict::Unspecified,
    };
    v as i32
}

/// `HookVerdict`'s name for its value.
pub fn verdict_name(value: i32) -> &'static str {
    match pb::HookVerdict::try_from(value) {
        Ok(pb::HookVerdict::Pass) => "pass",
        Ok(pb::HookVerdict::Ask) => "ask",
        Ok(pb::HookVerdict::Deny) => "deny",
        Ok(pb::HookVerdict::Rewrite) => "rewrite",
        Ok(pb::HookVerdict::AddContext) => "add_context",
        Ok(pb::HookVerdict::Block) => "block",
        Ok(pb::HookVerdict::Continue) => "continue",
        _ => "unspecified",
    }
}

/// How one holder answered, before the point combines it.
enum Answered {
    Verdict(pb::HookVerdictOut),
    Fault(Code, String),
    Lost,
    /// Hooks before it used up the deadline: it was never called. Not its
    /// fault, so not booked.
    Starved,
}

/// Whether the chain goes on after an answer.
#[derive(PartialEq)]
enum Next {
    Go,
    Stop,
}

/// A chain's answers so far, combined as the point says.
struct Combined<'a> {
    info: &'a HookInfo,
    /// What the next hook gets: on a sequence, the last one's output.
    input: Vec<u8>,
    /// The `BeforeSend` a sequence carries along, decoded.
    send: Option<pb::BeforeSend>,
    rewritten: bool,
    out: pb::HookVerdictOut,
    /// The "don't ask again" offer, as the hooks narrowed it.
    offer: Option<pb::OfferChoice>,
    chips: Vec<pb::ContextChip>,
    answers: Vec<HookAnswer>,
    faults: Vec<HookFault>,
}

/// How strict a `tool.check` verdict is: deny over ask over pass.
fn rank(verdict: i32) -> u8 {
    match verdict_name(verdict) {
        "deny" => 2,
        "ask" => 1,
        _ => 0,
    }
}

/// How strict a `fail` choice is: deny or block over ask over the rest.
fn strictness(fail: &str) -> u8 {
    match fail {
        "deny" | "block" => 2,
        "ask" => 1,
        _ => 0,
    }
}

/// `into` with `o` applied: a hook can only take the offer away or keep
/// fewer scopes, never add one.
fn narrow(into: &mut Option<pb::OfferChoice>, o: &pb::OfferChoice) {
    let cur = into.get_or_insert_default();
    cur.suppress |= o.suppress;
    if o.scopes.is_empty() {
        return;
    }
    cur.scopes = if cur.scopes.is_empty() {
        o.scopes.clone()
    } else {
        (cur.scopes.iter())
            .filter(|s| o.scopes.contains(s))
            .cloned()
            .collect()
    };
    // No scope left: nothing to offer.
    if cur.scopes.is_empty() {
        cur.suppress = true;
    }
}

impl<'a> Combined<'a> {
    fn new(info: &'a HookInfo, input: Vec<u8>) -> Combined<'a> {
        let send = (info.combine == Combine::Sequence && info.input == "h7.svc.thread.BeforeSend")
            .then(|| pb::BeforeSend::decode(input.as_slice()).ok())
            .flatten();
        Combined {
            info,
            input,
            send,
            rewritten: false,
            out: pb::HookVerdictOut {
                verdict: verdict_value("pass"),
                ..Default::default()
            },
            offer: None,
            chips: Vec::new(),
            answers: Vec::new(),
            faults: Vec::new(),
        }
    }

    /// Why `v` is a fault: a verdict the point does not take
    /// (`h7/plugin_hook_bad_verdict`), or past a cap
    /// (`h7/plugin_hook_fault`).
    fn check(&self, v: &pb::HookVerdictOut) -> Result<(), (Code, String)> {
        let name = verdict_name(v.verdict);
        let bad = |why: String| Err((codes::PLUGIN_HOOK_BAD_VERDICT, why));
        if !self.info.verdicts.contains(&name) {
            return bad(format!(
                "{name}, which {} does not take; it takes {}",
                self.info.name,
                self.info.verdicts.join(", ")
            ));
        }
        if v.offer.is_some() && (self.info.key != "tool_check" || !matches!(name, "pass" | "ask")) {
            return bad(format!("{name} with an offer, which only tool.check takes"));
        }
        let cap = |why: String| Err((codes::PLUGIN_HOOK_FAULT, why));
        match name {
            "rewrite" => {
                let Some(text) = &v.text else {
                    return bad("rewrite with no text".into());
                };
                let now = self.send.as_ref().map_or(0, |s| s.text.len());
                if text.len() > REWRITE_MAX && text.len() > now {
                    return cap(format!(
                        "a rewrite of {} bytes; it may not grow the text past {REWRITE_MAX}",
                        text.len()
                    ));
                }
            }
            "add_context" => {
                let Some(chip) = &v.chip else {
                    return bad("add_context with no chip".into());
                };
                if chip.body.len() > CHIP_MAX {
                    return cap(format!(
                        "a chip of {} bytes; a chip holds at most {CHIP_MAX}",
                        chip.body.len()
                    ));
                }
                let had = self
                    .send
                    .as_ref()
                    .map_or(self.chips.len(), |s| s.context.len());
                if had >= CHIPS_MAX {
                    return cap(format!("a chip past the {CHIPS_MAX} a message may carry"));
                }
            }
            "continue" if v.text.is_none() => return bad("continue with no message".into()),
            _ => {}
        }
        Ok(())
    }

    /// The plugin's `fail` choice, as its answer.
    fn fail(&self, h: &Holder, reason: String) -> pb::HookVerdictOut {
        let verdict = verdict_value(&h.fail);
        let reason = (verdict_name(verdict) != "pass").then_some(reason);
        pb::HookVerdictOut {
            verdict,
            reason,
            ..Default::default()
        }
    }

    /// Takes `h`'s answer, which took `ms`.
    fn take(&mut self, h: &Holder, answered: Answered, ms: u32) -> Next {
        let point = self.info.name;
        let (out, code, lost) = match answered {
            Answered::Lost => {
                let out = self.fail(h, format!("{} is stopped", h.plugin));
                (out, None, true)
            }
            Answered::Starved => {
                let out = self.fail(h, format!("the chain ran out of time before {}", h.plugin));
                (out, None, false)
            }
            Answered::Fault(code, why) => self.fault(h, code, why),
            Answered::Verdict(v) => match self.check(&v) {
                Ok(()) => (v, None, false),
                Err((code, why)) => self.fault(h, code, why),
            },
        };
        let next = self.combine(&out);
        tracing::debug!(point, plugin = %h.plugin, verdict = verdict_name(out.verdict), ms, "a hook answered");
        self.answers.push(HookAnswer {
            plugin: h.plugin.clone(),
            out: Some(out),
            ms,
            code: code.map(|c| c.as_str().to_string()),
            lost,
        });
        next
    }

    fn fault(
        &mut self,
        h: &Holder,
        code: Code,
        why: String,
    ) -> (pb::HookVerdictOut, Option<Code>, bool) {
        let reason = if codes::PLUGIN_HOOK_TIMEOUT == code {
            format!("{} took too long", h.plugin)
        } else {
            format!("{} failed", h.plugin)
        };
        let out = self.fail(h, reason);
        self.faults.push(HookFault {
            plugin: h.plugin.clone(),
            code,
            why,
        });
        (out, Some(code), false)
    }

    /// Adds `out` to the chain's verdict as the point combines.
    fn combine(&mut self, out: &pb::HookVerdictOut) -> Next {
        let name = verdict_name(out.verdict);
        match self.info.combine {
            Combine::Strictest => {
                if let Some(o) = &out.offer {
                    narrow(&mut self.offer, o);
                }
                if rank(out.verdict) > rank(self.out.verdict) {
                    self.out = pb::HookVerdictOut {
                        offer: None,
                        ..out.clone()
                    };
                }
                if name == "deny" { Next::Stop } else { Next::Go }
            }
            Combine::Sequence => match name {
                "rewrite" => {
                    if let (Some(send), Some(text)) = (&mut self.send, &out.text) {
                        send.text = text.clone();
                    }
                    self.rewritten = true;
                    self.carry();
                    Next::Go
                }
                "add_context" => {
                    if let Some(chip) = &out.chip {
                        self.chips.push(chip.clone());
                        if let Some(send) = &mut self.send {
                            send.context.push(chip.clone());
                        }
                    }
                    self.carry();
                    Next::Go
                }
                "block" => {
                    self.out = out.clone();
                    Next::Stop
                }
                _ => Next::Go,
            },
            Combine::First => {
                if name == "pass" {
                    Next::Go
                } else {
                    self.out = out.clone();
                    Next::Stop
                }
            }
        }
    }

    /// The next hook of a sequence sees this one's output.
    fn carry(&mut self) {
        if let Some(send) = &self.send {
            self.input = send.encode_to_vec();
        }
    }

    fn finish(mut self) -> Chain {
        match self.info.combine {
            Combine::Strictest => {
                if verdict_name(self.out.verdict) != "deny" {
                    self.out.offer = self.offer.take();
                }
            }
            Combine::Sequence if verdict_name(self.out.verdict) != "block" => {
                if self.rewritten {
                    self.out = pb::HookVerdictOut {
                        verdict: verdict_value("rewrite"),
                        text: self.send.as_ref().map(|s| s.text.clone()),
                        ..Default::default()
                    };
                } else if !self.chips.is_empty() {
                    self.out.verdict = verdict_value("add_context");
                }
            }
            _ => {}
        }
        Chain {
            reply: RunHookReply {
                out: Some(self.out),
                chips: self.chips,
                answers: self.answers,
            },
            faults: self.faults,
        }
    }
}

fn ms_of(d: Duration) -> u32 {
    u32::try_from(d.as_millis()).unwrap_or(u32::MAX)
}

/// Runs `chain` for the point `info` with `input`, its input message
/// encoded (plugin API v3 8.3). `run` runs one plugin's handler. The
/// chain has one deadline, the least of `deadline`, the point's and
/// [`DEADLINE_MAX`]; each hook gets what is left, and one that overruns
/// is a timeout. One the deadline leaves no time is never called: it
/// counts as its `fail` choice but is not its fault. A plugin let go
/// before it answered, or with no handler, is left out.
pub async fn run_chain<F, Fut>(
    info: &HookInfo,
    chain: &[Holder],
    input: Vec<u8>,
    deadline: Duration,
    mut run: F,
) -> Chain
where
    F: FnMut(String, Vec<u8>) -> Fut,
    Fut: Future<Output = Ran>,
{
    let deadline = deadline
        .min(Duration::from_millis(u64::from(info.deadline_ms)))
        .min(DEADLINE_MAX);
    let end = Instant::now() + deadline;
    let timeout = || {
        Answered::Fault(
            codes::PLUGIN_HOOK_TIMEOUT,
            format!("took longer than the chain's {} ms", deadline.as_millis()),
        )
    };
    let mut combined = Combined::new(info, input);
    for h in chain {
        let started = Instant::now();
        let answered = if h.lost {
            Answered::Lost
        } else {
            let left = end.saturating_duration_since(started);
            if left.is_zero() {
                Answered::Starved
            } else {
                match tokio::time::timeout(left, run(h.plugin.clone(), combined.input.clone()))
                    .await
                {
                    Err(_) => timeout(),
                    Ok(Ran::Stopped | Ran::Outcome(Outcome::NoHandler)) => continue,
                    Ok(Ran::Lost) => Answered::Lost,
                    Ok(Ran::Outcome(Outcome::Fault { code, why })) => Answered::Fault(code, why),
                    Ok(Ran::Outcome(Outcome::Verdict(v))) => Answered::Verdict(v),
                }
            }
        };
        let ms = ms_of(started.elapsed());
        if combined.take(h, answered, ms) == Next::Stop {
            break;
        }
    }
    combined.finish()
}

impl HookRegistry {
    /// Runs `info`'s chain as it stands now: see [`run_chain`].
    pub async fn run_chain(
        &self,
        info: &'static HookInfo,
        input: Vec<u8>,
        deadline: Duration,
    ) -> Chain {
        let chain = self.chain(info.name);
        run_chain(
            info,
            &chain,
            input,
            deadline,
            move |plugin, input| async move { self.run(&plugin, info.name, input).await },
        )
        .await
    }
}

/// One chain that ran, as `h7 debug --kind hook` shows it.
#[derive(Debug, Clone, Copy)]
pub struct ChainRun<'a> {
    /// The point's dotted name.
    pub point: &'a str,
    pub took: Duration,
    pub reply: &'a RunHookReply,
}

/// Where chains go while a debug tap reads them.
pub type ChainTap = Arc<dyn Fn(&ChainRun<'_>) + Send + Sync>;

static TAP_ON: AtomicBool = AtomicBool::new(false);
static TAP: RwLock<Option<ChainTap>> = RwLock::new(None);

/// Sets (or, with `None`, clears) where every chain goes from now on. One
/// per process: the server's debug service sets it while a tap asks for
/// hook chains.
pub fn set_chain_tap(tap: Option<ChainTap>) {
    let on = tap.is_some();
    *TAP.write().unwrap_or_else(PoisonError::into_inner) = tap;
    TAP_ON.store(on, Ordering::Release);
}

fn tap(run: &ChainRun<'_>) {
    if !TAP_ON.load(Ordering::Acquire) {
        return;
    }
    let tap = TAP.read().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(tap) = tap {
        tap(run);
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

impl PluginHost {
    /// `plugins.run_hook`: runs the chain of the point named `point`
    /// (dotted) with `input` under `deadline` (plugin API v3 8.3). Each
    /// fault is booked: counted per plugin and point, its full text in
    /// the plugin's log and one notice per plugin version.
    pub async fn run_hook(
        &self,
        point: &str,
        input: Vec<u8>,
        deadline: Duration,
    ) -> Result<RunHookReply, ServiceError> {
        let Some(info) = registry::hook_named(point) else {
            let names: Vec<&str> = registry::HOOKS.iter().map(|h| h.name).collect();
            return Err(ServiceError::new(
                codes::BAD_ARGUMENT.as_str(),
                format!("there is no hook point {point:?}"),
                format!("the points are {}", names.join(", ")),
            ));
        };
        let started = Instant::now();
        let chain = self.0.shared.hooks.run_chain(info, input, deadline).await;
        for f in &chain.faults {
            self.book_hook_fault(info, f);
        }
        tap(&ChainRun {
            point: info.name,
            took: started.elapsed(),
            reply: &chain.reply,
        });
        Ok(chain.reply)
    }

    /// Books one fault: the first of its plugin version and point is
    /// written to the plugin's log in full and raised as a notice.
    fn book_hook_fault(&self, info: &HookInfo, f: &HookFault) {
        let shared = &self.0.shared;
        // Vault values first, then the scrubber, before any lock: an error
        // can quote a secret.
        let why = redact(&LogRedact::new(shared.secrets_file.clone()).line(&f.why));
        let version = (self.0.spec(&f.plugin))
            .map(|s| s.manifest.version.to_string())
            .unwrap_or_default();
        let first =
            (shared.books).hook_fault(&f.plugin, &version, info.name, f.code, &why, now_ms());
        if !first {
            return;
        }
        if let Ok(addr) = self.0.plugin_addr(&f.plugin) {
            let detail = format!("{} on {}: {why}", f.plugin, info.name);
            shared.notices.notice(Notice::kernel(f.code, addr, detail));
        }
    }
}
