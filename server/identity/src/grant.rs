//! Grants are Biscuit tokens. The authority block carries the frozen
//! 0.6.0 facts, signed by the issuing node's key. Each attenuation block
//! carries its narrower limits in its signed context and an expiry check.
//! `verify` checks every signature and check, reads the authority facts,
//! and meets each block's limits in turn, so the effective limits are
//! never wider than any earlier level, whoever wrote the block.

use std::collections::HashMap;
use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use biscuit_auth::builder::{boolean, date, fact, int, string};
use biscuit_auth::builder_ext::{AuthorizerExt, BuilderExt};
use biscuit_auth::error;
use biscuit_auth::{
    Algorithm, Authorizer, AuthorizerBuilder, AuthorizerLimits, Biscuit, BlockBuilder,
    DeserializationLimits,
};

use crate::limits::{level_code, level_from_code};
use crate::{
    ALL_TOOLS, Fingerprint, KeyKind, Keypair, Keyring, Limits, LimitsError, PublicKey, Tools,
    WorkspaceScope,
};

pub const CONTEXT_PREFIX: &str = "h7-grant/1 ";
pub const MAX_GRANT_BYTES: usize = 16 * 1024;
pub const MAX_BLOCKS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GrantId(pub [u8; 32]);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrantLevel {
    pub id: GrantId,
    /// The limits in force at this depth (every block up to here met).
    pub limits: Limits,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedGrant {
    pub issuer: Fingerprint,
    pub effective: Limits,
    /// Root first; the last level's limits are `effective`.
    pub chain: Vec<GrantLevel>,
}

/// A serialized grant. A bearer token: its bytes are never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct GrantToken(Vec<u8>);

impl GrantToken {
    pub fn from_bytes(bytes: Vec<u8>) -> GrantToken {
        GrantToken(bytes)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }

    /// The `Grant::Ref` a sender may send instead, once it has sent this.
    pub fn reference(&self) -> u64 {
        grant_ref(&self.0)
    }
}

/// The reference for a token: the first 8 bytes of blake3 of its bytes,
/// big-endian. Both ends compute it, so no numbering state is needed.
pub fn grant_ref(token: &[u8]) -> u64 {
    let hash = blake3::hash(token);
    let mut first = [0u8; 8];
    first.copy_from_slice(&hash.as_bytes()[..8]);
    u64::from_be_bytes(first)
}

impl fmt::Debug for GrantToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "GrantToken({} bytes)", self.0.len())
    }
}

/// Why a grant is refused. Messages carry no code; `code()` returns it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GrantError {
    #[error("the grant is not valid: {0}")]
    Invalid(String),
    #[error("a block is written in grant format {0:?}, which this H7 does not know")]
    UnknownVersion(String),
    #[error("the issuer key is not trusted here")]
    Untrusted,
    #[error("the grant has expired")]
    Expired,
    #[error("an attenuation may only narrow")]
    Widens,
    #[error("a grant's owner never changes")]
    OwnerChanged,
    /// Transparent: the limits error is the whole message and keeps its own
    /// code, so an `H7Error` shows it once.
    #[error(transparent)]
    BadLimits(#[from] LimitsError),
    #[error("over {MAX_GRANT_BYTES} bytes or {MAX_BLOCKS} blocks")]
    TooLarge,
}

impl GrantError {
    pub fn code(&self) -> &'static str {
        match self {
            GrantError::Invalid(_) => "h7/grant_invalid",
            GrantError::UnknownVersion(_) => "h7/grant_unknown_version",
            GrantError::Untrusted => "h7/grant_untrusted",
            GrantError::Expired => "h7/grant_expired",
            GrantError::Widens => "h7/grant_widens",
            GrantError::OwnerChanged => "h7/grant_owner_changed",
            GrantError::BadLimits(inner) => inner.code(),
            GrantError::TooLarge => "h7/grant_too_large",
        }
    }

    /// The same wording as the matching `h7_warden::Refusal` where there is
    /// one (identity cannot depend on the Warden, so the text is repeated).
    pub fn next_step(&self) -> &'static str {
        match self {
            GrantError::Invalid(_) | GrantError::UnknownVersion(_) => {
                "ask the owner for a new grant (or update H7 for a newer grant format)"
            }
            GrantError::Untrusted => "trust the issuing node's key, or ask this node for a grant",
            GrantError::Expired => "ask the parent thread or the owner for a fresh grant",
            GrantError::Widens => "attenuate from the parent's limits",
            GrantError::OwnerChanged => "use a grant from the receiver's owner",
            GrantError::BadLimits(inner) => inner.next_step(),
            GrantError::TooLarge => "ask for a grant with fewer attenuation blocks",
        }
    }
}

/// Node keys whose grants this node accepts, by Biscuit root key id.
#[derive(Clone, Debug, Default)]
pub struct TrustedIssuers {
    keys: HashMap<u32, PublicKey>,
}

impl TrustedIssuers {
    pub fn new() -> TrustedIssuers {
        TrustedIssuers::default()
    }

    /// Every node key in the keyring (the node's own key included, once
    /// it is added there). Client keys never issue grants.
    pub fn from_keyring(ring: &Keyring) -> TrustedIssuers {
        let mut t = TrustedIssuers::new();
        for known in ring.of_kind(KeyKind::Node) {
            t.trust(known.key);
        }
        t
    }

    /// Trusts `key`. If another trusted key has the same root key id
    /// (1 in 2^32), the first one stays and `key`'s grants fail to verify.
    pub fn trust(&mut self, key: PublicKey) {
        self.keys.entry(root_key_id(&key)).or_insert(key);
    }

    pub fn is_trusted(&self, key: &PublicKey) -> bool {
        self.keys.get(&root_key_id(key)) == Some(key)
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    fn by_id(&self, id: u32) -> Option<&PublicKey> {
        self.keys.get(&id)
    }
}

impl biscuit_auth::RootKeyProvider for &TrustedIssuers {
    type Key = biscuit_auth::PublicKey;

    fn choose(&self, key_id: Option<u32>) -> Result<biscuit_auth::PublicKey, error::Format> {
        let key = key_id
            .and_then(|id| self.by_id(id))
            .ok_or(error::Format::UnknownPublicKey)?;
        biscuit_auth::PublicKey::from_bytes(&key.to_bytes(), Algorithm::Ed25519)
    }
}

/// The Biscuit root key id a grant names its issuer by: the first four
/// fingerprint bytes.
pub fn root_key_id(key: &PublicKey) -> u32 {
    let fp = key.fingerprint().0;
    u32::from_le_bytes([fp[0], fp[1], fp[2], fp[3]])
}

pub fn biscuit_public(key: &PublicKey) -> Result<biscuit_auth::PublicKey, GrantError> {
    biscuit_auth::PublicKey::from_bytes(&key.to_bytes(), Algorithm::Ed25519)
        .map_err(|e| GrantError::Invalid(e.to_string()))
}

fn biscuit_private(issuer: &Keypair) -> Result<biscuit_auth::PrivateKey, GrantError> {
    biscuit_auth::PrivateKey::from_bytes(issuer.seed().as_slice(), Algorithm::Ed25519)
        .map_err(|e| GrantError::Invalid(e.to_string()))
}

/// The context string an attenuation block carries.
pub fn encode_context(limits: &Limits) -> Result<String, GrantError> {
    let json = serde_json::to_string(limits).map_err(|e| GrantError::Invalid(e.to_string()))?;
    Ok(format!("{CONTEXT_PREFIX}{json}"))
}

/// Parses a block's limits. The owner is checked before `validate`, so a
/// changed owner reports `OwnerChanged`, not a workspace mismatch.
fn decode_context(text: &str, owner: &str) -> Result<Limits, GrantError> {
    let json = match text.strip_prefix(CONTEXT_PREFIX) {
        Some(json) => json,
        None => {
            let version = text
                .strip_prefix("h7-grant/")
                .and_then(|rest| rest.split(' ').next())
                .ok_or_else(|| GrantError::Invalid("a block has no h7 limits".into()))?;
            return Err(GrantError::UnknownVersion(
                version.chars().take(32).collect(),
            ));
        }
    };
    let limits: Limits = serde_json::from_str(json)
        .map_err(|e| GrantError::Invalid(format!("bad h7 limits in a block: {e}")))?;
    if limits.owner != owner {
        return Err(GrantError::OwnerChanged);
    }
    limits.validate()?;
    Ok(limits)
}

/// Issues a grant signed by `issuer` (a node key).
pub fn mint(issuer: &Keypair, limits: &Limits) -> Result<GrantToken, GrantError> {
    limits.validate()?;
    let root = biscuit_private(issuer)?;
    let expiry = secs_to_time(limits.expires_at)?;
    let mut b = Biscuit::builder().root_key_id(root_key_id(&issuer.public()));
    b = b
        .fact(fact("owner", &[string(&limits.owner)]))
        .map_err(tok)?;
    match &limits.tools {
        Tools::All => b = b.fact(fact("tool", &[string(ALL_TOOLS)])).map_err(tok)?,
        Tools::Only(names) => {
            for name in names {
                b = b.fact(fact("tool", &[string(name)])).map_err(tok)?;
            }
        }
    }
    if let Some(ws) = &limits.workspace {
        b = b
            .fact(fact(
                "workspace",
                &[string(&ws.handle.to_string()), string(&ws.subdir_path())],
            ))
            .map_err(tok)?;
        b = b
            .fact(fact("read_only", &[boolean(ws.read_only)]))
            .map_err(tok)?;
    }
    if let Some(n) = limits.token_budget {
        b = b
            .fact(fact("token_budget", &[int(to_i64(n))]))
            .map_err(tok)?;
    }
    if let Some(n) = limits.wall_budget_ms {
        b = b
            .fact(fact("wall_budget_ms", &[int(to_i64(n))]))
            .map_err(tok)?;
    }
    if let Some(n) = limits.concurrency {
        b = b
            .fact(fact("concurrency", &[int(i64::from(n))]))
            .map_err(tok)?;
    }
    b = b
        .fact(fact(
            "isolation",
            &[int(i64::from(level_code(limits.isolation)))],
        ))
        .map_err(tok)?;
    b = b
        .fact(fact("expiry", &[date(&expiry)]))
        .map_err(tok)?
        .check_expiration_date(expiry);
    let token = b.build(&root).map_err(tok)?;
    let bytes = token.to_vec().map_err(tok)?;
    // Refused here rather than by every Warden that would later get it.
    if bytes.len() > MAX_GRANT_BYTES {
        return Err(GrantError::TooLarge);
    }
    Ok(GrantToken(bytes))
}

/// Narrows a grant offline. Refuses anything not within the current
/// effective limits.
pub fn attenuate(
    token: &GrantToken,
    issuers: &TrustedIssuers,
    narrower: &Limits,
    now_secs: u64,
) -> Result<GrantToken, GrantError> {
    let parsed = parse(token.as_bytes(), issuers)?;
    let current = verify_parsed(&parsed, issuers, now_secs)?;
    if narrower.owner != current.effective.owner {
        return Err(GrantError::OwnerChanged);
    }
    narrower.validate()?;
    if !narrower.is_within(&current.effective) {
        return Err(GrantError::Widens);
    }
    let block = BlockBuilder::new()
        .context(encode_context(narrower)?)
        .check_expiration_date(secs_to_time(narrower.expires_at)?);
    let next = parsed.append(block).map_err(tok)?;
    let bytes = next.to_vec().map_err(tok)?;
    if bytes.len() > MAX_GRANT_BYTES || next.block_count() > MAX_BLOCKS {
        return Err(GrantError::TooLarge);
    }
    Ok(GrantToken(bytes))
}

/// Verifies a grant offline against the trusted issuers at `now_secs`.
pub fn verify(
    bytes: &[u8],
    issuers: &TrustedIssuers,
    now_secs: u64,
) -> Result<VerifiedGrant, GrantError> {
    if bytes.len() > MAX_GRANT_BYTES {
        return Err(GrantError::TooLarge);
    }
    let token = parse(bytes, issuers)?;
    verify_parsed(&token, issuers, now_secs)
}

/// `verify` on a token already parsed (and size-checked) by `parse`.
fn verify_parsed(
    token: &Biscuit,
    issuers: &TrustedIssuers,
    now_secs: u64,
) -> Result<VerifiedGrant, GrantError> {
    if token.block_count() > MAX_BLOCKS {
        return Err(GrantError::TooLarge);
    }
    let issuer = token
        .root_key_id()
        .and_then(|id| issuers.by_id(id))
        .ok_or(GrantError::Untrusted)?
        .fingerprint();
    let now = UNIX_EPOCH
        .checked_add(Duration::from_secs(now_secs))
        .ok_or_else(|| GrantError::Invalid("now is out of range".into()))?;
    // One authorizer for the whole check, with a time limit that a loaded
    // machine does not hit (Biscuit's default is 1 ms in total).
    let mut authorizer = AuthorizerBuilder::new()
        .set_limits(run_limits())
        .fact(fact("time", &[date(&now)]))
        .map_err(tok)?
        .allow_all()
        .build(token)
        .map_err(tok)?;
    let base = read_authority(&mut authorizer)?;
    let ids = token.revocation_identifiers();
    let contexts = token.context();
    let mut effective = base.clone();
    let mut chain = Vec::with_capacity(token.block_count());
    chain.push(GrantLevel {
        id: level_id(&ids, 0)?,
        limits: effective.clone(),
    });
    for i in 1..token.block_count() {
        let text = contexts
            .get(i)
            .and_then(Option::as_deref)
            .ok_or_else(|| GrantError::Invalid(format!("block {i} has no h7 limits")))?;
        let limits = decode_context(text, &base.owner)?;
        effective = effective.meet(&limits);
        chain.push(GrantLevel {
            id: level_id(&ids, i)?,
            limits: effective.clone(),
        });
    }
    if now_secs > effective.expires_at {
        return Err(GrantError::Expired);
    }
    authorizer
        .authorize()
        .map_err(|e| GrantError::Invalid(format!("a check failed: {e}")))?;
    Ok(VerifiedGrant {
        issuer,
        effective,
        chain,
    })
}

/// Reads the frozen facts from the authority block. `query` (not
/// `query_all`) trusts only the authority block, so facts a holder adds in
/// later blocks are not seen.
fn read_authority(a: &mut Authorizer) -> Result<Limits, GrantError> {
    let owner: Vec<(String,)> = a.query("data($v) <- owner($v)").map_err(tok)?;
    let tools: Vec<(String,)> = a.query("data($v) <- tool($v)").map_err(tok)?;
    let workspace: Vec<(String, String)> =
        a.query("data($h, $s) <- workspace($h, $s)").map_err(tok)?;
    let read_only: Vec<(bool,)> = a.query("data($v) <- read_only($v)").map_err(tok)?;
    let token_budget: Vec<(i64,)> = a.query("data($v) <- token_budget($v)").map_err(tok)?;
    let wall: Vec<(i64,)> = a.query("data($v) <- wall_budget_ms($v)").map_err(tok)?;
    let concurrency: Vec<(i64,)> = a.query("data($v) <- concurrency($v)").map_err(tok)?;
    let isolation: Vec<(i64,)> = a.query("data($v) <- isolation($v)").map_err(tok)?;
    let expiry: Vec<(SystemTime,)> = a.query("data($v) <- expiry($v)").map_err(tok)?;

    let tools = if tools.iter().any(|(t,)| t == ALL_TOOLS) {
        Tools::All
    } else {
        Tools::Only(tools.into_iter().map(|(t,)| t).collect())
    };
    let workspace = match at_most_one(workspace, "workspace")? {
        None => None,
        Some((handle, subdir)) => Some(WorkspaceScope::new(
            &handle,
            &subdir,
            one(read_only, "read_only")?.0,
        )?),
    };
    let level = one(isolation, "isolation")?.0;
    let isolation = u8::try_from(level)
        .ok()
        .and_then(level_from_code)
        .ok_or_else(|| GrantError::Invalid(format!("isolation {level} is not 0 to 4")))?;
    let limits = Limits {
        owner: one(owner, "owner")?.0,
        tools,
        workspace,
        token_budget: at_most_one(token_budget, "token_budget")?
            .map(|(n,)| to_u64(n, "token_budget"))
            .transpose()?,
        wall_budget_ms: at_most_one(wall, "wall_budget_ms")?
            .map(|(n,)| to_u64(n, "wall_budget_ms"))
            .transpose()?,
        concurrency: at_most_one(concurrency, "concurrency")?
            .map(|(n,)| {
                u32::try_from(n).map_err(|_| GrantError::Invalid(format!("concurrency {n}")))
            })
            .transpose()?,
        isolation,
        expires_at: time_to_secs(one(expiry, "expiry")?.0)?,
    };
    limits.validate()?;
    Ok(limits)
}

/// Parses and checks the signatures of a grant, refusing third-party
/// blocks, sealed tokens and anything over the size and block limits.
fn parse(bytes: &[u8], issuers: &TrustedIssuers) -> Result<Biscuit, GrantError> {
    let mut limits = DeserializationLimits::allow_everything();
    limits.max_token_size = MAX_GRANT_BYTES;
    limits.max_blocks = MAX_BLOCKS;
    limits.allow_attenuations_with_external_signatures = false;
    // A sealed token can no longer be attenuated, which the format needs.
    limits.allow_sealed_tokens = false;
    Biscuit::from_with_limits(bytes, issuers, &limits).map_err(|e| match e {
        error::Token::Format(error::Format::UnknownPublicKey) => GrantError::Untrusted,
        error::Token::Format(error::Format::TokenLimit(
            error::TokenLimit::TokenTooLarge | error::TokenLimit::TooManyBlocks,
        )) => GrantError::TooLarge,
        other => tok(other),
    })
}

/// Datalog limits for verifying a grant. The fact, iteration and step
/// limits stay at Biscuit's defaults: they bound what a hostile block
/// can cost.
fn run_limits() -> AuthorizerLimits {
    AuthorizerLimits {
        max_time: Duration::from_millis(250),
        ..AuthorizerLimits::default()
    }
}

fn one<T>(mut facts: Vec<T>, what: &str) -> Result<T, GrantError> {
    match (facts.len(), facts.pop()) {
        (1, Some(fact)) => Ok(fact),
        (n, _) => Err(GrantError::Invalid(format!(
            "expected one {what} fact, found {n}"
        ))),
    }
}

fn at_most_one<T>(mut facts: Vec<T>, what: &str) -> Result<Option<T>, GrantError> {
    if facts.len() > 1 {
        return Err(GrantError::Invalid(format!(
            "expected at most one {what} fact, found {}",
            facts.len()
        )));
    }
    Ok(facts.pop())
}

fn level_id(ids: &[Vec<u8>], i: usize) -> Result<GrantId, GrantError> {
    ids.get(i)
        .map(|id| GrantId(blake3::hash(id).into()))
        .ok_or_else(|| GrantError::Invalid(format!("block {i} has no id")))
}

fn tok(e: error::Token) -> GrantError {
    GrantError::Invalid(e.to_string())
}

fn secs_to_time(secs: u64) -> Result<SystemTime, GrantError> {
    UNIX_EPOCH
        .checked_add(Duration::from_secs(secs))
        .ok_or(GrantError::BadLimits(LimitsError::TooLarge("expires_at")))
}

fn time_to_secs(t: SystemTime) -> Result<u64, GrantError> {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| GrantError::Invalid("expiry before 1970".into()))
}

fn to_i64(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

fn to_u64(n: i64, what: &str) -> Result<u64, GrantError> {
    u64::try_from(n).map_err(|_| GrantError::Invalid(format!("negative {what}")))
}
