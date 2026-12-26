//! H7 identity: ed25519 keypairs for nodes, clients and agents, kept under
//! `<H7_HOME>/identity`, the keyring of known public keys, and Biscuit
//! grants.

mod error;
mod grant;
mod keys;
mod limits;
mod store;

pub use error::IdentityError;
pub use grant::{
    CONTEXT_PREFIX, GrantError, GrantId, GrantLevel, GrantToken, MAX_BLOCKS, MAX_GRANT_BYTES,
    TrustedIssuers, VerifiedGrant, attenuate, biscuit_public, encode_context, grant_ref, mint,
    root_key_id, verify,
};
#[cfg(feature = "testing")]
pub use grant::{fake_grant, fake_issuers};
pub use keys::{Fingerprint, KeyKind, Keypair, PublicKey, SIGNATURE_LEN};
pub use limits::{
    ALL_LEVELS, ALL_TOOLS, Effective, Enforce, Level, Limits, LimitsError, Tools, WorkspaceScope,
};
pub use store::KeyStore;
