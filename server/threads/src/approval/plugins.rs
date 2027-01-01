//! Plugins' `tool.check` in the approval gate (plugin API v3 8.1, 8.6).
//!
//! [`PluginHooks`] runs the `tool.check` chain once for a request and
//! gives each plugin's answer to the gate as it gives a rule's: pass, ask
//! or deny, with the "don't ask again" offer it left. A plugin that
//! faulted or ran out of time counts as its `fail` choice, and a lost one
//! is listed as lost, so the request is never auto-allowed while a guard
//! is lost. There is no allow.
//!
//! [`GateHooks`] puts the approvals service's rules and the plugins
//! together for the gate: any deny wins, ask wins over pass, nothing
//! allows ([`super::gate::compose`]). The gate's deadline holds both.
//!
//! The chain is keyed on the thread, never on its backend: the same
//! guard runs whatever backend or model the thread's route names.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use h7_backend_contract::{ToolKind, ToolView};
use h7_kernel::store::BoxFuture;
use h7_services_api::pb::thread as t;
use h7_services_api::registry;
use h7_services_api::rt::HookInfo;
use tokio::time::Instant;

use super::gate::{ApprovalHooks, GateRequest, Narrow, NoHooks, OfferChoice, RuleScope, Verdicts};
use super::narrow;
use crate::hooks::{self, HookChains, Hooked, NoChains};

/// The point the gate runs.
pub const TOOL_CHECK: &str = "tool.check";

/// The name the gate gives an answer when the plugin host itself did not
/// answer (a denial says it).
pub const HOST: &str = "plugins";

/// How much of the gate's deadline the chain leaves for the host's answer
/// to come back. Half of it is the most the gate waits past the chain's
/// own deadline, so a slow plugin counts as its `fail` choice before the
/// gate gives up on every hook.
pub const CHAIN_SLACK: Duration = Duration::from_millis(50);

/// The most the gate waits for the plugin host to start, as the server
/// starts, before it asks the person (plugin API v3 8.1: a guard is never
/// skipped because it has not loaded yet).
pub const HOST_WARMING: Duration = Duration::from_secs(10);

/// Plugins' `tool.check` as an approval hook.
pub struct PluginHooks {
    chains: Arc<dyn HookChains>,
}

impl PluginHooks {
    pub fn new(chains: Arc<dyn HookChains>) -> PluginHooks {
        PluginHooks { chains }
    }
}

impl ApprovalHooks for PluginHooks {
    /// While the host starts nobody knows who holds `tool.check`, so the
    /// gate asks the plugins anyway.
    fn active(&self, _cwd: &Path) -> bool {
        self.chains.starting() || self.chains.held(TOOL_CHECK) > 0
    }

    fn warming(&self) -> Duration {
        if self.chains.starting() {
            HOST_WARMING
        } else {
            Duration::ZERO
        }
    }

    fn guarded(&self) -> bool {
        self.chains.held(TOOL_CHECK) > 0
    }

    fn decide(&self, req: GateRequest, deadline: Duration) -> BoxFuture<'static, Verdicts> {
        let chains = Arc::clone(&self.chains);
        let begun = Instant::now();
        Box::pin(async move {
            let Some(point) = registry::hook_named(TOOL_CHECK) else {
                return Verdicts::default();
            };
            if chains.starting() {
                let wait = deadline.saturating_sub(CHAIN_SLACK);
                if tokio::time::timeout(wait, chains.started()).await.is_err() {
                    return not_started();
                }
            }
            let left = deadline.saturating_sub(begun.elapsed());
            let input = tool_check(&req);
            let chain = left.saturating_sub(CHAIN_SLACK);
            let wait = left.saturating_sub(CHAIN_SLACK / 2);
            let ran = hooks::run_within(chains.as_ref(), point, &input, chain, wait).await;
            verdicts(point, &ran)
        })
    }
}

/// The host did not start in time: the request asks, by [`HOST`].
fn not_started() -> Verdicts {
    Verdicts {
        answers: vec![(HOST.to_string(), Narrow::Ask, OfferChoice::default())],
        missing: vec![HOST.to_string()],
        ..Verdicts::default()
    }
}

/// The `tool.check` input for a request. `call` stays unset: the backend
/// asks before H7 logs the call.
pub fn tool_check(req: &GateRequest) -> t::ToolCheck {
    let view = ToolView::of(&req.tool, &req.input, &req.cwd);
    let kind = kind(view.kind);
    t::ToolCheck {
        thread: req.thread.to_string(),
        turn: req.turn,
        call: None,
        kind,
        view: Some(t::ToolView {
            kind,
            verb: view.verb,
            target: view.target,
            summary: view.summary,
            command: view.command,
            paths: view.paths,
        }),
        tool: req.tool.clone(),
        input_json: req.input.to_string(),
        backend: req.backend.clone(),
        mode: Some(req.mode.clone()),
    }
}

fn kind(k: ToolKind) -> i32 {
    let k = match k {
        ToolKind::Run => t::ToolKind::Run,
        ToolKind::Look => t::ToolKind::Look,
        ToolKind::Edit => t::ToolKind::Edit,
        ToolKind::Create => t::ToolKind::Create,
        ToolKind::Web => t::ToolKind::Web,
        ToolKind::Agent => t::ToolKind::Agent,
        ToolKind::Plan => t::ToolKind::Plan,
        ToolKind::Mcp => t::ToolKind::Mcp,
        ToolKind::Other => t::ToolKind::Other,
    };
    k as i32
}

/// What the chain gave, as the gate's answers. Each plugin's answer keeps
/// its offer choice; one that faulted is also missing, one that was lost
/// also lost. A chain the host did not answer counts as its holders'
/// strictest `fail`, by [`HOST`].
pub fn verdicts(point: &HookInfo, ran: &Hooked) -> Verdicts {
    match ran {
        Hooked::Skipped => Verdicts::default(),
        Hooked::Ran(reply) => {
            let mut v = Verdicts::default();
            for a in &reply.answers {
                let out = a.out.clone().unwrap_or_default();
                if a.lost {
                    v.lost.push(a.plugin.clone());
                }
                if a.code.is_some() {
                    v.missing.push(a.plugin.clone());
                }
                v.answers
                    .push((a.plugin.clone(), narrow(&out), offer(out.offer.as_ref())));
            }
            v.hooked = hooks::hooked(point, reply);
            v
        }
        Hooked::Failed(..) => Verdicts {
            answers: vec![(HOST.to_string(), narrow(&ran.out()), OfferChoice::default())],
            missing: vec![HOST.to_string()],
            ..Verdicts::default()
        },
    }
}

/// A plugin's verdict as the gate's answer. Anything but pass, ask or
/// deny asks: the host checks verdicts, so this is only a guard.
fn narrow(out: &t::HookVerdictOut) -> Narrow {
    match t::HookVerdict::try_from(out.verdict) {
        Ok(t::HookVerdict::Pass) => Narrow::Pass,
        Ok(t::HookVerdict::Deny) => Narrow::Deny {
            reason: out.reason.clone().unwrap_or_else(|| "denied".into()),
        },
        _ => Narrow::Ask,
    }
}

/// A plugin's offer choice as the gate's. No scopes keeps every scope; a
/// scope name the gate does not know keeps nothing for it.
fn offer(o: Option<&t::OfferChoice>) -> OfferChoice {
    let Some(o) = o else {
        return OfferChoice::default();
    };
    let scopes = (!o.scopes.is_empty()).then(|| {
        (o.scopes.iter())
            .filter_map(|s| RuleScope::parse(s))
            .collect()
    });
    OfferChoice {
        suppress: o.suppress,
        scopes,
    }
}

/// The approvals service's rules and plugins' `tool.check`, asked as one.
/// Each side has its own deadline, a little inside the gate's, so a slow
/// side never throws away what the other answered: a plugin's deny stands
/// while the rules are late.
pub struct GateHooks {
    rules: Arc<dyn ApprovalHooks>,
    plugins: Arc<dyn ApprovalHooks>,
}

impl GateHooks {
    pub fn new(rules: Arc<dyn ApprovalHooks>, plugins: Arc<dyn ApprovalHooks>) -> GateHooks {
        GateHooks { rules, plugins }
    }

    /// No rules and no plugin host: every request goes on as if no hook
    /// were there. The thread actor's default.
    pub fn none() -> GateHooks {
        GateHooks::new(
            Arc::new(NoHooks),
            Arc::new(PluginHooks::new(Arc::new(NoChains))),
        )
    }
}

impl ApprovalHooks for GateHooks {
    fn active(&self, cwd: &Path) -> bool {
        self.rules.active(cwd) || self.plugins.active(cwd)
    }

    fn warming(&self) -> Duration {
        self.rules.warming().max(self.plugins.warming())
    }

    fn guarded(&self) -> bool {
        self.plugins.guarded()
    }

    fn decide(&self, req: GateRequest, deadline: Duration) -> BoxFuture<'static, Verdicts> {
        let side = deadline.saturating_sub(CHAIN_SLACK / 2);
        let ask = move |hooks: &Arc<dyn ApprovalHooks>, req: GateRequest, by: &'static str| {
            let call = hooks.active(&req.cwd).then(|| hooks.decide(req, side));
            async move {
                let Some(call) = call else {
                    return Verdicts::default();
                };
                match tokio::time::timeout(side, call).await {
                    Ok(v) => v,
                    // Late: this side asks, the other's answers stand.
                    Err(_) => Verdicts {
                        answers: vec![(by.to_string(), Narrow::Ask, OfferChoice::default())],
                        missing: vec![by.to_string()],
                        ..Verdicts::default()
                    },
                }
            }
        };
        let rules = ask(&self.rules, req.clone(), narrow::BY);
        let plugins = ask(&self.plugins, req, HOST);
        Box::pin(async move {
            let (rules, plugins) = tokio::join!(rules, plugins);
            rules.join(plugins)
        })
    }
}
