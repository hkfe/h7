//! Nightly grant corpora (`#[ignore = "nightly"]`; the nightly job runs
//! `cargo test --workspace -- --ignored`): every single bit flip,
//! truncation, insertion and deletion of real tokens, random mutations,
//! a brute-forced root key id collision, hostile Datalog blocks and
//! concurrent verifies. Each must be refused (or verify to the very same
//! limits) and never panic. The layer-1 contract is in `grant.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::support;

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;

use biscuit_auth::{Biscuit, BlockBuilder};
use h7_identity::{
    GrantError, GrantToken, KeyKind, Keypair, Level, Limits, MAX_BLOCKS, Tools, TrustedIssuers,
    VerifiedGrant, WorkspaceScope, attenuate, biscuit_public, encode_context, mint, root_key_id,
    verify,
};
use proptest::prelude::*;
use support::OWNER;

const NOW: u64 = 500;
const EXPIRY: u64 = 1_000;

/// `n` cases unless `PROPTEST_CASES` is set (the nightly job sets it).
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(n)
}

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

/// Verifies under a panic guard: a panic fails the test with the case
/// name. Run time is never asserted.
fn verify_guarded(
    name: &str,
    bytes: &[u8],
    t: &TrustedIssuers,
    now: u64,
) -> Result<VerifiedGrant, GrantError> {
    catch_unwind(AssertUnwindSafe(|| verify(bytes, t, now)))
        .unwrap_or_else(|_| panic!("{name}: verify panicked"))
}

// ------------------------------------------------------------ tampered

/// Every input that is not a real token: never Ok with other limits.
fn assert_refused_or_same(name: &str, bytes: &[u8], original: &VerifiedGrant) -> bool {
    match verify_guarded(name, bytes, &trusted(), NOW) {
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
#[ignore = "nightly"]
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
#[ignore = "nightly"]
fn truncation_at_every_offset_is_refused() {
    for (n, (token, _)) in corpus().iter().enumerate() {
        for len in 0..token.len() {
            let r = verify_guarded(&format!("trunc-{n}-{len}"), &token[..len], &trusted(), NOW);
            assert!(r.is_err(), "token {n} truncated to {len} verified");
        }
    }
}

#[test]
#[ignore = "nightly"]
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

proptest! {
    #![proptest_config(ProptestConfig {
        cases: cases(32),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    #[ignore = "nightly"]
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
    #[ignore = "nightly"]
    fn random_mutations_never_verify_to_other_limits(
        which in 0usize..5,
        muts in prop::collection::vec(arb_mutation(), 1..8),
    ) {
        let (token, original) = &corpus()[which];
        let m = apply(token, &muts);
        let out = catch_unwind(AssertUnwindSafe(|| verify(&m, &trusted(), NOW)));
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

// -------------------------------------------------------------- forged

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
#[ignore = "nightly"]
fn a_brute_forced_root_key_id_collision_is_untrusted() {
    let (a, b, _tries) = colliding_pair();
    assert_eq!(root_key_id(&a.public()), root_key_id(&b.public()));
    assert_ne!(a.public(), b.public());
    let mut t = TrustedIssuers::new();
    t.trust(a.public());
    let forged = mint(&b, &base()).unwrap();
    let r = verify_guarded("forged-collision", forged.as_bytes(), &t, NOW);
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

// ---------------------------------------------------------------- cost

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
/// widening or a panic.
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
    let r = std::thread::spawn(move || verify_guarded(&name2, &bytes2, &trusted(), NOW))
        .join()
        .unwrap_or_else(|_| panic!("{name}: verify crashed its thread"));
    match r {
        Ok(v) => assert!(v.effective.is_within(&narrow()), "{name} widened"),
        Err(GrantError::Invalid(_)) | Err(GrantError::TooLarge) => {}
        Err(e) => panic!("{name}: unexpected {e:?}"),
    }
}

#[test]
#[ignore = "nightly"]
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
#[ignore = "nightly"]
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
#[ignore = "nightly"]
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
#[ignore = "nightly"]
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
