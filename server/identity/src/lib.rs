//! H7 identity: ed25519 keypairs for nodes, clients and agents, kept under
//! `<H7_HOME>/identity`, the keyring of known public keys, and Biscuit
//! grants.

mod coded;
mod error;
mod grant;
mod keyring;
mod keys;
mod limits;
mod store;

pub use coded::CODES;
pub use error::IdentityError;
pub use grant::{
    CONTEXT_PREFIX, GrantError, GrantId, GrantLevel, GrantToken, MAX_BLOCKS, MAX_GRANT_BYTES,
    TrustedIssuers, VerifiedGrant, attenuate, biscuit_public, encode_context, grant_ref, mint,
    root_key_id, verify,
};
#[cfg(feature = "testing")]
pub use grant::{fake_grant, fake_issuers};
pub use keyring::{Keyring, KnownKey};
pub use keys::{Fingerprint, KeyKind, Keypair, PublicKey, SIGNATURE_LEN};
pub use limits::{
    ALL_LEVELS, ALL_TOOLS, CONSENT_EXEC, CONSENT_GIT, Effective, Enforce, Level, Limits,
    LimitsError, NAMED_ONLY_TOOLS, NET_WILDCARD, THREAD_ACCOUNT, Tools, WorkspaceScope,
    is_named_only,
};
pub use store::KeyStore;
