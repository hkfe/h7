#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

//! A signed plugin registry in a temp folder, served through `Folder`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use h7_plugins_host::packages::index::INDEX_CONTEXT;
use h7_plugins_host::packages::keys::{Keys, to_hex};
use h7_plugins_host::packages::revoked::CONTEXT as FEED_CONTEXT;
use h7_plugins_host::packages::tarball;
use ring::signature::{Ed25519KeyPair, KeyPair};
use sha2::{Digest, Sha256};

pub struct Registry {
    dir: PathBuf,
    key: Ed25519KeyPair,
    plugins: BTreeMap<String, serde_json::Value>,
}

impl Registry {
    pub fn new(dir: &Path) -> Registry {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
        Registry {
            dir: dir.to_path_buf(),
            key: Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap(),
            plugins: BTreeMap::new(),
        }
    }

    /// A registry whose key comes from `seed`: two registries with one
    /// seed trust each other's signatures.
    pub fn seeded(dir: &Path, seed: [u8; 32]) -> Registry {
        Registry {
            dir: dir.to_path_buf(),
            key: Ed25519KeyPair::from_seed_unchecked(&seed).unwrap(),
            plugins: BTreeMap::new(),
        }
    }

    /// One community build of `name` at `version`, with `files` packed.
    pub fn add(
        mut self,
        name: &str,
        version: &str,
        deps: &[(&str, &str)],
        files: &[(&str, String)],
    ) -> Registry {
        let files: Vec<(&str, &[u8])> = files.iter().map(|(p, b)| (*p, b.as_bytes())).collect();
        // `pack` already gzips.
        let gz = tarball::pack(&files).unwrap();
        let sha = to_hex(&Sha256::digest(&gz));
        std::fs::create_dir_all(self.dir.join("builds")).unwrap();
        std::fs::write(self.dir.join(format!("builds/{sha}.tar.gz")), &gz).unwrap();
        // `build_message`'s format.
        let message = format!("h7-build\n{name}\n{version}\ncommunity\n{sha}\n");
        let signature = to_hex(self.key.sign(message.as_bytes()).as_ref());
        let deps: serde_json::Map<String, serde_json::Value> = deps
            .iter()
            .map(|(n, r)| (n.to_string(), (*r).into()))
            .collect();
        let build = serde_json::json!({
            "tier": "community", "sha256": sha, "key": "test",
            "signature": signature, "dependencies": deps,
        });
        let entry = self
            .plugins
            .entry(name.into())
            .or_insert_with(|| serde_json::json!({ "versions": {} }));
        entry["versions"][version] = build;
        self
    }

    /// The sha256 of the build of `name` at `version`.
    pub fn sha(&self, name: &str, version: &str) -> String {
        self.plugins[name]["versions"][version]["sha256"]
            .as_str()
            .unwrap()
            .to_string()
    }

    /// Marks `name` as not starting from H7 `from` on, with `reason`, as
    /// the registry's `incompatible` and `reason` do.
    pub fn incompatible(mut self, name: &str, from: &str, reason: &str) -> Registry {
        let entry = self
            .plugins
            .entry(name.into())
            .or_insert_with(|| serde_json::json!({ "versions": {} }));
        entry["incompatible"] = serde_json::json!(from);
        entry["reason"] = serde_json::json!(reason);
        self
    }

    /// Writes marketplace.json and its detached signature; returns the keys that
    /// trust it. Can be called again after more `add`s (same key).
    pub fn write(&self) -> Keys {
        let index =
            serde_json::to_vec(&serde_json::json!({ "format": 3, "plugins": self.plugins }))
                .unwrap();
        let mut message = INDEX_CONTEXT.to_vec();
        message.extend_from_slice(&index);
        let sig = serde_json::json!({
            "key": "test", "signature": to_hex(self.key.sign(&message).as_ref()),
        });
        std::fs::create_dir_all(&self.dir).unwrap();
        std::fs::write(self.dir.join("marketplace.json"), &index).unwrap();
        std::fs::write(
            self.dir.join("marketplace.json.sig"),
            serde_json::to_vec(&sig).unwrap(),
        )
        .unwrap();
        let public = to_hex(self.key.public_key().as_ref());
        Keys::parse(&format!(
            "[[key]]\nid = \"test\"\npublic = \"{public}\"\ntiers = [\"community\"]\nindex = true\n"
        ))
        .unwrap()
    }
}

impl Registry {
    /// revoked.json with `seq`, `expires` and `entries`, and its signature
    /// as the publish job makes it (plugin API v3 spec 17.4).
    fn feed_files(
        &self,
        seq: u64,
        expires: &str,
        entries: serde_json::Value,
    ) -> (Vec<u8>, Vec<u8>) {
        let bytes = serde_json::to_vec(&serde_json::json!({
            "format": 1, "seq": seq, "published": "2026-12-30T06:17:00Z",
            "expires": expires, "entries": entries,
        }))
        .unwrap();
        let mut message = FEED_CONTEXT.to_vec();
        message.extend_from_slice(&bytes);
        let sig = serde_json::json!({
            "key": "test", "signature": to_hex(self.key.sign(&message).as_ref()),
        });
        (bytes, serde_json::to_vec(&sig).unwrap())
    }

    fn put_feed(&self, bytes: &[u8], sig: &[u8]) {
        std::fs::create_dir_all(&self.dir).unwrap();
        std::fs::write(self.dir.join("revoked.json"), bytes).unwrap();
        std::fs::write(self.dir.join("revoked.json.sig"), sig).unwrap();
    }

    /// Writes a signed revoked.json.
    pub fn feed(&self, seq: u64, expires: &str, entries: serde_json::Value) {
        let (bytes, sig) = self.feed_files(seq, expires, entries);
        self.put_feed(&bytes, &sig);
    }

    /// Writes a revoked.json one byte longer than what its signature covers.
    pub fn bad_feed(&self, seq: u64, expires: &str, entries: serde_json::Value) {
        let (mut bytes, sig) = self.feed_files(seq, expires, entries);
        bytes.push(b' ');
        self.put_feed(&bytes, &sig);
    }

    /// Takes revoked.json away, as an offline registry would.
    pub fn drop_feed(&self) {
        std::fs::remove_file(self.dir.join("revoked.json")).unwrap();
    }
}

/// Flips one byte of the build of `name` at `version`.
pub fn tamper(dir: &Path, name: &str, version: &str) {
    let index: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("marketplace.json")).unwrap()).unwrap();
    let sha = index["plugins"][name]["versions"][version]["sha256"]
        .as_str()
        .unwrap()
        .to_string();
    let path = dir.join(format!("builds/{sha}.tar.gz"));
    let mut bytes = std::fs::read(&path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(path, bytes).unwrap();
}
