//! The keys H7 keeps for itself (plugin API v3 spec 10.2). The one list
//! is `[reserved]` in the schema's `actions.toml`; the catalog and
//! `@h7/client`'s keymap drop a binding that starts with one, and
//! `h7 plugin check` warns about a `[keys.<action>]` default that asks for
//! one, so authors see it before they publish.

use h7_services_api::registry;

/// The reserved first key of `keys` (`"ctrl+c"`, `"j"`, `"<leader>g"`,
/// `"Escape x"`) in a binding of mode `mode`, if it has one. In its own
/// surface a plugin has the input keys and plain characters.
pub fn reserved_first(keys: &str, mode: &str) -> Option<String> {
    registry::reserved_start(keys, mode == "surface")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_the_schemas() {
        assert!(registry::RESERVED_CORE_KEYS.contains(&"ctrl+c"));
        assert!(registry::RESERVED_INPUT_KEYS.contains(&"enter"));
        // The one list replaced the host's own copies (spec 10.2).
        let src = include_str!("keys.rs");
        for gone in ["CORE_KEYS: &[", "INPUT_KEYS: &["] {
            assert!(!src.contains(&format!("pub const {gone}")), "{gone}");
        }
    }

    #[test]
    fn core_keys_are_reserved_everywhere_and_input_keys_outside_a_surface() {
        assert_eq!(
            reserved_first("ctrl+c", "global").as_deref(),
            Some("ctrl+c")
        );
        assert_eq!(
            reserved_first("Ctrl+W", "surface").as_deref(),
            Some("ctrl+w")
        );
        assert_eq!(reserved_first("j", "transcript").as_deref(), Some("j"));
        assert_eq!(reserved_first("Escape", "composer").as_deref(), Some("esc"));
        assert_eq!(reserved_first("enter", "surface"), None);
        assert_eq!(reserved_first("j", "surface"), None);
        assert_eq!(reserved_first("ctrl+b", "global"), None);
        assert_eq!(reserved_first("<leader>g s", "global"), None);
        assert_eq!(
            reserved_first("pgdn x", "global").as_deref(),
            Some("pagedown")
        );
    }
}
