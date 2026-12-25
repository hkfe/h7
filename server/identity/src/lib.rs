//! H7 identity: ed25519 keypairs for nodes, clients and agents, kept under
//! `<H7_HOME>/identity`, the keyring of known public keys, and Biscuit
//! grants (later tasks add those modules).

mod error;
mod keyring;
mod keys;
mod store;

pub use error::IdentityError;
pub use keyring::{Keyring, KnownKey};
pub use keys::{Fingerprint, KeyKind, Keypair, PublicKey, SIGNATURE_LEN};
pub use store::KeyStore;
