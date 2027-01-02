#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::registry;
use h7_services_api::rt::Isolation;

#[test]
fn every_plugin_actor_call_has_its_tool() {
    for (m, tool) in [
        ("command", "plugin:command"),
        ("key", "plugin:key"),
        ("invoke", "plugin:invoke"),
        ("exports", "plugin:exports"),
        ("ui_event", "plugin:ui"),
        ("ask_page", "plugin:ui"),
        ("complete", "plugin:command"),
        ("health", "plugin:health"),
    ] {
        assert_eq!(registry::method("plugin", m).unwrap().requires.tool, tool);
    }
}

#[test]
fn the_plugins_service_reads_and_manages() {
    assert_eq!(
        registry::method("plugins", "list").unwrap().requires.tool,
        "plugins:read"
    );
    assert_eq!(
        registry::method("plugins", "log").unwrap().requires.tool,
        "plugins:read"
    );
    assert_eq!(
        registry::method("plugins", "health").unwrap().requires.tool,
        "plugins:read"
    );
    for m in [
        "reload", "install", "update", "remove", "pin", "unpin", "rollback", "keep",
    ] {
        let info = registry::method("plugins", m).unwrap();
        assert_eq!(info.requires.tool, "plugins:manage");
        // I1 lets paired clients (Plan 8 pairs them at I1) manage plugins.
        // Plugins never hold plugins:manage (not grantable in GRANTS), so
        // isolation is not what keeps a plugin out.
        assert_eq!(info.requires.isolation, Isolation::I1, "{m}");
    }
}

#[test]
fn dev_folders_need_plugins_dev_which_no_plugin_holds() {
    for m in ["dev_add", "dev_remove"] {
        let info = registry::method("plugins", m).unwrap();
        assert_eq!(info.requires.tool, "plugins:dev", "{m}");
        assert_eq!(info.requires.isolation, Isolation::I1, "{m}");
    }
    let scope = registry::grant("plugins").unwrap().scope("dev").unwrap();
    assert!(!scope.grantable);
}

#[test]
fn the_prompt_desk_answers_install_prompts_with_its_own_tool() {
    // The desk's grant holds only prompt:reply (Plan 8), at I0.
    let info = registry::method("plugins", "reply").unwrap();
    assert_eq!(info.requires.tool, "prompt:reply");
    assert_eq!(info.requires.isolation, Isolation::I0);
}

#[test]
fn the_prompt_desk_answers_a_plugins_ask_with_its_own_tool() {
    // A plugin's ask opens a Prompt under plugin/<name> (contract spec
    // 5.4), so the desk sends plugin.reply there with its own grant.
    let info = registry::method("plugin", "reply").unwrap();
    assert_eq!(info.requires.tool, "prompt:reply");
    assert_eq!(info.requires.isolation, Isolation::I0);
}

#[test]
fn started_and_stopped_are_logged_and_the_plugin_node_exists() {
    assert_eq!(
        registry::event("plugins", "started").unwrap().log_kind,
        Some("plugins.started")
    );
    assert_eq!(
        registry::event("plugins", "stopped").unwrap().log_kind,
        Some("plugins.stopped")
    );
    assert!(
        registry::NODES
            .iter()
            .any(|n| n.service == "plugins" && n.node == "Plugin" && n.path == "plugin/{name}")
    );
    for code in [
        "h7/plugin_unknown",
        "h7/plugin_install",
        "h7/plugin_declined",
        "h7/plugin_stopped",
    ] {
        assert!(registry::error(code).is_some(), "{code}");
    }
}

#[test]
fn the_messages_have_the_fields_the_host_fills() {
    let s = h7_services_api::pb::plugins::StoppedEvent {
        name: "manager".into(),
        code: "h7/plugin_error".into(),
        message: "m".into(),
        cause: "c".into(),
        restarts: 1,
        problem: None,
    };
    assert_eq!(s.restarts, 1);
    let i = h7_services_api::pb::plugins::PluginInfo {
        next: "it restarts in 30 s".into(),
        retry_ms: Some(30_000),
        ..Default::default()
    };
    assert_eq!(i.retry_ms, Some(30_000));
}

#[test]
fn plugin_ui_mounts_and_accents_sit_under_the_plugin() {
    for (node, path) in [("Mount", "ui/{id}"), ("Accent", "accent/{id}")] {
        assert!(
            registry::NODES
                .iter()
                .any(|n| n.service == "plugins" && n.node == node && n.path.ends_with(path)),
            "{node}"
        );
    }
}
