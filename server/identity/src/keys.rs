//! ed25519 keypairs (`ed25519-dalek`) for nodes, clients and agents.

use std::fmt;

use ed25519_dalek::pkcs8::{DecodePublicKey, EncodePrivateKey, EncodePublicKey};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use zeroize::Zeroizing;

use crate::IdentityError;

/// Length of an ed25519 signature.
pub const SIGNATURE_LEN: usize = 64;

/// What a key belongs to. Each kind has its own folder under
/// `<H7_HOME>/identity`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum KeyKind {
    Node,
    Client,
    Agent,
}

impl KeyKind {
    pub const ALL: [KeyKind; 3] = [KeyKind::Node, KeyKind::Client, KeyKind::Agent];

    /// Its folder and on-disk name.
    pub fn name(self) -> &'static str {
        match self {
            KeyKind::Node => "node",
            KeyKind::Client => "client",
            KeyKind::Agent => "agent",
        }
    }

    pub fn parse(name: &str) -> Option<KeyKind> {
        KeyKind::ALL.into_iter().find(|k| k.name() == name)
    }
}

/// blake3 of a public key's 32 bytes. Addresses' owner and node petnames
/// stand for these.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Fingerprint(pub [u8; 32]);

impl Fingerprint {
    /// Hex of the first 16 bytes: the form grants and addresses use.
    pub fn short(&self) -> String {
        hex(&self.0[..16])
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.short())
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Fingerprint({})", self.short())
    }
}

/// An ed25519 public key.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct PublicKey(VerifyingKey);

impl PublicKey {
    pub fn from_bytes(bytes: &[u8; 32]) -> Result<PublicKey, IdentityError> {
        VerifyingKey::from_bytes(bytes)
            .map_err(|_| IdentityError::BadPublicKey)
            .and_then(PublicKey::checked)
    }

    pub fn to_bytes(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    pub fn to_hex(&self) -> String {
        hex(&self.to_bytes())
    }

    pub fn from_hex(s: &str) -> Result<PublicKey, IdentityError> {
        let bytes = unhex32(s).ok_or(IdentityError::BadPublicKey)?;
        PublicKey::from_bytes(&bytes)
    }

    pub fn fingerprint(&self) -> Fingerprint {
        Fingerprint(blake3::hash(self.0.as_bytes()).into())
    }

    /// DER SubjectPublicKeyInfo: what a rustls raw public key carries.
    pub fn spki_der(&self) -> Result<Vec<u8>, IdentityError> {
        self.0
            .to_public_key_der()
            .map(|doc| doc.as_bytes().to_vec())
            .map_err(|_| IdentityError::Encode)
    }

    pub fn from_spki_der(der: &[u8]) -> Result<PublicKey, IdentityError> {
        VerifyingKey::from_public_key_der(der)
            .map_err(|_| IdentityError::BadPublicKey)
            .and_then(PublicKey::checked)
    }

    /// Refuses small-order ("weak") points: no signature verifies under
    /// them, so they must never be stored as anyone's identity.
    fn checked(vk: VerifyingKey) -> Result<PublicKey, IdentityError> {
        if vk.is_weak() {
            Err(IdentityError::BadPublicKey)
        } else {
            Ok(PublicKey(vk))
        }
    }

    pub fn verify(&self, msg: &[u8], sig: &[u8]) -> Result<(), IdentityError> {
        let sig = Signature::from_slice(sig).map_err(|_| IdentityError::BadSignature)?;
        self.0
            .verify_strict(msg, &sig)
            .map_err(|_| IdentityError::BadSignature)
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({})", self.fingerprint())
    }
}

/// An ed25519 keypair. The secret is zeroed on drop and never printed.
pub struct Keypair {
    kind: KeyKind,
    secret: SigningKey,
}

impl Keypair {
    pub fn generate(kind: KeyKind) -> Result<Keypair, IdentityError> {
        let mut seed = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut seed[..]).map_err(|e| IdentityError::Rng(e.to_string()))?;
        Ok(Keypair::from_seed(kind, &seed))
    }

    pub fn from_seed(kind: KeyKind, seed: &[u8; 32]) -> Keypair {
        Keypair {
            kind,
            secret: SigningKey::from_bytes(seed),
        }
    }

    pub fn kind(&self) -> KeyKind {
        self.kind
    }

    pub fn public(&self) -> PublicKey {
        PublicKey(self.secret.verifying_key())
    }

    pub fn fingerprint(&self) -> Fingerprint {
        self.public().fingerprint()
    }

    pub fn sign(&self, msg: &[u8]) -> [u8; SIGNATURE_LEN] {
        self.secret.sign(msg).to_bytes()
    }

    /// The 32 secret seed bytes, for storage and for Biscuit's own key type.
    pub fn seed(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.secret.to_bytes())
    }

    /// PKCS#8 DER of the private key: what a rustls raw-public-key
    /// certified key is built from.
    pub fn pkcs8_der(&self) -> Result<Zeroizing<Vec<u8>>, IdentityError> {
        self.secret
            .to_pkcs8_der()
            .map(|doc| Zeroizing::new(doc.as_bytes().to_vec()))
            .map_err(|_| IdentityError::Encode)
    }
}

impl fmt::Debug for Keypair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Keypair")
            .field("kind", &self.kind)
            .field("fingerprint", &self.fingerprint())
            .finish_non_exhaustive()
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(char::from(DIGITS[usize::from(b >> 4)]));
        out.push(char::from(DIGITS[usize::from(b & 0x0f)]));
    }
    out
}

fn unhex32(s: &str) -> Option<[u8; 32]> {
    let bytes = s.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let nibble = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let mut out = [0u8; 32];
    let (pairs, _) = bytes.as_chunks::<2>();
    for (slot, &[hi, lo]) in out.iter_mut().zip(pairs) {
        *slot = (nibble(hi)? << 4) | nibble(lo)?;
    }
    Some(out)
}
