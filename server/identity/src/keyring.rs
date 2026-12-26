//! Public keys this node knows, each with a kind and a petname:
//! `<H7_HOME>/identity/known.toml`. Petnames are what addresses show for
//! owner and node fingerprints; a raw-public-key link is accepted only
//! from a known key.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::store::{check_name, write_atomic};
use crate::{Fingerprint, IdentityError, KeyKind, PublicKey};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownKey {
    pub key: PublicKey,
    pub kind: KeyKind,
    pub petname: String,
}

#[derive(Debug)]
pub struct Keyring {
    path: PathBuf,
    keys: BTreeMap<Fingerprint, KnownKey>,
}

#[derive(Serialize, Deserialize, Default)]
struct KeyringFile {
    #[serde(default, rename = "key")]
    keys: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    petname: String,
    kind: String,
    public: String,
}

impl Keyring {
    pub fn open(home: &Path) -> Result<Keyring, IdentityError> {
        let path = home.join("identity").join("known.toml");
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(source) => return Err(IdentityError::Io { path, source }),
        };
        let file: KeyringFile = toml::from_str(&text).map_err(|e| IdentityError::BadKeyring {
            path: path.clone(),
            reason: e.message().to_owned(),
        })?;
        let mut ring = Keyring {
            path: path.clone(),
            keys: BTreeMap::new(),
        };
        for (n, entry) in file.keys.iter().enumerate() {
            // The petname is not checked yet, so it is quoted with escapes:
            // a hand-edited file must not put control characters in logs.
            let bad = |reason: &str| IdentityError::BadKeyring {
                path: path.clone(),
                reason: format!("key {} ({:?}): {reason}", n + 1, entry.petname),
            };
            check_name(&entry.petname).map_err(|_| bad("bad petname"))?;
            let kind = KeyKind::parse(&entry.kind).ok_or_else(|| bad("unknown kind"))?;
            let key = PublicKey::from_hex(&entry.public).map_err(|_| bad("bad public key"))?;
            if ring.get(&key.fingerprint()).is_some() {
                return Err(bad("key listed twice"));
            }
            ring.add(key, kind, &entry.petname).map_err(|e| match e {
                IdentityError::PetnameTaken(_) => bad("petname already names another key"),
                other => bad(&other.to_string()),
            })?;
        }
        Ok(ring)
    }

    /// Adds or renames a key. A petname names at most one key per kind; a
    /// known key keeps its kind (remove it first to change that).
    pub fn add(
        &mut self,
        key: PublicKey,
        kind: KeyKind,
        petname: &str,
    ) -> Result<(), IdentityError> {
        check_name(petname)?;
        if let Some(known) = self.keys.get(&key.fingerprint())
            && known.kind != kind
        {
            return Err(IdentityError::KeyKindChanged(known.petname.clone()));
        }
        if let Some(other) = self.by_petname(kind, petname)
            && other.key != key
        {
            return Err(IdentityError::PetnameTaken(petname.to_owned()));
        }
        self.keys.insert(
            key.fingerprint(),
            KnownKey {
                key,
                kind,
                petname: petname.to_owned(),
            },
        );
        Ok(())
    }

    pub fn remove(&mut self, fingerprint: &Fingerprint) -> bool {
        self.keys.remove(fingerprint).is_some()
    }

    pub fn get(&self, fingerprint: &Fingerprint) -> Option<&KnownKey> {
        self.keys.get(fingerprint)
    }

    pub fn by_petname(&self, kind: KeyKind, petname: &str) -> Option<&KnownKey> {
        self.keys
            .values()
            .find(|k| k.kind == kind && k.petname == petname)
    }

    pub fn contains(&self, key: &PublicKey) -> bool {
        self.keys
            .get(&key.fingerprint())
            .is_some_and(|known| known.key == *key)
    }

    pub fn of_kind(&self, kind: KeyKind) -> impl Iterator<Item = &KnownKey> {
        self.keys.values().filter(move |k| k.kind == kind)
    }

    pub fn save(&self) -> Result<(), IdentityError> {
        let file = KeyringFile {
            keys: self
                .keys
                .values()
                .map(|k| Entry {
                    petname: k.petname.clone(),
                    kind: k.kind.name().to_owned(),
                    public: k.key.to_hex(),
                })
                .collect(),
        };
        let text = toml::to_string(&file).map_err(|e| IdentityError::BadKeyring {
            path: self.path.clone(),
            reason: e.to_string(),
        })?;
        // Owner-only: the Warden admits peer links by this file, so it is a
        // trust anchor like the key files.
        write_atomic(&self.path, text.as_bytes(), true)
    }
}
