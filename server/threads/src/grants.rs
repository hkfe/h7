//! Grants of threads (spec 8, Decision 5): a child's limits are its
//! parent's met with what the parent asks, never looser; tokens are
//! minted and attenuated from the limits chain in `thread.created` at
//! wake and never written to disk.

use dashmap::DashMap;
use h7_config::{Enforce, Isolation};
use h7_identity::{
    ACCOUNTS_USE, GrantToken, Keypair, Limits, Tools, TrustedIssuers, VerifiedGrant,
    WorkspaceScope, attenuate, mint, verify,
};
use h7_kernel::{Address, Grant};

use crate::ThreadError;
use crate::codes;
use crate::msg::ChildAsk;

/// How long a minted or renewed grant lives.
pub const GRANT_DAYS: u64 = 30;
/// A cached grant with less than this left is renewed at the next use.
pub const RENEW_WITHIN_SECS: u64 = 3600;
const DAY_SECS: u64 = 86_400;

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct GrantProblem(&'static str);

fn min_opt<T: Ord>(a: Option<T>, b: Option<T>) -> Option<T> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, None) => x,
        (None, y) => y,
    }
}

fn narrow(e: h7_config::isolation::IsolationError) -> ThreadError {
    ThreadError::Narrow {
        code: e.code().as_str(),
        source: ThreadError::source_of(e),
    }
}

/// The limits of a thread the user starts: every tool, no budget, the
/// `[isolation] default` level, and `GRANT_DAYS` days to live.
pub fn root_limits(
    owner: &str,
    workspace: Option<WorkspaceScope>,
    isolation: &Isolation,
    now_secs: u64,
) -> Result<Limits, ThreadError> {
    let level = isolation.own_thread(Enforce::V0_6).map_err(narrow)?;
    Ok(Limits {
        owner: owner.to_owned(),
        tools: Tools::All,
        workspace,
        token_budget: None,
        wall_budget_ms: None,
        concurrency: None,
        isolation: level.asked,
        expires_at: root_expiry(now_secs),
    })
}

/// When a root grant minted at `now_secs` expires: `GRANT_DAYS` later.
pub(crate) fn root_expiry(now_secs: u64) -> u64 {
    now_secs.saturating_add(GRANT_DAYS * DAY_SECS)
}

/// The limits of a child: the parent's met with what the parent asks.
/// Never looser than the parent (spec 8).
pub fn child_limits(
    parent: &Limits,
    ask: &ChildAsk,
    isolation: &Isolation,
) -> Result<Limits, ThreadError> {
    // A swarm worker (spec 8 `[isolation] swarm_workers`, I2 falling back
    // to I1 in 0.6.0) asks for the swarm level unless it asked for its own.
    // An explicit ask wins over the config default, but is never looser
    // than the parent.
    let level = match (ask.swarm_worker, ask.isolation) {
        (true, None) => isolation.swarm_worker(parent.isolation, Enforce::V0_6),
        (_, asked) => isolation.child(parent.isolation, asked, Enforce::V0_6),
    }
    .map_err(narrow)?;
    let mut child = parent.clone();
    if let Some(tools) = &ask.tools {
        child.tools = parent.tools.meet(tools);
    }
    child.token_budget = min_opt(parent.token_budget, ask.token_budget);
    child.wall_budget_ms = min_opt(parent.wall_budget_ms, ask.wall_budget_ms);
    child.concurrency = min_opt(parent.concurrency, ask.concurrency);
    if ask.read_only
        && let Some(ws) = child.workspace.as_mut()
    {
        ws.read_only = true;
    }
    child.isolation = level.asked;
    if !child.is_within(parent) {
        return Err(ThreadError::Narrow {
            code: codes::SPAWN_REFUSED,
            source: ThreadError::source_of(GrantProblem(
                "the child's limits would be wider than its parent's",
            )),
        });
    }
    Ok(child)
}

/// The limits of a CLI's own subagent (a mirrored child): the parent's,
/// with concurrency `Some(0)`, so it spawns nothing through H7.
pub fn mirrored_limits(parent: &Limits) -> Limits {
    Limits {
        concurrency: Some(0),
        ..parent.clone()
    }
}

/// `a` within `b` on every fact but expiry: re-minting renews expiry
/// (Decision 5), so the logged chain and a live token differ only there.
pub fn scope_within(a: &Limits, b: &Limits) -> bool {
    Limits {
        expires_at: b.expires_at,
        ..a.clone()
    }
    .is_within(b)
}

/// `a` equals `b` on every fact but expiry.
pub fn same_scope(a: &Limits, b: &Limits) -> bool {
    Limits {
        expires_at: 0,
        ..a.clone()
    } == Limits {
        expires_at: 0,
        ..b.clone()
    }
}

/// Checks a `Create` letter's limits chain against the sender's verified
/// grant. The chain in a `Create` letter is never trusted as sent:
///
/// - No verified sender grant: refused.
/// - The chain must have one level per address pair of `thread`.
/// - A root (one level) must be `scope_within` the sender's effective
///   limits.
/// - A child: the sender must be a proper ancestor of `thread` (the direct
///   parent unless `mirrored`), the first `k` levels (`k` the sender's
///   depth) must be `same_scope` as the sender's verified chain, and every
///   later level must be `scope_within` the one above it.
///
/// Every refusal is `ThreadError::Wider` (`h7/grant_wider`).
pub fn check_create(
    thread: &Address,
    chain: &[Limits],
    mirrored: bool,
    from: &Address,
    sender: Option<&VerifiedGrant>,
) -> Result<(), ThreadError> {
    let wider = |why: &'static str| ThreadError::Wider {
        addr: thread.clone(),
        why,
    };
    let Some(sender) = sender else {
        return Err(wider("the sender's grant could not be verified"));
    };
    if chain.len() != thread.depth() {
        return Err(wider("the limits chain does not match the address"));
    }
    let Some(first) = chain.first() else {
        return Err(wider("the limits chain is empty"));
    };
    // No thread chooses the user's accounts, whoever starts it.
    if chain.iter().any(|l| l.tools.allows(ACCOUNTS_USE)) {
        return Err(wider("a thread never holds accounts:use"));
    }
    if chain.len() == 1 {
        return if scope_within(first, &sender.effective) {
            Ok(())
        } else {
            Err(wider("the root level is looser than the sender's grant"))
        };
    }
    let k = from.depth();
    let ancestor = k > 0 && k < chain.len() && thread.is_within(from);
    if !ancestor || (!mirrored && thread.parent().as_ref() != Some(from)) {
        return Err(wider(
            "only the parent creates a child (a mirrored child: an ancestor)",
        ));
    }
    let parent_part_matches = sender.chain.len() == k
        && chain[..k]
            .iter()
            .zip(&sender.chain)
            .all(|(mine, theirs)| same_scope(mine, &theirs.limits));
    if !parent_part_matches {
        return Err(wider(
            "the parent part of the chain is not the sender's grant",
        ));
    }
    if !(k..chain.len()).all(|i| scope_within(&chain[i], &chain[i - 1])) {
        return Err(wider("a child level is looser than the level above it"));
    }
    Ok(())
}

/// A token and what it verified to.
#[derive(Clone, Debug)]
pub struct IssuedGrant {
    pub token: GrantToken,
    pub verified: VerifiedGrant,
}

pub(crate) fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The node's grants of threads: mints and attenuates tokens from limits
/// chains, and keeps the live ones in memory by address.
pub struct NodeGrants {
    key: Keypair,
    issuers: TrustedIssuers,
    cache: DashMap<Address, IssuedGrant>,
    clock: fn() -> u64,
}

impl NodeGrants {
    /// `issuers` must trust `key.public()`.
    pub fn new(key: Keypair, issuers: TrustedIssuers) -> NodeGrants {
        NodeGrants {
            key,
            issuers,
            cache: DashMap::new(),
            clock: now_secs,
        }
    }

    pub fn with_clock(mut self, now_secs: fn() -> u64) -> NodeGrants {
        self.clock = now_secs;
        self
    }

    pub fn issuers(&self) -> &TrustedIssuers {
        &self.issuers
    }

    pub fn cached(&self, thread: &Address) -> Option<IssuedGrant> {
        self.cache.get(thread).map(|g| g.value().clone())
    }

    pub fn forget(&self, thread: &Address) {
        self.cache.remove(thread);
    }

    /// A standalone root token for a sender that creates threads (the
    /// thread system's caller, Plan 7's threads service, tests). Never
    /// cached: it is not a thread's grant.
    pub fn issue(&self, holder: &Address, limits: &Limits) -> Result<IssuedGrant, ThreadError> {
        let failed = |e: h7_identity::GrantError| ThreadError::Grant {
            addr: holder.clone(),
            source: ThreadError::source_of(e),
        };
        let now = (self.clock)();
        let token = mint(&self.key, limits).map_err(failed)?;
        let verified = verify(token.as_bytes(), &self.issuers, now).map_err(failed)?;
        Ok(IssuedGrant { token, verified })
    }

    /// The verified grant a letter carries: only `Grant::Token` verifies
    /// here (a `Ref` is the Warden's per-sender cache, not resolvable by an
    /// actor); `None` for anything that does not verify.
    pub fn verify_letter(&self, grant: &Grant) -> Option<VerifiedGrant> {
        match grant {
            Grant::Token(bytes) => verify(bytes, &self.issuers, (self.clock)()).ok(),
            _ => None,
        }
    }

    /// The live grant of `thread` for its logged limits chain (Decision 5).
    /// `chain[i]` belongs to the ancestor of `thread` with `i + 1` address
    /// pairs. Each level reuses the cached token of that ancestor when it
    /// has exactly `i + 1` levels, descends from the live level above, and
    /// has more than `RENEW_WITHIN_SECS` left; otherwise it is minted
    /// (level 0) or attenuated from the level above. A level due to expire
    /// is renewed to `GRANT_DAYS` days from now, clamped to the level above.
    pub fn grant_for(
        &self,
        thread: &Address,
        chain: &[Limits],
    ) -> Result<IssuedGrant, ThreadError> {
        let fail = |what: &'static str| ThreadError::Grant {
            addr: thread.clone(),
            source: ThreadError::source_of(GrantProblem(what)),
        };
        let failed = |e: h7_identity::GrantError| ThreadError::Grant {
            addr: thread.clone(),
            source: ThreadError::source_of(e),
        };
        let mut levels = Vec::new();
        let mut at = Some(thread.clone());
        while let Some(addr) = at {
            at = addr.parent().filter(|p| p.depth() > 0);
            levels.push(addr);
        }
        levels.reverse();
        if chain.is_empty() || levels.len() != chain.len() {
            return Err(fail("the limits chain does not match the thread's address"));
        }
        let now = (self.clock)();
        let renew_at = now.saturating_add(RENEW_WITHIN_SECS);
        let mut above: Option<IssuedGrant> = None;
        let mut ceiling = u64::MAX;
        for (i, (addr, limits)) in levels.iter().zip(chain).enumerate() {
            if let Some(hit) = self.cached(addr) {
                let fresh = hit.verified.effective.expires_at > renew_at;
                // A cached child of a re-minted ancestor still carries the
                // old ancestor's level ids, so it would charge another
                // budget level than its parent: re-attenuate it instead.
                let descends = match &above {
                    None => true,
                    Some(p) => p
                        .verified
                        .chain
                        .iter()
                        .zip(&hit.verified.chain)
                        .all(|(x, y)| x.id == y.id),
                };
                if hit.verified.chain.len() == i + 1 && fresh && descends {
                    ceiling = hit.verified.effective.expires_at;
                    above = Some(hit);
                    continue;
                }
            }
            let mut level = limits.clone();
            if level.expires_at <= renew_at {
                level.expires_at = now.saturating_add(GRANT_DAYS * DAY_SECS);
            }
            level.expires_at = level.expires_at.min(ceiling);
            let token = match &above {
                None => mint(&self.key, &level),
                Some(parent) => attenuate(&parent.token, &self.issuers, &level, now),
            }
            .map_err(failed)?;
            let verified = verify(token.as_bytes(), &self.issuers, now).map_err(failed)?;
            let issued = IssuedGrant { token, verified };
            ceiling = issued.verified.effective.expires_at;
            self.cache.insert(addr.clone(), issued.clone());
            above = Some(issued);
        }
        above.ok_or_else(|| fail("the limits chain is empty"))
    }
}
