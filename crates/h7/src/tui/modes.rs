//! Permission modes as people read them: a plain label and what the mode
//! does, for the backend names H7 knows (spec §5.4). Anything else shows as
//! the backend names it.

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

/// The status and picker text of a mode that cannot be switched.
pub const NO_MODES: &str = "cannot switch permissions";

/// The status text of a backend that lists no models.
pub const NO_MODELS: &str = "lists no models";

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
/// modes. The cycle never lands on bypass: that is only picked by name in
/// the `/permissions` picker. An unknown (or unset) current mode, or bypass
/// itself, moves to the first mode that asks.
pub fn next(modes: &[String], current: Option<&str>) -> Option<String> {
    let current = current.unwrap_or("default");
    let cycle: Vec<&String> = modes.iter().filter(|m| !is_bypass(m)).collect();
    let at = cycle.iter().position(|m| *m == current);
    let next = at.map_or(0, |at| (at + 1) % cycle.len());
    cycle.get(next).map(|m| (*m).clone())
}

/// Whether the mode runs every tool without asking.
pub fn is_bypass(name: &str) -> bool {
    matches!(name, "bypassPermissions" | "full-access")
}

/// The tag the input row always shows while the mode is bypass, whatever
/// plugins draw (spec: TUI look, layout).
pub const BYPASS_TAG: &str = "bypass";

/// The models of a backend as picker rows, `current` on the session's.
pub fn model_entries(models: &[String], current: Option<&str>) -> Vec<Entry> {
    models
        .iter()
        .map(|name| Entry {
            label: name.clone(),
            detail: String::new(),
            tag: String::new(),
            current: current == Some(name.as_str()),
            disabled: None,
            danger: false,
            lead: Vec::new(),
            tag_tone: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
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
    fn the_cycle_never_lands_on_bypass() {
        let claude: Vec<String> = ["default", "acceptEdits", "plan", "bypassPermissions"]
            .map(String::from)
            .into();
        assert_eq!(next(&claude, Some("plan")).as_deref(), Some("default"));
        // From bypass the cycle goes back to the first mode that asks.
        assert_eq!(
            next(&claude, Some("bypassPermissions")).as_deref(),
            Some("default")
        );
        let mut seen = vec![];
        let mut at = Some("default".to_owned());
        for _ in 0..8 {
            at = next(&claude, at.as_deref());
            seen.push(at.clone().unwrap());
        }
        assert!(!seen.iter().any(|m| is_bypass(m)), "{seen:?}");
        let codex: Vec<String> = ["default", "read-only", "full-access"]
            .map(String::from)
            .into();
        assert_eq!(next(&codex, Some("read-only")).as_deref(), Some("default"));
        assert_eq!(
            next(&codex, Some("full-access")).as_deref(),
            Some("default")
        );
        let only_bypass = vec!["bypassPermissions".to_owned()];
        assert_eq!(next(&only_bypass, Some("default")), None);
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
    fn bypass_is_known_by_both_names() {
        assert!(is_bypass("bypassPermissions") && is_bypass("full-access"));
        assert!(!is_bypass("acceptEdits"));
        assert_eq!(label("bypassPermissions"), BYPASS_TAG);
    }

    #[test]
    fn model_rows_mark_the_current_one() {
        let models = ["opus".to_owned(), "sonnet".to_owned()];
        let rows = model_entries(&models, Some("sonnet"));
        assert_eq!(rows.len(), 2);
        assert!(!rows[0].current && rows[1].current);
        assert_eq!(rows[0].label, "opus");
    }
}
