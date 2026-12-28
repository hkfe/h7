#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_identity::{IdentityError, KeyKind, Keypair, PublicKey, SIGNATURE_LEN};

fn node() -> Keypair {
    Keypair::from_seed(KeyKind::Node, &[7u8; 32])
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

/// A signature verifies only for its own message, its own key and its
/// exact bytes.
#[test]
fn signature_verification() {
    let kp = node();
    let other = Keypair::from_seed(KeyKind::Node, &[8u8; 32]).public();
    let sig = kp.sign(b"hello");
    let mut flipped = sig;
    flipped[10] ^= 1;
    let zeros = [0u8; SIGNATURE_LEN];
    let long = [sig.as_slice(), &[0u8][..]].concat();
    // (name, message, signature, key, verifies?)
    type Row<'a> = (&'a str, &'a [u8], &'a [u8], &'a PublicKey, bool);
    let rows: &[Row] = &[
        (
            "its own message and key",
            b"hello",
            &sig,
            &kp.public(),
            true,
        ),
        ("a changed message", b"hellp", &sig, &kp.public(), false),
        ("another key", b"hello", &sig, &other, false),
        (
            "a truncated signature",
            b"hello",
            &sig[..10],
            &kp.public(),
            false,
        ),
        (
            "one byte short",
            b"hello",
            &sig[..SIGNATURE_LEN - 1],
            &kp.public(),
            false,
        ),
        ("one byte long", b"hello", &long, &kp.public(), false),
        ("an empty signature", b"hello", &[], &kp.public(), false),
        ("one flipped bit", b"hello", &flipped, &kp.public(), false),
        ("all zeros", b"hello", &zeros, &kp.public(), false),
    ];
    for (name, msg, sig, key, ok) in rows {
        match key.verify(msg, sig) {
            Ok(()) => assert!(*ok, "{name}: verified"),
            Err(IdentityError::BadSignature) => assert!(!*ok, "{name}: refused"),
            Err(e) => panic!("{name}: {e}"),
        }
    }
}

/// Each encoding refuses the identity point (small order, so no signature
/// verifies under it) and still reads a real key.
#[test]
fn weak_public_keys_are_refused() {
    // Ed25519 SubjectPublicKeyInfo prefix; the 32 key bytes follow.
    const SPKI: [u8; 12] = [
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    type Parse = fn(&[u8; 32]) -> Result<PublicKey, IdentityError>;
    let rows: &[(&str, Parse)] = &[
        ("bytes", |b| PublicKey::from_bytes(b)),
        ("hex", |b| {
            PublicKey::from_hex(&b.iter().map(|x| format!("{x:02x}")).collect::<String>())
        }),
        ("spki", |b| {
            PublicKey::from_spki_der(&[&SPKI[..], &b[..]].concat())
        }),
    ];
    let mut weak = [0u8; 32];
    weak[0] = 1;
    let real = node().public();
    for (name, parse) in rows {
        assert!(
            matches!(parse(&weak), Err(IdentityError::BadPublicKey)),
            "{name}: weak key accepted"
        );
        assert_eq!(parse(&real.to_bytes()).unwrap(), real, "{name}: real key");
    }
}

/// Malformed encodings of a real key are refused, never read as some
/// other key.
#[test]
fn malformed_public_key_encodings_are_refused() {
    let hex = node().public().to_hex();
    let der = node().public().spki_der().unwrap();
    let upper = hex.to_uppercase();
    let non_hex = format!("zz{}", &hex[2..]);
    let long = format!("{hex}00");
    let short = hex[..62].to_owned();
    let non_ascii = format!("\u{e9}{}", &hex[2..]);
    for (name, text) in [
        ("upper-case hex", upper.as_str()),
        ("non-hex", non_hex.as_str()),
        ("too long", long.as_str()),
        ("one byte short", short.as_str()),
        ("non-ASCII", non_ascii.as_str()),
        ("empty", ""),
    ] {
        assert!(
            matches!(PublicKey::from_hex(text), Err(IdentityError::BadPublicKey)),
            "hex {name}: accepted"
        );
    }
    let der_short = der[..der.len() - 1].to_vec();
    let mut der_long = der.clone();
    der_long.push(0);
    for (name, bytes) in [
        ("empty", &[][..]),
        ("empty sequence", &[0x30, 0x00][..]),
        ("one byte short", der_short.as_slice()),
        ("trailing byte", der_long.as_slice()),
    ] {
        assert!(
            matches!(
                PublicKey::from_spki_der(bytes),
                Err(IdentityError::BadPublicKey)
            ),
            "der {name}: accepted"
        );
    }
}
