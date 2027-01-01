//! The public keys H7 trusts for registry builds (spec §9.1), from
//! `keys.toml` in this binary. Each key names the tiers it may sign; a
//! build whose claimed tier its key may not sign is refused, and so is
//! anything signed by a revoked key. A key compromise ships as a point
//! release that marks the key `revoked`.

use serde::{Deserialize, Serialize};

/// A registry tier. Unverified is not one: it is a local folder, never
/// from the index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Official,
    Verified,
    Community,
}

impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Tier::Official => "official",
            Tier::Verified => "verified",
            Tier::Community => "community",
        }
    }
}

/// One trusted key.
#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    pub id: String,
    /// The raw 32-byte ed25519 public key.
    pub public: [u8; 32],
    /// The tiers it may sign builds for.
    pub tiers: Vec<Tier>,
    /// It may sign the index as a whole.
    pub index: bool,
    pub revoked: bool,
}

/// The trusted keys.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Keys {
    pub keys: Vec<Key>,
}

/// The keys this binary ships. Empty until the release and CI keys exist
/// (plan M9.3): every registry install is refused until then.
pub const EMBEDDED: &str = include_str!("keys.toml");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    key: Vec<RawKey>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawKey {
    id: String,
    public: String,
    #[serde(default)]
    tiers: Vec<Tier>,
    #[serde(default)]
    index: bool,
    #[serde(default)]
    revoked: bool,
}

impl Keys {
    /// The keys in [`EMBEDDED`].
    // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
    pub fn embedded() -> Result<Keys, String> {
        Keys::parse(EMBEDDED)
    }

    /// Reads a `keys.toml`.
    // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
    pub fn parse(text: &str) -> Result<Keys, String> {
        // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
        let file: File = toml::from_str(text).map_err(|e| format!("keys.toml: {e}"))?;
        let mut keys = Vec::new();
        for raw in file.key {
            let bytes = from_hex(&raw.public)
                // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
                .ok_or_else(|| format!("keys.toml: key {} is not hex", raw.id))?;
            let public: [u8; 32] = (bytes.try_into())
                // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
                .map_err(|_| format!("keys.toml: key {} is not 32 bytes", raw.id))?;
            if keys.iter().any(|k: &Key| k.id == raw.id) {
                // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
                return Err(format!("keys.toml: key {} is listed twice", raw.id));
            }
            keys.push(Key {
                id: raw.id,
                public,
                tiers: raw.tiers,
                index: raw.index,
                revoked: raw.revoked,
            });
        }
        Ok(Keys { keys })
    }

    /// The key `id`, unless it is revoked.
    pub fn usable(&self, id: &str) -> Option<&Key> {
        self.keys.iter().find(|k| k.id == id && !k.revoked)
    }
}

/// Whether `signature` (64 bytes) is `key`'s ed25519 signature of
/// `message`.
pub fn signed_by(key: &Key, message: &[u8], signature: &[u8]) -> bool {
    use ring::signature::{ED25519, UnparsedPublicKey};
    UnparsedPublicKey::new(&ED25519, key.public)
        .verify(message, signature)
        .is_ok()
}

/// A whole-file signature, `<file>.sig`: `{ "key": "<id>", "signature": "<hex>" }`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Detached {
    key: String,
    signature: String,
}

/// Why a file signed whole does not verify.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unsigned {
    #[error("its signature file is malformed")]
    Malformed,
    #[error("key {0} is not trusted")]
    Untrusted(String),
    #[error("key {0} may not sign the index")]
    NotIndex(String),
    #[error("the signature is not hex")]
    NotHex,
    #[error("the signature does not match")]
    Mismatch,
}

/// Checks `bytes` against its detached signature `sig`, made over
/// `context` then the bytes by a key that may sign the index. The
/// revocation feed is signed this way (plugin API v3 spec 17.4).
pub fn detached(keys: &Keys, context: &[u8], bytes: &[u8], sig: &[u8]) -> Result<(), Unsigned> {
    let detached: Detached = serde_json::from_slice(sig).map_err(|_| Unsigned::Malformed)?;
    let key = (keys.usable(&detached.key)).ok_or(Unsigned::Untrusted(detached.key.clone()))?;
    if !key.index {
        return Err(Unsigned::NotIndex(detached.key));
    }
    let signature = from_hex(&detached.signature).ok_or(Unsigned::NotHex)?;
    let mut message = context.to_vec();
    message.extend_from_slice(bytes);
    if !signed_by(key, &message, &signature) {
        return Err(Unsigned::Mismatch);
    }
    Ok(())
}

/// Lowercase or uppercase hex to bytes; `None` for anything else.
pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let digit = |b: u8| (b as char).to_digit(16);
    (text.as_bytes().chunks(2))
        .map(|pair| Some((digit(pair[0])? * 16 + digit(pair[1])?) as u8))
        .collect()
}

/// Bytes as lowercase hex.
pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_shipped_file_parses() {
        Keys::embedded().unwrap();
    }

    /// The split docs/contributing/releasing.md sets: the offline release key signs Official
    /// builds only, and the CI key (a GitHub secret) never may, so a leaked
    /// CI key cannot publish an Official build.
    #[test]
    fn the_shipped_keys_keep_release_and_ci_apart() {
        for key in Keys::embedded().unwrap().keys {
            if key.tiers.contains(&Tier::Official) {
                assert_eq!(key.tiers, [Tier::Official], "{}", key.id);
                assert!(!key.index, "{} signs Official builds and the index", key.id);
            }
        }
    }

    #[test]
    fn keys_parse_and_revoked_ones_are_not_usable() {
        let a = "11".repeat(32);
        let keys = Keys::parse(&format!(
            "[[key]]\nid = \"ci\"\npublic = \"{a}\"\ntiers = [\"community\", \"verified\"]\nindex = true\n\
             [[key]]\nid = \"old\"\npublic = \"{a}\"\ntiers = [\"official\"]\nrevoked = true\n"
        ))
        .unwrap();
        assert_eq!(keys.keys.len(), 2);
        assert_eq!(keys.keys[0].tiers, [Tier::Community, Tier::Verified]);
        assert!(keys.usable("ci").is_some_and(|k| k.index));
        assert!(keys.usable("old").is_none());
        assert!(keys.usable("nope").is_none());
    }

    #[test]
    fn bad_keys_are_refused() {
        let short = "[[key]]\nid = \"a\"\npublic = \"abcd\"\n";
        assert!(Keys::parse(short).unwrap_err().contains("32 bytes"));
        let not_hex = format!("[[key]]\nid = \"a\"\npublic = \"{}\"\n", "zz".repeat(32));
        assert!(Keys::parse(&not_hex).unwrap_err().contains("not hex"));
        let twice = format!(
            "[[key]]\nid = \"a\"\npublic = \"{0}\"\n[[key]]\nid = \"a\"\npublic = \"{0}\"\n",
            "00".repeat(32)
        );
        assert!(Keys::parse(&twice).unwrap_err().contains("twice"));
        let tier = format!(
            "[[key]]\nid = \"a\"\npublic = \"{}\"\ntiers = [\"unverified\"]\n",
            "00".repeat(32)
        );
        assert!(Keys::parse(&tier).is_err());
    }

    #[test]
    fn hex_round_trips() {
        assert_eq!(from_hex("00ffA0").unwrap(), [0, 255, 160]);
        assert_eq!(to_hex(&[0, 255, 160]), "00ffa0");
        assert!(from_hex("abc").is_none());
        assert!(from_hex("gg").is_none());
    }
}
