//! The check every envelope passes before the router delivers it.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard};

use h7_identity::{
    Effective, Enforce, GrantError, KeyKind, Keyring, Level, PublicKey, TrustedIssuers,
    VerifiedGrant, grant_ref, verify,
};
use h7_kernel::{Address, Grant, Kind, MsgId, WorkspaceRef};
use lru::LruCache;

use crate::{
    Action, ActorKind, AuditEntry, AuditSink, BudgetCaps, BudgetKey, BudgetLevel, Budgets, Charge,
    Decision, GrantSeen, Jail, PathAccess, Paths, Refusal, SenderCache, Taint, action_label,
};

/// Where an envelope came from: this process, or one network link
/// (Plan 3's connection id and the node key its handshake proved).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    Local,
    Remote { link: u64, peer: PublicKey },
}

/// What the Warden is asked about.
#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    pub kind: Kind,
    pub msg_id: MsgId,
    pub from: &'a Address,
    pub to: &'a Address,
    pub origin: Origin,
    pub grant: &'a Grant,
    pub action: &'a Action,
}

/// Maps a workspace handle (as the grant names it, a pinned `@rev`
/// included) to its folder on this node.
pub trait Workspaces: Send + Sync {
    fn root(&self, handle: &WorkspaceRef) -> Option<PathBuf>;
}

/// A fixed handle to folder map.
#[derive(Clone, Debug, Default)]
pub struct StaticWorkspaces {
    roots: HashMap<WorkspaceRef, PathBuf>,
}

impl StaticWorkspaces {
    pub fn new() -> StaticWorkspaces {
        StaticWorkspaces::default()
    }

    pub fn insert(&mut self, handle: WorkspaceRef, root: PathBuf) {
        self.roots.insert(handle, root);
    }
}

impl Workspaces for StaticWorkspaces {
    fn root(&self, handle: &WorkspaceRef) -> Option<PathBuf> {
        self.roots.get(handle).cloned()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WardenConfig {
    /// How many senders have cached grants.
    pub senders: usize,
    /// How many grants each sender has cached.
    pub grants_per_sender: usize,
    /// How many admitted `Spawn` ids are remembered for retries.
    pub spawn_memory: usize,
    /// How many admitted `call` and `stream_open` envelopes are remembered
    /// so their follow-ups (`reply`, `stream_chunk`, `event`...) can name
    /// them as `cause`. Least recently used first out. Closed calls leave
    /// this table, so it bounds the calls open at once.
    pub open_calls: usize,
    /// How many closing envelopes (`reply`, `cancel`, `stream_close`) are
    /// remembered after their call closed, so a resend after `busy` is
    /// admitted again. Kept apart from `open_calls` so finished calls
    /// never push out live ones.
    pub closed_memory: usize,
}

impl Default for WardenConfig {
    fn default() -> WardenConfig {
        WardenConfig {
            senders: 4096,
            grants_per_sender: 16,
            spawn_memory: 4096,
            open_calls: 65_536,
            closed_memory: 16_384,
        }
    }
}

/// A sender: an address on one link (or local).
pub(crate) type SenderKey = (Origin, Address);

/// Who a spawn retry is remembered for: the node key a remote link
/// proved, not the link itself, so a resend on a new connection is still
/// charged once (decision 8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SpawnFrom {
    Local,
    Peer(PublicKey),
}

/// A remembered spawn: who sent it, from which address, to which address,
/// and its id. A replay that changes any part is checked afresh.
type SpawnKey = (SpawnFrom, Address, Address, MsgId);

/// An open `call` or `stream_open`: its sender, its target and its id.
/// Keyed by the pair, so an admitted envelope that reuses another pair's
/// id cannot take over that pair's follow-ups.
pub(crate) type OpenKey = (Address, Address, MsgId);

/// A `call` or `stream_open` the Warden admitted.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Open {
    pub(crate) stream: bool,
}

/// The open table: calls still open (`live`), and for calls that closed,
/// the closing envelope's id and kind (`closed`). Only a resend of that
/// same envelope (a retry after `busy`) is admitted again. Two LRUs, so
/// finished calls never evict live ones.
pub(crate) struct OpenTable {
    pub(crate) live: LruCache<OpenKey, Open>,
    pub(crate) closed: LruCache<OpenKey, (MsgId, Kind)>,
}

/// What a passed check hands the router and the receiving actor.
#[derive(Clone, Debug)]
pub struct Admitted {
    pub grant: Arc<VerifiedGrant>,
    /// Goes on the log entries this envelope causes.
    pub taint: Taint,
    pub isolation: Effective,
    /// The action's listed paths, resolved (I1: inside the jail), in order.
    pub paths: Vec<PathBuf>,
    pub charge: Charge,
    /// The envelope it admitted (spawn retries are remembered by it).
    pub msg_id: MsgId,
    /// Where a spawn is remembered (`None` for other actions).
    spawn: Option<SpawnKey>,
}

struct Trust {
    issuers: TrustedIssuers,
    keyring: Keyring,
    /// Bumped by every `set_trust`. A spawn admitted under an older value
    /// is not remembered.
    generation: u64,
}

/// The one security gate. Every envelope passes `check` before delivery.
pub struct Warden {
    trust: RwLock<Trust>,
    cache: SenderCache<SenderKey, VerifiedGrant>,
    spawns: Mutex<LruCache<SpawnKey, Admitted>>,
    open: Mutex<OpenTable>,
    workspaces: Arc<dyn Workspaces>,
    budgets: Arc<dyn Budgets>,
    audit: Arc<dyn AuditSink>,
}

impl Warden {
    pub fn new(
        issuers: TrustedIssuers,
        keyring: Keyring,
        workspaces: Arc<dyn Workspaces>,
        budgets: Arc<dyn Budgets>,
        audit: Arc<dyn AuditSink>,
        config: WardenConfig,
    ) -> Warden {
        let spawn_memory = NonZeroUsize::new(config.spawn_memory).unwrap_or(NonZeroUsize::MIN);
        let open_calls = NonZeroUsize::new(config.open_calls).unwrap_or(NonZeroUsize::MIN);
        let closed_memory = NonZeroUsize::new(config.closed_memory).unwrap_or(NonZeroUsize::MIN);
        Warden {
            trust: RwLock::new(Trust {
                issuers,
                keyring,
                generation: 0,
            }),
            cache: SenderCache::new(config.senders, config.grants_per_sender),
            spawns: Mutex::new(LruCache::new(spawn_memory)),
            open: Mutex::new(OpenTable {
                live: LruCache::new(open_calls),
                closed: LruCache::new(closed_memory),
            }),
            workspaces,
            budgets,
            audit,
        }
    }

    /// Replaces the trusted issuers and the keyring (after a key is added
    /// or removed). Cached grants and remembered spawns are dropped, so a
    /// removed key stops working at once; senders resend their full tokens.
    ///
    /// Invariant: nothing verified against the old trust is cached after
    /// this returns. Both caches are cleared while the trust write guard is
    /// held; a token is verified and cached under one read guard; a spawn
    /// is remembered under a read guard and only if the generation is the
    /// one its check started with. Lock order is always trust, then cache
    /// or spawns.
    pub fn set_trust(&self, issuers: TrustedIssuers, keyring: Keyring) {
        let mut trust = self.trust.write().unwrap_or_else(PoisonError::into_inner);
        let generation = trust.generation.wrapping_add(1);
        *trust = Trust {
            issuers,
            keyring,
            generation,
        };
        self.cache.retain_senders(|_| false);
        self.spawns().clear();
    }

    /// Admits or refuses one envelope. Writes exactly one audit entry
    /// either way, with the issuer fingerprint but never the token or the
    /// reference.
    pub fn check(&self, req: &Request<'_>, now_ms: u64) -> Result<Admitted, Refusal> {
        let mut taint = sender_taint(req);
        let mut issuer = None;
        let result = self.decide(req, now_ms, &mut taint, &mut issuer);
        let decision = match &result {
            Ok(_) => Decision::Admitted,
            Err(refusal) => Decision::Refused {
                code: refusal.code(),
            },
        };
        self.audit.record(AuditEntry {
            time_ms: now_ms,
            msg_id: req.msg_id.to_bytes(),
            kind: req.kind.as_str(),
            from: req.from.to_string(),
            to: req.to.to_string(),
            grant: match req.grant {
                Grant::None => GrantSeen::None,
                Grant::Token(_) => GrantSeen::Token,
                Grant::Ref(_) => GrantSeen::Ref,
            },
            issuer,
            action: action_label(req.action),
            decision,
            taint,
            isolation: result.as_ref().ok().map(|a| a.isolation),
        });
        result
    }

    /// Adds the tokens a turn used to every level of the grant chain.
    pub fn record_tokens(&self, grant: &VerifiedGrant, tokens: u64) {
        self.budgets.record_tokens(&budget_chain(grant), tokens);
    }

    /// Gives back the child slot a spawn took.
    pub fn child_done(&self, grant: &VerifiedGrant) {
        self.budgets.child_done(&budget_chain(grant));
    }

    /// Delivery failed after admission: give back what the check took, and
    /// forget the remembered spawn so a later retry is checked afresh.
    pub fn release(&self, admitted: &Admitted) {
        if admitted.charge == Charge::SpawnChild {
            self.child_done(&admitted.grant);
        }
        if let Some(key) = &admitted.spawn {
            self.spawns().pop(key);
        }
    }

    /// Drops every grant cached for senders on this link.
    pub fn link_closed(&self, link: u64) {
        self.cache.retain_senders(
            |(origin, _)| !matches!(origin, Origin::Remote { link: l, .. } if *l == link),
        );
    }

    fn decide(
        &self,
        req: &Request<'_>,
        now_ms: u64,
        taint: &mut Taint,
        issuer: &mut Option<String>,
    ) -> Result<Admitted, Refusal> {
        let generation = self.trust_read().generation;
        self.bind_sender(req.origin, req.from)?;
        let sender: SenderKey = (req.origin, req.from.clone());
        let now_secs = now_ms / 1000;
        let spawn = matches!(req.action, Action::Spawn).then(|| spawn_key(req));
        if let Some(key) = &spawn {
            let remembered = self.spawns().get(key).cloned();
            if let Some(first) = remembered {
                *issuer = Some(first.grant.issuer.to_string());
                *taint = first.taint;
                if now_secs > first.grant.effective.expires_at {
                    return Err(Refusal::GrantExpired);
                }
                return Ok(first);
            }
        }
        let grant = self.grant_of(&sender, req.grant, now_secs)?;
        *issuer = Some(grant.issuer.to_string());
        if now_secs > grant.effective.expires_at {
            return Err(Refusal::GrantExpired);
        }
        if grant.effective.owner != req.to.owner() {
            return Err(Refusal::GrantOwnerMismatch(grant.effective.owner.clone()));
        }
        let level = grant.effective.isolation;
        let isolation = level
            .enforce(Enforce::V0_6)
            .ok_or_else(|| Refusal::IsolationUnavailable(level.to_string()))?;
        let mut paths = Vec::new();
        let charge = match req.action {
            Action::Call => Charge::Use,
            Action::Spawn => Charge::SpawnChild,
            Action::Tool {
                name,
                paths: wanted,
                web,
            } => {
                if !grant.effective.tools.allows(name) {
                    return Err(Refusal::ToolNotGranted(name.clone()));
                }
                if *web {
                    *taint |= Taint::WEB;
                }
                match wanted {
                    Paths::None => {}
                    Paths::Unknown if isolation.runs_as >= Level::I1 => {
                        return Err(Refusal::ToolPathsUnknown(name.clone()));
                    }
                    Paths::Unknown => {}
                    Paths::Listed(list) => {
                        paths = self.paths(&grant, isolation.runs_as, list, taint)?;
                    }
                }
                Charge::Use
            }
        };
        self.budgets.admit(&budget_chain(&grant), charge, now_ms)?;
        let admitted = Admitted {
            grant,
            taint: *taint,
            isolation,
            paths,
            charge,
            msg_id: req.msg_id,
            spawn,
        };
        if let Some(key) = &admitted.spawn {
            let trust = self.trust_read();
            let mut spawns = self.spawns();
            if let Some(winner) = spawns.get(key).cloned() {
                // A concurrent check of the same spawn got there first:
                // give back the slot this one took and return the first.
                drop(spawns);
                drop(trust);
                self.child_done(&admitted.grant);
                *issuer = Some(winner.grant.issuer.to_string());
                *taint = winner.taint;
                return Ok(winner);
            }
            if trust.generation == generation {
                spawns.put(key.clone(), admitted.clone());
            }
        }
        Ok(admitted)
    }

    fn spawns(&self) -> MutexGuard<'_, LruCache<SpawnKey, Admitted>> {
        self.spawns.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The open `call` and `stream_open` table. Never held while trust,
    /// budgets or audit are used.
    pub(crate) fn open(&self) -> MutexGuard<'_, OpenTable> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn audit(&self) -> &dyn AuditSink {
        self.audit.as_ref()
    }

    /// Whether `key` is in the keyring as a node key.
    pub(crate) fn known_node(&self, key: &PublicKey) -> bool {
        self.trust_read()
            .keyring
            .get(&key.fingerprint())
            .is_some_and(|k| k.key == *key && k.kind == KeyKind::Node)
    }

    fn trust_read(&self) -> RwLockReadGuard<'_, Trust> {
        self.trust.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// A remote `from` node must be the node its link authenticated.
    pub(crate) fn bind_sender(&self, origin: Origin, from: &Address) -> Result<(), Refusal> {
        let Origin::Remote { peer, .. } = origin else {
            return Ok(());
        };
        let bound = self
            .trust_read()
            .keyring
            .get(&peer.fingerprint())
            .is_some_and(|k| k.key == peer && k.kind == KeyKind::Node && k.petname == from.node());
        if bound {
            Ok(())
        } else {
            Err(Refusal::GrantSenderMismatch(from.node().to_owned()))
        }
    }

    /// The verified grant `sender` holds: a cached reference, or a token
    /// verified now and cached. Shared by `check` and `caller`.
    pub(crate) fn grant_of(
        &self,
        sender: &SenderKey,
        grant: &Grant,
        now_secs: u64,
    ) -> Result<Arc<VerifiedGrant>, Refusal> {
        match grant {
            Grant::None => Err(Refusal::GrantMissing),
            Grant::Ref(r) => self.cache.get(sender, *r).ok_or(Refusal::GrantUnknownRef),
            Grant::Token(bytes) => {
                let r = grant_ref(bytes);
                if let Some(g) = self.cache.get(sender, r) {
                    return Ok(g);
                }
                // Verified and cached under one trust read guard, so a
                // concurrent `set_trust` cannot clear the cache in between
                // (see `set_trust`).
                let trust = self.trust_read();
                let verified = verify(bytes, &trust.issuers, now_secs).map_err(refusal_of)?;
                let verified = Arc::new(verified);
                self.cache.insert(sender, r, Arc::clone(&verified));
                drop(trust);
                Ok(verified)
            }
        }
    }

    pub(crate) fn paths(
        &self,
        grant: &VerifiedGrant,
        runs_as: Level,
        wanted: &[PathAccess],
        taint: &mut Taint,
    ) -> Result<Vec<PathBuf>, Refusal> {
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let scope = self.jail(grant);
        let mut out = Vec::with_capacity(wanted.len());
        for access in wanted {
            if runs_as == Level::I0 {
                // I0 never refuses a path: one outside the workspace (or
                // with no workspace) is returned as given and marked.
                let inside = scope
                    .as_ref()
                    .ok()
                    .and_then(|(jail, _)| jail.resolve(&access.path).ok());
                match inside {
                    Some(inside) => out.push(inside),
                    None => {
                        *taint |= Taint::OUTSIDE_WORKSPACE;
                        out.push(access.path.clone());
                    }
                }
                continue;
            }
            let (jail, read_only) = scope.as_ref().map_err(Clone::clone)?;
            let inside = jail
                .resolve(&access.path)
                .map_err(|_| Refusal::PathOutsideWorkspace(access.path.display().to_string()))?;
            if access.write && *read_only {
                return Err(Refusal::ReadOnly(inside.display().to_string()));
            }
            out.push(inside);
        }
        Ok(out)
    }

    fn jail(&self, grant: &VerifiedGrant) -> Result<(Jail, bool), Refusal> {
        let ws = grant
            .effective
            .workspace
            .as_ref()
            .ok_or(Refusal::NoWorkspace)?;
        let unknown = || Refusal::WorkspaceUnknown(ws.handle.to_string());
        let root = self.workspaces.root(&ws.handle).ok_or_else(unknown)?;
        let dir = ws.subdir.iter().fold(root, |p, seg| p.join(seg));
        let jail = Jail::new(&dir).map_err(|_| unknown())?;
        Ok((jail, ws.read_only))
    }
}

/// The grant chain as budget levels, root first. Each level's caps are
/// already the meet of every level above it.
pub fn budget_chain(grant: &VerifiedGrant) -> Vec<BudgetLevel> {
    grant
        .chain
        .iter()
        .map(|level| BudgetLevel {
            key: BudgetKey(level.id.0),
            caps: BudgetCaps {
                tokens: level.limits.token_budget,
                wall_ms: level.limits.wall_budget_ms,
                children: level.limits.concurrency,
            },
            expires_ms: level.limits.expires_at.saturating_mul(1000),
        })
        .collect()
}

fn spawn_key(req: &Request<'_>) -> SpawnKey {
    let from = match req.origin {
        Origin::Local => SpawnFrom::Local,
        Origin::Remote { peer, .. } => SpawnFrom::Peer(peer),
    };
    (from, req.from.clone(), req.to.clone(), req.msg_id)
}

/// Taint that comes from who is talking to whom.
fn sender_taint(req: &Request<'_>) -> Taint {
    let agentish = |kind: ActorKind| matches!(kind, ActorKind::Thread | ActorKind::Agent);
    let (from, to) = (ActorKind::of(req.from), ActorKind::of(req.to));
    match from {
        ActorKind::Plugin => Taint::PLUGIN,
        kind if agentish(kind) && agentish(to) && req.from != req.to => Taint::OTHER_AGENT,
        _ => Taint::NONE,
    }
}

fn refusal_of(e: GrantError) -> Refusal {
    match e {
        GrantError::Untrusted => Refusal::GrantUntrusted,
        GrantError::Expired => Refusal::GrantExpired,
        GrantError::Invalid(message) => Refusal::GrantInvalid(message),
        other => Refusal::GrantInvalid(other.to_string()),
    }
}
