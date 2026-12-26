#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use biscuit_auth::builder::{fact, string};
use biscuit_auth::{Biscuit, BlockBuilder, PrivateKey};
use h7_identity::{
    GrantError, GrantToken, KeyKind, Keypair, Keyring, Level, Limits, MAX_BLOCKS, MAX_GRANT_BYTES,
    Tools, TrustedIssuers, WorkspaceScope, attenuate, biscuit_public, encode_context, grant_ref,
    mint, verify,
};
use support::OWNER;

const NOW: u64 = 500;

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
        expires_at: 1_000,
    }
}

fn narrow() -> Limits {
    let mut l = base();
    l.tools = Tools::only(["Read"]);
    l.isolation = Level::I1;
    l.token_budget = Some(100);
    l
}

fn hand_append(bytes: &[u8], block: BlockBuilder) -> Vec<u8> {
    let parsed = Biscuit::from(bytes, biscuit_public(&issuer().public()).unwrap()).unwrap();
    parsed.append(block).unwrap().to_vec().unwrap()
}

#[test]
fn a_minted_grant_verifies_to_its_limits() {
    let token = mint(&issuer(), &base()).unwrap();
    let v = verify(token.as_bytes(), &trusted(), NOW).unwrap();
    assert_eq!(v.effective, base());
    assert_eq!(v.issuer, issuer().fingerprint());
    assert_eq!(v.chain.len(), 1);
    assert_eq!(v.chain[0].limits, base());
}

#[test]
fn attenuation_narrows_and_keeps_the_parent_level() {
    let parent = mint(&issuer(), &base()).unwrap();
    let child = attenuate(&parent, &trusted(), &narrow(), NOW).unwrap();
    let v = verify(child.as_bytes(), &trusted(), NOW).unwrap();
    assert_eq!(v.effective, narrow());
    assert_eq!(v.chain.len(), 2);
    assert_eq!(v.chain[0].limits, base());
    let pv = verify(parent.as_bytes(), &trusted(), NOW).unwrap();
    assert_eq!(
        v.chain[0].id, pv.chain[0].id,
        "the parent level keeps its id"
    );
    assert_ne!(v.chain[0].id, v.chain[1].id);
    assert_ne!(child.reference(), parent.reference());
    assert_eq!(child.reference(), grant_ref(child.as_bytes()));
}

#[test]
fn an_unknown_context_version_or_field_is_refused() {
    let token = mint(&issuer(), &base()).unwrap();
    let v2 = encode_context(&narrow())
        .unwrap()
        .replacen("h7-grant/1 ", "h7-grant/2 ", 1);
    let hostile = hand_append(token.as_bytes(), BlockBuilder::new().context(v2));
    assert!(matches!(
        verify(&hostile, &trusted(), NOW),
        Err(GrantError::UnknownVersion(_))
    ));
    let extra = encode_context(&narrow())
        .unwrap()
        .replacen('{', "{\"new_narrowing\":1,", 1);
    let hostile = hand_append(token.as_bytes(), BlockBuilder::new().context(extra));
    assert!(
        matches!(
            verify(&hostile, &trusted(), NOW),
            Err(GrantError::Invalid(_))
        ),
        "fail closed"
    );
}

#[test]
fn trusted_issuers_come_from_the_keyrings_node_keys() {
    let home = tempfile::tempdir().unwrap();
    let mut ring = Keyring::open(home.path()).unwrap();
    ring.add(issuer().public(), KeyKind::Node, "laptop")
        .unwrap();
    let client = Keypair::from_seed(KeyKind::Client, &[5; 32]);
    ring.add(client.public(), KeyKind::Client, "tui-1").unwrap();
    let t = TrustedIssuers::from_keyring(&ring);
    assert!(t.is_trusted(&issuer().public()));
    assert!(
        !t.is_trusted(&client.public()),
        "only node keys issue grants"
    );
}

#[test]
fn widening_or_changing_the_owner_is_refused() {
    let parent = mint(&issuer(), &base()).unwrap();
    let mut wide = base();
    wide.token_budget = None;
    assert_eq!(
        attenuate(&parent, &trusted(), &wide, NOW),
        Err(GrantError::Widens)
    );
    let mut later = base();
    later.expires_at = 2_000;
    assert_eq!(
        attenuate(&parent, &trusted(), &later, NOW),
        Err(GrantError::Widens)
    );
    let mut other = base();
    other.owner = "mallory".into();
    assert_eq!(
        attenuate(&parent, &trusted(), &other, NOW),
        Err(GrantError::OwnerChanged)
    );
}

#[test]
fn an_untrusted_issuer_is_refused() {
    let stranger = Keypair::from_seed(KeyKind::Node, &[2; 32]);
    let token = mint(&stranger, &base()).unwrap();
    assert_eq!(
        verify(token.as_bytes(), &trusted(), NOW),
        Err(GrantError::Untrusted)
    );
    assert!(!trusted().is_trusted(&stranger.public()));
    assert!(trusted().is_trusted(&issuer().public()));
}

#[test]
fn a_tampered_token_is_refused() {
    let mut bytes = mint(&issuer(), &base()).unwrap().into_bytes();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0x55;
    assert!(matches!(
        verify(&bytes, &trusted(), NOW),
        Err(GrantError::Invalid(_))
    ));
}

#[test]
fn expiry_is_inclusive_then_refused() {
    let token = mint(&issuer(), &base()).unwrap();
    assert!(verify(token.as_bytes(), &trusted(), 1_000).is_ok());
    assert_eq!(
        verify(token.as_bytes(), &trusted(), 1_001),
        Err(GrantError::Expired)
    );
}

#[test]
fn a_hand_made_block_cannot_widen_or_add_facts() {
    let child = attenuate(
        &mint(&issuer(), &base()).unwrap(),
        &trusted(),
        &narrow(),
        NOW,
    )
    .unwrap();
    let block = BlockBuilder::new()
        .context(encode_context(&base()).unwrap())
        .fact(fact("tool", &[string("Bash")]))
        .unwrap();
    let hostile = hand_append(child.as_bytes(), block);
    let v = verify(&hostile, &trusted(), NOW).unwrap();
    assert_eq!(v.effective, narrow());
    assert!(!v.effective.tools.allows("Bash"));
}

#[test]
fn a_block_without_h7_limits_is_refused() {
    let token = mint(&issuer(), &base()).unwrap();
    let bare = hand_append(token.as_bytes(), BlockBuilder::new());
    assert!(matches!(
        verify(&bare, &trusted(), NOW),
        Err(GrantError::Invalid(_))
    ));
}

#[test]
fn a_hand_made_block_cannot_change_the_owner() {
    let token = mint(&issuer(), &base()).unwrap();
    let mut other = narrow();
    other.owner = "mallory".into();
    let block = BlockBuilder::new().context(encode_context(&other).unwrap());
    let hostile = hand_append(token.as_bytes(), block);
    assert_eq!(
        verify(&hostile, &trusted(), NOW),
        Err(GrantError::OwnerChanged)
    );
}

#[test]
fn oversized_tokens_and_bad_limits_are_refused() {
    assert_eq!(
        verify(&vec![0u8; MAX_GRANT_BYTES + 1], &trusted(), NOW),
        Err(GrantError::TooLarge)
    );
    let mut bad = base();
    bad.tools = Tools::only(["*"]);
    assert!(matches!(
        mint(&issuer(), &bad),
        Err(GrantError::BadLimits(_))
    ));
}

#[test]
fn debug_never_prints_the_token() {
    let token = mint(&issuer(), &base()).unwrap();
    let shown = format!("{token:?}");
    assert!(shown.starts_with("GrantToken("));
    assert!(shown.len() < 40);
}

fn parsed(bytes: &[u8]) -> Biscuit {
    Biscuit::from(bytes, biscuit_public(&issuer().public()).unwrap()).unwrap()
}

#[test]
fn mint_refuses_a_grant_over_the_size_limit() {
    let mut huge = base();
    huge.tools = Tools::only((0..200).map(|i| format!("mcp__srv__tool_{i:03}_{}", "x".repeat(80))));
    assert!(huge.validate().is_ok(), "the limits themselves are fine");
    assert_eq!(mint(&issuer(), &huge), Err(GrantError::TooLarge));
}

#[test]
fn attenuation_stops_at_the_block_limit() {
    let mut token = mint(&issuer(), &base()).unwrap();
    for _ in 1..MAX_BLOCKS {
        token = attenuate(&token, &trusted(), &narrow(), NOW).unwrap();
    }
    let v = verify(token.as_bytes(), &trusted(), NOW).unwrap();
    assert_eq!(v.chain.len(), MAX_BLOCKS);
    assert_eq!(
        attenuate(&token, &trusted(), &narrow(), NOW),
        Err(GrantError::TooLarge)
    );
    let over = hand_append(
        token.as_bytes(),
        BlockBuilder::new().context(encode_context(&narrow()).unwrap()),
    );
    assert!(
        over.len() <= MAX_GRANT_BYTES,
        "refused for its blocks, not its size"
    );
    assert_eq!(verify(&over, &trusted(), NOW), Err(GrantError::TooLarge));
}

#[test]
fn a_third_party_block_is_refused() {
    let token = mint(&issuer(), &base()).unwrap();
    let parent = parsed(token.as_bytes());
    let outsider = PrivateKey::new();
    let block = parent
        .third_party_request()
        .unwrap()
        .create_block(
            &outsider,
            BlockBuilder::new().context(encode_context(&narrow()).unwrap()),
        )
        .unwrap();
    let hostile = parent
        .append_third_party(outsider.public(), block)
        .unwrap()
        .to_vec()
        .unwrap();
    assert!(matches!(
        verify(&hostile, &trusted(), NOW),
        Err(GrantError::Invalid(_))
    ));
}

#[test]
fn a_sealed_token_is_refused() {
    let token = mint(&issuer(), &base()).unwrap();
    let sealed = parsed(token.as_bytes()).seal().unwrap().to_vec().unwrap();
    assert!(matches!(
        verify(&sealed, &trusted(), NOW),
        Err(GrantError::Invalid(_))
    ));
    assert!(matches!(
        attenuate(&GrantToken::from_bytes(sealed), &trusted(), &narrow(), NOW),
        Err(GrantError::Invalid(_))
    ));
}

#[test]
fn a_costly_hostile_block_is_cut_off() {
    let token = mint(&issuer(), &base()).unwrap();
    let mut code: String = (0..200).map(|i| format!("n({i});\n")).collect();
    code.push_str("pair($a, $b) <- n($a), n($b);\n");
    let block = BlockBuilder::new()
        .context(encode_context(&narrow()).unwrap())
        .code(code)
        .unwrap();
    let hostile = hand_append(token.as_bytes(), block);
    assert!(matches!(
        verify(&hostile, &trusted(), NOW),
        Err(GrantError::Invalid(_))
    ));
}

#[test]
fn a_clock_out_of_range_is_reported_as_such() {
    let token = mint(&issuer(), &base()).unwrap();
    assert_eq!(
        verify(token.as_bytes(), &trusted(), u64::MAX),
        Err(GrantError::Invalid("now is out of range".into()))
    );
}
