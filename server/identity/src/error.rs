//! Identity errors. Each message starts with its `h7/...` code.

use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    #[error("h7/identity_io: {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("h7/identity_bad_key: {path} is not a 32-byte ed25519 key")]
    BadKeyFile { path: PathBuf },
    #[error(
        "h7/identity_bad_name: {0:?} must be 1 to 64 of a-z 0-9 - _, not a Windows device name"
    )]
    BadName(String),
    #[error("h7/identity_bad_public_key: not an ed25519 public key")]
    BadPublicKey,
    #[error("h7/identity_bad_signature: the signature does not verify")]
    BadSignature,
    #[error("h7/identity_encode: the key could not be encoded")]
    Encode,
    #[error("h7/identity_rng: no system randomness: {0}")]
    Rng(String),
    #[error("h7/identity_bad_keyring: {path}: {reason}")]
    BadKeyring { path: PathBuf, reason: String },
    #[error("h7/identity_petname_taken: {0:?} already names another key")]
    PetnameTaken(String),
    #[error("h7/identity_key_kind_changed: {0:?} is already known as another kind of key")]
    KeyKindChanged(String),
}
