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
//!
//! The thread runs `turn.on_stop` itself (`ThreadActor::on_stop`): after
//! a turn that completed, with nothing queued, a plugin may send the
//! agent a new message. That spends the person's money, so it runs at
//! most `[hooks] max_continues` times per message of the person's, and
//! never once the thread is out of budget.
//!
//! It runs `prompt.before_send` before each message goes to the agent,
//! whoever sent it: the person, a plugin, the queue or a continue
//! (`ThreadActor::before_send`). A rewrite replaces the text and marks
//! it with the plugin taint, a chip goes on as `attach_context` adds
//! one, and a block keeps the message in the queue, paused.

use std::sync::Arc;
use std::time::Duration;

use h7_errors::codes;
use h7_kernel::store::BoxFuture;
use h7_kernel::{ActorFault, Ctx, MsgId};
use h7_services_api::pb::plugins::RunHookReply;
use h7_services_api::pb::thread as t;
use h7_services_api::registry;
use h7_services_api::rt::{HookInfo, ServiceError};
use h7_warden::{Budgets, Charge, Taint, budget_chain};
use prost::Message;

use crate::actor::{Delivery, ThreadActor};
use crate::approve::now_ms;
use crate::kinds::thread as tk;
use crate::msg::{Say, ThreadReply};

/// The point the thread runs after a turn.
pub const ON_STOP: &str = "turn.on_stop";

/// The point the thread runs before a message goes to the agent.
pub const BEFORE_SEND: &str = "prompt.before_send";

/// The most agent text `turn.on_stop` gets: the end of the turn's.
pub const LAST_TEXT: usize = 4096;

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

/// What `prompt.before_send` made of a message.
#[derive(Debug)]
pub(crate) enum Sending {
    /// It goes, as the chain left it, with the taint it carries and the
    /// ids of the chips the chain attached. A message that then fails to
    /// go drops those chips ([`ThreadActor::chips_unsent`]), so a retry
    /// does not attach them twice.
    Go(Say, Taint, Vec<String>),
    /// A plugin held it back: it waits in the queue as it was.
    Held(Say),
}

/// The plugin that added each of the chain's chips, in chain order: the
/// ones that answered `add_context` with a chip.
fn chip_owners(hooked: &Hooked) -> Vec<String> {
    let add = t::HookVerdict::AddContext as i32;
    match hooked {
        Hooked::Ran(r) => (r.answers.iter())
            .filter(|a| {
                a.out
                    .as_ref()
                    .is_some_and(|o| o.verdict == add && o.chip.is_some())
            })
            .map(|a| a.plugin.clone())
            .collect(),
        _ => Vec::new(),
    }
}

/// Adds a block of agent text to `kept`, keeping only its last
/// [`LAST_TEXT`] bytes, cut on a character boundary.
pub fn keep_text(kept: &mut String, text: &str) {
    if text.is_empty() {
        return;
    }
    if !kept.is_empty() {
        kept.push_str("\n\n");
    }
    kept.push_str(text);
    if kept.len() > LAST_TEXT {
        let mut cut = kept.len() - LAST_TEXT;
        while !kept.is_char_boundary(cut) {
            cut += 1;
        }
        kept.drain(..cut);
    }
}

impl ThreadActor {
    /// Runs `prompt.before_send` on a message from `origin` before it
    /// goes to the agent. Chips the chain added are attached, so the
    /// message takes them; a rewrite replaces its text. A slash command
    /// is the CLI's, not the agent's: it goes as it is, as it takes no
    /// chips either.
    pub(crate) async fn before_send(
        &mut self,
        ctx: &Ctx,
        mut say: Say,
        origin: t::SendOrigin,
    ) -> Result<Sending, ActorFault> {
        let Some(point) = registry::hook_named(BEFORE_SEND) else {
            return Ok(Sending::Go(say, Taint::NONE, Vec::new()));
        };
        if say.text.starts_with('/') {
            return Ok(Sending::Go(say, Taint::NONE, Vec::new()));
        }
        let chains = Arc::clone(&self.deps.chains);
        // A guard is never skipped because it has not loaded yet (plugin
        // API v3 8.1): while the host starts, the message waits for it,
        // up to the point's deadline. A host still starting counts as the
        // point's `fail` choice.
        let deadline = Duration::from_millis(u64::from(point.deadline_ms));
        let mut late = None;
        if chains.starting()
            && tokio::time::timeout(deadline, chains.started())
                .await
                .is_err()
        {
            let e = ServiceError::new(
                codes::SVC_CALL_TIMEOUT.as_str(),
                format!("the plugin host did not start in time to run {BEFORE_SEND}"),
                "check /plugin for a plugin that is stuck",
            );
            let fail = chains.fail(BEFORE_SEND);
            late = Some(Hooked::Failed(
                e,
                fail_of(fail.as_deref().unwrap_or(point.fail)),
            ));
        }
        if late.is_none() && chains.held(BEFORE_SEND) == 0 {
            return Ok(Sending::Go(say, Taint::NONE, Vec::new()));
        }
        let input = t::BeforeSend {
            thread: self.me.to_string(),
            text: say.text.clone(),
            images: u32::try_from(say.images.len()).unwrap_or(u32::MAX),
            context: (self.state.chips.iter())
                .map(|c| t::ContextChip {
                    id: c.id.clone(),
                    title: c.title.clone(),
                    kind: c.kind.clone(),
                    body: c.body.clone(),
                })
                .collect(),
            origin: origin as i32,
        };
        let chain = match late {
            Some(late) => late,
            None => run(chains.as_ref(), point, &input).await,
        };
        self.write_hooked(ctx, point, &chain).await?;
        let out = chain.out();
        if out.verdict == t::HookVerdict::Block as i32 {
            // A plugin's block has its row; a host that did not answer
            // has none, so the person is told here.
            if let Hooked::Failed(e, _) = &chain {
                let why = format!("a message was held back: {}", e.message);
                self.notice(codes::PLUGIN_HOOK_FAULT.as_str(), why);
            }
            return Ok(Sending::Held(say));
        }
        // A chip the thread refuses (no title, an unknown kind, no room
        // left) is dropped, as `attach_context` refuses it, and the
        // person is told which plugin's it was.
        let owners = chip_owners(&chain);
        let mut attached = Vec::new();
        for (n, chip) in chain.chips().iter().enumerate() {
            let req = t::AttachContextRequest {
                title: chip.title.clone(),
                kind: chip.kind.clone(),
                body: chip.body.clone(),
            };
            match self.add_chip(ctx, req).await? {
                Ok(id) => attached.push(id),
                Err(e) => {
                    let plugin = owners.get(n).map_or("a plugin", String::as_str);
                    let why = format!("{plugin}'s chip was not attached: {}", e.message);
                    self.notice(codes::PLUGIN_HOOK_BAD_VERDICT.as_str(), why);
                }
            }
        }
        if out.verdict == t::HookVerdict::Rewrite as i32
            && let Some(text) = out.text
        {
            say.text = text;
        }
        Ok(Sending::Go(say, taint_of(&chain), attached))
    }

    /// Runs `turn.on_stop` after a turn that completed. A `continue`
    /// sends its message as the next turn (`SendOrigin.continue`). It
    /// does not run once `max_continues` continues ran since the person's
    /// last message, nor when the thread is out of budget, nor on a
    /// spawned child, whose parent already heard it is done.
    pub(crate) async fn on_stop(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        let Some(point) = registry::hook_named(ON_STOP) else {
            return Ok(());
        };
        let Some(created) = &self.state.created else {
            return Ok(());
        };
        if created.parent.is_some() || self.continues >= self.deps.max_continues {
            return Ok(());
        }
        let chains = Arc::clone(&self.deps.chains);
        if chains.held(ON_STOP) == 0 || !self.within_budget() {
            return Ok(());
        }
        let input = t::OnStop {
            thread: self.me.to_string(),
            turn: self.state.turn_start,
            status: t::TurnStatus::Completed as i32,
            last_text: self.turn_text.clone(),
            rounds: self.continues,
        };
        let chain = run(chains.as_ref(), point, &input).await;
        self.write_hooked(ctx, point, &chain).await?;
        let out = chain.out();
        if out.verdict != t::HookVerdict::Continue as i32 {
            return Ok(());
        }
        let Some(text) = out.text.filter(|text| !text.trim().is_empty()) else {
            return Ok(());
        };
        self.continues = self.continues.saturating_add(1);
        let say = Say {
            text,
            images: Vec::new(),
        };
        let origin = t::SendOrigin::Continue;
        let delivery = self.send_now(ctx, say, MsgId::generate(), origin).await?;
        if let Delivery::Refused(ThreadReply::Failed { code, message }) = delivery {
            self.notice(code, message);
        }
        Ok(())
    }

    /// Whether the thread's budget, at every level, still admits a turn.
    /// A thread with no grant has no budget to check, so it is not.
    fn within_budget(&self) -> bool {
        let Some(g) = &self.grant else {
            return false;
        };
        let chain = budget_chain(&g.verified);
        self.deps
            .budgets
            .admit(&chain, Charge::Use, now_ms())
            .is_ok()
    }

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
