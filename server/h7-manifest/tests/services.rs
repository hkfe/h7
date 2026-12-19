//! The service registry is the one list of what a plugin may declare.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeSet;

use h7_manifest::parse;
use h7_manifest::services::{self, Form};

fn manifest(extra: &str) -> Result<h7_manifest::Manifest, Vec<h7_manifest::Problem>> {
    let text = format!(
        "schema = 2\nname = \"probe\"\nversion = \"0.1.0\"\ndescription = \"t\"\n[h7]\napi = \"^1\"\n{extra}\n"
    );
    parse(&text, "plugin.toml")
}

/// A `[permissions]` line declaring `key` in the form it takes.
fn declare(key: &str) -> String {
    let form = services::get(key).expect("a registry key").form;
    match form {
        Form::Reason => format!("{key} = \"why\""),
        Form::Programs => format!("{key} = {{ programs = [\"git\"] }}"),
        Form::Hosts => format!("{key} = {{ hosts = [\"api.github.com\"] }}"),
    }
}

#[test]
fn the_manifest_accepts_exactly_the_registry_keys() {
    let keys: BTreeSet<&str> = services::keys().collect();
    assert!(!keys.is_empty());
    let lines: Vec<String> = keys.iter().map(|k| declare(k)).collect();
    let m = manifest(&format!("[permissions]\n{}", lines.join("\n")))
        .unwrap_or_else(|p| panic!("{p:?}"));
    let declared: BTreeSet<String> = m.permissions.names().into_iter().collect();
    let keys: BTreeSet<String> = keys.into_iter().map(String::from).collect();
    assert_eq!(declared, keys);
}

#[test]
fn keys_outside_the_registry_are_refused() {
    for key in ["index", "context", "prompt", "alter", "steer", "nope"] {
        assert!(services::get(key).is_none(), "{key}");
        let refused = manifest(&format!("[permissions]\n{key} = true")).unwrap_err();
        assert!(
            refused
                .iter()
                .any(|p| p.key == ["permissions".to_string(), key.to_string()]),
            "{key}: {refused:?}"
        );
    }
}

#[test]
fn a_hook_service_loads_eagerly() {
    let hooks: Vec<&str> = services::SERVICES
        .iter()
        .filter(|s| s.hook)
        .map(|s| s.key)
        .collect();
    assert_eq!(hooks, ["guard"]);
    for hook in hooks {
        let refused = manifest(&format!(
            "[permissions]\n{}\n[load]\nlazy = true",
            declare(hook)
        ))
        .unwrap_err();
        assert!(
            refused.iter().any(|p| p.message.contains("loads eagerly")),
            "{refused:?}"
        );
    }
}

#[test]
fn registry_keys_are_unique() {
    let mut seen = BTreeSet::new();
    for s in services::SERVICES {
        assert!(seen.insert(s.key), "{} twice", s.key);
    }
}
