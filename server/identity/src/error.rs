//! Identity errors. Messages carry no code; `code()` returns it and
//! `next_step()` says what to do (joined to `h7_errors::Coded` in
//! `coded.rs`).

use std::path::PathBuf;

use h7_errors::codes;

#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    /// The io error is the source, not part of the message: the cause line
    /// of an `H7Error` shows it once.
    /// A caller that prints `to_string()` alone loses the io detail: show
    /// the error through `H7Error`, or walk `source()`.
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
            IdentityError::Io { .. } => codes::IDENTITY_IO.as_str(),
            IdentityError::BadKeyFile { .. } => codes::IDENTITY_BAD_KEY.as_str(),
            IdentityError::BadName(_) => codes::IDENTITY_BAD_NAME.as_str(),
            IdentityError::BadPublicKey => codes::IDENTITY_BAD_PUBLIC_KEY.as_str(),
            IdentityError::BadSignature => codes::IDENTITY_BAD_SIGNATURE.as_str(),
            IdentityError::Encode => codes::IDENTITY_ENCODE.as_str(),
            IdentityError::Rng(_) => codes::IDENTITY_RNG.as_str(),
            IdentityError::BadKeyring { .. } => codes::IDENTITY_BAD_KEYRING.as_str(),
            IdentityError::PetnameTaken(_) => codes::IDENTITY_PETNAME_TAKEN.as_str(),
            IdentityError::KeyKindChanged(_) => codes::IDENTITY_KEY_KIND_CHANGED.as_str(),
        }
    }

    /// Word for word the registry's `next` for `code()` (spec 10.2: one
    /// registry); a test holds the two together.
    pub fn next_step(&self) -> &'static str {
        match self {
            IdentityError::Io { .. } => {
                "check that H7_HOME is writable and the key file is readable"
            }
            IdentityError::BadKeyFile { .. } => {
                "remove the bad key file and let H7 make a new one, or restore it from a backup"
            }
            IdentityError::BadName(_) => {
                "use 1 to 64 of a-z 0-9 - _, and not a Windows device name"
            }
            IdentityError::BadPublicKey => "check the public key you pasted or were sent",
            IdentityError::BadSignature => "check that the sender's key is the one you trust",
            IdentityError::Encode => "it was logged; h7 bug --with-log reports it",
            IdentityError::Rng(_) => "check that the OS random source works",
            IdentityError::BadKeyring { .. } => "fix or remove the keyring file shown",
            IdentityError::PetnameTaken(_) => "pick another petname, or forget the old key first",
            IdentityError::KeyKindChanged(_) => "forget the old key first if the change is meant",
        }
    }
}
