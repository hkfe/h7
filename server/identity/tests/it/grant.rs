//! Grant contract (layer 1): what `mint`, `attenuate` and `verify` give
//! for each kind of token, one table row per outcome. The exhaustive
//! corpora (every bit flip, hostile Datalog, a brute-forced root key id,
//! concurrent verifies) are nightly, in `grant_nightly.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::support;

use std::collections::HashMap;
use std::mem::discriminant;
use std::panic::{AssertUnwindSafe, catch_unwind};

use biscuit_auth::builder::{Term, fact, int, string};
use biscuit_auth::{Algorithm, Biscuit, BlockBuilder, PrivateKey, UnverifiedBiscuit};
use h7_identity::{
    CONTEXT_PREFIX, GrantError, GrantToken, KeyKind, Keypair, Level, Limits, LimitsError,
    MAX_BLOCKS, MAX_GRANT_BYTES, Tools, TrustedIssuers, VerifiedGrant, WorkspaceScope, attenuate,
    biscuit_public, encode_context, fake_grant, fake_issuers, grant_ref, mint, root_key_id, verify,
};
use support::OWNER;

const NOW: u64 = 500;
const EXPIRY: u64 = 1_000;

// ---------------------------------------------------------------- setup

fn issuer() -> Keypair {
    Keypair::from_seed(KeyKind::Node, &[1; 32])
}

fn stranger() -> Keypair {
    Keypair::from_seed(KeyKind::Node, &[2; 32])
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

fn later() -> Limits {
    let mut l = narrow();
    l.expires_at = EXPIRY + 5_000;
    l
}

fn other_owner() -> Limits {
    let mut l = narrow();
    l.owner = "mallory".into();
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

fn sealed() -> Vec<u8> {
    Biscuit::from(child().as_bytes(), root())
        .unwrap()
        .seal()
        .unwrap()
        .to_vec()
        .unwrap()
}

/// Appends a block the way any holder can, without `attenuate`'s checks.
fn hand_append(bytes: &[u8], block: BlockBuilder) -> Vec<u8> {
    let parsed = Biscuit::from(bytes, root()).unwrap();
    parsed.append(block).unwrap().to_vec().unwrap()
}

fn ctx_block(limits: &Limits) -> BlockBuilder {
    BlockBuilder::new().context(encode_context(limits).unwrap())
}

fn code_block(src: &str) -> BlockBuilder {
    ctx_block(&narrow()).code(src).unwrap()
}

fn with_context(ctx: String) -> Vec<u8> {
    hand_append(minted().as_bytes(), BlockBuilder::new().context(ctx))
}

/// `narrow()`'s context with its JSON edited.
fn context_with(edit: impl FnOnce(&mut serde_json::Value)) -> String {
    let mut v = serde_json::to_value(narrow()).unwrap();
    edit(&mut v);
    format!("{CONTEXT_PREFIX}{v}")
}

fn narrow_json() -> String {
    encode_context(&narrow()).unwrap()[CONTEXT_PREFIX.len()..].to_owned()
}

// ------------------------------------------------- raw protobuf surgery
//
// Biscuit's container is protobuf: Biscuit { 1 rootKeyId varint, 2
// authority SignedBlock, 3 repeated SignedBlock, 4 Proof }. SignedBlock {
// 1 block, 2 nextKey PublicKey { 1 algorithm, 2 key }, 3 signature }.
// Proof { 1 nextSecret | 2 finalSignature }. A small hand codec keeps
// these tests free of extra dependencies.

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

// ------------------------------------------------- hand-made authority

/// The authority block `mint(base())` writes, as Datalog lines, so a row
/// can sign a changed one with the trusted key and reach the fact parser.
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

fn hand_authority(lines: &[String], expiry: Term) -> Vec<u8> {
    let code: String = lines.iter().map(|l| format!("{l};\n")).collect();
    let mut params = HashMap::new();
    params.insert("exp".to_owned(), expiry);
    Biscuit::builder()
        .code_with_params(&code, params, HashMap::new())
        .unwrap()
        .root_key_id(root_key_id(&issuer().public()))
        .build(&bpriv(&issuer()))
        .unwrap()
        .to_vec()
        .unwrap()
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

// ------------------------------------------------------------ outcomes

/// What a row must give: the limits at each level (root first), or an
/// error of this variant and code.
#[derive(Debug)]
enum Want {
    Ok(Vec<Limits>),
    Err(GrantError),
}

fn ok(levels: &[Limits]) -> Want {
    Want::Ok(levels.to_vec())
}

fn invalid() -> Want {
    Want::Err(GrantError::Invalid(String::new()))
}

/// The error's code, such as `h7/grant_invalid` (messages carry none).
fn code(e: &GrantError) -> &'static str {
    e.code()
}

fn check(name: &str, got: Result<VerifiedGrant, GrantError>, want: &Want) {
    match (got, want) {
        (Ok(v), Want::Ok(levels)) => {
            let got: Vec<Limits> = v.chain.iter().map(|l| l.limits.clone()).collect();
            assert_eq!(&got, levels, "{name}: levels");
            assert_eq!(Some(&v.effective), levels.last(), "{name}: effective");
            assert_eq!(v.issuer, issuer().fingerprint(), "{name}: issuer");
        }
        (Err(e), Want::Err(w)) => match w {
            // Free-text reasons: the variant and code are the contract.
            GrantError::Invalid(_) | GrantError::BadLimits(_) => {
                assert_eq!(discriminant(&e), discriminant(w), "{name}: {e:?}");
                assert_eq!(code(&e), code(w), "{name}: {e}");
            }
            _ => assert_eq!(&e, w, "{name}"),
        },
        (got, want) => panic!("{name}: got {got:?}, want {want:?}"),
    }
}

/// Builds a row's token (a `mint` or `attenuate` error is the outcome)
/// and verifies it; a panic anywhere fails the row by name.
fn outcome(
    name: &str,
    make: impl FnOnce() -> Result<Vec<u8>, GrantError>,
    now: u64,
) -> Result<VerifiedGrant, GrantError> {
    catch_unwind(AssertUnwindSafe(|| {
        make().and_then(|bytes| verify(&bytes, &trusted(), now))
    }))
    .unwrap_or_else(|_| panic!("{name}: panicked"))
}

type Make = Box<dyn FnOnce() -> Result<Vec<u8>, GrantError>>;

fn bytes(f: impl FnOnce() -> Vec<u8> + 'static) -> Make {
    Box::new(move || Ok(f()))
}

fn result(f: impl FnOnce() -> Result<GrantToken, GrantError> + 'static) -> Make {
    Box::new(move || f().map(GrantToken::into_bytes))
}

fn run(rows: Vec<(&str, Make, u64, Want)>) {
    for (name, make, now, want) in rows {
        check(name, outcome(name, make, now), &want);
    }
}

// ---------------------------------------------------------------- table

#[test]
fn verify_outcomes() {
    use GrantError::{
        BadLimits, Expired, OwnerChanged, TooLarge, UnknownVersion, Untrusted, Widens,
    };
    // The test codec must round-trip real tokens, or the rows built with
    // it would be refused for a broken encoding and pass for nothing.
    for t in [minted(), child(), grandchild()] {
        assert_eq!(join(&split(t.as_bytes())), t.as_bytes(), "pb codec");
    }
    let rows: Vec<(&str, Make, u64, Want)> = vec![
        // Good grants.
        ("minted", result(|| Ok(minted())), NOW, ok(&[base()])),
        (
            "attenuated narrower keeps the parent level",
            result(|| Ok(child())),
            NOW,
            ok(&[base(), narrow()]),
        ),
        // Forged issuers.
        (
            "untrusted issuer",
            result(|| mint(&stranger(), &base())),
            NOW,
            Want::Err(Untrusted),
        ),
        (
            "client key as issuer",
            result(|| mint(&Keypair::from_seed(KeyKind::Client, &[5; 32]), &base())),
            NOW,
            Want::Err(Untrusted),
        ),
        (
            "trusted root key id injected",
            bytes(|| {
                let mut p = split(mint(&stranger(), &base()).unwrap().as_bytes());
                p.root_key_id = Some(u64::from(root_key_id(&issuer().public())));
                join(&p)
            }),
            NOW,
            Want::Err(Untrusted),
        ),
        (
            "authority re-signed with an attacker key",
            bytes(|| {
                let source = UnverifiedBiscuit::from(minted().as_bytes())
                    .unwrap()
                    .print_block_source(0)
                    .unwrap()
                    .replace("token_budget(10000)", "token_budget(999999999)");
                Biscuit::builder()
                    .code(&source)
                    .unwrap()
                    .root_key_id(root_key_id(&issuer().public()))
                    .build(&bpriv(&Keypair::from_seed(KeyKind::Node, &[66; 32])))
                    .unwrap()
                    .to_vec()
                    .unwrap()
            }),
            NOW,
            Want::Err(Untrusted),
        ),
        // Tampered chains: the issuer is trusted, the chain is broken.
        (
            "tampered byte in an attenuation block",
            bytes(|| {
                let p = split(child().as_bytes());
                let mut data = signed_block_data(&p.blocks[0]);
                let last = data.len() - 1;
                data[last] ^= 1;
                let block = pb::encode(&pb::replace(&pb::decode(&p.blocks[0]).unwrap(), 1, data));
                join(&Parts {
                    blocks: vec![block],
                    ..p
                })
            }),
            NOW,
            invalid(),
        ),
        (
            // Outside the signatures; Biscuit reads an unknown number as
            // Ed25519, so only the canonical check refuses it.
            "non-canonical encoding (unknown key algorithm number)",
            bytes(|| {
                let p = split(minted().as_bytes());
                join(&Parts {
                    authority: with_next_key_algorithm(&p.authority, 3),
                    ..p
                })
            }),
            NOW,
            invalid(),
        ),
        (
            "swapped blocks",
            bytes(|| {
                let p = split(grandchild().as_bytes());
                join(&Parts {
                    blocks: vec![p.blocks[1].clone(), p.blocks[0].clone()],
                    ..p
                })
            }),
            NOW,
            invalid(),
        ),
        (
            "duplicated block",
            bytes(|| {
                let p = split(grandchild().as_bytes());
                join(&Parts {
                    blocks: vec![p.blocks[0].clone(), p.blocks[0].clone()],
                    ..p
                })
            }),
            NOW,
            invalid(),
        ),
        (
            "block spliced from a sibling",
            bytes(|| {
                let mut wider = base();
                wider.token_budget = Some(9_000);
                let sibling = attenuate(&minted(), &trusted(), &wider, NOW).unwrap();
                let p = split(child().as_bytes());
                join(&Parts {
                    blocks: split(sibling.as_bytes()).blocks,
                    ..p
                })
            }),
            NOW,
            invalid(),
        ),
        (
            // The holder of a grandchild knows the last block's ephemeral
            // secret and tries to recover the wider child with it.
            "stripped last block re-signed with its key",
            bytes(|| {
                let p = split(grandchild().as_bytes());
                let secret = proof_secret(&p.proof);
                let k = Keypair::from_seed(KeyKind::Agent, &secret);
                let b1 = with_next_key(&p.blocks[0], k.public().to_bytes());
                let mut payload = signed_block_data(&b1);
                payload.extend_from_slice(&k.public().to_bytes());
                let b1 = with_sig(&b1, k.sign(&payload).to_vec());
                join(&Parts {
                    blocks: vec![b1],
                    proof: proof_from_secret(secret),
                    ..p
                })
            }),
            NOW,
            invalid(),
        ),
        (
            "third-party block",
            bytes(|| {
                let ext = PrivateKey::from_bytes(&[44; 32], Algorithm::Ed25519).unwrap();
                let token = Biscuit::from(child().as_bytes(), root()).unwrap();
                let block = token
                    .third_party_request()
                    .unwrap()
                    .create_block(&ext, ctx_block(&base()))
                    .unwrap();
                token
                    .append_third_party(ext.public(), block)
                    .unwrap()
                    .to_vec()
                    .unwrap()
            }),
            NOW,
            invalid(),
        ),
        // Hand-made blocks: anyone holding a grant can append one.
        (
            "hand block widening and adding facts is met with its parent",
            bytes(|| {
                let block = ctx_block(&base())
                    .fact(fact("tool", &[string("Bash")]))
                    .unwrap();
                hand_append(child().as_bytes(), block)
            }),
            NOW,
            ok(&[base(), narrow(), narrow()]),
        ),
        (
            // Only the authority block's facts count: a hand block's
            // `tool` fact must not give Bash to a Read-only grant, and its
            // `token_budget` fact must not be read at all.
            "hand block facts do not add to a narrow authority",
            bytes(|| {
                let block = ctx_block(&base())
                    .fact(fact("tool", &[string("Bash")]))
                    .unwrap()
                    .fact(fact("token_budget", &[int(999_999)]))
                    .unwrap();
                hand_append(mint(&issuer(), &narrow()).unwrap().as_bytes(), block)
            }),
            NOW,
            ok(&[narrow(), narrow()]),
        ),
        (
            "hand block changing the owner",
            bytes(|| hand_append(minted().as_bytes(), ctx_block(&other_owner()))),
            NOW,
            Want::Err(OwnerChanged),
        ),
        (
            "block without h7 limits",
            bytes(|| hand_append(minted().as_bytes(), BlockBuilder::new())),
            NOW,
            invalid(),
        ),
        (
            "unknown context version",
            bytes(|| with_context(format!("h7-grant/2 {}", narrow_json()))),
            NOW,
            Want::Err(UnknownVersion("2".into())),
        ),
        (
            "unknown context field",
            bytes(|| {
                with_context(context_with(|v| {
                    v["new_narrowing"] = 1.into();
                }))
            }),
            NOW,
            invalid(),
        ),
        (
            "allowed operator in a block",
            bytes(|| hand_append(minted().as_bytes(), code_block("check if 1 < 2;"))),
            NOW,
            ok(&[base(), narrow()]),
        ),
        (
            // A regex or a string `+` makes one Biscuit step cost far more
            // than one operator: refused when the token is parsed.
            "regex operator in a block",
            bytes(|| {
                hand_append(
                    minted().as_bytes(),
                    code_block(r#"check if "a".matches("a");"#),
                )
            }),
            NOW,
            invalid(),
        ),
        (
            "string add operator in a block",
            bytes(|| {
                hand_append(
                    minted().as_bytes(),
                    code_block(r#"check if "a" + "b" == "ab";"#),
                )
            }),
            NOW,
            invalid(),
        ),
        // Clocks.
        (
            "expiry is inclusive",
            result(|| Ok(minted())),
            EXPIRY,
            ok(&[base()]),
        ),
        (
            "past expiry",
            result(|| Ok(minted())),
            EXPIRY + 1,
            Want::Err(Expired),
        ),
        (
            "earlier attenuation expiry holds to its end",
            result(|| Ok(grandchild())),
            900,
            ok(&[base(), narrow(), narrower()]),
        ),
        (
            "earlier attenuation expiry wins",
            result(|| Ok(grandchild())),
            901,
            Want::Err(Expired),
        ),
        (
            "attenuate cannot push expiry later",
            result(|| attenuate(&minted(), &trusted(), &later(), NOW)),
            NOW,
            Want::Err(Widens),
        ),
        (
            "hand block cannot push expiry later",
            bytes(|| hand_append(minted().as_bytes(), ctx_block(&later()))),
            EXPIRY + 1,
            Want::Err(Expired),
        ),
        (
            "huge authority expiry",
            bytes(|| hand_authority(&authority_lines(), Term::Date(u64::MAX))),
            NOW,
            Want::Err(BadLimits(LimitsError::TooLarge("expires_at"))),
        ),
        (
            // The largest expiry `validate` allows, past what a Windows
            // `SystemTime` can hold: verified and kept, never a panic.
            "largest valid authority expiry",
            bytes(|| hand_authority(&authority_lines(), Term::Date(i64::MAX as u64))),
            NOW,
            ok(&[Limits {
                expires_at: i64::MAX as u64,
                ..base()
            }]),
        ),
        (
            "far-future now",
            result(|| Ok(minted())),
            u64::MAX,
            Want::Err(Expired),
        ),
        // Attenuate refuses what is not narrower.
        (
            "attenuate widening",
            result(|| {
                let mut wide = base();
                wide.token_budget = None;
                attenuate(&minted(), &trusted(), &wide, NOW)
            }),
            NOW,
            Want::Err(Widens),
        ),
        (
            "attenuate changing the owner",
            result(|| attenuate(&minted(), &trusted(), &other_owner(), NOW)),
            NOW,
            Want::Err(OwnerChanged),
        ),
        (
            "mint with bad limits",
            result(|| {
                let mut bad = base();
                bad.tools = Tools::only(["*"]);
                mint(&issuer(), &bad)
            }),
            NOW,
            Want::Err(BadLimits(LimitsError::BadTool("*".into()))),
        ),
        // Size.
        (
            "over MAX_GRANT_BYTES",
            bytes(|| {
                let pad = ctx_block(&narrow())
                    .fact(fact("pad", &[string(&"x".repeat(MAX_GRANT_BYTES))]))
                    .unwrap();
                hand_append(minted().as_bytes(), pad)
            }),
            NOW,
            Want::Err(TooLarge),
        ),
        (
            "more than MAX_BLOCKS",
            bytes(|| {
                let mut bytes = minted().into_bytes();
                for _ in 0..MAX_BLOCKS {
                    bytes = hand_append(&bytes, ctx_block(&narrow()));
                }
                bytes
            }),
            NOW,
            Want::Err(TooLarge),
        ),
        // Sealed (H7 never seals; Biscuit allows it).
        (
            "sealed grant verifies",
            bytes(sealed),
            NOW,
            ok(&[base(), narrow()]),
        ),
        (
            "sealed grant cannot be attenuated",
            result(|| {
                attenuate(
                    &GrantToken::from_bytes(sealed()),
                    &trusted(),
                    &narrower(),
                    NOW,
                )
            }),
            NOW,
            invalid(),
        ),
    ];
    run(rows);
}

/// A grant may hold exactly `MAX_BLOCKS` levels; `attenuate` refuses to
/// make one more rather than return a token `verify` would refuse.
#[test]
fn max_blocks_is_the_limit() {
    let mut t = minted();
    let mut l = base();
    for i in 1..MAX_BLOCKS {
        l.token_budget = Some(10_000 - i as u64);
        t = attenuate(&t, &trusted(), &l, NOW).unwrap();
    }
    let v = verify(t.as_bytes(), &trusted(), NOW).unwrap();
    assert_eq!(v.chain.len(), MAX_BLOCKS);
    l.token_budget = Some(1);
    assert_eq!(
        attenuate(&t, &trusted(), &l, NOW),
        Err(GrantError::TooLarge)
    );
}

#[test]
fn malformed_authority_facts_are_refused() {
    use LimitsError::{BadHandle, BadOwner, BadSubdir, BadTool, NoOwner, OwnerMismatch};
    let mut no_workspace = base();
    no_workspace.workspace = None;
    let bad = |e: LimitsError| Want::Err(GrantError::BadLimits(e));
    let rows: Vec<(&str, Vec<String>, Want)> = vec![
        ("as mint writes it", authority_lines(), ok(&[base()])),
        // A workspace fact of another arity is not one: no file access.
        (
            "workspace of arity 1",
            with_line(2, r#"workspace("ws://you/laptop/h7")"#),
            ok(&[no_workspace]),
        ),
        ("missing fact", without_line(0), invalid()),
        ("duplicated fact", plus_line(r#"owner("bob")"#), invalid()),
        (
            "duplicated optional fact",
            plus_line("token_budget(5)"),
            invalid(),
        ),
        ("wrong type", with_line(0, "owner(1)"), invalid()),
        (
            "isolation out of range",
            with_line(7, "isolation(7)"),
            invalid(),
        ),
        (
            "negative budget",
            with_line(4, "token_budget(-1)"),
            invalid(),
        ),
        (
            "concurrency over u32",
            with_line(6, "concurrency(4294967296)"),
            invalid(),
        ),
        ("empty owner", with_line(0, r#"owner("")"#), bad(NoOwner)),
        (
            "bad owner",
            with_line(0, r#"owner("a/b")"#),
            bad(BadOwner("a/b".into())),
        ),
        (
            "workspace of another owner",
            with_line(2, r#"workspace("ws://bob/laptop/h7", "")"#),
            bad(OwnerMismatch("ws://bob/laptop/h7".into())),
        ),
        (
            "bad workspace handle",
            with_line(2, r#"workspace("not-a-handle", "")"#),
            bad(BadHandle("not-a-handle".into())),
        ),
        (
            "subdir escaping the workspace",
            with_line(2, r#"workspace("ws://you/laptop/h7", "../x")"#),
            bad(BadSubdir("../x".into())),
        ),
        (
            "empty tool name",
            with_line(1, r#"tool("")"#),
            bad(BadTool(String::new())),
        ),
    ];
    for (name, lines, want) in rows {
        let make = move || Ok::<_, GrantError>(hand_authority(&lines, Term::Date(EXPIRY)));
        check(name, outcome(name, make, NOW), &want);
    }
}

#[test]
fn malformed_attenuation_contexts_are_refused() {
    let json = narrow_json();
    let rows: Vec<(&str, Make, Want)> = vec![
        ("no h7 prefix", bytes(move || with_context(json)), invalid()),
        (
            "not one JSON object",
            bytes(|| with_context(format!("{CONTEXT_PREFIX}{} x", narrow_json()))),
            invalid(),
        ),
        (
            "value out of range",
            bytes(|| {
                with_context(context_with(|v| {
                    v["isolation"] = 7.into();
                }))
            }),
            invalid(),
        ),
        (
            "missing required field",
            bytes(|| {
                with_context(context_with(|v| {
                    v.as_object_mut().unwrap().remove("owner");
                }))
            }),
            invalid(),
        ),
        (
            "bad limits",
            bytes(|| {
                with_context(context_with(|v| {
                    v["tools"] = serde_json::json!({"only": ["*"]});
                }))
            }),
            Want::Err(GrantError::BadLimits(LimitsError::BadTool("*".into()))),
        ),
        (
            // The echo of a peer's version is bounded.
            "long unknown version",
            bytes(|| with_context(format!("h7-grant/{} {}", "9".repeat(10_000), narrow_json()))),
            Want::Err(GrantError::UnknownVersion("9".repeat(32))),
        ),
        (
            // A missing optional field reads as unlimited and is met with
            // the parent's.
            "missing optional field",
            bytes(|| {
                let loose = context_with(|v| {
                    v.as_object_mut().unwrap().remove("token_budget");
                });
                hand_append(child().as_bytes(), BlockBuilder::new().context(loose))
            }),
            ok(&[base(), narrow(), narrow()]),
        ),
    ];
    for (name, make, want) in rows {
        check(name, outcome(name, make, NOW), &want);
    }
}

#[test]
fn attenuation_keeps_the_parent_level_id() {
    let parent = minted();
    let child = attenuate(&parent, &trusted(), &narrow(), NOW).unwrap();
    let p = verify(parent.as_bytes(), &trusted(), NOW).unwrap();
    let c = verify(child.as_bytes(), &trusted(), NOW).unwrap();
    assert_eq!(c.chain[0].id, p.chain[0].id);
    assert_ne!(c.chain[0].id, c.chain[1].id);
}

#[test]
fn debug_never_prints_the_token() {
    let token = minted();
    let shown = format!("{token:?}");
    assert_eq!(
        shown,
        format!("GrantToken({} bytes)", token.as_bytes().len())
    );
}

#[test]
fn grant_ref_is_the_first_eight_bytes_of_blake3_big_endian() {
    for t in [minted(), child(), grandchild()] {
        let h = blake3::hash(t.as_bytes());
        let want = u64::from_be_bytes(h.as_bytes()[..8].try_into().unwrap());
        assert_eq!(grant_ref(t.as_bytes()), want);
        assert_eq!(t.reference(), want);
    }
    // Two mints of the same limits differ (fresh ephemeral keys), so
    // their references differ too.
    assert_ne!(minted().reference(), minted().reference());
}

#[test]
fn verify_is_deterministic_and_bytes_stable() {
    let g = grandchild();
    let before = g.as_bytes().to_vec();
    let a = verify(g.as_bytes(), &trusted(), NOW).unwrap();
    let b = verify(g.as_bytes(), &trusted(), NOW).unwrap();
    assert_eq!(a, b);
    assert_eq!(g.as_bytes(), &before[..], "verify never changes the bytes");
    attenuate(&g, &trusted(), &narrower(), NOW).unwrap();
    assert_eq!(
        g.as_bytes(),
        &before[..],
        "attenuate never changes the parent"
    );
}

#[test]
fn fake_grant_verifies_to_its_limits() {
    let token = fake_grant(7, &narrow());
    let issuers = fake_issuers(7);
    let v = verify(token.as_bytes(), &issuers, NOW).unwrap();
    assert_eq!(v.effective, narrow());
    assert_eq!(
        v.issuer,
        Keypair::from_seed(KeyKind::Node, &[7; 32]).fingerprint()
    );
    assert_eq!(issuers.len(), 1);
    assert_eq!(
        verify(token.as_bytes(), &fake_issuers(8), NOW),
        Err(GrantError::Untrusted)
    );
}

/// A named-only tool beside `*` survives minting and attenuating; a child
/// that only says `*` loses it.
#[test]
fn a_named_only_tool_beside_all_travels_in_the_grant() {
    let mut owner = base();
    owner.tools = Tools::from_list(["*", "logs:read"]);
    let t = mint(&issuer(), &owner).unwrap();
    let v = verify(t.as_bytes(), &trusted(), NOW).unwrap();
    assert!(v.effective.tools.allows("logs:read"));
    assert!(v.effective.tools.allows("Read"));
    let mut star = owner.clone();
    star.tools = Tools::All;
    let child = attenuate(&t, &trusted(), &star, NOW).unwrap();
    let v = verify(child.as_bytes(), &trusted(), NOW).unwrap();
    assert!(!v.effective.tools.allows("logs:read"));
    assert!(v.effective.tools.allows("Read"));
    // `*` alone never widens to it.
    let plain = mint(&issuer(), &base()).unwrap();
    assert_eq!(
        attenuate(&plain, &trusted(), &owner, NOW),
        Err(GrantError::Widens)
    );
}
