//! What the H7 lints know of the plugin API: the object methods that need
//! a 0.5 scope, the theme tokens and the colour props. What a service
//! handle's member needs comes from the schema (`registry::METHODS` and
//! `GRANTS`), not from here.
//!
//! Hand-written: the tokens come from the Theme of the frozen v1 API
//! (`devtools/docs/types/h7.d.luau`). Keep it in step with it.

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
    ("Swap", "sessions", "swap"),
    ("OpenSession", "windows", "drive"),
    ("OpenAgent", "windows", "drive"),
    ("Compose", "windows", "drive"),
    ("NewChat", "windows", "drive"),
    ("Resume", "windows", "drive"),
    ("SwitchBackend", "windows", "drive"),
];

/// Members the runtime adds to a schema service's handle beside its
/// calls, by service key: `Plugins:Export`, `Plugins:Get`,
/// `Plugins:Interface` and `Plugins:Stale` (`h7_plugins_runtime::exports`), `Secrets:Get`, and 0.5's `Net:Get` and
/// `Net:Post` (`h7_plugins_runtime::secrets`). Keep it in step with them.
pub(crate) const RUNTIME_MEMBERS: &[(&str, &[&str])] = &[
    ("context", &["Provide"]),
    ("net", &["Get", "Post"]),
    ("plugins", &["Export", "Get", "Interface", "Stale"]),
    ("schedule", &["On"]),
    ("secrets", &["Get"]),
    ("tools", &["Handle"]),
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

/// The Settings getters (`apis/settings/Settings.d.luau`).
pub(crate) const GETTERS: &[&str] = &[
    "Bool",
    "MaybeBool",
    "Number",
    "MaybeNumber",
    "String",
    "MaybeString",
    "List",
    "MaybeList",
];

/// Whether `text` is a raw colour, `#rrggbb`.
pub(crate) fn raw_colour(text: &str) -> bool {
    text.len() == 7 && text.starts_with('#') && text[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::parse::services;

    #[test]
    fn every_object_method_names_a_known_service_and_scope() {
        for (method, key, scope) in OBJECT_METHODS {
            let Some(def) = services::by_key(key) else {
                panic!("{key}")
            };
            assert!(def.scope_names().contains(scope), "{method}");
        }
    }

    #[test]
    fn every_runtime_member_is_beside_a_schema_service_and_none_is_a_call() {
        use h7_services_api::registry::METHODS;
        for (key, members) in RUNTIME_MEMBERS {
            assert!(crate::catalog::by_key(key).is_some(), "{key}");
            for member in *members {
                let call = METHODS
                    .iter()
                    .any(|m| m.service == *key && m.method.eq_ignore_ascii_case(member));
                assert!(!call, "{key}:{member} is a call of the schema");
            }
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
