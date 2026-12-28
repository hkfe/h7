//! The keys H7 keeps for itself (spec §6.7). The key map (h7-lua's
//! `keymap`) drops them from every plugin's binding; `h7 plugin check`
//! warns about a `[keys.<action>]` default that asks for one, so authors
//! see it before they publish.

/// Keys H7 uses in every mode: quit, copy, chats, the thread that needs
/// you, new line, the pager, unfolding tools, pasting images, the model,
/// effort and mode pickers, the settings, the plugins' panels, splits and
/// scrolling. No plugin takes one.
pub const CORE_KEYS: &[&str] = &[
    "ctrl+c",
    "ctrl+d",
    "ctrl+r",
    "ctrl+n",
    "ctrl+j",
    "ctrl+o",
    "alt+o",
    "ctrl+v",
    "alt+v",
    "alt+m",
    "alt+e",
    "alt+p",
    "alt+s",
    "alt+l",
    "ctrl+w",
    "ctrl+up",
    "ctrl+down",
    "ctrl+home",
    "ctrl+end",
];

/// Keys the composer, the cards and the lists answer to. With any plain
/// character, no plugin takes one outside its own surface.
pub const INPUT_KEYS: &[&str] = &[
    "enter",
    "shift+enter",
    "alt+enter",
    "ctrl+enter",
    "esc",
    "tab",
    "shift+tab",
    "up",
    "down",
    "left",
    "right",
    "home",
    "end",
    "pageup",
    "pagedown",
    "backspace",
    "delete",
];

/// True if a plugin cannot take `first`, a key's first key written as the
/// key map writes it (`ctrl+b`), outside its own surface (`surface`
/// false) or in it (`surface` true). In its own surface a plugin has the
/// input keys and plain characters.
pub fn reserved(first: &str, surface: bool) -> bool {
    if CORE_KEYS.contains(&first) {
        return true;
    }
    !surface && (INPUT_KEYS.contains(&first) || first.chars().count() == 1)
}

/// The reserved first key of `keys` (`"ctrl+c"`, `"j"`, `"<leader>g"`,
/// `"Escape x"`) in a binding of mode `mode`, if it has one. A rough
/// normal form, enough to warn: modifiers and names lower case, the usual
/// aliases (`escape`, `return`, `pgup`, `pgdn`). A chord that starts with
/// `<leader>` starts with the leader, which is never a plugin's either but
/// is not reserved.
pub fn reserved_first(keys: &str, mode: &str) -> Option<String> {
    let first = keys.split_whitespace().next()?;
    if first.len() >= 8 && first[..8].eq_ignore_ascii_case("<leader>") {
        return None;
    }
    let first = match first.rsplit_once('+') {
        Some((mods, name)) if !name.is_empty() && name.chars().count() > 1 => {
            format!("{}+{}", mods.to_ascii_lowercase(), alias(name))
        }
        Some((mods, name)) => format!("{}+{}", mods.to_ascii_lowercase(), name.to_lowercase()),
        None if first.chars().count() == 1 => first.to_string(),
        None => alias(first),
    };
    reserved(&first, mode == "surface").then_some(first)
}

fn alias(name: &str) -> String {
    match name.to_ascii_lowercase().as_str() {
        "escape" => "esc".into(),
        "return" => "enter".into(),
        "pgup" => "pageup".into(),
        "pgdn" => "pagedown".into(),
        other => other.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
