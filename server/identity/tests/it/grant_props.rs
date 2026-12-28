//! Grant properties. Layer 1 runs `mint_then_verify_round_trips` and
//! `attenuation_never_widens` at `cases(32)`; the other two sign a block
//! per step and run nightly.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::support;

use biscuit_auth::{Biscuit, BlockBuilder};
use h7_identity::{
    GrantError, KeyKind, Keypair, TrustedIssuers, attenuate, biscuit_public, encode_context, mint,
    verify,
};
use proptest::prelude::*;
use support::arb_limits;

const NOW: u64 = 500;

/// Layer 1 runs `n` cases; the nightly job sets `PROPTEST_CASES`.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(n)
}

fn setup() -> (Keypair, TrustedIssuers) {
    let kp = Keypair::from_seed(KeyKind::Node, &[1; 32]);
    let mut t = TrustedIssuers::new();
    t.trust(kp.public());
    (kp, t)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases(32)))]

    #[test]
    fn mint_then_verify_round_trips(l in arb_limits()) {
        let (kp, t) = setup();
        let token = mint(&kp, &l).unwrap();
        prop_assert_eq!(verify(token.as_bytes(), &t, NOW).unwrap().effective, l);
    }

    #[test]
    fn attenuation_never_widens(
        base in arb_limits(),
        steps in prop::collection::vec((arb_limits(), any::<bool>()), 1..5),
    ) {
        // Most steps are `current.meet(random)`, always within, so the
        // success path is exercised; some are raw random limits.
        let (kp, t) = setup();
        let mut token = mint(&kp, &base).unwrap();
        let mut current = base;
        for (raw, take_raw) in steps {
            let step = if take_raw { raw } else { current.meet(&raw) };
            match attenuate(&token, &t, &step, NOW) {
                Ok(next) => {
                    prop_assert!(step.is_within(&current));
                    let v = verify(next.as_bytes(), &t, NOW).unwrap();
                    prop_assert!(v.effective.is_within(&current));
                    prop_assert_eq!(&v.effective, &step);
                    current = v.effective;
                    token = next;
                }
                Err(e) => {
                    prop_assert!(take_raw, "a meet step is always within: {e:?}");
                    prop_assert_eq!(e, GrantError::Widens);
                    prop_assert!(!step.is_within(&current));
                }
            }
        }
    }

    // Nightly: one Biscuit signature per case adds up at high counts.
    #[test]
    #[ignore = "nightly"]
    fn meet_steps_always_attenuate(base in arb_limits(), raw in arb_limits()) {
        let (kp, t) = setup();
        let token = mint(&kp, &base).unwrap();
        let step = base.meet(&raw);
        let next = attenuate(&token, &t, &step, NOW).unwrap();
        prop_assert_eq!(verify(next.as_bytes(), &t, NOW).unwrap().effective, step);
    }

    #[test]
    #[ignore = "nightly"]
    fn hand_made_blocks_never_widen(base in arb_limits(), claims in prop::collection::vec(arb_limits(), 1..4)) {
        let (kp, t) = setup();
        let root = biscuit_public(&kp.public()).unwrap();
        let mut bytes = mint(&kp, &base).unwrap().into_bytes();
        let mut current = base;
        for claim in claims {
            let parsed = Biscuit::from(&bytes, root).unwrap();
            let block = BlockBuilder::new().context(encode_context(&claim).unwrap());
            bytes = parsed.append(block).unwrap().to_vec().unwrap();
            let v = verify(&bytes, &t, NOW).unwrap();
            prop_assert!(v.effective.is_within(&current));
            prop_assert_eq!(&v.effective, &current.meet(&claim));
            current = v.effective;
        }
    }
}
