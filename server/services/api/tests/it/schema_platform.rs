#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::registry;
use h7_services_api::rt::{self, Isolation, Visibility};

fn method(key: &str, name: &str) -> &'static rt::MethodInfo {
    registry::method(key, name).unwrap_or_else(|| panic!("{key}.{name} missing"))
}

#[test]
fn trusted_only_calls() {
    for (key, call) in [
        ("config", "save_plugin_settings"),
        ("secrets", "set"),
        ("secrets", "remove"),
        ("secrets", "names_in"),
        ("secrets", "redact"),
    ] {
        assert_eq!(
            method(key, call).requires.isolation,
            Isolation::I0,
            "{key}.{call}"
        );
    }
}

#[test]
fn platform_calls_need_their_tool_grant() {
    for (key, call, tool) in [
        ("secrets", "redact", "secrets:redact"),
        ("secrets", "names_in", "secrets:redact"),
        ("tools", "invoke", "tools:invoke"),
        ("storage", "set", "storage:write"),
        ("storage", "get", "storage:read"),
        ("notify", "send", "notify:send"),
        ("activity", "set", "activity:set"),
    ] {
        assert_eq!(method(key, call).requires.tool, tool, "{key}.{call}");
    }
}

#[test]
fn the_secret_goes_only_to_the_vault() {
    // The vault calls: secrets.set and secrets.set_plugin (a plugin's
    // secret setting), each with its value as the one secret field.
    for call in ["set", "set_plugin"] {
        assert!(method("secrets", call).vault, "secrets.{call}");
    }
    assert!(!method("secrets", "names").vault);
    let mut vault: Vec<(&str, &str)> = registry::METHODS
        .iter()
        .filter(|m| m.vault)
        .map(|m| (m.service, m.method))
        .collect();
    vault.sort_unstable();
    assert_eq!(
        vault,
        [("secrets", "set"), ("secrets", "set_plugin")],
        "the only vault calls"
    );
    // No other service message carries a secret.
    let mut fields: Vec<(&str, &str)> = registry::SECRET_FIELDS
        .iter()
        .filter(|(msg, _)| msg.starts_with("h7.svc."))
        .copied()
        .collect();
    fields.sort_unstable();
    assert_eq!(
        fields,
        [
            ("h7.svc.secrets.SetPluginRequest", "value"),
            ("h7.svc.secrets.SetRequest", "value"),
        ]
    );
}

#[test]
fn logged_events_of_platform_services() {
    for kind in [
        "config.plugin_settings_saved",
        "tools.tool_registered",
        "tools.tool_unregistered",
        "storage.stored",
        "storage.removed",
    ] {
        assert!(registry::event_by_log_kind(kind).is_some(), "{kind}");
    }
}

#[test]
fn storage_events_stay_on_the_server() {
    for (event, visibility) in [
        ("stored", Visibility::ServerOnly),
        ("removed", Visibility::ServerOnly),
    ] {
        assert_eq!(
            registry::event("storage", event).unwrap().visibility,
            visibility,
            "storage.{event}"
        );
    }
}

#[test]
fn declared_errors_are_registered() {
    for code in [
        "h7/config_stale",
        "h7/tools_unknown",
        "h7/secrets_bad_name",
        "h7/notify_failed",
        "h7/activity_bad_app_id",
        "h7/storage_quota",
    ] {
        assert!(registry::error(code).is_some(), "{code}");
    }
}
