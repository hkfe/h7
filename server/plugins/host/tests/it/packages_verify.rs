#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_plugins_host::packages::index::Build;
use h7_plugins_host::packages::keys::{self, Keys, Tier};
use h7_plugins_host::packages::{build_message, verify};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use semver::Version;
use sha2::{Digest, Sha256};

fn signed(tier: Tier, key_tiers: &str) -> (Keys, Build, Vec<u8>) {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let keys = Keys::parse(&format!(
        "[[key]]\nid = \"test\"\npublic = \"{}\"\ntiers = [{key_tiers}]\nindex = true\n",
        keys::to_hex(pair.public_key().as_ref())
    ))
    .unwrap();
    let bytes = b"tarball bytes".to_vec();
    let sha = keys::to_hex(&Sha256::digest(&bytes));
    let mut build: Build = serde_json::from_value(serde_json::json!({
        "tier": tier.as_str(), "sha256": sha, "key": "test", "signature": ""
    }))
    .unwrap();
    let msg = build_message("demo", &Version::new(1, 0, 0), &build, &sha);
    build.signature = keys::to_hex(pair.sign(msg.as_bytes()).as_ref());
    (keys, build, bytes)
}

#[test]
fn a_signed_build_verifies() {
    let (keys, build, bytes) = signed(Tier::Community, "\"community\"");
    verify(&keys, "demo", &Version::new(1, 0, 0), &build, &bytes).unwrap();
}

#[test]
fn a_changed_byte_a_wrong_name_or_a_tier_the_key_cannot_sign_is_refused() {
    let (keys, build, mut bytes) = signed(Tier::Community, "\"community\"");
    assert!(
        verify(&keys, "other", &Version::new(1, 0, 0), &build, &bytes)
            .unwrap_err()
            .contains("h7/registry_signature")
    );
    bytes[0] ^= 1;
    assert!(
        verify(&keys, "demo", &Version::new(1, 0, 0), &build, &bytes)
            .unwrap_err()
            .contains("hash")
    );
    let (keys, build, bytes) = signed(Tier::Official, "\"community\"");
    assert!(
        verify(&keys, "demo", &Version::new(1, 0, 0), &build, &bytes)
            .unwrap_err()
            .contains("tier")
    );
}
