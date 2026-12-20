//! The generated service table (src/gen/services.rs, from apis/) holds
//! together: every scope it implies exists, tiers and parameter kinds are
//! known words, and the keys are the lower-case service names.

use h7_manifest::services::{self, SERVICES};

const TIERS: &[&str] = &["official", "verified", "community", "unverified"];
const KINDS: &[&str] = &["paths", "programs", "hosts", "enum-list", "tool-list"];

#[test]
fn every_service_once_in_index_order() {
    let keys: Vec<&str> = services::keys().collect();
    assert_eq!(keys.len(), 27);
    assert_eq!(keys[0], "ui");
    let mut sorted = keys.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), keys.len(), "a key twice: {keys:?}");
    for key in keys {
        assert!(key.chars().all(|c| c.is_ascii_lowercase()), "{key}");
    }
}

#[test]
fn scopes_and_params_are_consistent() {
    for svc in SERVICES {
        assert_eq!(svc.version.0, 2, "{}", svc.key);
        for scope in svc.scopes {
            for implied in scope.implies {
                assert!(
                    svc.scope(implied).is_some(),
                    "{}.{} implies {implied}",
                    svc.key,
                    scope.name
                );
            }
            for tier in scope.tiers {
                assert!(TIERS.contains(tier), "{}.{}: {tier}", svc.key, scope.name);
            }
        }
        for param in svc.params {
            assert!(
                KINDS.contains(&param.kind),
                "{}.{}: {}",
                svc.key,
                param.name,
                param.kind
            );
        }
    }
}

#[test]
fn spec_examples() {
    let sessions = services::get("sessions").unwrap();
    assert_eq!(sessions.scope("bypass").unwrap().implies, &["drive"]);
    assert!(
        services::get("approvals")
            .unwrap()
            .scope("narrow")
            .unwrap()
            .eager
    );
    assert_eq!(
        services::get("plugins")
            .unwrap()
            .scope("manage")
            .unwrap()
            .tiers,
        &["official"]
    );
    let fs = services::get("fs").unwrap();
    assert_eq!(fs.param("read").unwrap().kind, "paths");
    assert!(
        services::get("net")
            .unwrap()
            .param("hosts")
            .unwrap()
            .required
    );
    assert!(services::get("Sessions").is_none());
}
