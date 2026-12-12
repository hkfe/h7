//! Permission modes as people read them: a plain label and what the mode
//! does, for the backend names H7 knows (spec §5.4). Anything else shows as
//! the backend names it.

/// (backend name, label, description).
const KNOWN: &[(&str, &str, &str)] = &[
    ("default", "ask first", "asks before every edit and command"),
    (
        "acceptEdits",
        "auto-accept edits",
        "edits files without asking, asks before commands",
    ),
    ("plan", "plan only", "reads and plans, changes nothing"),
    ("auto", "auto", "the agent decides when to ask"),
    ("bypassPermissions", "bypass", "never asks, runs every tool"),
    ("full-access", "bypass", "never asks, runs every tool"),
    (
        "dontAsk",
        "don't ask",
        "denies anything not already allowed",
    ),
];

/// The plain label of a backend's mode name.
pub fn label(name: &str) -> &str {
    KNOWN
        .iter()
        .find(|(n, _, _)| *n == name)
        .map_or(name, |(_, label, _)| label)
}

/// What a mode does, when H7 knows the name.
#[allow(dead_code)] // the /permissions picker
pub fn describe(name: &str) -> Option<&'static str> {
    KNOWN
        .iter()
        .find(|(n, _, _)| *n == name)
        .map(|(_, _, description)| *description)
}

/// Whether the mode runs every tool without asking.
pub fn is_bypass(name: &str) -> bool {
    matches!(name, "bypassPermissions" | "full-access")
}

/// What the footer says for a mode: bypass spells out that it never asks.
pub fn footer_label(name: &str) -> String {
    if is_bypass(name) {
        "bypass — never asks".to_owned()
    } else {
        label(name).to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_names_get_plain_labels_and_others_stay() {
        assert_eq!(label("default"), "ask first");
        assert_eq!(label("acceptEdits"), "auto-accept edits");
        assert_eq!(label("read-only"), "read-only");
        assert_eq!(describe("plan"), Some("reads and plans, changes nothing"));
        assert_eq!(describe("weird"), None);
    }

    #[test]
    fn bypass_never_hides_what_it_means() {
        assert!(is_bypass("bypassPermissions") && is_bypass("full-access"));
        assert!(!is_bypass("acceptEdits"));
        assert_eq!(footer_label("bypassPermissions"), "bypass — never asks");
        assert_eq!(footer_label("default"), "ask first");
    }
}
