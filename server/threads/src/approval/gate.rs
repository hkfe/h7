//! The approval gate: how core's typed rule match and plugin hooks combine.
//!
//! Core finds the rules the user made that cover a request
//! ([`Rule::allows`]); those are the upper bound. Plugin hooks may only
//! narrow: each answers pass, ask or deny, and may remove or limit the
//! "don't ask again" offer. There is deliberately no way for a hook to
//! answer allow. [`compose`] is the whole decision, pure and tested here.
//!
//! A request is auto-allowed only if a user-made rule covers it, every hook
//! that ran passed, every hook answered in time, and no hook was lost to
//! faults.
//!
//! The gate keeps one decision per tool call ([`Decided`], plugin API v3
//! 8.6): a second request for the same call reuses the hooks' answers and
//! never asks them again, and gets the person's answer once the call's
//! card is answered.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use h7_backend_contract::{Approval, Reach};
use h7_kernel::Address;
use h7_kernel::store::BoxFuture;
use h7_services_api::pb::thread::HookedEvent;

use super::rules::Rule;

/// How long the gate waits for plugin hooks before it asks the user.
pub const GATE_DEADLINE: Duration = Duration::from_millis(250);

/// Why the gate denies every tool call of a summary turn (routes spec
/// 8.2): the agent writes a summary and runs nothing.
pub const SUMMARY_TURN: &str = "summary turn: no tools";

/// Where a rule lives. Session: the thread's log (`thread.rule_added`).
/// Folder and Global: `<H7_HOME>/threads/rules.json`. Config: the home
/// `config.toml` `[approvals] allow`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleScope {
    Session,
    Folder,
    Global,
    Config,
}

impl RuleScope {
    /// The scopes a "don't ask again" offer may name. Config rules are
    /// written by the user in `config.toml`, never by a click.
    pub const OFFERABLE: [RuleScope; 3] =
        [RuleScope::Session, RuleScope::Folder, RuleScope::Global];

    /// Its name on the wire and in Luau: `session`, `folder`, `global`,
    /// `config`.
    pub fn name(self) -> &'static str {
        match self {
            RuleScope::Session => "session",
            RuleScope::Folder => "folder",
            RuleScope::Global => "global",
            RuleScope::Config => "config",
        }
    }

    /// The scope named `name`, if any.
    pub fn parse(name: &str) -> Option<RuleScope> {
        [
            RuleScope::Session,
            RuleScope::Folder,
            RuleScope::Global,
            RuleScope::Config,
        ]
        .into_iter()
        .find(|s| s.name() == name)
    }

    /// Which eligible rule wins when several cover a request: the
    /// narrowest scope first.
    fn rank(self) -> u8 {
        match self {
            RuleScope::Session => 0,
            RuleScope::Folder => 1,
            RuleScope::Global => 2,
            RuleScope::Config => 3,
        }
    }
}

/// A user-made rule that core's typed match says covers a request.
#[derive(Debug, Clone, PartialEq)]
pub struct Eligible {
    pub rule: Rule,
    pub scope: RuleScope,
    pub label: String,
}

/// Core's "don't ask again" candidate for a request
/// ([`Rule::for_request`]), and the scopes it may be kept in.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub rule: Rule,
    pub label: String,
    /// A subset of [`RuleScope::OFFERABLE`].
    pub scopes: Vec<RuleScope>,
}

/// What a plugin hook is given. Owned, so it can cross threads.
#[derive(Debug, Clone)]
pub struct GateRequest {
    /// The thread (or subagent thread) that asked.
    pub thread: Address,
    pub request_id: String,
    pub tool: String,
    /// The full input, never the copy cut for the wire.
    pub input: Value,
    pub cwd: PathBuf,
    pub agent_id: Option<String>,
    /// The tool call it is about (the backend's tool use id), when known:
    /// a plugin marks that call's transcript row by it.
    pub tool_use_id: Option<String>,
    pub mode: String,
    /// The seq of the running turn's `turn_started`.
    pub turn: u64,
    /// The backend the thread runs on. Display only.
    pub backend: String,
    /// Empty: the user is asked anyway, though hooks may still deny.
    pub eligible: Vec<Eligible>,
    pub offer: Option<Offer>,
}

/// One hook's answer. There is deliberately no Allow.
#[derive(Debug, Clone, PartialEq)]
pub enum Narrow {
    Pass,
    Ask,
    Deny { reason: String },
}

/// How a hook shapes the offer: it can only remove it, or remove scopes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OfferChoice {
    pub suppress: bool,
    /// The scopes this hook lets the offer keep; `None` keeps them all.
    pub scopes: Option<Vec<RuleScope>>,
}

/// Every hook's answer to one request.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Verdicts {
    /// `(plugin, answer, offer choice)`, in plugin load order.
    pub answers: Vec<(String, Narrow, OfferChoice)>,
    /// Hooks that errored or ran out of time: each counts as Ask.
    pub missing: Vec<String>,
    /// Hooks whose plugin was turned off by faults: Ask until the user
    /// fixes, disables or removes it.
    pub lost: Vec<String>,
    /// The `thread.hooked` entries the hooks' chain gave, for the thread
    /// to log once.
    pub hooked: Vec<HookedEvent>,
    /// Deny and ask rules that name a tool only one backend has, each
    /// reported once (`h7/thread_rule_backend_bound`), as `Tool(pattern)`.
    pub backend_bound: Vec<String>,
}

impl Verdicts {
    /// Both hooks' answers as one: `self`'s first.
    pub fn join(mut self, other: Verdicts) -> Verdicts {
        self.answers.extend(other.answers);
        self.missing.extend(other.missing);
        self.lost.extend(other.lost);
        self.hooked.extend(other.hooked);
        self.backend_bound.extend(other.backend_bound);
        self
    }
}

/// The bridge to approval hooks: the approvals service's rules
/// ([`super::narrow::ApprovalRules`]) and plugins' `tool.check`
/// ([`super::plugins::PluginHooks`]). Hooks may only narrow (no Allow).
pub trait ApprovalHooks: Send + Sync + 'static {
    /// False only if no approvals hook can apply to a thread in `cwd`;
    /// then requests skip the hooks. Must be quick.
    fn active(&self, cwd: &Path) -> bool;
    /// Extra time the hooks need before they can answer at all (plugins
    /// still loading as the server starts). Zero once loaded.
    fn warming(&self) -> Duration {
        Duration::ZERO
    }
    /// Asks every hook about `req`. The gate stops waiting after
    /// `deadline`, so a future that never ends makes the request ask.
    fn decide(&self, req: GateRequest, deadline: Duration) -> BoxFuture<'static, Verdicts>;
    /// Whether a plugin holds `tool.check`, lost ones included. Such a
    /// guard sees only the tool calls that reach the gate, so a backend
    /// that asks about some of them leaves it blind to the rest (plugin
    /// API v3 8.6). Must be quick.
    fn guarded(&self) -> bool {
        false
    }
}

/// Whether a thread owes the person the `h7/thread_hook_coverage` notice:
/// a plugin holds `tool.check`, the thread's backend lets H7 see only the
/// tool calls it asks about, and the thread has not said so yet. It is
/// said once per thread, whatever backends it moves between.
pub fn coverage_gap(guarded: bool, tool_check: Reach, told: bool) -> bool {
    guarded && tool_check != Reach::All && !told
}

/// No plugin hooks (tests, and servers without the plugin host).
pub struct NoHooks;

impl ApprovalHooks for NoHooks {
    fn active(&self, _cwd: &Path) -> bool {
        false
    }

    fn decide(&self, _req: GateRequest, _deadline: Duration) -> BoxFuture<'static, Verdicts> {
        Box::pin(async { Verdicts::default() })
    }
}

/// The hooks' answers, or `None` when the deadline passed first. No active
/// hook means every hook passed (`Some` of no answers).
pub async fn ask_hooks(hooks: &dyn ApprovalHooks, req: GateRequest) -> Option<Verdicts> {
    if !hooks.active(&req.cwd) {
        return Some(Verdicts::default());
    }
    let deadline = GATE_DEADLINE + hooks.warming();
    tokio::time::timeout(deadline, hooks.decide(req, deadline))
        .await
        .ok()
}

/// How many calls' decisions the gate keeps. A call's entry ends when its
/// result comes; this bounds the calls that never get one.
pub const DECIDED_MAX: usize = 256;

/// The gate's one decision per tool call of a thread (plugin API v3 8.6),
/// keyed by the backend's tool use id: the hooks' answers, or `None` when
/// they missed the deadline, and the person's answer once the call's card
/// is answered. A tool call can reach the gate more than once (Claude's
/// `PreToolUse`, then its `can_use_tool`); the second request reuses the
/// answers, so `tool.check` runs once per call, and an answered card is
/// not shown again.
#[derive(Debug, Default)]
pub struct Decided {
    calls: VecDeque<Call>,
}

#[derive(Debug)]
struct Call {
    id: String,
    verdicts: Option<Verdicts>,
    answer: Option<Approval>,
}

impl Decided {
    fn find(&mut self, call: &str) -> Option<&mut Call> {
        self.calls.iter_mut().find(|c| c.id == call)
    }

    fn push(&mut self, call: Call) {
        self.end(&call.id);
        self.calls.push_back(call);
        while self.calls.len() > DECIDED_MAX {
            self.calls.pop_front();
        }
    }

    /// The answers kept for `call`, if any.
    pub fn get(&self, call: &str) -> Option<&Option<Verdicts>> {
        (self.calls.iter())
            .find(|c| c.id == call)
            .map(|c| &c.verdicts)
    }

    /// Keeps `verdicts` for `call`, without its `thread.hooked` entries
    /// (they are logged once). The oldest goes past [`DECIDED_MAX`].
    pub fn keep(&mut self, call: String, verdicts: Option<Verdicts>) {
        let verdicts = verdicts.map(|v| Verdicts {
            hooked: Vec::new(),
            ..v
        });
        self.push(Call {
            id: call,
            verdicts,
            answer: None,
        });
    }

    /// The person's answer to `call`'s card.
    pub fn answer(&self, call: &str) -> Option<&Approval> {
        (self.calls.iter())
            .find(|c| c.id == call)
            .and_then(|c| c.answer.as_ref())
    }

    /// Keeps the person's answer to `call`'s card: a second request for
    /// the call gets it without a second card.
    pub fn answered(&mut self, call: String, answer: Approval) {
        match self.find(&call) {
            Some(c) => c.answer = Some(answer),
            None => self.push(Call {
                id: call,
                verdicts: None,
                answer: Some(answer),
            }),
        }
    }

    /// `call`'s result came: its decision ends.
    pub fn end(&mut self, call: &str) {
        self.calls.retain(|c| c.id != call);
    }

    /// The session ended: every call's decision ends.
    pub fn clear(&mut self) {
        self.calls.clear();
    }

    pub fn len(&self) -> usize {
        self.calls.len()
    }

    pub fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }
}

/// What the gate does with a request.
#[derive(Debug, Clone, PartialEq)]
pub enum Final {
    /// Answer yes without asking, by this user-made rule.
    Allow { label: String, scope: RuleScope },
    /// Show the request to the user, with this "don't ask again" offer.
    Ask { offer: Option<Offer> },
    /// Answer no, naming the plugin that refused and why.
    Deny { by: String, reason: String },
}

/// Combines core's eligible rules and offer with the hooks' answers.
/// `verdicts` is `None` when the deadline passed first.
///
/// 1. Any Deny denies; the first in load order names it.
/// 2. No answers in time, a missing or lost hook, or any Ask: ask.
/// 3. Otherwise a covering user rule allows, the narrowest scope first.
/// 4. Otherwise ask.
///
/// An Ask's offer is dropped if any hook suppressed it, and its scopes are
/// what every hook allowed of core's; none left drops it.
pub fn compose(eligible: &[Eligible], offer: Option<Offer>, verdicts: Option<&Verdicts>) -> Final {
    let ask = |verdicts: Option<&Verdicts>| Final::Ask {
        offer: shape(offer.clone(), verdicts),
    };
    let Some(v) = verdicts else {
        return ask(None);
    };
    let denied = v.answers.iter().find_map(|(by, narrow, _)| match narrow {
        Narrow::Deny { reason } => Some((by, reason)),
        _ => None,
    });
    if let Some((by, reason)) = denied {
        return Final::Deny {
            by: by.clone(),
            reason: reason.clone(),
        };
    }
    let unsure = !v.missing.is_empty()
        || !v.lost.is_empty()
        || v.answers.iter().any(|(_, n, _)| *n != Narrow::Pass);
    if unsure {
        return ask(Some(v));
    }
    match eligible.iter().min_by_key(|e| e.scope.rank()) {
        Some(e) => Final::Allow {
            label: e.label.clone(),
            scope: e.scope,
        },
        None => ask(Some(v)),
    }
}

/// What the gate answers a backend that asks before it decides itself
/// (Claude's `PreToolUse`, plugin API v3 8.6): the hooks' answers alone,
/// with no rule, since the backend asks for approval after an ask.
#[derive(Debug, Clone, PartialEq)]
pub enum Before {
    /// No change: the backend decides as it would have.
    Pass,
    /// The backend asks for approval, which comes back to the gate.
    Ask,
    /// Answer no, naming the plugin that refused and why.
    Deny { by: String, reason: String },
}

/// The hooks' answers before the backend decides. Any Deny denies (the
/// first in load order names it); no answers in time, a missing or lost
/// hook, or any Ask asks; every hook passing passes.
pub fn before(verdicts: Option<&Verdicts>) -> Before {
    match compose(&[], None, verdicts) {
        Final::Deny { by, reason } => Before::Deny { by, reason },
        _ if verdicts.is_some_and(|v| {
            v.missing.is_empty()
                && v.lost.is_empty()
                && v.answers.iter().all(|(_, n, _)| *n == Narrow::Pass)
        }) =>
        {
            Before::Pass
        }
        _ => Before::Ask,
    }
}

/// Core's offer as the hooks left it: only offerable scopes core named,
/// minus any a hook removed; `None` if suppressed or nothing is left.
fn shape(offer: Option<Offer>, verdicts: Option<&Verdicts>) -> Option<Offer> {
    let mut offer = offer?;
    let mut scopes: Vec<RuleScope> = RuleScope::OFFERABLE
        .into_iter()
        .filter(|s| offer.scopes.contains(s))
        .collect();
    for (_, _, choice) in verdicts.map(|v| v.answers.as_slice()).unwrap_or_default() {
        if choice.suppress {
            return None;
        }
        if let Some(kept) = &choice.scopes {
            scopes.retain(|s| kept.contains(s));
        }
    }
    if scopes.is_empty() {
        return None;
    }
    offer.scopes = scopes;
    Some(offer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(word: &str) -> Rule {
        Rule::Command {
            tool: "Bash".into(),
            words: vec![word.into()],
        }
    }

    fn eligible(scope: RuleScope) -> Eligible {
        Eligible {
            rule: rule("cargo"),
            scope,
            label: format!("cargo ({})", scope.name()),
        }
    }

    fn offer() -> Offer {
        Offer {
            rule: rule("cargo"),
            label: "cargo".into(),
            scopes: RuleScope::OFFERABLE.to_vec(),
        }
    }

    fn answers(list: &[(&str, Narrow)]) -> Verdicts {
        Verdicts {
            answers: (list.iter())
                .map(|(p, n)| (p.to_string(), n.clone(), OfferChoice::default()))
                .collect(),
            ..Verdicts::default()
        }
    }

    fn deny(reason: &str) -> Narrow {
        Narrow::Deny {
            reason: reason.into(),
        }
    }

    #[test]
    fn before_the_backend_decides_a_deny_denies_and_all_passing_passes() {
        let v = answers(&[("a", Narrow::Pass), ("b", deny("no .env"))]);
        assert_eq!(
            before(Some(&v)),
            Before::Deny {
                by: "b".into(),
                reason: "no .env".into()
            }
        );
        let v = answers(&[("a", Narrow::Pass), ("b", Narrow::Pass)]);
        assert_eq!(before(Some(&v)), Before::Pass);
        assert_eq!(before(Some(&Verdicts::default())), Before::Pass, "no hook");
    }

    #[test]
    fn before_the_backend_decides_anything_unsure_asks() {
        let v = answers(&[("a", Narrow::Pass), ("b", Narrow::Ask)]);
        assert_eq!(before(Some(&v)), Before::Ask);
        assert_eq!(before(None), Before::Ask, "the deadline passed");
        let missing = Verdicts {
            missing: vec!["slow".into()],
            ..Verdicts::default()
        };
        assert_eq!(before(Some(&missing)), Before::Ask);
        let lost = Verdicts {
            lost: vec!["gone".into()],
            ..Verdicts::default()
        };
        assert_eq!(before(Some(&lost)), Before::Ask);
    }

    #[test]
    fn the_first_deny_in_load_order_wins() {
        let v = answers(&[
            ("a", Narrow::Pass),
            ("b", deny("no .env")),
            ("c", deny("later")),
        ]);
        let got = compose(&[eligible(RuleScope::Session)], Some(offer()), Some(&v));
        assert_eq!(
            got,
            Final::Deny {
                by: "b".into(),
                reason: "no .env".into()
            }
        );
    }

    #[test]
    fn a_deny_wins_over_a_missing_or_lost_hook() {
        let mut v = answers(&[("a", deny("x"))]);
        v.missing.push("m".into());
        v.lost.push("l".into());
        assert!(matches!(compose(&[], None, Some(&v)), Final::Deny { .. }));
    }

    #[test]
    fn a_deadline_with_no_answers_asks_even_when_a_rule_covers_it() {
        let got = compose(&[eligible(RuleScope::Session)], Some(offer()), None);
        assert_eq!(
            got,
            Final::Ask {
                offer: Some(offer())
            }
        );
    }

    #[test]
    fn a_missing_lost_or_asking_hook_asks() {
        let e = [eligible(RuleScope::Session)];
        let mut missing = answers(&[("a", Narrow::Pass)]);
        missing.missing.push("b".into());
        let mut lost = answers(&[("a", Narrow::Pass)]);
        lost.lost.push("b".into());
        let asking = answers(&[("a", Narrow::Pass), ("b", Narrow::Ask)]);
        for v in [missing, lost, asking] {
            assert!(
                matches!(compose(&e, None, Some(&v)), Final::Ask { .. }),
                "{v:?}"
            );
        }
    }

    #[test]
    fn all_pass_allows_by_the_narrowest_covering_rule() {
        let v = answers(&[("a", Narrow::Pass)]);
        let e = [
            eligible(RuleScope::Config),
            eligible(RuleScope::Global),
            eligible(RuleScope::Folder),
        ];
        let got = compose(&e, None, Some(&v));
        assert_eq!(
            got,
            Final::Allow {
                label: "cargo (folder)".into(),
                scope: RuleScope::Folder
            }
        );
        // No hooks at all, in time: the same.
        let none = Verdicts::default();
        assert!(matches!(
            compose(&e, None, Some(&none)),
            Final::Allow { .. }
        ));
    }

    #[test]
    fn nothing_eligible_asks_even_when_all_pass() {
        let v = answers(&[("a", Narrow::Pass)]);
        assert!(matches!(
            compose(&[], Some(offer()), Some(&v)),
            Final::Ask { offer: Some(_) }
        ));
    }

    #[test]
    fn one_suppress_drops_the_offer() {
        let mut v = answers(&[("a", Narrow::Ask), ("b", Narrow::Pass)]);
        v.answers[1].2.suppress = true;
        assert_eq!(
            compose(&[], Some(offer()), Some(&v)),
            Final::Ask { offer: None }
        );
    }

    #[test]
    fn offer_scopes_are_what_every_hook_kept() {
        let mut v = answers(&[("a", Narrow::Pass), ("b", Narrow::Pass)]);
        v.answers[0].2.scopes = Some(vec![RuleScope::Session, RuleScope::Folder]);
        v.answers[1].2.scopes = Some(vec![RuleScope::Folder, RuleScope::Global]);
        let Final::Ask { offer: Some(o) } = compose(&[], Some(offer()), Some(&v)) else {
            panic!("expected an offer");
        };
        assert_eq!(o.scopes, vec![RuleScope::Folder]);
        // Nothing in common: no offer.
        v.answers[1].2.scopes = Some(vec![RuleScope::Global]);
        assert_eq!(
            compose(&[], Some(offer()), Some(&v)),
            Final::Ask { offer: None }
        );
    }

    #[test]
    fn a_hook_cannot_add_a_scope_core_did_not_offer() {
        let mut v = answers(&[("a", Narrow::Pass)]);
        v.answers[0].2.scopes = Some(vec![RuleScope::Global, RuleScope::Config]);
        let only_session = Offer {
            scopes: vec![RuleScope::Session],
            ..offer()
        };
        assert_eq!(
            compose(&[], Some(only_session), Some(&v)),
            Final::Ask { offer: None }
        );
    }

    #[test]
    fn config_is_never_offered() {
        let with_config = Offer {
            scopes: vec![RuleScope::Config, RuleScope::Session],
            ..offer()
        };
        let Final::Ask { offer: Some(o) } = compose(&[], Some(with_config), None) else {
            panic!("expected an offer");
        };
        assert_eq!(o.scopes, vec![RuleScope::Session]);
    }

    /// The gate for one of H7's tools: the user's rules that cover it, as
    /// the session finds them, then [`compose`].
    fn h7_tool(rules: &[(Rule, RuleScope)], tool: &str, v: Option<&Verdicts>) -> Final {
        let input = serde_json::json!({"path": "."});
        let eligible: Vec<Eligible> = (rules.iter())
            .filter(|(rule, _)| rule.allows(tool, &input))
            .map(|(rule, scope)| Eligible {
                rule: rule.clone(),
                scope: *scope,
                label: rule.label(),
            })
            .collect();
        let offer = Rule::for_request(tool, &input).map(|rule| Offer {
            label: rule.label(),
            rule,
            scopes: RuleScope::OFFERABLE.to_vec(),
        });
        compose(&eligible, offer, v)
    }

    fn install_rule() -> (Rule, RuleScope) {
        (
            Rule::parse_spec("mcp__h7__git_status").unwrap(),
            RuleScope::Config,
        )
    }

    #[test]
    fn an_h7_tool_is_never_allowed_without_a_user_rule() {
        let pass = answers(&[("approvals", Narrow::Pass)]);
        for v in [None, Some(&pass), Some(&Verdicts::default())] {
            assert!(
                matches!(
                    h7_tool(&[], "mcp__h7__git_status", v),
                    Final::Ask { offer: Some(_) }
                ),
                "{v:?}"
            );
        }
        // A rule for another of the plugin's tools, or another plugin's,
        // does not cover it.
        let others = [
            (Rule::Tool("mcp__h7__git_diff".into()), RuleScope::Config),
            (Rule::Tool("mcp__h7__gitx_status".into()), RuleScope::Global),
        ];
        assert!(matches!(
            h7_tool(&others, "mcp__h7__git_status", Some(&pass)),
            Final::Ask { .. }
        ));
        // Another MCP server's tool: no rule could cover it, none is offered.
        let kept = [(Rule::Tool("mcp__github__x".into()), RuleScope::Session)];
        assert_eq!(
            h7_tool(&kept, "mcp__github__x", Some(&pass)),
            Final::Ask { offer: None }
        );
    }

    #[test]
    fn a_read_only_install_rule_allows_when_every_narrower_passes() {
        let pass = answers(&[("approvals", Narrow::Pass)]);
        assert_eq!(
            h7_tool(&[install_rule()], "mcp__h7__git_status", Some(&pass)),
            Final::Allow {
                label: "mcp__h7__git_status".into(),
                scope: RuleScope::Config
            }
        );
    }

    #[test]
    fn narrowers_still_apply_to_install_rules() {
        let rules = [install_rule()];
        let tool = "mcp__h7__git_status";
        let asking = answers(&[("approvals", Narrow::Ask)]);
        assert!(matches!(
            h7_tool(&rules, tool, Some(&asking)),
            Final::Ask { .. }
        ));
        let denying = answers(&[("approvals", deny("not on main"))]);
        assert_eq!(
            h7_tool(&rules, tool, Some(&denying)),
            Final::Deny {
                by: "approvals".into(),
                reason: "not on main".into()
            }
        );
        let mut lost = answers(&[]);
        lost.lost.push("approvals".into());
        assert!(matches!(
            h7_tool(&rules, tool, Some(&lost)),
            Final::Ask { .. }
        ));
        let mut late = answers(&[]);
        late.missing.push("approvals".into());
        assert!(matches!(
            h7_tool(&rules, tool, Some(&late)),
            Final::Ask { .. }
        ));
        assert!(matches!(h7_tool(&rules, tool, None), Final::Ask { .. }));
    }

    #[test]
    fn scope_names_round_trip() {
        for s in [
            RuleScope::Session,
            RuleScope::Folder,
            RuleScope::Global,
            RuleScope::Config,
        ] {
            assert_eq!(RuleScope::parse(s.name()), Some(s));
            assert_eq!(serde_json::to_value(s).unwrap(), Value::from(s.name()));
        }
        assert_eq!(RuleScope::parse("everywhere"), None);
    }
}
