//! Permission modes as people read them: a plain label and what the mode
//! does, for the backend names H7 knows (spec §5.4). Anything else shows as
//! the backend names it.

use super::glyphs::Glyphs;
use super::popup::Entry;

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

/// The footer and picker text of a mode that cannot be switched.
pub const NO_MODES: &str = "cannot switch permissions";

/// The plain label, the description and whether the mode never asks, for a
/// backend's mode name (spec §5.4). `agent` is the agent's display name, for
/// the description of `auto`. Unknown names stand for themselves.
pub fn describe(name: &str, agent: &str) -> (String, String, bool) {
    let known = KNOWN.iter().find(|(n, _, _)| *n == name);
    let description = match (name, known) {
        ("auto", _) => format!("{agent} decides when to ask"),
        (_, Some((_, _, description))) => (*description).to_owned(),
        _ => String::new(),
    };
    (label(name).to_owned(), description, is_bypass(name))
}

/// A backend's display name: `claude` reads `Claude`.
pub fn display_name(backend: &str) -> String {
    let mut chars = backend.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The picker's rows in the backend's order, `current` on the active mode.
pub fn entries(modes: &[String], current: Option<&str>, agent: &str) -> Vec<Entry> {
    modes
        .iter()
        .map(|name| {
            let (label, detail, danger) = describe(name, agent);
            Entry {
                label,
                detail,
                tag: name.clone(),
                current: current == Some(name.as_str()),
                disabled: None,
                danger,
                lead: Vec::new(),
                tag_tone: None,
            }
        })
        .collect()
}

/// The mode after `current` in the backend's order, wrapping; `None` without
/// modes. An unknown (or unset) current mode counts as the first.
pub fn next(modes: &[String], current: Option<&str>) -> Option<String> {
    let current = current.unwrap_or("default");
    let at = modes.iter().position(|m| m == current).unwrap_or(0);
    let step = usize::from(modes.iter().any(|m| m == current));
    modes.get((at + step) % modes.len().max(1)).cloned()
}

/// Whether the mode runs every tool without asking.
pub fn is_bypass(name: &str) -> bool {
    matches!(name, "bypassPermissions" | "full-access")
}

/// What the footer says for a mode: bypass spells out that it never asks.
pub fn footer_label(name: &str, g: &Glyphs) -> String {
    if is_bypass(name) {
        format!("bypass {} never asks", g.dash)
    } else {
        label(name).to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::super::glyphs::UNICODE;
    use super::*;

    #[test]
    fn known_modes_get_plain_words_and_bypass_is_dangerous() {
        assert_eq!(
            describe("default", "Claude"),
            (
                "ask first".into(),
                "asks before every edit and command".into(),
                false
            )
        );
        assert_eq!(describe("acceptEdits", "Claude").0, "auto-accept edits");
        assert_eq!(describe("auto", "Claude").1, "Claude decides when to ask");
        assert_eq!(describe("auto", "Codex").1, "Codex decides when to ask");
        assert!(describe("bypassPermissions", "Claude").2);
        assert!(describe("full-access", "Codex").2);
        assert_eq!(
            describe("yolo", "Claude"),
            ("yolo".into(), String::new(), false)
        );
    }

    #[test]
    fn the_picker_lists_exactly_the_backend_modes_in_order() {
        let modes: Vec<String> = ["default", "acceptEdits", "plan", "bypassPermissions"]
            .map(String::from)
            .into();
        let e = entries(&modes, Some("default"), "Claude");
        assert_eq!(
            e.iter().map(|e| e.tag.as_str()).collect::<Vec<_>>(),
            ["default", "acceptEdits", "plan", "bypassPermissions"]
        );
        assert!(e[0].current && !e[1].current);
        assert!(e[3].danger && !e[0].danger);
        assert_eq!(e[0].label, "ask first");
        assert!(!e.iter().any(|e| e.tag == "auto"), "only when reported");
        assert_eq!(
            next(&modes, Some("bypassPermissions")).as_deref(),
            Some("default")
        );
        assert_eq!(
            next(&modes, Some("default")).as_deref(),
            Some("acceptEdits")
        );
        // No mode yet means the default one; an unknown current starts over.
        assert_eq!(next(&modes, None).as_deref(), Some("acceptEdits"));
        assert_eq!(next(&modes, Some("zzz")).as_deref(), Some("default"));
        assert_eq!(next(&[], Some("default")), None);
        assert_eq!(display_name("claude"), "Claude");
    }

    #[test]
    fn known_names_get_plain_labels_and_others_stay() {
        assert_eq!(label("default"), "ask first");
        assert_eq!(label("acceptEdits"), "auto-accept edits");
        assert_eq!(label("read-only"), "read-only");
        assert_eq!(
            describe("plan", "Claude").1,
            "reads and plans, changes nothing"
        );
        assert_eq!(describe("weird", "Claude").1, "");
    }

    #[test]
    fn bypass_never_hides_what_it_means() {
        assert!(is_bypass("bypassPermissions") && is_bypass("full-access"));
        assert!(!is_bypass("acceptEdits"));
        assert_eq!(
            footer_label("bypassPermissions", &UNICODE),
            "bypass — never asks"
        );
        assert_eq!(footer_label("default", &UNICODE), "ask first");
    }
}
