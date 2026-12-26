//! The approvals service: approval rules as a log at the service's own
//! address, folded when read. The gate that applies them is Plan 9's.

use std::path::{Component, Path};
use std::sync::Arc;

use h7_kernel::MsgId;
use h7_services_api::approvals::{self, ApprovalsService};
use h7_services_api::errors::ApprovalsError;
use h7_services_api::pb::approvals as a;
use h7_services_api::rt;
use h7_services_host::own_log::{append_event, folded};
use h7_services_host::{CallCtx, Hosted};
use h7_store::Store;
use h7_store::frame::StoredEntry;
use prost::Message;

const ADDED: &str = "approvals.rule_added";
const REMOVED: &str = "approvals.rule_removed";
/// The redb key of the folded rules (with the position they were folded to).
const FOLDED: &str = "approvals/rules";

/// The approvals service. It keeps nothing in memory: the log at
/// `ctx.service()` is the state.
pub struct Approvals {
    store: Arc<Store>,
}

impl Approvals {
    pub fn new(store: Arc<Store>) -> Approvals {
        Approvals { store }
    }

    /// Folded onto the value kept in redb, so Plan 9's gate (which reads
    /// `rules_for` before every approval) costs only the new entries, however
    /// long the log has grown.
    async fn rules(&self, ctx: &CallCtx) -> Result<Vec<a::Rule>, ApprovalsError> {
        Ok(folded(&self.store, ctx.service(), FOLDED, apply).await.map_err(ApprovalsError::Other)?.rules)
    }
}

/// The rules a run of entries leaves, in order added.
pub fn fold(entries: &[StoredEntry]) -> Vec<a::Rule> {
    let mut state = a::ListRulesReply::default();
    for e in entries {
        apply(&mut state, e);
    }
    state.rules
}

/// Folds one entry into the rules (kept in order added). Other kinds and
/// payloads that do not decode are skipped.
pub fn apply(state: &mut a::ListRulesReply, e: &StoredEntry) {
    let rules = &mut state.rules;
    match e.entry.kind.as_str() {
        ADDED => {
            if let Some(rule) = a::RuleAddedEvent::decode(e.entry.payload.as_ref()).ok().and_then(|ev| ev.rule) {
                rules.push(rule);
            }
        }
        REMOVED => {
            if let Ok(ev) = a::RuleRemovedEvent::decode(e.entry.payload.as_ref()) {
                rules.retain(|r| r.id != ev.id);
            }
        }
        _ => {}
    }
}

/// True when the rule is global, or `folder` is the rule's folder or below
/// it (whole path parts are compared, so `/a/proj` does not cover `/a/project`).
pub fn applies(rule: &a::Rule, folder: &Path) -> bool {
    rule.folder.as_deref().is_none_or(|f| folder.starts_with(f))
}

/// How specific a rule is: 0 for a global rule, else one more than the
/// number of parts in its folder.
fn depth(rule: &a::Rule) -> usize {
    rule.folder.as_deref().map_or(0, |f| Path::new(f).components().count() + 1)
}

fn bad(why: &str) -> ApprovalsError {
    ApprovalsError::ApprovalsBadRule { why: why.to_owned() }
}

fn check(req: &a::AddRuleRequest) -> Result<(), ApprovalsError> {
    if !matches!(req.decision.as_str(), "allow" | "deny" | "ask") {
        return Err(bad("decision is allow, deny or ask"));
    }
    if req.tool.trim().is_empty() || req.pattern.is_empty() {
        return Err(bad("tool and pattern are not empty"));
    }
    if let Some(folder) = req.folder.as_deref() {
        let folder = Path::new(folder);
        if !folder.is_absolute() {
            return Err(bad("folder is an absolute path"));
        }
        if folder.components().any(|c| c == Component::ParentDir) {
            return Err(bad("folder has no .. parts"));
        }
    }
    Ok(())
}

impl ApprovalsService<CallCtx> for Approvals {
    fn list_rules<'a>(&'a self, ctx: &'a CallCtx, req: a::ListRulesRequest) -> rt::BoxFuture<'a, Result<a::ListRulesReply, ApprovalsError>> {
        Box::pin(async move {
            let mut rules = self.rules(ctx).await?;
            if let Some(folder) = req.folder.as_deref() {
                rules.retain(|r| applies(r, Path::new(folder)));
            }
            Ok(a::ListRulesReply { rules })
        })
    }

    fn rules_for<'a>(&'a self, ctx: &'a CallCtx, req: a::RulesForRequest) -> rt::BoxFuture<'a, Result<a::RulesForReply, ApprovalsError>> {
        Box::pin(async move {
            let folder = Path::new(&req.folder);
            let mut rules: Vec<a::Rule> = self.rules(ctx).await?.into_iter().filter(|r| applies(r, folder)).collect();
            // Newest first among rules of one depth, then most specific folder
            // first and global rules last (the sort is stable).
            rules.reverse();
            rules.sort_by_key(|r| std::cmp::Reverse(depth(r)));
            Ok(a::RulesForReply { rules })
        })
    }

    fn add_rule<'a>(&'a self, ctx: &'a CallCtx, req: a::AddRuleRequest) -> rt::BoxFuture<'a, Result<a::AddRuleReply, ApprovalsError>> {
        Box::pin(async move {
            check(&req)?;
            // A repeat ("don't ask again" twice) returns the rule already kept
            // and does not grow the log.
            let kept = self.rules(ctx).await?;
            if let Some(rule) = kept.into_iter().find(|r| r.tool == req.tool && r.pattern == req.pattern && r.decision == req.decision && r.folder == req.folder) {
                return Ok(a::AddRuleReply { rule: Some(rule) });
            }
            let rule = a::Rule { id: MsgId::generate().to_string(), tool: req.tool, pattern: req.pattern, decision: req.decision, folder: req.folder, created_ms: ctx.now_ms(), by: ctx.caller().to_string() };
            append_event(&self.store, ctx.service(), ctx.caller(), ADDED, &a::RuleAddedEvent { rule: Some(rule.clone()) }, Some(ctx.msg_id()), ctx.taint().bits()).await.map_err(ApprovalsError::Other)?;
            Ok(a::AddRuleReply { rule: Some(rule) })
        })
    }

    fn remove_rule<'a>(&'a self, ctx: &'a CallCtx, req: a::RemoveRuleRequest) -> rt::BoxFuture<'a, Result<a::RemoveRuleReply, ApprovalsError>> {
        Box::pin(async move {
            if !self.rules(ctx).await?.iter().any(|r| r.id == req.id) {
                return Ok(a::RemoveRuleReply { removed: false });
            }
            append_event(&self.store, ctx.service(), ctx.caller(), REMOVED, &a::RuleRemovedEvent { id: req.id }, Some(ctx.msg_id()), ctx.taint().bits()).await.map_err(ApprovalsError::Other)?;
            Ok(a::RemoveRuleReply { removed: true })
        })
    }
}

impl Hosted for Approvals {
    fn key(&self) -> &'static str {
        "approvals"
    }

    fn dispatch<'a>(&'a self, ctx: &'a CallCtx, method: &str, args: &[u8]) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        approvals::dispatch(self, ctx, method, args)
    }
}
