//! The approvals service: approval rules as a log at the service's own
//! address, folded when read. The thread gate applies the deny and ask
//! rules ([`rules_in`], G8); kept rules allow.
//!
//! The person (I0 clients) adds and removes any rule. A plugin (I1) adds
//! only deny and ask rules, which can only narrow what the gate allows,
//! and removes only the rules it added.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use h7_identity::Level;
use h7_kernel::{Address, MsgId};
use h7_services_api::approvals::{self, ApprovalsService};
use h7_services_api::errors::ApprovalsError;
use h7_services_api::pb::approvals as a;
use h7_services_api::rt;
use h7_services_host::own_log::{append_event, folded};
use h7_services_host::{CallCtx, Hosted, denied};
use h7_store::frame::StoredEntry;
use h7_store::store::Store;
use prost::Message;
use tokio::sync::Mutex;

/// The longest tool and pattern a rule may have: the gate weighs every
/// pattern against every request.
const MAX_TOOL: usize = 256;
const MAX_PATTERN: usize = 1024;
const ADDED: &str = "approvals.rule_added";
const REMOVED: &str = "approvals.rule_removed";
/// The redb key of the folded rules (with the position they were folded to).
const FOLDED: &str = "approvals/rules";

/// The approvals service. It keeps nothing in memory: the log at
/// `ctx.service()` is the state.
pub struct Approvals {
    store: Arc<Store>,
    /// Held across the read and the append of `add_rule` and `remove_rule`,
    /// so two calls at once cannot both miss the dedupe (two equal rules) or
    /// both see a rule present (two `removed: true` for one rule).
    writes: Mutex<()>,
}

impl Approvals {
    pub fn new(store: Arc<Store>) -> Approvals {
        Approvals {
            store,
            writes: Mutex::new(()),
        }
    }

    /// Folded onto the value kept in redb, so Plan 9's gate (which reads
    /// `rules_for` before every approval) costs only the new entries, however
    /// long the log has grown.
    async fn rules(&self, ctx: &CallCtx) -> Result<Vec<a::Rule>, ApprovalsError> {
        Ok(folded(&self.store, ctx.service(), FOLDED, apply)
            .await
            .map_err(ApprovalsError::Other)?
            .rules)
    }
}

/// The rules in the log at `log` that apply in `folder`: most specific
/// folder first and global rules last, newest first among rules of one
/// depth. `rules_for` answers with it, and the thread gate reads it.
pub async fn rules_in(
    store: &Store,
    log: &Address,
    folder: &Path,
) -> Result<Vec<a::Rule>, rt::ServiceError> {
    let mut rules: Vec<a::Rule> = folded(store, log, FOLDED, apply)
        .await?
        .rules
        .into_iter()
        .filter(|r| applies(r, folder))
        .collect();
    rules.reverse();
    rules.sort_by_key(|r| std::cmp::Reverse(depth(r)));
    Ok(rules)
}

/// A caller below I0 (a plugin) may only narrow: no allow rules.
fn narrows_only(ctx: &CallCtx, decision: &str) -> Result<(), ApprovalsError> {
    if ctx.runs_as() > Level::I0 && decision == "allow" {
        return Err(ApprovalsError::Other(denied(
            "a plugin adds only deny and ask rules; allow rules are the person's",
        )));
    }
    Ok(())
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
            if let Some(rule) = a::RuleAddedEvent::decode(e.entry.payload.as_ref())
                .ok()
                .and_then(|ev| ev.rule)
            {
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
///
/// Both sides are compared tidied (see [`tidy`]) and, on Windows, where
/// paths ignore case, lowercased: a rule for `C:\Proj` covers `c:\proj\src`.
pub fn applies(rule: &a::Rule, folder: &Path) -> bool {
    rule.folder
        .as_deref()
        .is_none_or(|f| compared(folder).starts_with(compared(Path::new(f))))
}

/// A folder in the form rules keep it: its parts joined again, so a trailing
/// separator or a `.` part does not make it a different folder.
pub fn tidy(folder: &Path) -> PathBuf {
    folder.components().collect()
}

/// The form folders are compared in: tidied, and lowercased on Windows.
fn compared(folder: &Path) -> PathBuf {
    let t = tidy(folder);
    if cfg!(windows) {
        PathBuf::from(t.to_string_lossy().to_lowercase())
    } else {
        t
    }
}

/// True when two rule folders name the same folder (both global, or equal
/// once compared as [`applies`] does).
fn same_folder(x: Option<&str>, y: Option<&str>) -> bool {
    match (x, y) {
        (None, None) => true,
        (Some(x), Some(y)) => compared(Path::new(x)) == compared(Path::new(y)),
        _ => false,
    }
}

/// How specific a rule is: 0 for a global rule, else one more than the
/// number of parts in its folder.
fn depth(rule: &a::Rule) -> usize {
    rule.folder
        .as_deref()
        .map_or(0, |f| Path::new(f).components().count() + 1)
}

fn bad(why: &str) -> ApprovalsError {
    ApprovalsError::ApprovalsBadRule {
        why: why.to_owned(),
    }
}

fn check(req: &a::AddRuleRequest) -> Result<(), ApprovalsError> {
    if !matches!(req.decision.as_str(), "allow" | "deny" | "ask") {
        return Err(bad("decision is allow, deny or ask"));
    }
    if req.tool.trim().is_empty() || req.pattern.is_empty() {
        return Err(bad("tool and pattern are not empty"));
    }
    if req.tool.chars().count() > MAX_TOOL || req.pattern.chars().count() > MAX_PATTERN {
        return Err(bad(
            "tool is at most 256 characters and pattern at most 1024",
        ));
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
    fn list_rules<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: a::ListRulesRequest,
    ) -> rt::BoxFuture<'a, Result<a::ListRulesReply, ApprovalsError>> {
        Box::pin(async move {
            let mut rules = self.rules(ctx).await?;
            if let Some(folder) = req.folder.as_deref() {
                rules.retain(|r| applies(r, Path::new(folder)));
            }
            Ok(a::ListRulesReply { rules })
        })
    }

    fn rules_for<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: a::RulesForRequest,
    ) -> rt::BoxFuture<'a, Result<a::RulesForReply, ApprovalsError>> {
        Box::pin(async move {
            let rules = rules_in(&self.store, ctx.service(), Path::new(&req.folder))
                .await
                .map_err(ApprovalsError::Other)?;
            Ok(a::RulesForReply { rules })
        })
    }

    fn add_rule<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: a::AddRuleRequest,
    ) -> rt::BoxFuture<'a, Result<a::AddRuleReply, ApprovalsError>> {
        Box::pin(async move {
            check(&req)?;
            narrows_only(ctx, &req.decision)?;
            let folder = req
                .folder
                .as_deref()
                .map(|f| tidy(Path::new(f)).to_string_lossy().into_owned());
            let _write = self.writes.lock().await;
            // A repeat ("don't ask again" twice) returns the rule already kept
            // and does not grow the log.
            let kept = self.rules(ctx).await?;
            if let Some(rule) = kept.into_iter().find(|r| {
                r.tool == req.tool
                    && r.pattern == req.pattern
                    && r.decision == req.decision
                    && same_folder(r.folder.as_deref(), folder.as_deref())
            }) {
                return Ok(a::AddRuleReply { rule: Some(rule) });
            }
            let rule = a::Rule {
                id: MsgId::generate().to_string(),
                tool: req.tool,
                pattern: req.pattern,
                decision: req.decision,
                folder,
                created_ms: ctx.now_ms(),
                by: ctx.caller().to_string(),
            };
            append_event(
                &self.store,
                ctx.service(),
                ctx.caller(),
                ADDED,
                &a::RuleAddedEvent {
                    rule: Some(rule.clone()),
                },
                Some(ctx.msg_id()),
                ctx.taint().bits(),
            )
            .await
            .map_err(ApprovalsError::Other)?;
            Ok(a::AddRuleReply { rule: Some(rule) })
        })
    }

    fn remove_rule<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: a::RemoveRuleRequest,
    ) -> rt::BoxFuture<'a, Result<a::RemoveRuleReply, ApprovalsError>> {
        Box::pin(async move {
            let _write = self.writes.lock().await;
            let rules = self.rules(ctx).await?;
            let Some(rule) = rules.iter().find(|r| r.id == req.id) else {
                return Ok(a::RemoveRuleReply { removed: false });
            };
            if ctx.runs_as() > Level::I0 && rule.by != ctx.caller().to_string() {
                return Err(ApprovalsError::Other(denied(
                    "a plugin removes only the rules it added",
                )));
            }
            append_event(
                &self.store,
                ctx.service(),
                ctx.caller(),
                REMOVED,
                &a::RuleRemovedEvent { id: req.id },
                Some(ctx.msg_id()),
                ctx.taint().bits(),
            )
            .await
            .map_err(ApprovalsError::Other)?;
            Ok(a::RemoveRuleReply { removed: true })
        })
    }
}

impl Hosted for Approvals {
    fn key(&self) -> &'static str {
        "approvals"
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        approvals::dispatch(self, ctx, method, args)
    }
}
