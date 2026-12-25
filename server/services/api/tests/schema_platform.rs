#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::{pb, registry, rt};

fn method(key: &str, name: &str) -> &'static rt::MethodInfo {
    registry::method(key, name).unwrap_or_else(|| panic!("{key}.{name} missing"))
}

#[test]
fn trusted_only_calls() {
    for (key, call) in [
        ("config", "save_plugin_settings"),
        ("plugins", "install"),
        ("plugins", "update"),
        ("plugins", "remove"),
        ("plugins", "enable"),
        ("plugins", "reload"),
        ("plugins", "revoke"),
        ("secrets", "set"),
        ("secrets", "remove"),
        ("secrets", "names_in"),
        ("secrets", "redact"),
    ] {
        assert!(
            matches!(method(key, call).requires.isolation, rt::Isolation::I0),
            "{key}.{call}"
        );
    }
    assert_eq!(method("secrets", "redact").requires.tool, "secrets:redact");
    assert_eq!(method("secrets", "names_in").requires.tool, "secrets:redact");
}

#[test]
fn the_secret_goes_only_to_the_vault() {
    let set = method("secrets", "set");
    assert!(set.vault);
    assert!(
        registry::SECRET_FIELDS
            .iter()
            .any(|(msg, field)| *msg == "h7.svc.secrets.SetRequest" && *field == "value")
    );
    assert_eq!(
        registry::SECRET_FIELDS
            .iter()
            .filter(|(msg, _)| msg.starts_with("h7.svc."))
            .count(),
        1
    );
    assert!(!method("secrets", "names").vault);
    assert_eq!(
        registry::METHODS.iter().filter(|m| m.vault).count(),
        1,
        "secrets.set is the only vault call"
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
    for name in ["stored", "removed"] {
        assert!(
            matches!(
                registry::event("storage", name).unwrap().visibility,
                rt::Visibility::ServerOnly
            ),
            "storage.{name}"
        );
    }
}

#[test]
fn tools_and_storage_and_os_services() {
    assert_eq!(method("tools", "invoke").requires.tool, "tools:invoke");
    assert_eq!(method("storage", "set").requires.tool, "storage:write");
    assert_eq!(method("storage", "get").requires.tool, "storage:read");
    assert_eq!(method("notify", "send").requires.tool, "notify:send");
    assert_eq!(method("activity", "set").requires.tool, "activity:set");
    let a = pb::activity::ActivityInfo {
        details: Some("d".into()),
        state: None,
        start: None,
        large_image: None,
        large_text: None,
        small_image: None,
        small_text: None,
        buttons: vec![],
    };
    assert!(a.buttons.is_empty());
    for code in [
        "h7/config_stale",
        "h7/plugins_unknown",
        "h7/tools_unknown",
        "h7/secrets_bad_name",
        "h7/notify_failed",
        "h7/activity_bad_app_id",
        "h7/storage_quota",
    ] {
        assert!(registry::error(code).is_some(), "{code}");
    }
}
