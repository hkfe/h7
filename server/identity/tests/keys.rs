#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_identity::{KeyKind, Keypair, PublicKey, SIGNATURE_LEN};

fn node() -> Keypair {
    Keypair::from_seed(KeyKind::Node, &[7u8; 32])
}

#[test]
fn a_signature_verifies_and_a_changed_message_does_not() {
    let kp = node();
    let sig = kp.sign(b"hello");
    assert_eq!(sig.len(), SIGNATURE_LEN);
    kp.public().verify(b"hello", &sig).unwrap();
    assert!(kp.public().verify(b"hellp", &sig).is_err());
    assert!(kp.public().verify(b"hello", &sig[..10]).is_err());
}

#[test]
fn the_fingerprint_is_stable_and_32_hex_chars() {
    let a = node().fingerprint();
    let b = node().fingerprint();
    assert_eq!(a, b);
    let shown = a.to_string();
    assert_eq!(shown.len(), 32);
    assert!(
        shown
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
    assert_ne!(
        a,
        Keypair::from_seed(KeyKind::Node, &[8u8; 32]).fingerprint()
    );
}

#[test]
fn public_keys_round_trip_through_bytes_hex_and_spki() {
    let pk = node().public();
    assert_eq!(PublicKey::from_bytes(&pk.to_bytes()).unwrap(), pk);
    assert_eq!(PublicKey::from_hex(&pk.to_hex()).unwrap(), pk);
    let der = pk.spki_der().unwrap();
    assert_eq!(der.len(), 44, "ed25519 SubjectPublicKeyInfo is 44 bytes");
    assert_eq!(PublicKey::from_spki_der(&der).unwrap(), pk);
    assert!(PublicKey::from_hex("zz").is_err());
}

#[test]
fn pkcs8_der_round_trips_to_the_same_key() {
    use ed25519_dalek::pkcs8::DecodePrivateKey;
    let kp = node();
    let der = kp.pkcs8_der().unwrap();
    let back = ed25519_dalek::SigningKey::from_pkcs8_der(&der).unwrap();
    assert_eq!(back.verifying_key().to_bytes(), kp.public().to_bytes());
}

#[test]
fn debug_never_shows_the_secret() {
    let kp = node();
    let shown = format!("{kp:?}");
    let seed_hex: String = kp.seed().iter().map(|b| format!("{b:02x}")).collect();
    assert!(!shown.contains(&seed_hex));
    assert!(shown.contains(&kp.fingerprint().to_string()));
}

#[test]
fn generated_keys_differ() {
    let a = Keypair::generate(KeyKind::Agent).unwrap();
    let b = Keypair::generate(KeyKind::Agent).unwrap();
    assert_ne!(a.public(), b.public());
    assert_eq!(a.kind(), KeyKind::Agent);
}

#[test]
fn kinds_parse_their_names() {
    for kind in KeyKind::ALL {
        assert_eq!(KeyKind::parse(kind.name()), Some(kind));
    }
    assert_eq!(KeyKind::parse("robot"), None);
}
