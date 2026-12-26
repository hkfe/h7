//! Security tests for Biscuit grants: forged, tampered, re-signed,
//! expired, oversized, replayed and malformed tokens. Each case asserts
//! the exact `GrantError` the verifier must give, and that no input makes
//! `verify` panic or take more than a second.
//!
//! Report: notes/test-security/grant-forgery.md (finding ids SEC-grant-forgery-NN).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use biscuit_auth::builder::{Term, fact, string};
use biscuit_auth::{Algorithm, Biscuit, BlockBuilder, PrivateKey, UnverifiedBiscuit};
use h7_identity::{
    CONTEXT_PREFIX, GrantError, GrantToken, KeyKind, Keypair, Keyring, Level, Limits, LimitsError,
    MAX_BLOCKS, MAX_GRANT_BYTES, Tools, TrustedIssuers, VerifiedGrant, WorkspaceScope, attenuate,
    biscuit_public, encode_context, grant_ref, mint, root_key_id, verify,
};
use proptest::prelude::*;
use support::OWNER;

const NOW: u64 = 500;
const EXPIRY: u64 = 1_000;
/// Spec of this track: no verify may take longer than this.
const MAX_VERIFY: Duration = Duration::from_secs(1);

// ---------------------------------------------------------------- setup

fn issuer() -> Keypair {
    Keypair::from_seed(KeyKind::Node, &[1; 32])
}

fn trusted() -> TrustedIssuers {
    let mut t = TrustedIssuers::new();
    t.trust(issuer().public());
    t
}

fn base() -> Limits {
    Limits {
        owner: OWNER.into(),
        tools: Tools::All,
        workspace: Some(WorkspaceScope::new("ws://you/laptop/h7", "", false).unwrap()),
        token_budget: Some(10_000),
        wall_budget_ms: Some(60_000),
        concurrency: Some(4),
        isolation: Level::I0,
        expires_at: EXPIRY,
    }
}

fn narrow() -> Limits {
    let mut l = base();
    l.tools = Tools::only(["Read"]);
    l.isolation = Level::I1;
    l.token_budget = Some(100);
    l
}

fn narrower() -> Limits {
    let mut l = narrow();
    l.token_budget = Some(10);
    l.concurrency = Some(1);
    l.expires_at = 900;
    l
}

fn bpriv(kp: &Keypair) -> PrivateKey {
    PrivateKey::from_bytes(kp.seed().as_slice(), Algorithm::Ed25519).unwrap()
}

fn root() -> biscuit_auth::PublicKey {
    biscuit_public(&issuer().public()).unwrap()
}

fn minted() -> GrantToken {
    mint(&issuer(), &base()).unwrap()
}

fn child() -> GrantToken {
    attenuate(&minted(), &trusted(), &narrow(), NOW).unwrap()
}

fn grandchild() -> GrantToken {
    attenuate(&child(), &trusted(), &narrower(), NOW).unwrap()
}

fn hand_append(bytes: &[u8], block: BlockBuilder) -> Vec<u8> {
    let parsed = Biscuit::from(bytes, root()).unwrap();
    parsed.append(block).unwrap().to_vec().unwrap()
}

fn ctx_block(limits: &Limits) -> BlockBuilder {
    BlockBuilder::new().context(encode_context(limits).unwrap())
}

/// Verifies under a panic guard and a clock: a panic or a slow verify
/// fails the test with the case name.
fn verify_timed(
    name: &str,
    bytes: &[u8],
    t: &TrustedIssuers,
    now: u64,
) -> Result<VerifiedGrant, GrantError> {
    let start = Instant::now();
    let out = catch_unwind(AssertUnwindSafe(|| verify(bytes, t, now)));
    let took = start.elapsed();
    let bulk = ["flip-", "trunc-", "ins-", "del-", "corpus-"]
        .iter()
        .any(|p| name.starts_with(p));
    if !bulk || took >= Duration::from_millis(5) {
        println!(
            "verify-time {name}: {} us ({} bytes)",
            took.as_micros(),
            bytes.len()
        );
    }
    match out {
        Ok(r) => {
            assert!(took < MAX_VERIFY, "{name}: verify took {took:?}");
            r
        }
        Err(_) => panic!("{name}: verify panicked"),
    }
}

fn is_invalid(r: &Result<VerifiedGrant, GrantError>) -> bool {
    matches!(r, Err(GrantError::Invalid(_)))
}

// ------------------------------------------------- raw protobuf surgery
//
// Biscuit's container is protobuf: Biscuit { 1 rootKeyId varint, 2
// authority SignedBlock, 3 repeated SignedBlock, 4 Proof }. SignedBlock {
// 1 block, 2 nextKey PublicKey { 1 algorithm, 2 key }, 3 signature, 4
// externalSignature, 5 version }. Proof { 1 nextSecret | 2 finalSignature }.
// A small hand codec keeps these tests free of extra dependencies.

mod pb {
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum V {
        Varint(u64),
        Len(Vec<u8>),
        I64([u8; 8]),
        I32([u8; 4]),
    }

    pub type Msg = Vec<(u32, V)>;

    fn varint(b: &[u8], i: &mut usize) -> Option<u64> {
        let mut x = 0u64;
        let mut shift = 0u32;
        loop {
            let c = *b.get(*i)?;
            *i += 1;
            x |= u64::from(c & 0x7f) << shift;
            if c < 0x80 {
                return Some(x);
            }
            shift += 7;
            if shift > 63 {
                return None;
            }
        }
    }

    pub fn decode(b: &[u8]) -> Option<Msg> {
        let mut i = 0;
        let mut out = Vec::new();
        while i < b.len() {
            let key = varint(b, &mut i)?;
            let field = u32::try_from(key >> 3).ok()?;
            let v = match key & 7 {
                0 => V::Varint(varint(b, &mut i)?),
                1 => {
                    let s = b.get(i..i + 8)?;
                    i += 8;
                    V::I64(s.try_into().ok()?)
                }
                2 => {
                    let n = usize::try_from(varint(b, &mut i)?).ok()?;
                    let s = b.get(i..i.checked_add(n)?)?;
                    i += n;
                    V::Len(s.to_vec())
                }
                5 => {
                    let s = b.get(i..i + 4)?;
                    i += 4;
                    V::I32(s.try_into().ok()?)
                }
                _ => return None,
            };
            out.push((field, v));
        }
        Some(out)
    }

    fn put_varint(out: &mut Vec<u8>, mut x: u64) {
        loop {
            let c = (x & 0x7f) as u8;
            x >>= 7;
            if x == 0 {
                out.push(c);
                return;
            }
            out.push(c | 0x80);
        }
    }

    pub fn encode(m: &Msg) -> Vec<u8> {
        let mut out = Vec::new();
        for (field, v) in m {
            let wire = match v {
                V::Varint(_) => 0,
                V::I64(_) => 1,
                V::Len(_) => 2,
                V::I32(_) => 5,
            };
            put_varint(&mut out, (u64::from(*field) << 3) | wire);
            match v {
                V::Varint(x) => put_varint(&mut out, *x),
                V::I64(b) => out.extend_from_slice(b),
                V::I32(b) => out.extend_from_slice(b),
                V::Len(b) => {
                    put_varint(&mut out, b.len() as u64);
                    out.extend_from_slice(b);
                }
            }
        }
        out
    }

    pub fn bytes(m: &Msg, field: u32) -> Vec<Vec<u8>> {
        m.iter()
            .filter_map(|(f, v)| match v {
                V::Len(b) if *f == field => Some(b.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn one(m: &Msg, field: u32) -> Vec<u8> {
        bytes(m, field).into_iter().next().expect("field present")
    }

    pub fn replace(m: &Msg, field: u32, val: Vec<u8>) -> Msg {
        m.iter()
            .map(|(f, v)| {
                if *f == field {
                    (*f, V::Len(val.clone()))
                } else {
                    (*f, v.clone())
                }
            })
            .collect()
    }
}

#[derive(Clone, Debug)]
struct Parts {
    root_key_id: Option<u64>,
    authority: Vec<u8>,
    blocks: Vec<Vec<u8>>,
    proof: Vec<u8>,
}

fn split(bytes: &[u8]) -> Parts {
    let m = pb::decode(bytes).expect("a token is protobuf");
    let root_key_id = m.iter().find_map(|(f, v)| match v {
        pb::V::Varint(x) if *f == 1 => Some(*x),
        _ => None,
    });
    Parts {
        root_key_id,
        authority: pb::one(&m, 2),
        blocks: pb::bytes(&m, 3),
        proof: pb::one(&m, 4),
    }
}

fn join(p: &Parts) -> Vec<u8> {
    let mut m: pb::Msg = Vec::new();
    if let Some(id) = p.root_key_id {
        m.push((1, pb::V::Varint(id)));
    }
    m.push((2, pb::V::Len(p.authority.clone())));
    for b in &p.blocks {
        m.push((3, pb::V::Len(b.clone())));
    }
    m.push((4, pb::V::Len(p.proof.clone())));
    pb::encode(&m)
}

fn signed_block_sig(sb: &[u8]) -> Vec<u8> {
    pb::one(&pb::decode(sb).unwrap(), 3)
}

fn signed_block_data(sb: &[u8]) -> Vec<u8> {
    pb::one(&pb::decode(sb).unwrap(), 1)
}

fn with_sig(sb: &[u8], sig: Vec<u8>) -> Vec<u8> {
    pb::encode(&pb::replace(&pb::decode(sb).unwrap(), 3, sig))
}

fn with_next_key(sb: &[u8], key: [u8; 32]) -> Vec<u8> {
    let m = pb::decode(sb).unwrap();
    let pk = pb::decode(&pb::one(&m, 2)).unwrap();
    let pk = pb::replace(&pk, 2, key.to_vec());
    pb::encode(&pb::replace(&m, 2, pb::encode(&pk)))
}

/// A SignedBlock with its next key's algorithm number replaced.
fn with_next_key_algorithm(sb: &[u8], algorithm: u64) -> Vec<u8> {
    let m = pb::decode(sb).unwrap();
    let pk: pb::Msg = pb::decode(&pb::one(&m, 2))
        .unwrap()
        .into_iter()
        .map(|(f, v)| match v {
            pb::V::Varint(_) if f == 1 => (f, pb::V::Varint(algorithm)),
            other => (f, other),
        })
        .collect();
    pb::encode(&pb::replace(&m, 2, pb::encode(&pk)))
}

/// The ephemeral secret a holder carries for the last block's next key.
fn proof_secret(proof: &[u8]) -> [u8; 32] {
    let m = pb::decode(proof).unwrap();
    pb::one(&m, 1).try_into().expect("an ed25519 secret")
}

fn proof_from_secret(secret: [u8; 32]) -> Vec<u8> {
    pb::encode(&vec![(1, pb::V::Len(secret.to_vec()))])
}

#[test]
fn the_protobuf_helpers_round_trip_real_tokens() {
    for t in [minted(), child(), grandchild()] {
        let p = split(t.as_bytes());
        assert_eq!(join(&p), t.as_bytes(), "hand codec must be byte exact");
        assert_eq!(
            p.root_key_id,
            Some(u64::from(root_key_id(&issuer().public())))
        );
    }
}

// ------------------------------------------------------------- forged

#[test]
fn forged_by_an_untrusted_node_key_is_untrusted() {
    let stranger = Keypair::from_seed(KeyKind::Node, &[2; 32]);
    let token = mint(&stranger, &base()).unwrap();
    let r = verify_timed("forged-node", token.as_bytes(), &trusted(), NOW);
    assert_eq!(r, Err(GrantError::Untrusted));
    assert_eq!(
        attenuate(&token, &trusted(), &narrow(), NOW),
        Err(GrantError::Untrusted)
    );
}

#[test]
fn forged_by_a_client_key_is_untrusted() {
    let home = tempfile::tempdir().unwrap();
    let mut ring = Keyring::open(home.path()).unwrap();
    ring.add(issuer().public(), KeyKind::Node, "laptop")
        .unwrap();
    let client = Keypair::from_seed(KeyKind::Client, &[5; 32]);
    ring.add(client.public(), KeyKind::Client, "tui-1").unwrap();
    let t = TrustedIssuers::from_keyring(&ring);
    // `mint` takes any keypair; a client key's grant must still not verify.
    if let Ok(token) = mint(&client, &base()) {
        let r = verify_timed("forged-client", token.as_bytes(), &t, NOW);
        assert_eq!(r, Err(GrantError::Untrusted));
    }
    assert!(!t.is_trusted(&client.public()));
}

#[test]
fn forged_with_the_trusted_root_key_id_injected_is_untrusted() {
    let stranger = Keypair::from_seed(KeyKind::Node, &[3; 32]);
    let trusted_id = root_key_id(&issuer().public());
    // 1: the attacker sets the trusted id while building the token.
    let built = Biscuit::builder()
        .fact(fact("owner", &[string(OWNER)]))
        .unwrap()
        .root_key_id(trusted_id)
        .build(&bpriv(&stranger))
        .unwrap()
        .to_vec()
        .unwrap();
    let r = verify_timed("forged-injected-id-built", &built, &trusted(), NOW);
    assert_eq!(r, Err(GrantError::Untrusted));
    // 2: the id is outside the signatures, so rewriting it on a stranger's
    // real grant is the same attack.
    let mut p = split(mint(&stranger, &base()).unwrap().as_bytes());
    p.root_key_id = Some(u64::from(trusted_id));
    let r = verify_timed("forged-injected-id-rewritten", &join(&p), &trusted(), NOW);
    assert_eq!(r, Err(GrantError::Untrusted));
    // 3: no id at all.
    p.root_key_id = None;
    let r = verify_timed("forged-no-id", &join(&p), &trusted(), NOW);
    assert_eq!(r, Err(GrantError::Untrusted));
    // 4: a real grant of the trusted issuer with its id stripped.
    let mut p = split(minted().as_bytes());
    p.root_key_id = None;
    assert_eq!(
        verify(&join(&p), &trusted(), NOW),
        Err(GrantError::Untrusted)
    );
}

/// Birthday search for two node keys whose root key ids (32 bits) match.
fn colliding_pair() -> (Keypair, Keypair, u64) {
    let mut seen: HashMap<u32, [u8; 32]> = HashMap::new();
    for i in 0u64..(1 << 24) {
        let mut seed = [0x5a; 32];
        seed[..8].copy_from_slice(&i.to_le_bytes());
        let kp = Keypair::from_seed(KeyKind::Node, &seed);
        let id = root_key_id(&kp.public());
        if let Some(other) = seen.insert(id, seed) {
            return (Keypair::from_seed(KeyKind::Node, &other), kp, i + 1);
        }
    }
    panic!("no 32-bit collision in 2^24 keys");
}

#[test]
fn a_brute_forced_root_key_id_collision_is_untrusted() {
    let start = Instant::now();
    let (a, b, tries) = colliding_pair();
    println!(
        "root key id collision after {tries} keys in {:?}: id {:#010x}",
        start.elapsed(),
        root_key_id(&a.public())
    );
    assert_eq!(root_key_id(&a.public()), root_key_id(&b.public()));
    assert_ne!(a.public(), b.public());
    let mut t = TrustedIssuers::new();
    t.trust(a.public());
    let forged = mint(&b, &base()).unwrap();
    let r = verify_timed("forged-collision", forged.as_bytes(), &t, NOW);
    assert_eq!(
        r,
        Err(GrantError::Untrusted),
        "verified under the wrong key"
    );
    assert!(!t.is_trusted(&b.public()));
    // Both trusted: the first stays, the second key's grants are refused
    // (documented 1 in 2^32 behaviour), never accepted under the wrong key.
    t.trust(b.public());
    assert_eq!(t.len(), 1);
    assert!(t.is_trusted(&a.public()));
    assert!(!t.is_trusted(&b.public()));
    assert_eq!(
        verify(forged.as_bytes(), &t, NOW),
        Err(GrantError::Untrusted)
    );
    let good = mint(&a, &base()).unwrap();
    assert_eq!(verify(good.as_bytes(), &t, NOW).unwrap().effective, base());
}

// ------------------------------------------------------------ tampered

/// Every input that is not a real token: never Ok with other limits.
fn assert_refused_or_same(name: &str, bytes: &[u8], original: &VerifiedGrant) -> bool {
    match verify_timed(name, bytes, &trusted(), NOW) {
        Err(_) => true,
        Ok(v) => {
            assert_eq!(&v, original, "{name}: a mutation verified to other limits");
            false
        }
    }
}

fn corpus() -> &'static Vec<(Vec<u8>, VerifiedGrant)> {
    static CORPUS: OnceLock<Vec<(Vec<u8>, VerifiedGrant)>> = OnceLock::new();
    CORPUS.get_or_init(|| {
        let sealed = Biscuit::from(child().as_bytes(), root())
            .unwrap()
            .seal()
            .unwrap()
            .to_vec()
            .unwrap();
        let mut bare = base();
        bare.workspace = None;
        bare.tools = Tools::only(["Read", "Grep"]);
        let tokens = vec![
            minted().into_bytes(),
            child().into_bytes(),
            grandchild().into_bytes(),
            sealed,
            mint(&issuer(), &bare).unwrap().into_bytes(),
        ];
        tokens
            .into_iter()
            .map(|t| {
                let v = verify(&t, &trusted(), NOW).unwrap();
                (t, v)
            })
            .collect()
    })
}

#[test]
fn every_single_bit_flip_is_refused() {
    let mut accepted = 0usize;
    let mut tried = 0usize;
    for (n, (token, original)) in corpus().iter().enumerate() {
        for i in 0..token.len() {
            for bit in 0..8 {
                let mut m = token.clone();
                m[i] ^= 1 << bit;
                tried += 1;
                if !assert_refused_or_same(&format!("flip-{n}-{i}-{bit}"), &m, original) {
                    accepted += 1;
                    println!(
                        "bit flip accepted with the same limits: token {n} byte {i} bit {bit}"
                    );
                }
            }
        }
    }
    println!("single bit flips: {tried} tried, {accepted} accepted with the same limits");
    assert_eq!(accepted, 0, "a changed token must not verify");
}

#[test]
fn an_unknown_key_algorithm_number_is_refused() {
    // The algorithm number of a block's next key sits outside what the
    // signature covers, and Biscuit reads an unknown number as Ed25519:
    // without a canonical-encoding check the token verifies with other
    // bytes (and another grant_ref) but the same limits.
    for (n, (token, _)) in corpus().iter().enumerate() {
        let p = split(token);
        for algorithm in [3u64, 4, 16, 64, 1_000] {
            let authority = with_next_key_algorithm(&p.authority, algorithm);
            let m = join(&Parts {
                authority,
                ..p.clone()
            });
            assert_ne!(&m, token);
            let r = verify_timed(&format!("algorithm-{n}-{algorithm}"), &m, &trusted(), NOW);
            assert!(is_invalid(&r), "token {n} algorithm {algorithm}: {r:?}");
            for i in 0..p.blocks.len() {
                let mut blocks = p.blocks.clone();
                blocks[i] = with_next_key_algorithm(&blocks[i], algorithm);
                let m = join(&Parts {
                    blocks,
                    ..p.clone()
                });
                let r = verify(&m, &trusted(), NOW);
                assert!(
                    is_invalid(&r),
                    "token {n} block {i} algorithm {algorithm}: {r:?}"
                );
            }
        }
    }
}

#[test]
fn truncation_at_every_offset_is_refused() {
    for (n, (token, _)) in corpus().iter().enumerate() {
        for len in 0..token.len() {
            let r = verify_timed(&format!("trunc-{n}-{len}"), &token[..len], &trusted(), NOW);
            assert!(r.is_err(), "token {n} truncated to {len} verified");
        }
    }
}

#[test]
fn byte_insertion_and_deletion_at_every_offset_is_refused() {
    let mut accepted = 0usize;
    for (n, (token, original)) in corpus().iter().enumerate() {
        for i in 0..=token.len() {
            for b in [0x00u8, 0x01, 0x7f, 0x80, 0xff] {
                let mut m = token.clone();
                m.insert(i, b);
                if !assert_refused_or_same(&format!("ins-{n}-{i}-{b}"), &m, original) {
                    accepted += 1;
                    println!("insert accepted with same limits: token {n} at {i} byte {b:#04x}");
                }
            }
            if i < token.len() {
                let mut m = token.clone();
                m.remove(i);
                if !assert_refused_or_same(&format!("del-{n}-{i}"), &m, original) {
                    accepted += 1;
                    println!("delete accepted with same limits: token {n} at {i}");
                }
            }
        }
    }
    assert_eq!(accepted, 0, "a changed token must not verify");
}

#[derive(Clone, Debug)]
enum Mutation {
    Flip(usize, u8),
    Insert(usize, u8),
    Delete(usize),
    Overwrite(usize, u8),
    Truncate(usize),
}

fn arb_mutation() -> impl Strategy<Value = Mutation> {
    prop_oneof![
        (any::<usize>(), 0u8..8).prop_map(|(i, b)| Mutation::Flip(i, b)),
        (any::<usize>(), any::<u8>()).prop_map(|(i, b)| Mutation::Insert(i, b)),
        any::<usize>().prop_map(Mutation::Delete),
        (any::<usize>(), any::<u8>()).prop_map(|(i, b)| Mutation::Overwrite(i, b)),
        any::<usize>().prop_map(Mutation::Truncate),
    ]
}

fn apply(token: &[u8], muts: &[Mutation]) -> Vec<u8> {
    let mut m = token.to_vec();
    for mu in muts {
        let n = m.len().max(1);
        match *mu {
            Mutation::Flip(i, b) if !m.is_empty() => m[i % n] ^= 1 << b,
            Mutation::Insert(i, b) => m.insert(i % (m.len() + 1), b),
            Mutation::Delete(i) if !m.is_empty() => {
                m.remove(i % n);
            }
            Mutation::Overwrite(i, b) if !m.is_empty() => m[i % n] = b,
            Mutation::Truncate(i) => m.truncate(i % n),
            _ => {}
        }
    }
    m
}

fn prop_cases() -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2_048)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: prop_cases(),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn random_bit_flips_are_refused(which in 0usize..5, i in any::<usize>(), bit in 0u8..8) {
        let (token, _) = &corpus()[which];
        let mut m = token.clone();
        let at = i % m.len();
        m[at] ^= 1 << bit;
        let out = catch_unwind(AssertUnwindSafe(|| verify(&m, &trusted(), NOW)));
        prop_assert!(out.is_ok(), "panic at byte {at} bit {bit}");
        prop_assert!(out.unwrap().is_err(), "token {which} byte {at} bit {bit} verified");
    }

    #[test]
    fn random_mutations_never_verify_to_other_limits(
        which in 0usize..5,
        muts in prop::collection::vec(arb_mutation(), 1..8),
    ) {
        let (token, original) = &corpus()[which];
        let m = apply(token, &muts);
        let start = Instant::now();
        let out = catch_unwind(AssertUnwindSafe(|| verify(&m, &trusted(), NOW)));
        prop_assert!(start.elapsed() < MAX_VERIFY);
        prop_assert!(out.is_ok(), "panic on {muts:?}");
        match out.unwrap() {
            Err(_) => {}
            Ok(v) => {
                prop_assert_eq!(&m, token, "a changed token verified: {:?}", muts);
                prop_assert_eq!(&v, original);
            }
        }
    }
}

#[test]
fn swapped_reordered_or_duplicated_blocks_are_refused() {
    let p = split(grandchild().as_bytes());
    assert_eq!(p.blocks.len(), 2);
    let cases: Vec<(&str, Parts)> = vec![
        (
            "swap-b1-b2",
            Parts {
                blocks: vec![p.blocks[1].clone(), p.blocks[0].clone()],
                ..p.clone()
            },
        ),
        (
            "auth-as-block",
            Parts {
                authority: p.blocks[0].clone(),
                blocks: vec![p.authority.clone(), p.blocks[1].clone()],
                ..p.clone()
            },
        ),
        (
            "dup-b1",
            Parts {
                blocks: vec![p.blocks[0].clone(), p.blocks[0].clone()],
                ..p.clone()
            },
        ),
        (
            "drop-b1",
            Parts {
                blocks: vec![p.blocks[1].clone()],
                ..p.clone()
            },
        ),
        (
            "dup-b2",
            Parts {
                blocks: vec![
                    p.blocks[0].clone(),
                    p.blocks[1].clone(),
                    p.blocks[1].clone(),
                ],
                ..p.clone()
            },
        ),
        (
            "no-blocks",
            Parts {
                blocks: vec![],
                ..p.clone()
            },
        ),
    ];
    for (name, parts) in cases {
        let r = verify_timed(name, &join(&parts), &trusted(), NOW);
        assert!(r.is_err(), "{name} verified");
    }
}

#[test]
fn a_block_spliced_from_another_token_is_refused() {
    // Two siblings of one parent: drop C1's narrowing by splicing in C2's.
    let parent = minted();
    let c1 = attenuate(&parent, &trusted(), &narrow(), NOW).unwrap();
    let mut wide_tools = base();
    wide_tools.token_budget = Some(9_000);
    let c2 = attenuate(&parent, &trusted(), &wide_tools, NOW).unwrap();
    let p1 = split(c1.as_bytes());
    let p2 = split(c2.as_bytes());
    let swapped = Parts {
        blocks: vec![p2.blocks[0].clone()],
        ..p1.clone()
    };
    let r = verify_timed("splice-sibling-block", &join(&swapped), &trusted(), NOW);
    assert!(r.is_err());
    let appended = Parts {
        blocks: vec![p1.blocks[0].clone(), p2.blocks[0].clone()],
        ..p1.clone()
    };
    assert!(verify(&join(&appended), &trusted(), NOW).is_err());
    // A block from another issuer's chain.
    let stranger = Keypair::from_seed(KeyKind::Node, &[9; 32]);
    let mut t2 = trusted();
    t2.trust(stranger.public());
    let other = attenuate(&mint(&stranger, &base()).unwrap(), &t2, &narrow(), NOW).unwrap();
    let po = split(other.as_bytes());
    let foreign = Parts {
        blocks: vec![po.blocks[0].clone()],
        proof: po.proof.clone(),
        ..p1.clone()
    };
    assert!(verify(&join(&foreign), &t2, NOW).is_err());
    // Another chain's authority on this chain's blocks.
    let mixed = Parts {
        authority: po.authority.clone(),
        root_key_id: po.root_key_id,
        ..p1.clone()
    };
    assert!(verify(&join(&mixed), &t2, NOW).is_err());
}

#[test]
fn a_signature_from_another_chain_is_refused() {
    let parent = minted();
    let c1 = attenuate(&parent, &trusted(), &narrow(), NOW).unwrap();
    let c2 = attenuate(&parent, &trusted(), &narrower(), NOW).unwrap();
    let p1 = split(c1.as_bytes());
    let p2 = split(c2.as_bytes());
    let mixed = Parts {
        blocks: vec![with_sig(&p1.blocks[0], signed_block_sig(&p2.blocks[0]))],
        ..p1.clone()
    };
    let r = verify_timed("foreign-block-sig", &join(&mixed), &trusted(), NOW);
    assert!(is_invalid(&r), "{r:?}");
    // The authority signature of another grant from the same issuer.
    let other = mint(&issuer(), &narrow()).unwrap();
    let po = split(other.as_bytes());
    let mixed = Parts {
        authority: with_sig(&p1.authority, signed_block_sig(&po.authority)),
        ..p1.clone()
    };
    let r = verify_timed("foreign-authority-sig", &join(&mixed), &trusted(), NOW);
    assert_eq!(
        r,
        Err(GrantError::Untrusted),
        "the authority is not signed by a trusted key"
    );
}

#[test]
fn a_tampered_attenuation_block_is_invalid_not_untrusted() {
    // The authority holds, so the issuer is trusted: the coded error says
    // the chain is broken, not that the issuer is unknown.
    let p = split(child().as_bytes());
    let mut data = signed_block_data(&p.blocks[0]);
    let last = data.len() - 1;
    data[last] ^= 1;
    let block = pb::encode(&pb::replace(&pb::decode(&p.blocks[0]).unwrap(), 1, data));
    let r = verify_timed(
        "tampered-block-data",
        &join(&Parts {
            blocks: vec![block],
            ..p.clone()
        }),
        &trusted(),
        NOW,
    );
    assert!(is_invalid(&r), "{r:?}");
}

// ----------------------------------------------------------- re-signed

#[test]
fn authority_facts_re_signed_with_an_attacker_key_are_untrusted() {
    let source = UnverifiedBiscuit::from(minted().as_bytes())
        .unwrap()
        .print_block_source(0)
        .unwrap();
    let attacker = Keypair::from_seed(KeyKind::Node, &[66; 32]);
    for widen in [false, true] {
        let code = if widen {
            source.replace("token_budget(10000)", "token_budget(999999999)")
        } else {
            source.clone()
        };
        let forged = Biscuit::builder()
            .code(&code)
            .unwrap()
            .root_key_id(root_key_id(&issuer().public()))
            .build(&bpriv(&attacker))
            .unwrap()
            .to_vec()
            .unwrap();
        let r = verify_timed("resigned-authority", &forged, &trusted(), NOW);
        assert_eq!(r, Err(GrantError::Untrusted));
    }
}

#[test]
fn stripping_the_last_block_and_re_signing_with_its_key_is_refused() {
    // The holder of a grandchild knows only the secret of the last block's
    // next key; with it they try to recover the wider child grant.
    let g = grandchild();
    let p = split(g.as_bytes());
    let s2 = proof_secret(&p.proof);
    let k2 = Keypair::from_seed(KeyKind::Agent, &s2);

    // 1: drop block 2, keep the proof.
    let stripped = Parts {
        blocks: vec![p.blocks[0].clone()],
        ..p.clone()
    };
    let r = verify_timed("strip-keep-proof", &join(&stripped), &trusted(), NOW);
    assert!(is_invalid(&r), "{r:?}");

    // 2: drop block 2, point block 1 at the known key and re-sign it.
    let b1 = with_next_key(&p.blocks[0], k2.public().to_bytes());
    let mut payload = signed_block_data(&b1);
    payload.extend_from_slice(&k2.public().to_bytes());
    let b1 = with_sig(&b1, k2.sign(&payload).to_vec());
    let resigned = Parts {
        blocks: vec![b1],
        proof: proof_from_secret(s2),
        ..p.clone()
    };
    let r = verify_timed("strip-resign", &join(&resigned), &trusted(), NOW);
    assert!(is_invalid(&r), "{r:?}");

    // 3: re-sign block 2's data under its own key with block 1's place.
    let b2 = with_sig(
        &p.blocks[1],
        k2.sign(&signed_block_data(&p.blocks[1])).to_vec(),
    );
    let r = verify_timed(
        "resign-last-block",
        &join(&Parts {
            blocks: vec![p.blocks[0].clone(), b2],
            ..p.clone()
        }),
        &trusted(),
        NOW,
    );
    assert!(is_invalid(&r), "{r:?}");

    // 4: a forged proof: a fresh secret in place of the real one.
    let fresh = Parts {
        proof: proof_from_secret([7; 32]),
        ..p.clone()
    };
    assert!(is_invalid(&verify(&join(&fresh), &trusted(), NOW)));
}

#[test]
fn a_sealed_grant_cannot_be_attenuated() {
    let sealed = Biscuit::from(child().as_bytes(), root())
        .unwrap()
        .seal()
        .unwrap()
        .to_vec()
        .unwrap();
    // A sealed grant still verifies (info: H7 never seals, Biscuit allows it).
    let v = verify_timed("sealed", &sealed, &trusted(), NOW).unwrap();
    assert_eq!(v.effective, narrow());
    let r = attenuate(
        &GrantToken::from_bytes(sealed.clone()),
        &trusted(),
        &narrower(),
        NOW,
    );
    assert!(matches!(r, Err(GrantError::Invalid(_))), "{r:?}");
    // Splicing a block onto the sealed token by hand.
    let extra = split(grandchild().as_bytes()).blocks[1].clone();
    let mut p = split(&sealed);
    p.blocks.push(extra);
    assert!(verify(&join(&p), &trusted(), NOW).is_err());
}

// ------------------------------------------------------------- expired

#[test]
fn authority_expiry_in_the_past_is_expired() {
    let t = minted();
    assert!(verify(t.as_bytes(), &trusted(), EXPIRY - 1).is_ok());
    assert!(
        verify(t.as_bytes(), &trusted(), EXPIRY).is_ok(),
        "expiry is inclusive"
    );
    assert_eq!(
        verify(t.as_bytes(), &trusted(), EXPIRY + 1),
        Err(GrantError::Expired)
    );
    assert_eq!(
        attenuate(&t, &trusted(), &narrow(), EXPIRY + 1),
        Err(GrantError::Expired)
    );
}

#[test]
fn an_earlier_attenuation_expiry_wins() {
    let g = grandchild(); // expires 900, authority 1000
    let v = verify(g.as_bytes(), &trusted(), 899).unwrap();
    assert_eq!(v.effective.expires_at, 900);
    assert_eq!(v.chain[0].limits.expires_at, EXPIRY);
    assert!(verify(g.as_bytes(), &trusted(), 900).is_ok());
    assert_eq!(
        verify(g.as_bytes(), &trusted(), 901),
        Err(GrantError::Expired)
    );
    assert_eq!(
        verify(g.as_bytes(), &trusted(), EXPIRY),
        Err(GrantError::Expired)
    );
    // The parent is unaffected.
    assert!(verify(child().as_bytes(), &trusted(), 901).is_ok());
}

#[test]
fn a_far_future_now_is_expired_without_panic() {
    for now in [
        u64::MAX,
        u64::MAX - 1,
        i64::MAX as u64,
        (i64::MAX as u64) + 1,
        1 << 40,
    ] {
        for t in [minted(), grandchild()] {
            let r = verify_timed("far-future-now", t.as_bytes(), &trusted(), now);
            assert_eq!(r, Err(GrantError::Expired), "now {now}");
        }
    }
    let r = catch_unwind(|| attenuate(&minted(), &trusted(), &narrow(), u64::MAX));
    assert_eq!(r.unwrap(), Err(GrantError::Expired));
}

#[test]
fn an_attenuation_cannot_push_expiry_later() {
    let mut later = narrow();
    later.expires_at = EXPIRY + 5_000;
    assert_eq!(
        attenuate(&minted(), &trusted(), &later, NOW),
        Err(GrantError::Widens)
    );
    // By hand: the block's claim is met with the authority's expiry.
    let hostile = hand_append(minted().as_bytes(), ctx_block(&later));
    let v = verify(&hostile, &trusted(), NOW).unwrap();
    assert_eq!(v.effective.expires_at, EXPIRY);
    assert_eq!(
        verify(&hostile, &trusted(), EXPIRY + 1),
        Err(GrantError::Expired)
    );
    // And after an earlier narrowing, a later block cannot undo it.
    let hostile = hand_append(grandchild().as_bytes(), ctx_block(&later));
    assert_eq!(verify(&hostile, &trusted(), 901), Err(GrantError::Expired));
}

/// An authority block written by hand and signed by the trusted key, so
/// the format tests reach the fact parser.
fn authority_lines() -> Vec<String> {
    [
        r#"owner("you")"#,
        r#"tool("*")"#,
        r#"workspace("ws://you/laptop/h7", "")"#,
        "read_only(false)",
        "token_budget(10000)",
        "wall_budget_ms(60000)",
        "concurrency(4)",
        "isolation(0)",
        "expiry({exp})",
        "check if time($t), $t <= {exp}",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect()
}

fn hand_authority(lines: &[String], expiry: Term) -> Result<Vec<u8>, String> {
    let code: String = lines.iter().map(|l| format!("{l};\n")).collect();
    let mut params = HashMap::new();
    params.insert("exp".to_owned(), expiry);
    let b = Biscuit::builder()
        .code_with_params(&code, params, HashMap::new())
        .map_err(|e| e.to_string())?
        .root_key_id(root_key_id(&issuer().public()));
    b.build(&bpriv(&issuer()))
        .and_then(|t| t.to_vec())
        .map_err(|e| e.to_string())
}

fn with_line(i: usize, line: &str) -> Vec<String> {
    let mut l = authority_lines();
    l[i] = line.to_owned();
    l
}

fn without_line(i: usize) -> Vec<String> {
    let mut l = authority_lines();
    l.remove(i);
    l
}

fn plus_line(line: &str) -> Vec<String> {
    let mut l = authority_lines();
    l.push(line.to_owned());
    l
}

#[test]
fn a_hand_written_authority_matches_mint() {
    let bytes = hand_authority(&authority_lines(), Term::Date(EXPIRY)).unwrap();
    let v = verify_timed("hand-authority", &bytes, &trusted(), NOW).unwrap();
    assert_eq!(v.effective, base());
}

#[test]
fn a_huge_authority_expiry_never_panics() {
    // Linux SystemTime holds i64 seconds, Windows far fewer: a date the
    // platform cannot hold must be refused, not panic.
    for exp in [
        u64::MAX,
        (i64::MAX as u64) + 1,
        i64::MAX as u64,
        1 << 40,
        1 << 36,
    ] {
        let bytes = hand_authority(&authority_lines(), Term::Date(exp)).unwrap();
        let r = verify_timed(&format!("huge-expiry-{exp}"), &bytes, &trusted(), NOW);
        if exp > i64::MAX as u64 {
            assert_eq!(
                r,
                Err(GrantError::BadLimits(LimitsError::TooLarge("expires_at"))),
                "expiry {exp}"
            );
        } else {
            assert_eq!(r.unwrap().effective.expires_at, exp, "expiry {exp}");
        }
    }
    // The largest expiry validate allows round-trips through mint where
    // the platform can hold it.
    let mut far = base();
    far.expires_at = i64::MAX as u64;
    if let Ok(t) = mint(&issuer(), &far) {
        assert_eq!(
            verify(t.as_bytes(), &trusted(), NOW).unwrap().effective,
            far
        );
    }
}

// ------------------------------------------------------------- format

#[test]
fn malformed_authority_facts_are_refused() {
    use GrantError::{BadLimits, Invalid};
    let d = Term::Date(EXPIRY);
    let cases: Vec<(&str, Vec<String>)> = vec![
        ("no-owner", without_line(0)),
        ("two-owners", plus_line(r#"owner("bob")"#)),
        ("owner-int", with_line(0, "owner(1)")),
        ("owner-arity-2", with_line(0, r#"owner("you", "x")"#)),
        ("owner-arity-0", with_line(0, "owner()")),
        ("no-isolation", without_line(7)),
        ("isolation-7", with_line(7, "isolation(7)")),
        ("isolation-neg", with_line(7, "isolation(-1)")),
        ("isolation-str", with_line(7, r#"isolation("I0")"#)),
        ("isolation-huge", with_line(7, "isolation(4294967296)")),
        ("two-isolations", plus_line("isolation(1)")),
        ("token-budget-neg", with_line(4, "token_budget(-1)")),
        ("token-budget-str", with_line(4, r#"token_budget("10")"#)),
        ("two-token-budgets", plus_line("token_budget(5)")),
        ("wall-neg", with_line(5, "wall_budget_ms(-60000)")),
        ("concurrency-neg", with_line(6, "concurrency(-4)")),
        ("concurrency-huge", with_line(6, "concurrency(4294967296)")),
        ("no-expiry-fact", without_line(8)),
        ("expiry-int", with_line(8, "expiry(1000)")),
        ("two-expiries", plus_line("expiry(1970-01-01T00:00:01Z)")),
        ("no-read-only", without_line(3)),
        ("read-only-str", with_line(3, r#"read_only("no")"#)),
        ("two-read-only", plus_line("read_only(true)")),
        (
            "two-workspaces",
            plus_line(r#"workspace("ws://you/laptop/other", "")"#),
        ),
        ("tool-int", plus_line("tool(1)")),
    ];
    for (name, lines) in cases {
        let Ok(bytes) = hand_authority(&lines, d.clone()) else {
            println!("{name}: biscuit refused to build it, skipped");
            continue;
        };
        let r = verify_timed(name, &bytes, &trusted(), NOW);
        assert!(matches!(r, Err(Invalid(_))), "{name}: {r:?}");
    }
    // A workspace fact of the wrong arity is not a workspace fact: the
    // grant gets no file access, so it fails closed (info, not a bug).
    let lines = with_line(2, r#"workspace("ws://you/laptop/h7")"#);
    let bytes = hand_authority(&lines, d.clone()).unwrap();
    let v = verify_timed("workspace-arity-1", &bytes, &trusted(), NOW).unwrap();
    assert_eq!(v.effective.workspace, None);
    let bad: Vec<(&str, Vec<String>, LimitsError)> = vec![
        (
            "owner-empty",
            with_line(0, r#"owner("")"#),
            LimitsError::NoOwner,
        ),
        (
            "owner-slash",
            with_line(0, r#"owner("a/b")"#),
            LimitsError::BadOwner("a/b".into()),
        ),
        (
            "workspace-other-owner",
            with_line(2, r#"workspace("ws://bob/laptop/h7", "")"#),
            LimitsError::OwnerMismatch("ws://bob/laptop/h7".into()),
        ),
        (
            "workspace-bad-handle",
            with_line(2, r#"workspace("not-a-handle", "")"#),
            LimitsError::BadHandle("not-a-handle".into()),
        ),
        (
            "workspace-dotdot",
            with_line(2, r#"workspace("ws://you/laptop/h7", "../x")"#),
            LimitsError::BadSubdir("../x".into()),
        ),
        (
            "tool-empty",
            plus_line(r#"tool("")"#),
            LimitsError::BadTool(String::new()),
        ),
    ];
    for (name, lines, want) in bad {
        let bytes = hand_authority(&lines, d.clone()).unwrap();
        let r = verify_timed(name, &bytes, &trusted(), NOW);
        match r {
            Err(BadLimits(got)) => {
                assert_eq!(
                    std::mem::discriminant(&got),
                    std::mem::discriminant(&want),
                    "{name}: {got:?}"
                )
            }
            other => panic!("{name}: {other:?}"),
        }
    }
}

fn context_with(edit: impl FnOnce(&mut serde_json::Value)) -> String {
    let mut v = serde_json::to_value(narrow()).unwrap();
    edit(&mut v);
    format!("{CONTEXT_PREFIX}{v}")
}

#[test]
fn malformed_attenuation_contexts_are_refused() {
    let json = encode_context(&narrow()).unwrap()[CONTEXT_PREFIX.len()..].to_owned();
    let versions: Vec<(&str, String)> = vec![
        ("v2", format!("h7-grant/2 {json}")),
        ("v10", format!("h7-grant/10 {json}")),
        ("v0", format!("h7-grant/0 {json}")),
        ("no-space", format!("h7-grant/1{json}")),
        ("empty-version", format!("h7-grant/ {json}")),
        (
            "long-version",
            format!("h7-grant/{} {json}", "9".repeat(10_000)),
        ),
    ];
    for (name, ctx) in versions {
        let hostile = hand_append(minted().as_bytes(), BlockBuilder::new().context(ctx));
        let r = verify_timed(name, &hostile, &trusted(), NOW);
        match &r {
            Err(GrantError::UnknownVersion(v)) => assert!(v.len() <= 32, "{name}: echo bounded"),
            other => panic!("{name}: {other:?}"),
        }
    }
    let invalid: Vec<(&str, String)> = vec![
        ("upper-prefix", format!("H7-GRANT/1 {json}")),
        ("no-prefix", json.clone()),
        ("empty", String::new()),
        ("prefix-only", CONTEXT_PREFIX.to_owned()),
        ("empty-object", format!("{CONTEXT_PREFIX}{{}}")),
        ("null", format!("{CONTEXT_PREFIX}null")),
        ("trailing", format!("{CONTEXT_PREFIX}{json} x")),
        ("two-objects", format!("{CONTEXT_PREFIX}{json}{json}")),
        (
            "deep-nesting",
            format!("{CONTEXT_PREFIX}{}{}", "[".repeat(5_000), "]".repeat(5_000)),
        ),
        (
            "unknown-field",
            context_with(|v| {
                v["new_narrowing"] = 1.into();
            }),
        ),
        (
            "unknown-ws-field",
            context_with(|v| {
                v["workspace"]["x"] = true.into();
            }),
        ),
        (
            "unknown-tools",
            context_with(|v| {
                v["tools"] = serde_json::json!({"some": ["Read"]});
            }),
        ),
        (
            "dup-field",
            format!(
                "{CONTEXT_PREFIX}{}",
                json.replacen('{', "{\"token_budget\":1,", 1)
            ),
        ),
        (
            "isolation-7",
            context_with(|v| {
                v["isolation"] = 7.into();
            }),
        ),
        (
            "isolation-I7",
            context_with(|v| {
                v["isolation"] = "I7".into();
            }),
        ),
        (
            "budget-neg",
            context_with(|v| {
                v["token_budget"] = (-1).into();
            }),
        ),
        (
            "budget-float",
            context_with(|v| {
                v["token_budget"] = 1.5.into();
            }),
        ),
        (
            "concurrency-huge",
            context_with(|v| {
                v["concurrency"] = (1u64 << 40).into();
            }),
        ),
        (
            "expiry-neg",
            context_with(|v| {
                v["expires_at"] = (-1).into();
            }),
        ),
        (
            "no-owner",
            context_with(|v| {
                v.as_object_mut().unwrap().remove("owner");
            }),
        ),
        (
            "no-isolation",
            context_with(|v| {
                v.as_object_mut().unwrap().remove("isolation");
            }),
        ),
        (
            "no-expiry",
            context_with(|v| {
                v.as_object_mut().unwrap().remove("expires_at");
            }),
        ),
        (
            "owner-int",
            context_with(|v| {
                v["owner"] = 1.into();
            }),
        ),
    ];
    for (name, ctx) in invalid {
        let hostile = hand_append(minted().as_bytes(), BlockBuilder::new().context(ctx));
        let r = verify_timed(name, &hostile, &trusted(), NOW);
        assert!(is_invalid(&r), "{name}: {r:?}");
    }
    let mut other = narrow();
    other.owner = "mallory".into();
    other.workspace = None;
    let r = verify(
        &hand_append(minted().as_bytes(), ctx_block(&other)),
        &trusted(),
        NOW,
    );
    assert_eq!(r, Err(GrantError::OwnerChanged));
    let star = context_with(|v| {
        v["tools"] = serde_json::json!({"only": ["*"]});
    });
    let r = verify(
        &hand_append(minted().as_bytes(), BlockBuilder::new().context(star)),
        &trusted(),
        NOW,
    );
    assert!(
        matches!(r, Err(GrantError::BadLimits(LimitsError::BadTool(_)))),
        "{r:?}"
    );
    // A missing optional field reads as unlimited and is met with the parent.
    let loose = context_with(|v| {
        v.as_object_mut().unwrap().remove("token_budget");
    });
    let v = verify(
        &hand_append(child().as_bytes(), BlockBuilder::new().context(loose)),
        &trusted(),
        NOW,
    )
    .unwrap();
    assert_eq!(v.effective.token_budget, Some(100));
}

// ---------------------------------------------------------------- size

#[test]
fn a_token_over_max_grant_bytes_is_too_large() {
    let big = BlockBuilder::new()
        .context(encode_context(&narrow()).unwrap())
        .fact(fact("pad", &[string(&"x".repeat(MAX_GRANT_BYTES))]))
        .unwrap();
    let hostile = hand_append(minted().as_bytes(), big);
    assert!(hostile.len() > MAX_GRANT_BYTES);
    let r = verify_timed("over-max-bytes", &hostile, &trusted(), NOW);
    assert_eq!(r, Err(GrantError::TooLarge));
    assert_eq!(
        verify(&vec![0u8; MAX_GRANT_BYTES + 1], &trusted(), NOW),
        Err(GrantError::TooLarge)
    );
    // Exactly at the limit is not too large.
    let fixed = minted().as_bytes().len();
    let mut pad = MAX_GRANT_BYTES.saturating_sub(fixed + 400);
    let mut at_limit = None;
    for _ in 0..2_000 {
        let block = BlockBuilder::new()
            .context(encode_context(&narrow()).unwrap())
            .fact(fact("pad", &[string(&"x".repeat(pad))]))
            .unwrap();
        let t = hand_append(minted().as_bytes(), block);
        match t.len().cmp(&MAX_GRANT_BYTES) {
            std::cmp::Ordering::Equal => {
                at_limit = Some(t);
                break;
            }
            std::cmp::Ordering::Less => pad += 1,
            std::cmp::Ordering::Greater => pad -= 1,
        }
    }
    if let Some(t) = at_limit {
        let r = verify_timed("at-max-bytes", &t, &trusted(), NOW);
        assert_eq!(r.unwrap().effective, narrow());
    }
}

#[test]
fn more_than_max_blocks_is_too_large() {
    let mut t = minted();
    let mut l = base();
    for i in 1..MAX_BLOCKS {
        l.token_budget = Some(10_000 - i as u64);
        t = attenuate(&t, &trusted(), &l, NOW).unwrap();
    }
    let v = verify_timed("max-blocks", t.as_bytes(), &trusted(), NOW).unwrap();
    assert_eq!(v.chain.len(), MAX_BLOCKS);
    l.token_budget = Some(1);
    assert_eq!(
        attenuate(&t, &trusted(), &l, NOW),
        Err(GrantError::TooLarge)
    );
    let hostile = hand_append(t.as_bytes(), ctx_block(&l));
    let r = verify_timed("over-max-blocks", &hostile, &trusted(), NOW);
    assert_eq!(r, Err(GrantError::TooLarge));
    // As many bare blocks as fit in MAX_GRANT_BYTES.
    let mut bytes = minted().into_bytes();
    loop {
        let next = hand_append(&bytes, ctx_block(&narrow()));
        if next.len() > MAX_GRANT_BYTES {
            break;
        }
        bytes = next;
    }
    let r = verify_timed("blocks-to-the-byte-limit", &bytes, &trusted(), NOW);
    assert_eq!(r, Err(GrantError::TooLarge));
}

/// Builds a hand block from Datalog source on a big stack (the parser
/// recurses on nesting).
fn code_block(src: String) -> Result<BlockBuilder, String> {
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || {
            BlockBuilder::new()
                .context(encode_context(&narrow()).unwrap())
                .code(&src)
                .map_err(|e| e.to_string())
        })
        .unwrap()
        .join()
        .unwrap()
}

/// Appends a hostile Datalog block (if it fits) and verifies it; the
/// answer may be Ok (the block only narrows) or Invalid, but never a
/// widening, a panic, or a slow verify.
fn hostile_block(name: &str, src: String) {
    let Ok(block) = code_block(src) else {
        println!("{name}: biscuit could not build the block");
        return;
    };
    let base_token = minted();
    let parsed = Biscuit::from(base_token.as_bytes(), root()).unwrap();
    let Ok(next) = parsed.append(block) else {
        println!("{name}: biscuit refused to append the block");
        return;
    };
    let bytes = next.to_vec().unwrap();
    // Run on a thread with the default test stack, as a node would.
    let bytes2 = bytes.clone();
    let name2 = name.to_owned();
    let r = std::thread::spawn(move || verify_timed(&name2, &bytes2, &trusted(), NOW))
        .join()
        .unwrap_or_else(|_| panic!("{name}: verify crashed its thread"));
    match r {
        Ok(v) => assert!(v.effective.is_within(&narrow()), "{name} widened"),
        Err(GrantError::Invalid(_)) | Err(GrantError::TooLarge) => {}
        Err(e) => panic!("{name}: unexpected {e:?}"),
    }
}

#[test]
fn deeply_nested_datalog_is_bounded() {
    for depth in [50usize, 200, 1_000, 3_000] {
        let src = format!("check if {}true{};", "(".repeat(depth), ")".repeat(depth));
        hostile_block(&format!("nested-parens-{depth}"), src);
    }
    for depth in [10usize, 60, 99, 101, 200, 600] {
        let mut e = "true".to_owned();
        for i in 0..depth {
            e = format!("[1].all($v{i} -> {e})");
        }
        hostile_block(
            &format!("nested-closures-{depth}"),
            format!("check if {e};"),
        );
    }
    for depth in [10usize, 100, 1_000] {
        let mut e = "1".to_owned();
        for _ in 0..depth {
            e = format!("[{e}]");
        }
        hostile_block(
            &format!("nested-arrays-{depth}"),
            format!("check if {e}.length() > 0;"),
        );
    }
}

#[test]
fn huge_strings_and_fact_floods_are_bounded() {
    let s = "y".repeat(14_000);
    hostile_block("huge-string-fact", format!("big(\"{s}\");"));
    hostile_block(
        "huge-string-contains",
        format!(
            "big(\"{s}\"); check if big($x), $x.contains(\"{}\");",
            "y".repeat(1_000)
        ),
    );
    let facts: String = (0..1_200).map(|i| format!("f({i});")).collect();
    hostile_block("fact-flood", facts);
    let facts: String = (0..60).map(|i| format!("f({i});")).collect();
    hostile_block(
        "rule-cross-product",
        format!("{facts} g($x, $y, $z) <- f($x), f($y), f($z); check if g(1, 2, 3);"),
    );
    let edges: String = (0..200).map(|i| format!("e({i}, {});", i + 1)).collect();
    hostile_block(
        "transitive-closure",
        format!(
            "{edges} r($x, $y) <- e($x, $y); r($x, $z) <- r($x, $y), e($y, $z); check if r(0, 200);"
        ),
    );
}

#[test]
fn expensive_expressions_are_bounded() {
    // Biscuit counts one step per operator, not per byte of work: these
    // measure what one step can cost.
    let hay = "a".repeat(3_000);
    let checks: String = (0..40)
        .map(|_| format!("check if \"{hay}\".matches(\"(?:a{{100}}){{100}}\");"))
        .collect();
    hostile_block("regex-pikevm", checks);
    let checks: String = (0..200)
        .map(|_| "check if \"a\".matches(\"(?:(?:a{1000}){1000}){1000}\");".to_owned())
        .collect();
    hostile_block("regex-size-limit", checks);
    // String concatenation keeps every intermediate in the temporary
    // symbol table: n adds of an s-byte string hold about s*n*n/2 bytes.
    let s = "z".repeat(1_000);
    let adds = " + $x".repeat(600);
    hostile_block(
        "string-add-chain",
        format!("s(\"{s}\"); check if s($x), ($x{adds}).length() > 0;"),
    );
    let set: String = (0..1_000)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let unions = ".union($s)".repeat(500);
    hostile_block(
        "set-union-chain",
        format!("t({{{set}}}); check if t($s), $s{unions}.length() > 0;"),
    );
}

#[test]
fn verify_is_fast_on_every_valid_shape() {
    for (n, (token, _)) in corpus().iter().enumerate() {
        for _ in 0..20 {
            verify_timed(&format!("corpus-{n}"), token, &trusted(), NOW).unwrap();
        }
    }
}

#[test]
fn concurrent_verifies_of_valid_grants_never_fail() {
    // Biscuit's authorizer has a wall-clock limit; a busy node must not
    // refuse valid grants because a thread was preempted.
    let mut t = minted();
    let mut l = base();
    for i in 1..MAX_BLOCKS {
        l.token_budget = Some(10_000 - i as u64);
        t = attenuate(&t, &trusted(), &l, NOW).unwrap();
    }
    let bytes = t.into_bytes();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()) * 4;
    let handles: Vec<_> = (0..threads)
        .map(|_| {
            let bytes = bytes.clone();
            std::thread::spawn(move || {
                let mut failures = Vec::new();
                for _ in 0..40 {
                    if let Err(e) = verify(&bytes, &trusted(), NOW) {
                        failures.push(e);
                    }
                }
                failures
            })
        })
        .collect();
    let failures: Vec<GrantError> = handles
        .into_iter()
        .flat_map(|h| h.join().unwrap())
        .collect();
    println!(
        "concurrent verifies: {threads} threads x 40, {} failures",
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "valid grant refused under load: {:?}",
        failures.first()
    );
}

// -------------------------------------------------------------- replay

#[test]
fn verify_is_deterministic_and_bytes_stable() {
    let g = grandchild();
    let before = g.as_bytes().to_vec();
    let a = verify(g.as_bytes(), &trusted(), NOW).unwrap();
    let b = verify(g.as_bytes(), &trusted(), NOW).unwrap();
    assert_eq!(a, b);
    assert_eq!(g.as_bytes(), &before[..], "verify never changes the bytes");
    let _ = attenuate(&g, &trusted(), &narrower(), NOW).unwrap();
    assert_eq!(
        g.as_bytes(),
        &before[..],
        "attenuate never changes the parent"
    );
    assert_eq!(GrantToken::from_bytes(before.clone()).into_bytes(), before);
}

#[test]
fn grant_ref_is_the_first_eight_bytes_of_blake3_big_endian() {
    for t in [minted(), child(), grandchild()] {
        let h = blake3::hash(t.as_bytes());
        let want = u64::from_be_bytes(h.as_bytes()[..8].try_into().unwrap());
        assert_eq!(grant_ref(t.as_bytes()), want);
        assert_eq!(t.reference(), want);
    }
    assert_eq!(
        grant_ref(b""),
        u64::from_be_bytes(blake3::hash(b"").as_bytes()[..8].try_into().unwrap())
    );
    // Two mints of the same limits differ (fresh ephemeral keys), so their
    // references differ too.
    assert_ne!(minted().reference(), minted().reference());
}

#[test]
fn a_replayed_valid_token_stays_valid_until_expiry() {
    // A bearer token: replay is valid by design until it expires. Binding
    // to a link is the Warden's job (warden-replay-coded).
    let g = child();
    for now in [0, NOW, EXPIRY - 1, EXPIRY] {
        for _ in 0..3 {
            assert_eq!(
                verify(g.as_bytes(), &trusted(), now).unwrap().effective,
                narrow()
            );
        }
    }
    assert_eq!(
        verify(g.as_bytes(), &trusted(), EXPIRY + 1),
        Err(GrantError::Expired)
    );
}

#[test]
fn a_third_party_block_can_only_narrow() {
    let ext = PrivateKey::from_bytes(&[44; 32], Algorithm::Ed25519).unwrap();
    let token = Biscuit::from(child().as_bytes(), root()).unwrap();
    let req = token.third_party_request().unwrap();
    let block = req
        .create_block(
            &ext,
            BlockBuilder::new().context(encode_context(&base()).unwrap()),
        )
        .unwrap();
    let bytes = token
        .append_third_party(ext.public(), block)
        .unwrap()
        .to_vec()
        .unwrap();
    let r = verify_timed("third-party", &bytes, &trusted(), NOW);
    match r {
        Ok(v) => assert_eq!(v.effective, narrow()),
        Err(e) => assert!(matches!(e, GrantError::Invalid(_)), "{e:?}"),
    }
}
