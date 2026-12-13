//! Load order, blocked plugins, cycles and library approvals, against the manager alone.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;

use h7_plugin::config::PluginsFile;
use h7_plugin::manager::{ManagerOptions, PluginManager};
use h7_plugin::permissions::read_manifest;
use h7_protocol::event::NoticeLevel;
use h7_protocol::plugin::{PluginInfo, PluginState};
use h7_protocol::test_support::TempHome;
use h7_server::plugins::{PluginHost, SessionActions};
use h7_server::session::SessionError;

/// A server that does nothing: these tests never touch a session.
struct Quiet;

#[async_trait::async_trait]
impl SessionActions for Quiet {
    async fn send(&self, _: &str, _: String) -> Result<u64, SessionError> {
        Err(SessionError::ShuttingDown)
    }
    fn notice(&self, _: &str, _: NoticeLevel, _: String) -> Result<(), SessionError> {
        Ok(())
    }
}

/// Writes `plugins/<name>/` with its files; returns the directory.
fn plugin(home: &TempHome, name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = home.path().join("plugins").join(name);
    for (path, text) in files {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    dir
}

/// Approves what each named plugin's plugin.toml asks for, as the user would.
fn approve_all(home: &TempHome, names: &[&str]) {
    let path = home.path().join("plugins.json");
    let mut file = PluginsFile::load(&path);
    for name in names {
        let manifest = read_manifest(&home.path().join("plugins").join(name))
            .unwrap()
            .unwrap();
        file.approved
            .insert((*name).to_string(), manifest.permissions);
    }
    file.save(&path).unwrap();
}

async fn started() -> Arc<PluginManager> {
    let manager = PluginManager::new(ManagerOptions::from_home());
    PluginHost::start(&*manager, Arc::new(Quiet)).await;
    manager
}

fn info(manager: &PluginManager, name: &str) -> PluginInfo {
    PluginHost::list(manager)
        .into_iter()
        .find(|p| p.name == name)
        .unwrap()
}

const LIB: &str = "[plugin]\napi = 2\nversion = \"1.4.0\"\n";

fn needs(lib: &str, req: &str) -> String {
    format!("[plugin]\napi = 2\n[dependencies]\n{lib} = \"{req}\"\n")
}

#[tokio::test]
async fn dependents_load_after_their_library_and_hooks_follow_that_order() {
    let home = TempHome::new();
    // "aaa-app" sorts before "mylib" by name, but must load after it.
    plugin(
        &home,
        "mylib",
        &[
            ("plugin.toml", LIB),
            (
                "init.luau",
                "h7.on('assistant_text', function(e) e.text = e.text .. ' lib' return e end)",
            ),
        ],
    );
    plugin(
        &home,
        "aaa-app",
        &[
            ("plugin.toml", &needs("mylib", "^1.2")),
            (
                "init.luau",
                "h7.on('assistant_text', function(e) e.text = e.text .. ' app' return e end)",
            ),
        ],
    );
    approve_all(&home, &["aaa-app"]);
    let manager = started().await;
    assert_eq!(info(&manager, "mylib").state, PluginState::Loaded);
    assert_eq!(info(&manager, "aaa-app").state, PluginState::Loaded);
    let event = h7_protocol::event::AgentEvent::AssistantText {
        text: "x".into(),
        partial: false,
    };
    let out = h7_server::bus::Interceptor::intercept(
        &*PluginHost::interceptor(&*manager),
        "s",
        event,
        &mut Default::default(),
    )
    .await;
    assert_eq!(
        out,
        [h7_protocol::event::AgentEvent::AssistantText {
            text: "x lib app".into(),
            partial: false
        }]
    );
    PluginHost::stop(&*manager).await;
}

#[tokio::test]
async fn missing_wrong_disabled_and_cyclic_dependencies() {
    let home = TempHome::new();
    plugin(
        &home,
        "old",
        &[
            ("plugin.toml", "[plugin]\napi = 2\nversion = \"1.0.0\"\n"),
            ("init.luau", ""),
        ],
    );
    plugin(
        &home,
        "wants-new",
        &[("plugin.toml", &needs("old", "^1.2")), ("init.luau", "")],
    );
    plugin(
        &home,
        "wants-none",
        &[("plugin.toml", &needs("nolib", "1")), ("init.luau", "")],
    );
    plugin(
        &home,
        "a",
        &[("plugin.toml", &needs("b", "*")), ("init.luau", "")],
    );
    plugin(
        &home,
        "b",
        &[("plugin.toml", &needs("a", "*")), ("init.luau", "")],
    );
    approve_all(&home, &["wants-new", "wants-none", "a", "b"]);
    let manager = started().await;
    let blocked = info(&manager, "wants-new");
    assert_eq!(blocked.state, PluginState::Blocked);
    assert_eq!(
        blocked.detail.as_deref(),
        Some("needs old ^1.2: found 1.0.0")
    );
    assert_eq!(
        info(&manager, "wants-none").detail.as_deref(),
        Some("needs nolib 1: not installed")
    );
    for name in ["a", "b"] {
        let failed = info(&manager, name);
        assert_eq!(failed.state, PluginState::Failed);
        assert_eq!(
            failed.detail.as_deref(),
            Some("dependency cycle: a -> b -> a")
        );
    }
    // Disabling the library blocks its dependent at once; enabling it brings both back.
    plugin(
        &home,
        "fine",
        &[("plugin.toml", &needs("old", "1")), ("init.luau", "")],
    );
    approve_all(&home, &["fine"]);
    PluginHost::reload(&*manager, None).await.unwrap();
    assert_eq!(info(&manager, "fine").state, PluginState::Loaded);
    PluginHost::set_enabled(&*manager, "old", false)
        .await
        .unwrap();
    assert_eq!(info(&manager, "fine").state, PluginState::Blocked);
    assert_eq!(
        info(&manager, "fine").detail.as_deref(),
        Some("needs old: it is disabled")
    );
    PluginHost::set_enabled(&*manager, "old", true)
        .await
        .unwrap();
    assert_eq!(info(&manager, "fine").state, PluginState::Loaded);
    PluginHost::stop(&*manager).await;
}

#[tokio::test]
async fn a_new_library_version_asks_a_dependent_with_grants_again() {
    let home = TempHome::new();
    plugin(&home, "mylib", &[("plugin.toml", LIB), ("init.luau", "")]);
    let app = format!(
        "{}[permissions]\nmemory = [\"global\"]\n",
        needs("mylib", "^1")
    );
    plugin(&home, "app", &[("plugin.toml", &app), ("init.luau", "")]);
    plugin(
        &home,
        "plain",
        &[("plugin.toml", &needs("mylib", "^1")), ("init.luau", "")],
    );
    let manager = PluginManager::new(ManagerOptions::from_home());
    PluginHost::start(&*manager, Arc::new(Quiet)).await;
    for name in ["app", "plain"] {
        let asked = info(&manager, name).permissions.unwrap();
        PluginHost::approve(&*manager, name, &asked, true)
            .await
            .unwrap();
    }
    let file = PluginsFile::load(&home.path().join("plugins.json"));
    assert_eq!(file.approved_libraries["app"]["mylib"], "1.4.0");
    // The library moves to 1.5.0: `app` (memory grant) asks again, `plain` (no other grant) does not.
    plugin(
        &home,
        "mylib",
        &[("plugin.toml", "[plugin]\napi = 2\nversion = \"1.5.0\"\n")],
    );
    PluginHost::reload(&*manager, Some("mylib")).await.unwrap();
    let app = info(&manager, "app");
    assert_eq!(app.state, PluginState::NeedsApproval);
    assert_eq!(
        app.detail.as_deref(),
        Some("library mylib changed from 1.4.0 to 1.5.0; approve again")
    );
    assert_eq!(info(&manager, "plain").state, PluginState::Loaded);
    let asked = app.permissions.unwrap();
    PluginHost::approve(&*manager, "app", &asked, true)
        .await
        .unwrap();
    assert_eq!(info(&manager, "app").state, PluginState::Loaded);
    PluginHost::stop(&*manager).await;
}

fn fixture(home: &TempHome, name: &str) {
    let from =
        std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/plugins/")).join(name);
    let to = home.path().join("plugins").join(name);
    copy_dir(&from, &to);
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[tokio::test]
async fn a_dependent_requires_its_library_into_its_own_state() {
    let home = TempHome::new();
    fixture(&home, "strutil");
    fixture(&home, "uses-strutil");
    approve_all(&home, &["uses-strutil"]);
    let manager = started().await;
    let result = PluginHost::call_tool(
        &*manager,
        None,
        "shout",
        serde_json::json!({ "text": "hi" }),
    )
    .await;
    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.text, "HI! from uses-strutil");
    PluginHost::stop(&*manager).await;
}

#[tokio::test]
async fn requiring_an_undeclared_library_fails_the_load() {
    let home = TempHome::new();
    fixture(&home, "strutil");
    plugin(
        &home,
        "sneaky",
        &[
            ("plugin.toml", "[plugin]\napi = 2\n"),
            ("init.luau", "require('@strutil')"),
        ],
    );
    let manager = started().await;
    let sneaky = info(&manager, "sneaky");
    assert_eq!(sneaky.state, PluginState::Failed);
    assert!(
        sneaky
            .detail
            .unwrap()
            .contains("'@strutil' is not a declared dependency")
    );
    PluginHost::stop(&*manager).await;
}
