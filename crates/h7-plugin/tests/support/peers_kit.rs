//! What the manager-only tests share (`tests/dependencies.rs`, `tests/peers.rs`): a server that
//! does nothing, fixtures copied into the temp home, approvals as the user would give them.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;

use h7_plugin::config::PluginsFile;
use h7_plugin::manager::{ManagerOptions, PluginManager};
use h7_plugin::permissions::read_manifest;
use h7_protocol::event::NoticeLevel;
use h7_protocol::plugin::PluginInfo;
use h7_protocol::test_support::TempHome;
use h7_server::plugins::{PluginHost, SessionActions};
use h7_server::session::SessionError;

/// A server that does nothing: these tests never touch a session.
pub struct Quiet;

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
pub fn plugin(home: &TempHome, name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = home.path().join("plugins").join(name);
    for (path, text) in files {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    dir
}

/// Approves what each named plugin's plugin.toml asks for, as the user would.
pub fn approve_all(home: &TempHome, names: &[&str]) {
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

pub async fn started() -> Arc<PluginManager> {
    let manager = PluginManager::new(ManagerOptions::from_home());
    PluginHost::start(&*manager, Arc::new(Quiet)).await;
    manager
}

pub fn info(manager: &PluginManager, name: &str) -> PluginInfo {
    PluginHost::list(manager)
        .into_iter()
        .find(|p| p.name == name)
        .unwrap()
}

pub fn fixture(home: &TempHome, name: &str) {
    let from =
        std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/plugins/")).join(name);
    let to = home.path().join("plugins").join(name);
    copy_dir(&from, &to);
}

pub fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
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
