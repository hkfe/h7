//! What the H7 lints know of the plugin API: the members that need a
//! scope, the theme tokens and the colour props.
//!
//! A hand-written stand-in for the registry generated from `apis/` (plan
//! tasks M0.7 and M1.3): the scopes come from the `Scope <name>.` doc lines
//! of each `.d.luau`, the tokens from `apis/theme/Theme.d.luau`. Keep it in
//! step with those files until the generated one replaces it.

/// Members of a service handle that need a scope: `(service, member,
/// scope)`. A scope that is a parameter of the service (Fs `write`) means
/// the parameter must list something.
pub(crate) const MEMBERS: &[(&str, &str, &str)] = &[
    ("Agents", "Start", "start"),
    ("Approvals", "Pending", "observe"),
    ("Approvals", "Narrow", "narrow"),
    ("Backends", "Hook", "hooks"),
    ("Chat", "Transcript", "read"),
    ("Chat", "Rename", "write"),
    ("Chat", "Pin", "write"),
    ("Chat", "Fork", "write"),
    ("Clipboard", "Read", "read"),
    ("Fs", "Write", "write"),
    ("Git", "AddWorktree", "write"),
    ("Git", "RemoveWorktree", "write"),
    ("Git", "DeleteBranch", "write"),
    ("Git", "Fetch", "write"),
    ("History", "Usage", "usage"),
    ("History", "PluginUsage", "usage"),
    ("History", "Scan", "read"),
    ("History", "Read", "read"),
    ("Plugins", "All", "manage"),
    ("Plugins", "Costs", "manage"),
    ("Plugins", "Log", "manage"),
    ("Plugins", "Health", "manage"),
    ("Plugins", "Registry", "manage"),
    ("Plugins", "Install", "manage"),
    ("Plugins", "Update", "manage"),
    ("Plugins", "Remove", "manage"),
    ("Plugins", "Enable", "manage"),
    ("Plugins", "Reload", "manage"),
    ("Theme", "Register", "define"),
    ("Theme", "Use", "define"),
    ("Theme", "SetMotion", "define"),
];

/// Methods of objects (a `Session`, a `Window`) that need a scope of the
/// service that owns the object: `(method, service key, scope)`. A call by
/// name is taken as a call to them, except `Send`, which a Notify handle has
/// too (`Notify:Send`); the lints skip `Send` when `notify` is declared.
pub(crate) const OBJECT_METHODS: &[(&str, &str, &str)] = &[
    ("Send", "sessions", "drive"),
    ("Steer", "sessions", "drive"),
    ("Interrupt", "sessions", "drive"),
    ("SetModel", "sessions", "drive"),
    ("SetMode", "sessions", "drive"),
    ("SetEffort", "sessions", "drive"),
    ("OpenSession", "windows", "drive"),
    ("OpenAgent", "windows", "drive"),
    ("Compose", "windows", "drive"),
    ("NewChat", "windows", "drive"),
    ("Resume", "windows", "drive"),
];

/// The scope `Session:SetMode` needs for this mode.
pub(crate) const BYPASS_MODE: &str = "bypassPermissions";

/// The theme tokens (`export type Token` in `Theme.d.luau`).
pub(crate) const TOKENS: &[&str] = &[
    "fg",
    "t0",
    "t0b",
    "t1",
    "t2",
    "t3",
    "t4",
    "hair",
    "faint",
    "cursor",
    "accent",
    "accent_dim",
    "accent_deep",
    "ok",
    "warn",
    "err",
    "err_dim",
    "user_bg",
    "user_mark",
    "user_fg",
    "assistant",
    "strong",
    "code",
    "heading",
    "code_kw",
    "code_str",
    "lnum",
    "tool_text",
    "look",
    "edit",
    "create",
    "run",
    "fail",
    "web",
    "mcp",
    "agent",
    "think",
    "think_txt",
    "plan",
    "add_fg",
    "del_fg",
    "add_bg",
    "del_bg",
    "diff_txt",
    "sel_bg",
    "meter_on",
    "meter_off",
    "agent_band",
    "agent_rail",
    "head_bg",
    "badge_bg",
    "badge_fg",
    "gold",
    "forge_1",
    "forge_2",
    "forge_3",
    "forge_4",
    "forge_light",
];

/// The UI props that take a Token (`apis/ui/View.d.luau`).
pub(crate) const COLOUR_PROPS: &[&str] = &["Color", "Bg", "BorderColor", "Track"];

/// The Settings getters and the setting types each reads.
pub(crate) const GETTERS: &[&str] = &["Bool", "Number", "String", "MaybeString", "List"];

/// Whether `text` is a raw colour, `#rrggbb`.
pub(crate) fn raw_colour(text: &str) -> bool {
    text.len() == 7 && text.starts_with('#') && text[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::services;

    #[test]
    fn every_member_names_a_known_service_and_scope() {
        for (svc, member, scope) in MEMBERS {
            let Some(def) = services::by_name(svc) else {
                panic!("{svc}")
            };
            let known = def.scope_names().contains(scope)
                || def.params.iter().any(|(name, _, _)| name == scope);
            assert!(known, "{svc}.{member}: {scope}");
        }
        for (method, key, scope) in OBJECT_METHODS {
            let Some(def) = services::by_key(key) else {
                panic!("{key}")
            };
            assert!(def.scope_names().contains(scope), "{method}");
        }
    }

    #[test]
    fn raw_colours_are_six_hex_digits() {
        assert!(raw_colour("#a0B1c2"));
        assert!(!raw_colour("#abc"));
        assert!(!raw_colour("#a0b1c2ff"));
        assert!(!raw_colour("#a0b1cg"));
        assert!(TOKENS.contains(&"warn"));
    }
}
