//! Identity errors. Messages carry no code; `code()` returns it and
//! `next_step()` says what to do (joined to `h7_errors::Coded` in
//! `coded.rs`).

use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    /// The io error is the source, not part of the message: the cause line
    /// of an `H7Error` shows it once.
    #[error("cannot read or write {path}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{path} is not a 32-byte ed25519 key")]
    BadKeyFile { path: PathBuf },
    #[error("{0:?} must be 1 to 64 of a-z 0-9 - _, not a Windows device name")]
    BadName(String),
    #[error("not an ed25519 public key")]
    BadPublicKey,
    #[error("the signature does not verify")]
    BadSignature,
    #[error("the key could not be encoded")]
    Encode,
    #[error("no system randomness: {0}")]
    Rng(String),
    #[error("{path}: {reason}")]
    BadKeyring { path: PathBuf, reason: String },
    #[error("{0:?} already names another key")]
    PetnameTaken(String),
    #[error("{0:?} is already known as another kind of key")]
    KeyKindChanged(String),
}

impl IdentityError {
    pub fn code(&self) -> &'static str {
        match self {
            IdentityError::Io { .. } => "h7/identity_io",
            IdentityError::BadKeyFile { .. } => "h7/identity_bad_key",
            IdentityError::BadName(_) => "h7/identity_bad_name",
            IdentityError::BadPublicKey => "h7/identity_bad_public_key",
            IdentityError::BadSignature => "h7/identity_bad_signature",
            IdentityError::Encode => "h7/identity_encode",
            IdentityError::Rng(_) => "h7/identity_rng",
            IdentityError::BadKeyring { .. } => "h7/identity_bad_keyring",
            IdentityError::PetnameTaken(_) => "h7/identity_petname_taken",
            IdentityError::KeyKindChanged(_) => "h7/identity_key_kind_changed",
        }
    }

    pub fn next_step(&self) -> &'static str {
        match self {
            IdentityError::Io { .. } => "check the folder exists and this user may write it",
            IdentityError::BadKeyFile { .. } | IdentityError::BadKeyring { .. } => {
                "restore the file from a backup or delete it to make a new one"
            }
            IdentityError::BadName(_) => "use 1 to 64 of a-z 0-9 - _",
            IdentityError::BadPublicKey | IdentityError::BadSignature | IdentityError::Encode => {
                "the key is damaged: re-pair the device"
            }
            IdentityError::Rng(_) => "the system has no randomness source: report a bug",
            IdentityError::PetnameTaken(_) | IdentityError::KeyKindChanged(_) => {
                "pick another name, or remove the old key first"
            }
        }
    }
}
