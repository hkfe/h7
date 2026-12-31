//! The thread actor's side of hook chains (plugin API v3 8.3): it asks
//! the plugin host to run a point's chain (`plugins.run_hook`) and logs
//! what the chain did.
//!
//! No call goes out when no plugin holds the point: the host publishes
//! how many hold each point, lost holders included ([`HookChains::held`]),
//! so a thread with no guard pays nothing. Every answer other than pass,
//! and every fault, becomes a `thread.hooked` entry. A message a plugin
//! rewrote carries the plugin taint ([`taint_of`]).
//!
//! A chain is keyed on the thread and its turn, never on a backend: the
//! same chain runs whatever backend or model the thread's route names.

use std::time::Duration;

use h7_errors::codes;
use h7_kernel::store::BoxFuture;
use h7_kernel::{ActorFault, Ctx};
use h7_services_api::pb::plugins::RunHookReply;
use h7_services_api::pb::thread as t;
use h7_services_api::rt::{HookInfo, ServiceError};
use h7_warden::Taint;
use prost::Message;

use crate::actor::ThreadActor;
use crate::kinds::thread as tk;

/// How long past the chain's deadline the thread waits for the host's
/// answer before it counts the chain as failed. The host keeps the
/// deadline; this only stops a lost answer from holding the thread.
pub const ANSWER_SLACK: Duration = Duration::from_millis(250);

/// The plugin host as the thread actor sees it.
pub trait HookChains: Send + Sync + 'static {
    /// How many plugins hold `point` (dotted), lost ones included. Must
    /// be quick: it is read before every chain.
    fn held(&self, point: &str) -> usize;

    /// The strictest `fail` choice among the plugins that hold `point`
    /// (dotted), by `HookVerdict` value name; `None` when nobody does.
    /// Must be quick: it is read when a chain fails.
    fn fail(&self, point: &str) -> Option<String>;

    /// True while the host has not started yet, as the server starts:
    /// nobody knows yet whether a plugin holds a point. Must be quick.
    fn starting(&self) -> bool {
        false
    }

    /// Ends once the host is no longer [`HookChains::starting`]: it runs,
    /// or it failed to start.
    fn started(&self) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }

    /// Runs `point`'s chain with `input`, the point's input message
    /// encoded, under `deadline` (`plugins.run_hook`).
    fn run(
        &self,
        point: &'static HookInfo,
        input: Vec<u8>,
        deadline: Duration,
    ) -> BoxFuture<'static, Result<RunHookReply, ServiceError>>;
}

/// No plugin host (tests, and servers without one): nobody holds a point.
pub struct NoChains;

impl HookChains for NoChains {
    fn held(&self, _point: &str) -> usize {
        0
    }

    fn fail(&self, _point: &str) -> Option<String> {
        None
    }

    fn run(
        &self,
        _point: &'static HookInfo,
        _input: Vec<u8>,
        _deadline: Duration,
    ) -> BoxFuture<'static, Result<RunHookReply, ServiceError>> {
        Box::pin(async { Ok(RunHookReply::default()) })
    }
}

/// What asking for a chain gave.
#[derive(Debug, Clone, PartialEq)]
pub enum Hooked {
    /// No plugin holds the point: no call went out.
    Skipped,
    /// The chain ran.
    Ran(RunHookReply),
    /// The host did not answer, or answered an error. The verdict is the
    /// strictest `fail` the point's holders chose.
    Failed(ServiceError, t::HookVerdict),
}

impl Hooked {
    /// The chain's verdict. A chain that failed counts as its holders'
    /// strictest `fail`, as a fault does, so a failed `tool.check` never
    /// lets a request through and a guard that chose deny still denies.
    pub fn out(&self) -> t::HookVerdictOut {
        match self {
            Hooked::Skipped => verdict(t::HookVerdict::Pass),
            Hooked::Ran(r) => r
                .out
                .clone()
                .unwrap_or_else(|| verdict(t::HookVerdict::Pass)),
            Hooked::Failed(_, fail) => {
                let mut out = verdict(*fail);
                if out.verdict != t::HookVerdict::Pass as i32 {
                    out.reason = Some("the plugin host did not answer".into());
                }
                out
            }
        }
    }

    /// The chips the chain added, in chain order.
    pub fn chips(&self) -> &[t::ContextChip] {
        match self {
            Hooked::Ran(r) => &r.chips,
            _ => &[],
        }
    }
}

fn verdict(v: t::HookVerdict) -> t::HookVerdictOut {
    t::HookVerdictOut {
        verdict: v as i32,
        ..Default::default()
    }
}

/// A `fail` choice, by value name, as a verdict.
fn fail_of(name: &str) -> t::HookVerdict {
    match name {
        "ask" => t::HookVerdict::Ask,
        "deny" => t::HookVerdict::Deny,
        "block" => t::HookVerdict::Block,
        _ => t::HookVerdict::Pass,
    }
}

/// Runs `point`'s chain with `input`, or skips it when no plugin holds
/// the point.
pub async fn run(
    chains: &dyn HookChains,
    point: &'static HookInfo,
    input: &impl Message,
) -> Hooked {
    let deadline = Duration::from_millis(u64::from(point.deadline_ms));
    run_within(chains, point, input, deadline, deadline + ANSWER_SLACK).await
}

/// [`run`] under `deadline`, waiting at most `wait` for the host's
/// answer. The approval gate uses it to fit the chain inside its own
/// deadline.
pub async fn run_within(
    chains: &dyn HookChains,
    point: &'static HookInfo,
    input: &impl Message,
    deadline: Duration,
    wait: Duration,
) -> Hooked {
    if chains.held(point.name) == 0 {
        return Hooked::Skipped;
    }
    let call = chains.run(point, input.encode_to_vec(), deadline);
    let failed = |e: ServiceError| {
        // The holders' own choice, else the point's.
        let fail = chains.fail(point.name);
        Hooked::Failed(e, fail_of(fail.as_deref().unwrap_or(point.fail)))
    };
    match tokio::time::timeout(wait, call).await {
        Ok(Ok(reply)) => Hooked::Ran(reply),
        Ok(Err(e)) => failed(e),
        Err(_) => failed(ServiceError::new(
            codes::SVC_CALL_TIMEOUT.as_str(),
            format!("the plugin host did not run {} in time", point.name),
            "check /plugin for a plugin that is stuck",
        )),
    }
}

/// The `thread.hooked` entries a chain gives: one for each plugin that
/// answered other than pass, faulted or was lost, in chain order.
pub fn hooked(point: &HookInfo, reply: &RunHookReply) -> Vec<t::HookedEvent> {
    let pass = t::HookVerdict::Pass as i32;
    (reply.answers.iter())
        .filter_map(|a| {
            let out = a.out.clone().unwrap_or_default();
            let quiet = out.verdict == pass && a.code.is_none() && !a.lost;
            (!quiet).then(|| t::HookedEvent {
                point: point.name.to_string(),
                plugin: a.plugin.clone(),
                verdict: out.verdict,
                reason: out.reason,
                ms: a.ms,
                code: a.code.clone(),
            })
        })
        .collect()
}

/// The taint of a message the chain gave: the plugin taint when a plugin
/// rewrote it, else none.
pub fn taint_of(hooked: &Hooked) -> Taint {
    let rewrite = t::HookVerdict::Rewrite as i32;
    let rewrote = match hooked {
        Hooked::Ran(r) => {
            (r.answers.iter()).any(|a| a.out.as_ref().is_some_and(|o| o.verdict == rewrite))
        }
        _ => false,
    };
    if rewrote { Taint::PLUGIN } else { Taint::NONE }
}

impl ThreadActor {
    /// Logs what `point`'s chain did as `thread.hooked` entries.
    pub async fn write_hooked(
        &mut self,
        ctx: &Ctx,
        point: &HookInfo,
        chain: &Hooked,
    ) -> Result<(), ActorFault> {
        let Hooked::Ran(reply) = chain else {
            return Ok(());
        };
        for ev in hooked(point, reply) {
            self.append(ctx, tk::HOOKED, ev.encode_to_vec()).await?;
        }
        Ok(())
    }
}
