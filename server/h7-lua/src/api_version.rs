//! The plugin API's version and the features a plugin can probe for.
//!
//! `h7.api.version` is [`API_VERSION`]; `h7.api.has(name)` is whether
//! [`FEATURES`] has `name`. A plugin checks for an addition with `has`
//! rather than comparing versions. docs/plugins/contract.md lists the
//! feature names; each pull request that ships one adds it here. The
//! release pull request bumps [`API_VERSION`]'s minor, not feature pull
//! requests.

/// The plugin API's version, semver. A manifest's `[h7] api` range is
/// checked against it.
pub const API_VERSION: &str = "1.0.0";

/// The features this build has, from the contract's list.
pub const FEATURES: &[&str] = &[
    "bus",
    "chats",
    "claude.observe",
    "exports",
    "future",
    "http",
    "scrub",
    "secret",
    "session.swap",
    "store",
];

/// Whether this build has feature `name`.
pub fn has(name: &str) -> bool {
    FEATURES.contains(&name)
}

/// Every feature name the contract allows (docs/plugins/contract.md): the
/// only names [`FEATURES`] may hold.
pub const KNOWN: &[&str] = &[
    "future",
    "store",
    "store.log",
    "store.files",
    "http",
    "secret",
    "bus",
    "exports",
    "claude.observe",
    "narrow.pre_tool",
    "intercept.tool_rewrite",
    "intercept.prompt_rewrite",
    "intercept.prompt_check",
    "intercept.context",
    "intercept.tool_after",
    "intercept.turn_stop",
    "chats",
    "scrub",
    "session.swap",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_is_semver() {
        let parts: Vec<&str> = API_VERSION.split('.').collect();
        assert_eq!(parts.len(), 3);
        for part in parts {
            assert!(part.parse::<u32>().is_ok(), "{API_VERSION}");
        }
    }

    #[test]
    fn features_are_known_and_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for feature in FEATURES {
            assert!(KNOWN.contains(feature), "{feature} is not in the contract");
            assert!(seen.insert(feature), "{feature} twice");
        }
    }

    #[test]
    fn the_contract_lists_every_known_feature() {
        let contract = include_str!("../../../docs/plugins/contract.md");
        for feature in KNOWN {
            assert!(
                contract.contains(&format!("`{feature}`")),
                "{feature} is not in docs/plugins/contract.md"
            );
        }
    }
}
