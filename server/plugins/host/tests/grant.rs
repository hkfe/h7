#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::time::Duration;

use h7_identity::{KeyKind, Keypair, Level, Tools, TrustedIssuers, verify};
use h7_plugins_host::catalog::Uses;
use h7_plugins_host::grant::{self, GRANT_LIFETIME, GRANT_RENEW};

fn uses() -> Uses {
    Uses {
        names: BTreeSet::from(["Plugins".to_string()]),
        tools: BTreeSet::from(["plugins:read".to_string()]),
        forced: None,
    }
}

#[test]
fn limits_are_i1_the_declared_tools_the_export_tools_and_plugin_agents_children() {
    let l = grant::limits("you", &uses(), 3, 1_000, GRANT_LIFETIME);
    assert_eq!(l.owner, "you");
    assert_eq!(l.isolation, Level::I1);
    assert_eq!(l.concurrency, Some(3));
    // plugin:invoke and plugin:exports are always there, or Plugins:Get
    // and every lazy-library wake would be refused by the Warden (C1).
    assert_eq!(
        l.tools,
        Tools::only(["plugin:exports", "plugin:invoke", "plugins:read"])
    );
    assert_eq!(l.expires_at, 1_000 + GRANT_LIFETIME.as_secs());
    assert!(l.workspace.is_none());
    assert!(l.token_budget.is_none() && l.wall_budget_ms.is_none());
}

#[test]
fn a_plugin_with_no_services_still_gets_the_export_tools() {
    let l = grant::limits("you", &Uses::default(), 3, 1_000, GRANT_LIFETIME);
    assert_eq!(l.tools, Tools::only(grant::PLUGIN_TOOLS));
}

#[test]
fn the_grant_is_renewed_at_half_its_life() {
    assert_eq!(grant::renew_after(GRANT_LIFETIME), GRANT_RENEW);
    assert_eq!(
        grant::renew_after(Duration::from_secs(4)),
        Duration::from_secs(2)
    );
}

#[test]
fn the_minted_grant_verifies_under_the_node_key_until_it_expires() {
    let key = Keypair::generate(KeyKind::Node).unwrap();
    let token = grant::mint_for(&key, "you", &uses(), 3, 1_000, GRANT_LIFETIME).unwrap();
    let mut trusted = TrustedIssuers::new();
    trusted.trust(key.public());
    let v = verify(token.as_bytes(), &trusted, 1_001).unwrap();
    assert_eq!(v.effective.concurrency, Some(3));
    assert!(
        verify(
            token.as_bytes(),
            &trusted,
            1_000 + GRANT_LIFETIME.as_secs() + 1
        )
        .is_err(),
        "an old grant expires"
    );
}
